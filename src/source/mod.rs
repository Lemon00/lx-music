mod builtin_board;
mod builtin_lyric;
pub(crate) mod builtin_search;
mod builtin_songlist;
mod custom;
mod js_crypto;
mod js_engine;
mod js_source;
pub mod lyric;

use crate::source::custom::CustomSource;
use crate::core::db::Db;
use crate::source::js_engine::ScriptMeta;
use crate::source::js_source::{JsSource, JsStatus};
use crate::core::models::{
    Board, LyricInfo, MusicInfo, OnlineSongList, SearchResult, SongListTags, Source, UserApiInfo,
};
use crate::core::paths::{user_api_dir, user_api_path};
use crate::core::settings::Settings;
use parking_lot::Mutex;
use std::fs;
use std::sync::Arc;

pub struct SourceHub {
    db: Arc<Db>,
    custom: CustomSource,
    js: JsSource,
    last_search_error: Mutex<Option<String>>,
}

impl SourceHub {
    pub fn new(db: Arc<Db>) -> Self {
        Self {
            custom: CustomSource::new(db.clone()),
            js: JsSource::new(),
            db,
            last_search_error: Mutex::new(None),
        }
    }

    /// Boots the selected `.js` user api. Blocking, call off the UI thread.
    pub fn init_user_api(&self) {
        let apis = Self::load_user_apis();
        self.js.ensure_active(&apis, &self.active_api_id());
    }

    /// Load the JS source on first online resolve if it was deferred from startup.
    pub fn ensure_js_loaded(&self) {
        if self.active_api_id().is_empty() || self.js.ready() {
            return;
        }
        self.init_user_api();
    }

    /// Id of the user api selected by the user, empty when none.
    pub fn active_api_id(&self) -> String {
        self.db.get_kv("api_source").unwrap_or_default()
    }

    pub fn js_status(&self) -> JsStatus {
        self.js.status()
    }

    pub fn js_logs(&self) -> Vec<String> {
        self.js.logs()
    }

    /// Selects (and starts) a user api; an empty id disables script sources.
    pub fn activate_user_api(&self, id: &str) -> anyhow::Result<()> {
        self.db.set_kv("api_source", id);
        if id.is_empty() {
            self.js.unload();
            return Ok(());
        }
        let apis = Self::load_user_apis();
        let api = apis
            .iter()
            .find(|a| a.id == id)
            .ok_or_else(|| anyhow::anyhow!("找不到该自定义源"))?;
        if !api.is_js() {
            self.js.unload();
            if !api.endpoint.is_empty() {
                self.set_endpoint(&api.endpoint)?;
            }
            return Ok(());
        }
        self.js.load(api)
    }

    pub fn set_endpoint(&self, endpoint: &str) -> anyhow::Result<()> {
        self.custom.set_endpoint(endpoint)
    }

    pub fn endpoint(&self) -> String {
        self.custom.endpoint()
    }

    /// JS user-api script loaded and ready (playback, same role as desktop `userApi`).
    pub fn playback_ready(&self) -> bool {
        self.js.ready()
    }

    /// Optional HTTP proxy for extended APIs (search songlists, lyric, pic).
    pub fn http_configured(&self) -> bool {
        self.custom.configured()
    }

    pub fn take_last_search_error(&self) -> Option<String> {
        self.last_search_error.lock().take()
    }

    pub fn search(&self, keyword: &str, source: &str, page: u32) -> SearchResult {
        let keyword = keyword.trim();
        if keyword.is_empty() {
            return SearchResult {
                list: Vec::new(),
                total: 0,
                page,
                limit: 30,
                source: Source::from_id(source),
            };
        }
        self.db.add_history(keyword);
        *self.last_search_error.lock() = None;

        // Discovery uses built-in platform SDK (desktop `musicSdk`), not the JS user-api script.
        if source == "custom" {
            if self.custom.configured() {
                match self.custom.search(keyword, source, page) {
                    Ok(list) => {
                        let list: Vec<_> = list
                            .into_iter()
                            .filter(|music| !self.db.is_disliked(music))
                            .collect();
                        let total = list.len() as u32;
                        return SearchResult {
                            list,
                            total,
                            page,
                            limit: 30,
                            source: Source::from_id(source),
                        };
                    }
                    Err(e) => {
                        *self.last_search_error.lock() = Some(e.to_string());
                        return SearchResult {
                            list: Vec::new(),
                            total: 0,
                            page,
                            limit: 30,
                            source: Source::from_id(source),
                        };
                    }
                }
            }
        } else if source != "local" {
            match crate::source::builtin_search::search(keyword, source, page) {
                Ok(result) => {
                    let list = result
                        .list
                        .into_iter()
                        .filter(|music| !self.db.is_disliked(music))
                        .collect();
                    return SearchResult { list, ..result };
                }
                Err(e) => {
                    *self.last_search_error.lock() = Some(e.to_string());
                    return SearchResult {
                        list: Vec::new(),
                        total: 0,
                        page,
                        limit: 30,
                        source: Source::from_id(source),
                    };
                }
            }
        }

        let q = keyword.to_lowercase();
        let local = self
            .db
            .list_musics(crate::core::models::LIST_DEFAULT)
            .unwrap_or_default()
            .into_iter()
            .chain(self.db.list_musics(crate::core::models::LIST_LOVE).unwrap_or_default())
            .filter(|m| {
                m.name.to_lowercase().contains(&q)
                    || m.singer.to_lowercase().contains(&q)
                    || m.album.to_lowercase().contains(&q)
            })
            .filter(|music| !self.db.is_disliked(music))
            .collect::<Vec<_>>();
        let total = local.len() as u32;
        SearchResult {
            list: local,
            total,
            page,
            limit: 30,
            source: Source::Local,
        }
    }

    pub fn search_songlists(&self, keyword: &str, source: &str, page: u32) -> Vec<OnlineSongList> {
        let keyword = keyword.trim();
        if keyword.is_empty() {
            return Vec::new();
        }
        let mut lists = if source == "all" || source == "custom" || source == "local" {
            crate::source::builtin_songlist::search_all(keyword, page).unwrap_or_default()
        } else {
            crate::source::builtin_songlist::search(keyword, source, page).unwrap_or_default()
        };
        if lists.is_empty() && self.custom.configured() {
            lists = self
                .custom
                .search_songlists(keyword, source, page)
                .unwrap_or_default();
        }
        lists
    }

    /// Alternate platform copies of a track for the playbar “换源” picker.
    pub fn find_other_sources(&self, music: &MusicInfo) -> Vec<MusicInfo> {
        crate::source::builtin_search::find_music(music)
            .into_iter()
            .filter(|m| !self.db.is_disliked(m))
            .collect()
    }

    pub fn music_url(&self, music: &MusicInfo) -> anyhow::Result<String> {
        let quality = Settings::load().play_quality;
        self.music_url_quality(music, quality)
    }

    /// Resolve a play/download URL for an explicit quality (download tasks must
    /// not re-read the global default after the user changes it mid-queue).
    pub fn music_url_quality(
        &self,
        music: &MusicInfo,
        quality: crate::core::models::Quality,
    ) -> anyhow::Result<String> {
        self.ensure_js_loaded();
        self.js.music_url(music, quality)
    }

    pub fn lyric(&self, music: &MusicInfo) -> anyhow::Result<LyricInfo> {
        if let Some(cached) = self.db.get_lyric(&music.id) {
            if !cached.lyric.is_empty()
                && cached.lyric.chars().filter(|&c| c == '\u{FFFD}').count() < 3
            {
                return Ok(cached);
            }
        }
        if let Some(path) = &music.file_path {
            let lrc = std::path::Path::new(path).with_extension("lrc");
            if let Ok(raw) = fs::read_to_string(lrc) {
                let info = LyricInfo {
                    lyric: raw,
                    ..LyricInfo::default()
                };
                self.db.save_lyric(&music.id, &info).ok();
                return Ok(info);
            }
        }
        if let Ok(info) = self.custom.get_lyric(music) {
            if !info.lyric.is_empty() {
                self.db.save_lyric(&music.id, &info).ok();
                return Ok(info);
            }
        }
        // Built-in platform lyric (same role as desktop musicSdk.getLyric).
        if let Ok(info) = crate::source::builtin_lyric::lyric(music) {
            if !info.lyric.is_empty() {
                self.db.save_lyric(&music.id, &info).ok();
                return Ok(info);
            }
        }
        self.ensure_js_loaded();
        if self.js.supports(music.source.id(), "lyric") {
            if let Ok(info) = self.js.lyric(music) {
                if !info.lyric.is_empty() {
                    self.db.save_lyric(&music.id, &info).ok();
                    return Ok(info);
                }
            }
        }
        Ok(LyricInfo::default())
    }

    pub fn pic(&self, music: &MusicInfo) -> Option<String> {
        if let Some(pic) = &music.pic_url {
            if !pic.is_empty() {
                return Some(pic.clone());
            }
        }
        if let Some(url) = crate::source::builtin_lyric::pic_url(music) {
            return Some(url);
        }
        if let Ok(url) = self.custom.get_pic(music) {
            if let Some(url) = url.filter(|u| !u.is_empty()) {
                return Some(url);
            }
        }
        self.ensure_js_loaded();
        self.js.pic(music).ok()
    }

    pub fn song_lists(&self, source: Source, sort: &str, tag_id: &str) -> Vec<OnlineSongList> {
        if !crate::source::builtin_songlist::supports(source) {
            return Vec::new();
        }
        match crate::source::builtin_songlist::song_lists(source, sort, tag_id, 1) {
            Ok(list) => list,
            Err(e) => {
                eprintln!("song_lists[{}]: {e:#}", source.id());
                Vec::new()
            }
        }
    }

    pub fn song_list_tags(&self, source: Source) -> SongListTags {
        if !crate::source::builtin_songlist::supports(source) {
            return SongListTags::default();
        }
        match crate::source::builtin_songlist::song_list_tags(source) {
            Ok(tags) => tags,
            Err(e) => {
                eprintln!("song_list_tags[{}]: {e:#}", source.id());
                SongListTags::default()
            }
        }
    }

    pub fn song_list_detail(&self, list: &OnlineSongList) -> Vec<MusicInfo> {
        if !crate::source::builtin_songlist::supports(list.source) {
            return Vec::new();
        }
        match crate::source::builtin_songlist::song_list_detail(list, 1) {
            Ok(songs) => songs,
            Err(e) => {
                eprintln!("song_list_detail[{}]: {e:#}", list.source.id());
                Vec::new()
            }
        }
    }

    pub fn boards(&self, source: Source) -> Vec<Board> {
        if crate::source::builtin_board::supports(source) {
            return crate::source::builtin_board::boards(source);
        }
        Vec::new()
    }

    pub fn board_songs(&self, board: &Board) -> Vec<MusicInfo> {
        crate::source::builtin_board::supports(board.source)
            .then(|| crate::source::builtin_board::board_songs(board, 1).ok())
            .flatten()
            .unwrap_or_default()
    }

    pub fn load_user_apis() -> Vec<UserApiInfo> {
        fs::read_to_string(user_api_path())
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save_user_apis(list: &[UserApiInfo]) {
        if let Ok(raw) = serde_json::to_string_pretty(list) {
            let _ = fs::write(user_api_path(), raw);
        }
    }

    /// Imports a source: a desktop `.js` script, an http endpoint, or a json blob.
    /// `filename` is the name it was read from, when it came from a file.
    pub fn import_user_api(&self, raw: &str, filename: Option<&str>) -> anyhow::Result<UserApiInfo> {
        let mut apis = Self::load_user_apis();
        if apis.len() >= 20 {
            anyhow::bail!("最多导入 20 个自定义源");
        }
        let mut info = if has_script_extension(filename) || looks_like_js_user_api(raw) {
            install_js_user_api(raw, &apis)?
        } else {
            parse_user_api(raw)?
        };
        if let Some(existing) = apis
            .iter_mut()
            .find(|a| a.id == info.id || (!info.endpoint.is_empty() && a.endpoint == info.endpoint))
        {
            // Re-saving the same endpoint must keep its id: the enable button
            // and the `api_source` kv hold that id, so a fresh UUID used to
            // make activation fail silently. JS scripts keep their own id
            // because the installed script path is derived from it.
            if !info.is_js() {
                info.id = existing.id.clone();
            }
            *existing = info.clone();
        } else {
            apis.push(info.clone());
        }
        Self::save_user_apis(&apis);

        if info.is_js() {
            self.js.load(&info)?;
            self.db.set_kv("api_source", &info.id);
        }
        Ok(info)
    }

    pub fn remove_user_api(&self, id: &str) -> Option<UserApiInfo> {
        let (removed, keep): (Vec<UserApiInfo>, Vec<UserApiInfo>) =
            Self::load_user_apis().into_iter().partition(|a| a.id == id);
        Self::save_user_apis(&keep);
        let api = removed.into_iter().next();
        if let Some(ref api) = api {
            if let Some(path) = api.script_path.as_deref() {
                let _ = fs::remove_file(path);
            }
        }
        if let Some(ref api) = api {
            if self.active_api_id() == api.id {
                self.db.set_kv("api_source", "");
                self.js.unload();
            }
        }
        api
    }
}

/// Writes the script to disk and derives its display info from the header comment.
fn install_js_user_api(raw: &str, existing: &[UserApiInfo]) -> anyhow::Result<UserApiInfo> {
    let meta = ScriptMeta::parse(raw);
    let name = if meta.name.is_empty() {
        "JS 自定义源".to_string()
    } else {
        meta.name.clone()
    };
    // Re-importing a newer version of the same script keeps its id (and slot).
    let id = existing
        .iter()
        .find(|a| a.is_js() && a.name == name)
        .map(|a| a.id.clone())
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let path = user_api_dir().join(format!("{id}.js"));
    fs::write(&path, raw).map_err(|e| anyhow::anyhow!("保存脚本失败: {e}"))?;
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
    if let Ok(v) = serde_json::from_str::<UserApiInfo>(trimmed) {
        if !v.endpoint.is_empty() {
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
                author: v.get("author").and_then(|x| x.as_str()).unwrap_or("").into(),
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
    let talks_to_lx = ["window.lx", "globalthis.lx", "event_names", "currentscriptinfo"]
        .iter()
        .any(|needle| lower.contains(needle))
        || ["window", "globalthis", "self"]
            .iter()
            .any(|obj| lower.contains(&format!("{obj}['lx']")) || lower.contains(&format!("{obj}[\"lx\"]")));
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
    fn detects_desktop_script() {
        assert!(looks_like_js_user_api(SCRIPT));
        assert!(!looks_like_js_user_api("https://example.com/api"));
        assert!(!looks_like_js_user_api(r#"{"endpoint":"https://a.b"}"#));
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
