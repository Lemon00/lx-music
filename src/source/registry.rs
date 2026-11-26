//! Script/index storage. Paths are supplied by the composition root or tests.
use super::js_engine::ScriptMeta;
use crate::core::models::UserApiInfo;
use std::{
    fs,
    path::{Path, PathBuf},
};

pub struct UserApiRegistry {
    index: PathBuf,
    scripts: PathBuf,
}

impl UserApiRegistry {
    pub fn new(index: PathBuf, scripts: PathBuf) -> Self {
        Self { index, scripts }
    }

    pub fn load(&self) -> anyhow::Result<Vec<UserApiInfo>> {
        if crate::core::storage::read_optional(&self.index)?.is_none()
            && crate::core::storage::read_optional(&self.index.with_extension("json.bak"))?
                .is_none()
        {
            return Ok(Vec::new());
        }
        crate::core::storage::read_json(&self.index)
    }

    fn save_locked(&self, list: &[UserApiInfo]) -> anyhow::Result<()> {
        crate::core::storage::save_json_locked::<Vec<UserApiInfo>>(
            &self.index,
            &serde_json::to_vec_pretty(list)?,
        )
    }

    pub fn import(&self, raw: &str, filename: Option<&str>) -> anyhow::Result<UserApiInfo> {
        self.import_with(raw, filename, |_| Ok(()))
            .map(|(info, ())| info)
    }

    /// Prepare runtime resources before replacing any script or index bytes.
    /// The caller installs the prepared engine only after storage succeeds.
    pub(crate) fn import_with<T>(
        &self,
        raw: &str,
        filename: Option<&str>,
        prepare: impl FnOnce(&UserApiInfo) -> anyhow::Result<T>,
    ) -> anyhow::Result<(UserApiInfo, T)> {
        anyhow::ensure!(
            raw.len() <= super::js_engine::MAX_SCRIPT_BYTES,
            "音源内容超过 2 MiB 限制"
        );
        let _lock = crate::core::storage::lock(&self.index)?;
        let mut apis = self.load()?;
        let mut info = if has_script_extension(filename) || looks_like_js_user_api(raw) {
            install_js_user_api(&self.scripts, raw, &apis)?
        } else {
            parse_user_api(raw)?
        };
        anyhow::ensure!(!info.id.trim().is_empty(), "音源 ID 不能为空");
        if !info.is_js() {
            info.endpoint = crate::core::http::source_endpoint(&info.endpoint)?;
            anyhow::ensure!(!info.endpoint.is_empty(), "音源地址不能为空");
        }
        if let Some(existing) = apis
            .iter_mut()
            .find(|a| a.id == info.id || (!info.endpoint.is_empty() && a.endpoint == info.endpoint))
        {
            anyhow::ensure!(
                existing.is_js() == info.is_js(),
                "音源 ID 已被另一种类型的音源占用"
            );
            if !info.is_js() {
                info.id = existing.id.clone();
            }
            *existing = info.clone();
        } else {
            anyhow::ensure!(apis.len() < 20, "最多导入 20 个自定义源");
            apis.push(info.clone());
        }
        let prepared = prepare(&info)?;
        // Stage script replacement only after validation and initialization.
        let previous_index = crate::core::storage::read_optional(&self.index)?;
        let script_path = info.script_path.as_deref().map(Path::new);
        let previous_script = script_path
            .map(crate::core::storage::read_optional)
            .transpose()?
            .flatten();
        if let Some(path) = script_path {
            crate::core::storage::atomic_write(path, raw.as_bytes())?;
        }
        if let Err(error) = self.save_locked(&apis) {
            // The index can be committed before a directory fsync error. Do not
            // roll back a script that the newly committed index already uses.
            let current_index = crate::core::storage::read_optional(&self.index)
                .ok()
                .flatten();
            let committed = current_index != previous_index
                && current_index
                    .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                    == Some(serde_json::to_value(&apis)?);
            if !committed {
                if let Some(path) = script_path {
                    let rollback = match previous_script {
                        Some(bytes) => crate::core::storage::atomic_write(path, &bytes),
                        None => fs::remove_file(path).map_err(anyhow::Error::from),
                    };
                    if let Err(rollback) = rollback {
                        return Err(anyhow::anyhow!(
                            "保存音源索引失败: {error}; 还原脚本失败: {rollback}"
                        ));
                    }
                }
            }
            return Err(error);
        }
        Ok((info, prepared))
    }

    pub fn remove(&self, id: &str) -> anyhow::Result<Option<UserApiInfo>> {
        let _lock = crate::core::storage::lock(&self.index)?;
        let (removed, keep): (Vec<_>, Vec<_>) = self.load()?.into_iter().partition(|a| a.id == id);
        let Some(api) = removed.into_iter().next() else {
            return Ok(None);
        };
        self.save_locked(&keep)?;
        if let Some(path) = api.script_path.as_deref() {
            if let (Ok(root), Ok(script)) =
                (self.scripts.canonicalize(), Path::new(path).canonicalize())
            {
                if script.parent() == Some(root.as_path())
                    && script.file_name().and_then(|name| name.to_str())
                        == Some(format!("{}.js", api.id).as_str())
                {
                    if let Err(error) = fs::remove_file(script) {
                        eprintln!("清理已移除的音源脚本失败: {error}");
                    }
                }
            }
        }
        Ok(Some(api))
    }
}

/// Prepare the script identity; installation happens with the index update.
fn install_js_user_api(
    scripts: &Path,
    raw: &str,
    existing: &[UserApiInfo],
) -> anyhow::Result<UserApiInfo> {
    let meta = ScriptMeta::parse(raw);
    let name = if meta.name.is_empty() {
        "JS 自定义源".to_string()
    } else {
        meta.name.clone()
    };
    // Re-importing a newer version of the same script keeps its id (and slot).
    let previous = existing.iter().find(|a| a.is_js() && a.name == name);
    anyhow::ensure!(
        previous.is_some() || existing.len() < 20,
        "最多导入 20 个自定义源"
    );
    let id = previous
        .map(|a| a.id.clone())
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    anyhow::ensure!(
        !id.is_empty()
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
        "脚本 ID 无效"
    );
    let path = scripts.join(format!("{id}.js"));
    Ok(UserApiInfo {
        id,
        name,
        description: meta.description,
        author: meta.author,
        homepage: meta.homepage,
        version: meta.version,
        endpoint: String::new(),
        enabled: true,
        allow_show_update_alert: false,
        sources: Vec::new(),
        script_path: Some(path.to_string_lossy().into_owned()),
    })
}

fn parse_user_api(raw: &str) -> anyhow::Result<UserApiInfo> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        anyhow::bail!("内容为空");
    }
    if let Ok(mut v) = serde_json::from_str::<UserApiInfo>(trimmed) {
        if !v.endpoint.is_empty() {
            // HTTP imports cannot select or delete local script files.
            v.script_path = None;
            return Ok(v);
        }
    }
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) {
        let endpoint = v
            .get("endpoint")
            .or_else(|| v.get("url"))
            .or_else(|| v.get("host"))
            .or_else(|| v.get("baseUrl"))
            .or_else(|| v.get("base_url"))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        if !endpoint.is_empty() {
            return Ok(UserApiInfo {
                id: v
                    .get("id")
                    .and_then(|x| x.as_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                name: v
                    .get("name")
                    .and_then(|x| x.as_str())
                    .unwrap_or("自定义源")
                    .into(),
                description: v
                    .get("description")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .into(),
                author: v
                    .get("author")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .into(),
                homepage: v
                    .get("homepage")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .into(),
                version: v
                    .get("version")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .into(),
                endpoint,
                enabled: true,
                allow_show_update_alert: false,
                sources: v
                    .get("sources")
                    .and_then(|x| x.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|s| s.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default(),
                script_path: None,
            });
        }
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        let endpoint = trimmed.lines().next().unwrap_or(trimmed).trim().to_string();
        return Ok(UserApiInfo {
            id: uuid::Uuid::new_v4().to_string(),
            name: endpoint.clone(),
            description: "从地址导入".into(),
            author: String::new(),
            homepage: String::new(),
            version: String::new(),
            endpoint,
            enabled: true,
            allow_show_update_alert: false,
            sources: Vec::new(),
            script_path: None,
        });
    }
    anyhow::bail!("无法识别自定义源格式，请提供 .js 源脚本、HTTP 地址，或含 endpoint/url 的 JSON")
}

fn has_script_extension(filename: Option<&str>) -> bool {
    filename.is_some_and(|name| {
        let name = name.to_ascii_lowercase();
        name.ends_with(".js") || name.ends_with(".mjs") || name.ends_with(".cjs")
    })
}

/// Heuristic for desktop custom source scripts. Obfuscated ones reach the host
/// object in every way imaginable (`window.lx`, `globalThis['lx']`, …), so this
/// matches on the api surface they must use rather than on one spelling of it.
fn looks_like_js_user_api(raw: &str) -> bool {
    let trimmed = raw.trim_start();
    if trimmed.starts_with('{') || trimmed.starts_with("http://") || trimmed.starts_with("https://")
    {
        return false;
    }
    let lower = raw.to_ascii_lowercase();
    let talks_to_lx = [
        "window.lx",
        "globalthis.lx",
        "event_names",
        "currentscriptinfo",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
        || ["window", "globalthis", "self"].iter().any(|obj| {
            lower.contains(&format!("{obj}['lx']")) || lower.contains(&format!("{obj}[\"lx\"]"))
        });
    let looks_like_code = lower.contains("function")
        || lower.contains("=>")
        || lower.contains("const ")
        || lower.contains("var ");
    talks_to_lx && looks_like_code
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCRIPT: &str = r#"/**
 * @name 测试源
 * @description demo
 * @version 1.2.3
 * @author tester
 */
const { EVENT_NAMES, on, send } = window.lx
on(EVENT_NAMES.request, ({ source, action, info }) => Promise.resolve('https://example.com/a.mp3'))
send(EVENT_NAMES.inited, { status: true, sources: { kw: { name: 'kw', type: 'music', actions: ['musicUrl'], qualitys: ['128k'] } } })
"#;

    #[test]
    fn registries_have_isolated_paths_and_preserve_endpoint_identity() {
        let first = crate::test_support::TestDb::new();
        let second = crate::test_support::TestDb::new();
        let registry = UserApiRegistry::new(first.dir.join("apis.json"), first.dir.join("scripts"));
        let other = UserApiRegistry::new(second.dir.join("apis.json"), second.dir.join("scripts"));
        let api = registry
            .import("https://example.invalid/api", None)
            .unwrap();
        let same = registry
            .import("https://example.invalid/api", None)
            .unwrap();
        assert_eq!(api.id, same.id);
        assert_eq!(registry.load().unwrap().len(), 1);
        assert!(other.load().unwrap().is_empty());
        let script = registry.import(SCRIPT, Some("source.js")).unwrap();
        let installed = PathBuf::from(script.script_path.as_ref().unwrap());
        assert!(installed.starts_with(first.dir.join("scripts")));
        registry.remove(&script.id).unwrap();
        assert!(!installed.exists());
        assert_eq!(registry.load().unwrap().len(), 1);
    }

    #[test]
    fn corrupt_registry_is_an_error_and_import_does_not_overwrite_it() {
        let fixture = crate::test_support::TestDb::new();
        let index = fixture.dir.join("apis.json");
        std::fs::write(&index, b"broken").unwrap();
        let registry = UserApiRegistry::new(index.clone(), fixture.dir.join("scripts"));
        assert!(registry.load().is_err());
        assert!(registry
            .import("https://example.invalid/api", None)
            .is_err());
        assert_eq!(std::fs::read(&index).unwrap(), b"broken");
    }

    #[test]
    fn proxy_change_reloads_script_and_invalid_proxy_cannot_use_old_engine() {
        use crate::{
            core::{http::HttpClient, runtime_settings::RuntimeSettings, settings::Settings},
            source::js_source::JsSource,
        };
        use std::sync::Arc;
        let fixture = crate::test_support::TestDb::new();
        let registry =
            UserApiRegistry::new(fixture.dir.join("apis.json"), fixture.dir.join("scripts"));
        let api = registry.import(SCRIPT, Some("source.js")).unwrap();
        let settings = Arc::new(RuntimeSettings::new(Settings::default()));
        let source = JsSource::new(HttpClient::new(settings.clone()));
        source
            .ensure_active(std::slice::from_ref(&api), &api.id)
            .unwrap();
        assert!(source.http_config_current());
        settings.update(|settings| {
            settings.proxy_enable = true;
            settings.proxy_host = "127.0.0.1".into();
            settings.proxy_port = "45678".into();
        });
        assert!(!source.http_config_current());
        source
            .ensure_active(std::slice::from_ref(&api), &api.id)
            .unwrap();
        assert!(source.http_config_current());
        settings.update(|settings| settings.proxy_host.clear());
        assert!(source
            .ensure_active(std::slice::from_ref(&api), &api.id)
            .is_err());
        assert!(!source.supports("kw", "musicUrl"));
        assert!(!source.status().loading);
    }

    #[test]
    fn failed_replacement_keeps_running_engine_and_disabled_api_unloads() {
        use crate::source::js_source::JsSource;
        let fixture = crate::test_support::TestDb::new();
        let registry =
            UserApiRegistry::new(fixture.dir.join("apis.json"), fixture.dir.join("scripts"));
        let mut api = registry.import(SCRIPT, Some("source.js")).unwrap();
        let source = JsSource::new(crate::core::http::HttpClient::new(std::sync::Arc::new(
            crate::core::runtime_settings::RuntimeSettings::new(Default::default()),
        )));
        source.load(&api).unwrap();
        fs::write(
            api.script_path.as_ref().unwrap(),
            "throw new Error('broken');",
        )
        .unwrap();
        assert!(source.load(&api).is_err());
        assert!(source.ready());
        assert!(source.supports("kw", "musicUrl"));
        api.enabled = false;
        source
            .ensure_active(std::slice::from_ref(&api), &api.id)
            .unwrap();
        assert!(!source.ready());
    }

    #[test]
    fn detects_desktop_script() {
        assert!(looks_like_js_user_api(SCRIPT));
        assert!(!looks_like_js_user_api("https://example.com/api"));
        assert!(!looks_like_js_user_api(r#"{"endpoint":"https://a.b"}"#));
    }

    #[test]
    fn import_rejects_unloadable_scripts_and_invalid_http_identity() {
        let fixture = crate::test_support::TestDb::new();
        let registry =
            UserApiRegistry::new(fixture.dir.join("apis.json"), fixture.dir.join("scripts"));
        assert!(registry
            .import(&" ".repeat(2 * 1024 * 1024 + 1), Some("large.js"))
            .is_err());
        assert!(registry.load().unwrap().is_empty());
        for raw in [
            r#"{"id":" ","endpoint":"https://example.test"}"#,
            r#"{"id":"x","endpoint":"file:///tmp/music"}"#,
        ] {
            assert!(registry.import(raw, None).is_err(), "{raw}");
        }
        let script = registry.import(SCRIPT, Some("source.js")).unwrap();
        let raw =
            serde_json::json!({"id": script.id, "endpoint": "https://example.test"}).to_string();
        assert!(registry.import(&raw, None).is_err());
        assert!(registry.load().unwrap()[0].is_js());
    }

    #[test]
    fn failed_index_save_keeps_previous_script() {
        let fixture = crate::test_support::TestDb::new();
        let index = fixture.dir.join("apis.json");
        let registry = UserApiRegistry::new(index.clone(), fixture.dir.join("scripts"));
        let api = registry.import(SCRIPT, Some("source.js")).unwrap();
        // A directory where the backup should be makes the index commit fail.
        fs::create_dir(index.with_extension("json.bak")).unwrap();
        assert!(registry
            .import(&SCRIPT.replace("1.2.3", "2.0.0"), Some("source.js"))
            .is_err());
        assert!(registry
            .import(&format!("{SCRIPT}\n// changed code"), Some("source.js"))
            .is_err());
        assert_eq!(
            fs::read_to_string(api.script_path.unwrap()).unwrap(),
            SCRIPT
        );
    }

    #[test]
    fn detects_obfuscated_script() {
        // Minified sources reach the host object without naming `window.lx`.
        let raw = "const {EVENT_NAMES,request,on,send}=globalThis['lx'];function a(){}";
        assert!(looks_like_js_user_api(raw));
        assert!(has_script_extension(Some("lx-source-V1.2.2.js")));
        assert!(!has_script_extension(Some("user_api.json")));
        assert!(!has_script_extension(None));
    }

    #[test]
    fn parses_http_forms() {
        let api = parse_user_api("example.com/api\n").is_err();
        assert!(api, "bare host without scheme is not a valid endpoint");
        let api = parse_user_api("https://example.com/api").unwrap();
        assert_eq!(api.endpoint, "https://example.com/api");
        assert!(!api.is_js());
        let api = parse_user_api(r#"{"name":"x","url":"https://a.b/api"}"#).unwrap();
        assert_eq!(api.endpoint, "https://a.b/api");
    }

    #[test]
    fn runs_desktop_script_end_to_end() {
        use crate::source::js_engine::{HttpConfig, JsEngine};
        use std::time::Duration;

        let engine = JsEngine::start(SCRIPT, HttpConfig::default()).expect("script should init");
        assert!(engine.init().supports("kw", "musicUrl"));
        assert!(!engine.init().supports("wy", "musicUrl"));
        let info = serde_json::json!({ "type": "128k", "musicInfo": { "songmid": "1" } });
        let url = engine
            .request("kw", "musicUrl", &info, Duration::from_secs(10))
            .expect("request should resolve");
        assert_eq!(url.as_str(), Some("https://example.com/a.mp3"));
    }
}
