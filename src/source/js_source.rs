//! Bridges the app's data model onto a running desktop-style `.js` custom source.

use crate::source::js_engine::{HttpConfig, InitInfo, JsEngine, ScriptMeta};
use crate::core::models::{LyricInfo, MusicInfo, Quality, Source, UserApiInfo};
use crate::core::settings::Settings;
use anyhow::{anyhow, bail, Result};
use parking_lot::Mutex;
use serde_json::{json, Value};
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
    engine: Arc<JsEngine>,
}

pub struct JsSource {
    loaded: Mutex<Option<Loaded>>,
    status: Mutex<JsStatus>,
}

impl JsSource {
    pub fn new() -> Self {
        Self {
            loaded: Mutex::new(None),
            status: Mutex::new(JsStatus::default()),
        }
    }

    pub fn status(&self) -> JsStatus {
        self.status.lock().clone()
    }

    pub fn logs(&self) -> Vec<String> {
        match self.loaded.try_lock() {
            Some(guard) => guard
                .as_ref()
                .map(|l| l.engine.logs())
                .unwrap_or_default(),
            None => Vec::new(),
        }
    }

    pub fn active_api_id(&self) -> Option<String> {
        self.loaded.lock().as_ref().map(|l| l.api_id.clone())
    }

    pub fn ready(&self) -> bool {
        self.status.lock().ready
    }

    pub fn unload(&self) {
        *self.loaded.lock() = None;
        *self.status.lock() = JsStatus::default();
    }

    /// Starts the script of `api`, replacing any previously loaded one.
    pub fn load(&self, api: &UserApiInfo) -> Result<()> {
        let Some(path) = api.script_path.as_deref() else {
            bail!("该自定义源不是 JS 脚本");
        };
        let script = std::fs::read_to_string(path)
            .map_err(|e| anyhow!("读取脚本失败 {path}: {e}"))?;

        *self.status.lock() = JsStatus {
            api_id: api.id.clone(),
            name: api.name.clone(),
            version: api.version.clone(),
            loading: true,
            ..JsStatus::default()
        };

        let mut guard = self.loaded.lock();
        *guard = None;
        let meta = ScriptMeta::parse(&script);
        let result = JsEngine::start_with_meta(&script, &meta, http_config());
        match result {
            Ok(engine) => {
                let summary = summarize(engine.init());
                let alert_msg = engine
                    .init()
                    .update_alert
                    .as_ref()
                    .map(|(msg, url)| match url {
                        Some(u) if !u.is_empty() => format!("{msg} ({u})"),
                        _ => msg.clone(),
                    })
                    .unwrap_or_else(|| "脚本已就绪".into());
                *self.status.lock() = JsStatus {
                    api_id: api.id.clone(),
                    name: if api.name.is_empty() {
                        meta.name.clone()
                    } else {
                        api.name.clone()
                    },
                    version: api.version.clone(),
                    loading: false,
                    ready: true,
                    message: alert_msg,
                    sources: summary,
                };
                *guard = Some(Loaded {
                    api_id: api.id.clone(),
                    engine: Arc::new(engine),
                });
                Ok(())
            }
            Err(e) => {
                *self.status.lock() = JsStatus {
                    api_id: api.id.clone(),
                    name: api.name.clone(),
                    version: api.version.clone(),
                    loading: false,
                    ready: false,
                    message: e.to_string(),
                    sources: Vec::new(),
                };
                Err(e)
            }
        }
    }

    /// Loads `wanted` if it is a script that is not already running.
    pub fn ensure_active(&self, apis: &[UserApiInfo], wanted: &str) {
        if wanted.is_empty() {
            if self.active_api_id().is_some() {
                self.unload();
            }
            return;
        }
        if self.active_api_id().as_deref() == Some(wanted) {
            return;
        }
        let Some(api) = apis.iter().find(|a| a.id == wanted && a.is_js()) else {
            return;
        };
        if let Err(e) = self.load(api) {
            eprintln!("load user api script failed: {e}");
        }
    }

    fn engine(&self) -> Option<Arc<JsEngine>> {
        self.loaded.lock().as_ref().map(|l| l.engine.clone())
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
        let source = self
            .resolve_source(&engine, music, "musicUrl")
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
        if lyric.len() > MAX_LYRIC_LEN {
            bail!("脚本返回的歌词过长");
        }
        Ok(LyricInfo {
            lyric: lyric.to_string(),
            tlyric: value.get("tlyric").and_then(Value::as_str).map(str::to_string),
            rlyric: value.get("rlyric").and_then(Value::as_str).map(str::to_string),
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

impl Default for JsSource {
    fn default() -> Self {
        Self::new()
    }
}

fn http_config() -> HttpConfig {
    let settings = Settings::load();
    let proxy = if settings.proxy_enable && !settings.proxy_host.is_empty() {
        let port = if settings.proxy_port.is_empty() {
            "80".to_string()
        } else {
            settings.proxy_port.clone()
        };
        Some(format!("http://{}:{}", settings.proxy_host, port))
    } else {
        None
    };
    HttpConfig {
        proxy,
        user_agent: None,
    }
}

fn check_url(url: &str) -> Result<()> {
    if url.len() > MAX_URL_LEN {
        bail!("脚本返回的地址过长");
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
        bail!("脚本返回的地址不是 http 链接");
    }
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
