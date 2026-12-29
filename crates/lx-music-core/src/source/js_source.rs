//! Bridges the app's data model onto a running desktop-style `.js` custom source.

use crate::core::http::HttpClient;
use crate::core::models::{LyricInfo, MusicInfo, Quality, Source, UserApiInfo};
use crate::source::js_engine::{HttpConfig, InitInfo, JsEngine, ScriptMeta};
use anyhow::{anyhow, bail, Result};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::io::Read;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_URL_LEN: usize = 2048;
const MAX_LYRIC_LEN: usize = 51_200;

#[derive(Debug, Clone, Default)]
pub struct JsStatus {
    pub api_id: String,
    pub name: String,
    pub version: String,
    pub loading: bool,
    pub ready: bool,
    pub message: String,
    /// One line per source, e.g. `酷我音乐: musicUrl · 128k/320k/flac`.
    pub sources: Vec<String>,
}

struct Loaded {
    api_id: String,
    proxy: Option<String>,
    engine: Arc<JsEngine>,
}

pub(super) struct PreparedJs {
    loaded: Loaded,
    status: JsStatus,
}

pub struct JsSource {
    http: HttpClient,
    loaded: Mutex<Option<Loaded>>,
    status: Mutex<JsStatus>,
    pub(super) events: crate::core::events::EventBus<JsStatus>,
    generation: AtomicU64,
}

impl JsSource {
    pub fn new(http: HttpClient) -> Self {
        Self {
            http,
            loaded: Mutex::new(None),
            status: Mutex::new(JsStatus::default()),
            events: Default::default(),
            generation: AtomicU64::new(0),
        }
    }

    pub fn http_config_current(&self) -> bool {
        self.http.proxy_url().ok().is_some_and(|proxy| {
            self.loaded
                .lock()
                .as_ref()
                .is_some_and(|loaded| loaded.proxy == proxy)
        })
    }

    pub fn status(&self) -> JsStatus {
        self.status.lock().clone()
    }

    pub fn logs(&self) -> Vec<String> {
        match self.loaded.try_lock() {
            Some(guard) => guard.as_ref().map(|l| l.engine.logs()).unwrap_or_default(),
            None => Vec::new(),
        }
    }

    pub fn active_api_id(&self) -> Option<String> {
        self.loaded.lock().as_ref().map(|l| l.api_id.clone())
    }

    pub fn ready(&self) -> bool {
        self.status.lock().ready
    }

    pub(super) fn notify(&self) {
        self.events.emit(self.status());
    }

    pub(super) fn pending(&self, loading: bool) {
        let mut status = self.status.lock();
        if status.ready {
            return;
        }
        *status = JsStatus {
            loading,
            message: if loading {
                String::new()
            } else {
                "加载失败，请检查脚本和网络设置".into()
            },
            ..Default::default()
        };
        drop(status);
        self.notify();
    }

    pub fn unload(&self) {
        let mut loaded = self.loaded.lock();
        self.generation.fetch_add(1, Ordering::Relaxed);
        *loaded = None;
        *self.status.lock() = JsStatus::default();
        drop(loaded);
        self.notify();
    }

    /// A failed candidate must not replace either the running source or its file.
    pub(super) fn prepare(&self, api: &UserApiInfo, script: &str) -> Result<PreparedJs> {
        let proxy = self.http.proxy_url()?;
        let meta = ScriptMeta::parse(script);
        let engine = JsEngine::start_with_meta(
            script,
            &meta,
            HttpConfig {
                proxy: proxy.clone(),
                user_agent: None,
            },
        )?;
        let sources = summarize(engine.init());
        let message = engine
            .init()
            .update_alert
            .as_ref()
            .map(|(msg, url)| match url {
                Some(url) if !url.is_empty() => format!("{msg} ({url})"),
                _ => msg.clone(),
            })
            .unwrap_or_else(|| "脚本已就绪".into());
        Ok(PreparedJs {
            status: JsStatus {
                api_id: api.id.clone(),
                name: if api.name.is_empty() {
                    meta.name
                } else {
                    api.name.clone()
                },
                version: api.version.clone(),
                loading: false,
                ready: true,
                message,
                sources,
            },
            loaded: Loaded {
                api_id: api.id.clone(),
                proxy,
                engine: Arc::new(engine),
            },
        })
    }

    pub(super) fn install(&self, prepared: PreparedJs) {
        let mut loaded = self.loaded.lock();
        self.generation.fetch_add(1, Ordering::Relaxed);
        *self.status.lock() = prepared.status;
        *loaded = Some(prepared.loaded);
        drop(loaded);
        self.notify();
    }

    /// Starts the script of `api`, replacing any previously loaded one.
    pub fn load(&self, api: &UserApiInfo) -> Result<()> {
        let Some(path) = api.script_path.as_deref() else {
            bail!("该自定义源不是 JS 脚本");
        };

        let (generation, previous_status) = {
            let _loaded = self.loaded.lock();
            let generation = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
            let mut status = self.status.lock();
            let previous_status = status.clone();
            *status = JsStatus {
                api_id: api.id.clone(),
                name: api.name.clone(),
                version: api.version.clone(),
                loading: true,
                ..JsStatus::default()
            };
            (generation, previous_status)
        };
        self.notify();
        let result = read_script(path).and_then(|script| self.prepare(api, &script));
        let mut guard = self.loaded.lock();
        if self.generation.load(Ordering::Relaxed) != generation {
            bail!("音源加载已被取消或替换");
        }
        let result = match result {
            Ok(prepared) => {
                *self.status.lock() = prepared.status;
                *guard = Some(prepared.loaded);
                Ok(())
            }
            Err(e) => {
                if guard.is_some() {
                    let mut previous_status = previous_status;
                    previous_status.loading = false;
                    *self.status.lock() = previous_status;
                } else {
                    *self.status.lock() = JsStatus {
                        api_id: api.id.clone(),
                        name: api.name.clone(),
                        version: api.version.clone(),
                        loading: false,
                        ready: false,
                        message: "加载失败，请检查脚本和网络设置".into(),
                        sources: Vec::new(),
                    };
                }
                Err(e)
            }
        };
        drop(guard);
        self.notify();
        result
    }

    /// Loads `wanted` if it is a script that is not already running.
    pub fn ensure_active(&self, apis: &[UserApiInfo], wanted: &str) -> Result<()> {
        if wanted.is_empty() {
            if self.active_api_id().is_some() || self.status().loading {
                self.unload();
            }
            return Ok(());
        }
        let Some(api) = apis
            .iter()
            .find(|a| a.id == wanted && a.is_js() && a.enabled)
        else {
            self.unload();
            return Ok(());
        };
        if self.active_api_id().as_deref() == Some(wanted) && self.http_config_current() {
            return Ok(());
        }
        self.load(api)
    }

    fn engine(&self) -> Option<Arc<JsEngine>> {
        let proxy = self.http.proxy_url().ok()?;
        self.loaded
            .lock()
            .as_ref()
            .filter(|loaded| loaded.proxy == proxy)
            .map(|loaded| loaded.engine.clone())
    }

    pub fn supports(&self, source: &str, action: &str) -> bool {
        self.engine()
            .is_some_and(|e| e.init().supports(source, action))
    }

    /// Source key to use for `music`. Songs that belong to a real platform must
    /// be served by that platform, otherwise the script would answer with a
    /// different track; only platform-less entries may fall back.
    fn resolve_source(&self, engine: &JsEngine, music: &MusicInfo, action: &str) -> Option<String> {
        let own = music.source.id();
        if engine.init().supports(own, action) {
            return Some(own.to_string());
        }
        if !matches!(music.source, Source::Custom | Source::Local) {
            return None;
        }
        ["kw", "kg", "tx", "wy", "mg", "local"]
            .into_iter()
            .find(|candidate| engine.init().supports(candidate, action))
            .map(str::to_string)
    }

    pub fn music_url(&self, music: &MusicInfo, quality: Quality) -> Result<String> {
        let engine = self.engine().ok_or_else(|| anyhow!("自定义源脚本未加载"))?;
        self.music_url_with_engine(&engine, music, quality)
    }

    fn music_url_with_engine(
        &self,
        engine: &JsEngine,
        music: &MusicInfo,
        quality: Quality,
    ) -> Result<String> {
        let source = self
            .resolve_source(engine, music, "musicUrl")
            .ok_or_else(|| anyhow!("脚本不支持获取播放链接"))?;
        let quality = pick_quality(engine.init(), &source, quality);
        let info = json!({ "type": quality, "musicInfo": music_info_json(music) });
        let value = engine.request(&source, "musicUrl", &info, REQUEST_TIMEOUT)?;
        let url = value
            .as_str()
            .ok_or_else(|| anyhow!("脚本返回的播放链接无效"))?
            .to_string();
        check_url(&url)?;
        Ok(url)
    }

    pub fn music_url_from_api(
        &self,
        api: &UserApiInfo,
        music: &MusicInfo,
        quality: Quality,
    ) -> Result<String> {
        let path = api
            .script_path
            .as_deref()
            .ok_or_else(|| anyhow!("回退音源不是 JS 脚本"))?;
        let script = read_script(path)?;
        let prepared = self.prepare(api, &script)?;
        self.music_url_with_engine(&prepared.loaded.engine, music, quality)
    }

    pub fn lyric(&self, music: &MusicInfo) -> Result<LyricInfo> {
        let engine = self.engine().ok_or_else(|| anyhow!("自定义源脚本未加载"))?;
        let source = self
            .resolve_source(&engine, music, "lyric")
            .ok_or_else(|| anyhow!("脚本不支持获取歌词"))?;
        let quality = pick_quality(engine.init(), &source, Quality::Q128k);
        let info = json!({ "type": quality, "musicInfo": music_info_json(music) });
        let value = engine.request(&source, "lyric", &info, REQUEST_TIMEOUT)?;
        let lyric = value
            .get("lyric")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("脚本返回的歌词无效"))?;
        if ["lyric", "tlyric", "rlyric", "lxlyric"].iter().any(|key| {
            value
                .get(*key)
                .and_then(Value::as_str)
                .is_some_and(|text| text.len() > MAX_LYRIC_LEN)
        }) {
            bail!("脚本返回的歌词过长");
        }
        Ok(LyricInfo {
            lyric: lyric.to_string(),
            tlyric: value
                .get("tlyric")
                .and_then(Value::as_str)
                .map(str::to_string),
            rlyric: value
                .get("rlyric")
                .and_then(Value::as_str)
                .map(str::to_string),
            lxlyric: value
                .get("lxlyric")
                .and_then(Value::as_str)
                .map(str::to_string),
        })
    }

    pub fn pic(&self, music: &MusicInfo) -> Result<String> {
        let engine = self.engine().ok_or_else(|| anyhow!("自定义源脚本未加载"))?;
        let source = self
            .resolve_source(&engine, music, "pic")
            .ok_or_else(|| anyhow!("脚本不支持获取封面"))?;
        let quality = pick_quality(engine.init(), &source, Quality::Q128k);
        let info = json!({ "type": quality, "musicInfo": music_info_json(music) });
        let value = engine.request(&source, "pic", &info, REQUEST_TIMEOUT)?;
        let url = value
            .as_str()
            .ok_or_else(|| anyhow!("脚本返回的封面地址无效"))?
            .to_string();
        check_url(&url)?;
        Ok(url)
    }
}

pub(super) fn read_script(path: &str) -> Result<String> {
    const LIMIT: u64 = super::js_engine::MAX_SCRIPT_BYTES as u64;
    let mut script = String::new();
    std::fs::File::open(path)?
        .take(LIMIT + 1)
        .read_to_string(&mut script)?;
    anyhow::ensure!(script.len() as u64 <= LIMIT, "脚本超过 2 MiB 限制");
    Ok(script)
}

fn check_url(url: &str) -> Result<()> {
    if url.len() > MAX_URL_LEN {
        bail!("脚本返回的地址过长");
    }
    anyhow::ensure!(
        !url.chars().any(|c| c.is_control() || c.is_whitespace()),
        "脚本返回的地址包含空白或控制字符"
    );
    let parsed = reqwest::Url::parse(url)?;
    anyhow::ensure!(
        matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some(),
        "脚本返回的地址不是有效的 HTTP(S) 链接"
    );
    Ok(())
}

fn pick_quality(init: &InitInfo, source: &str, quality: Quality) -> String {
    let wanted = match quality {
        Quality::Q128k => "128k",
        Quality::Q320k => "320k",
        Quality::Flac | Quality::Wav => "flac",
    };
    let Some(caps) = init.sources.get(source) else {
        return wanted.to_string();
    };
    if caps.qualitys.iter().any(|q| q == wanted) {
        return wanted.to_string();
    }
    // Fall back to the best quality the script actually advertises.
    for candidate in ["320k", "128k", "flac", "flac24bit"] {
        if caps.qualitys.iter().any(|q| q == candidate) {
            return candidate.to_string();
        }
    }
    wanted.to_string()
}

fn summarize(init: &InitInfo) -> Vec<String> {
    let mut out: Vec<String> = init
        .sources
        .iter()
        .map(|(id, caps)| {
            let title = if caps.name.trim().is_empty() {
                Source::from_id(id).alias().to_string()
            } else {
                caps.name.clone()
            };
            format!(
                "{title}: {} · {}",
                caps.actions.join("/"),
                if caps.qualitys.is_empty() {
                    "-".to_string()
                } else {
                    caps.qualitys.join("/")
                }
            )
        })
        .collect();
    out.sort();
    out
}

/// Rebuilds the `LX.Music.MusicInfo` shape the desktop app passes to scripts.
fn music_info_json(music: &MusicInfo) -> Value {
    if let Some(Value::Object(meta)) = music.meta.clone() {
        // Search results coming from the bundled music sdk are already in the
        // desktop shape; hand them over untouched.
        if meta.contains_key("meta") && meta.contains_key("source") {
            return Value::Object(meta);
        }
    }

    let song_id = music.song_id.clone().unwrap_or_else(|| music.id.clone());
    let source = music.source.id();
    let raw = music
        .meta
        .as_ref()
        .and_then(|m| m.as_object().cloned())
        .unwrap_or_default();
    let pick = |keys: &[&str]| -> Option<String> {
        keys.iter().find_map(|k| {
            raw.get(*k).and_then(|v| match v {
                Value::String(s) if !s.is_empty() => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
        })
    };

    let hash = pick(&["hash", "fileHash"]).unwrap_or_else(|| song_id.clone());
    let album_id = pick(&["albumId", "album_id"]).unwrap_or_default();
    let str_media_mid = pick(&["strMediaMid", "media_mid"]).unwrap_or_else(|| song_id.clone());
    let copyright_id = pick(&["copyrightId", "copyright_id"]).unwrap_or_else(|| song_id.clone());
    let qualitys: Vec<Value> = music
        .qualitys
        .iter()
        .filter(|q| q.as_str() != "local")
        .map(|q| json!({ "type": q, "size": null }))
        .collect();
    let mut quality_map = serde_json::Map::new();
    for q in &music.qualitys {
        if q == "local" {
            continue;
        }
        quality_map.insert(q.clone(), json!({ "size": null }));
    }

    json!({
        "id": format!("{source}_{song_id}"),
        "name": music.name,
        "singer": music.singer,
        "source": source,
        "interval": music.interval,
        // Flattened aliases: scripts written for either api version read these.
        "songmid": song_id,
        "songId": song_id,
        "hash": hash,
        "copyrightId": copyright_id,
        "strMediaMid": str_media_mid,
        "albumId": album_id,
        "albumName": music.album,
        "img": music.pic_url,
        "meta": {
            "songId": song_id,
            "albumName": music.album,
            "albumId": album_id,
            "picUrl": music.pic_url,
            "hash": hash,
            "strMediaMid": str_media_mid,
            "copyrightId": copyright_id,
            "qualitys": qualitys,
            "_qualitys": Value::Object(quality_map),
        }
    })
}

#[cfg(test)]
mod review_tests {
    use super::*;

    #[test]
    fn returned_url_requires_a_complete_http_address() {
        for invalid in [
            "http://",
            "https://?q=1",
            "https://example.test/\nfoo",
            "file:///a",
        ] {
            assert!(check_url(invalid).is_err(), "{invalid:?}");
        }
        assert!(check_url("https://example.test/a?q=b").is_ok());
    }
}
