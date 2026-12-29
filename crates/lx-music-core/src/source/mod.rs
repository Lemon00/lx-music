mod builtin_board;
mod builtin_lyric;
mod builtin_search;
mod builtin_songlist;
mod custom;
pub mod detail;
pub mod health;
mod js_crypto;
mod js_engine;
mod js_source;
pub mod lyric;
mod platform_common;
pub mod registry;
use registry::UserApiRegistry;

use crate::core::db::Db;
use crate::core::http::HttpClient;
use crate::core::models::{
    Board, LyricInfo, MusicInfo, OnlineSongList, SearchResult, SongListTags, Source, UserApiInfo,
};
use crate::core::paths::{user_api_dir, user_api_path};
use crate::core::runtime_settings::RuntimeSettings;
use crate::source::custom::CustomSource;
use crate::source::js_source::{JsSource, JsStatus};
use std::fs;
use std::sync::Arc;

/// Only a real resource request may stop playback. Page hints are advisory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PlaybackBlock {
    #[error("尚未启用在线播放源，请在设置中启用可信 JS 音源")]
    Missing,
    #[error("HTTP 音源仅用于发现歌曲，在线播放需启用 JS 音源")]
    HttpOnly,
    #[error("播放源正在加载，请稍后重试")]
    Loading,
    #[error("播放源加载失败，请检查脚本和网络设置")]
    Failed,
    #[error("部分平台连续失败，暂缓解析；可在音源状态中重试")]
    Cooldown,
}

pub struct SourceHub {
    db: Arc<Db>,
    settings: Arc<RuntimeSettings>,
    http: HttpClient,
    custom: CustomSource,
    js: JsSource,
    registry: UserApiRegistry,
    boards: builtin_board::BoardCatalog,
    embedded_cover: crate::plugin::metadata::EmbeddedCoverProvider,
    selection: parking_lot::Mutex<()>,
    health: health::HealthMonitor,
}

impl SourceHub {
    pub fn new(db: Arc<Db>, settings: Arc<RuntimeSettings>) -> Self {
        Self::with_registry(
            db,
            settings,
            UserApiRegistry::new(user_api_path(), user_api_dir()),
        )
    }

    pub fn with_registry(
        db: Arc<Db>,
        settings: Arc<RuntimeSettings>,
        registry: UserApiRegistry,
    ) -> Self {
        let http = HttpClient::new(settings.clone());
        Self {
            custom: CustomSource::new(settings.clone(), http.clone()),
            js: JsSource::new(http.clone()),
            settings,
            http,
            db,
            registry,
            boards: builtin_board::BoardCatalog::default(),
            embedded_cover: crate::plugin::metadata::EmbeddedCoverProvider::new(),
            selection: parking_lot::Mutex::new(()),
            health: health::HealthMonitor::default(),
        }
    }

    pub fn http(&self) -> &HttpClient {
        &self.http
    }

    /// Boots the selected `.js` user api. Blocking, call off the UI thread.
    pub fn init_user_api(&self) -> anyhow::Result<()> {
        let _selection = self.selection.lock();
        let result = self
            .user_apis()
            .and_then(|apis| self.js.ensure_active(&apis, &self.active_api_id()?));
        if result.is_err() && self.js.status().loading {
            self.js.pending(false);
        }
        result
    }

    /// Load the JS source on first online resolve if it was deferred from startup.
    pub fn ensure_js_loaded(&self) -> anyhow::Result<()> {
        self.init_user_api()
    }

    /// Id of the user api selected by the user, empty when none.
    pub fn active_api_id(&self) -> anyhow::Result<String> {
        Ok(self.db.read_kv("api_source")?.unwrap_or_default())
    }

    pub fn playback_cache_namespace(&self) -> anyhow::Result<String> {
        use sha2::{Digest, Sha256};
        let active = self.active_api_id()?;
        let script = if active.is_empty() {
            Vec::new()
        } else {
            let api = self
                .user_apis()?
                .into_iter()
                .find(|api| api.id == active)
                .ok_or_else(|| anyhow::anyhow!("找不到当前音源"))?;
            api.script_path
                .as_deref()
                .map(js_source::read_script)
                .transpose()?
                .unwrap_or_default()
                .into_bytes()
        };
        Ok(format!(
            "{}:{}",
            active,
            hex::encode(Sha256::digest(script))
        ))
    }

    pub fn download_url_from_api(
        &self,
        api: &UserApiInfo,
        music: &MusicInfo,
        quality: crate::core::models::Quality,
    ) -> anyhow::Result<String> {
        self.js.music_url_from_api(api, music, quality)
    }

    pub fn js_status(&self) -> JsStatus {
        self.js.status()
    }

    pub(crate) fn startup_pending(&self, loading: bool) {
        self.js.pending(loading);
    }

    pub fn subscribe_js_status(
        &self,
        listener: impl Fn(JsStatus) + Send + Sync + 'static,
    ) -> crate::core::events::Subscription<JsStatus> {
        self.js.events.subscribe(listener)
    }

    pub fn playback_hint(&self) -> Option<PlaybackBlock> {
        let status = self.js_status();
        if status.loading {
            return Some(PlaybackBlock::Loading);
        }
        if !status.ready {
            return Some(if !status.message.is_empty() {
                PlaybackBlock::Failed
            } else if self.custom.configured() {
                PlaybackBlock::HttpOnly
            } else {
                PlaybackBlock::Missing
            });
        }
        self.health
            .cooldown_until(&status.api_id)
            .map(|_| PlaybackBlock::Cooldown)
    }

    /// One-shot UI deadline, not a scheduled health probe.
    pub fn playback_cooldown_until(&self) -> Option<std::time::Instant> {
        self.health.cooldown_until(&self.js_status().api_id)
    }

    pub fn js_logs(&self) -> Vec<String> {
        self.js.logs()
    }

    /// Selects (and starts) a user api; an empty id disables script sources.
    pub fn activate_user_api(&self, id: &str) -> anyhow::Result<()> {
        let _selection = self.selection.lock();
        if id.is_empty() {
            self.db.try_set_kv("api_source", id)?;
            self.js.unload();
            return Ok(());
        }
        let apis = self.user_apis()?;
        let api = apis
            .iter()
            .find(|a| a.id == id)
            .ok_or_else(|| anyhow::anyhow!("找不到该自定义源"))?;
        anyhow::ensure!(api.enabled, "该自定义源已禁用");
        if !api.is_js() {
            // HTTP discovery and JS playback are independent selections.
            return self.set_endpoint(&api.endpoint);
        }
        self.js.pending(true);
        let candidate = (|| -> anyhow::Result<_> {
            let prepared = self.js.prepare(
                api,
                &js_source::read_script(api.script_path.as_deref().unwrap())?,
            )?;
            self.db.try_set_kv("api_source", id)?;
            Ok(prepared)
        })();
        let prepared = candidate.inspect_err(|_| self.js.pending(false))?;
        self.health.reset();
        self.js.install(prepared);
        Ok(())
    }

    pub fn set_endpoint(&self, endpoint: &str) -> anyhow::Result<()> {
        self.custom.set_endpoint(endpoint)?;
        self.js.notify();
        Ok(())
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

    pub fn search(
        &self,
        keyword: &str,
        source: &str,
        page: u32,
    ) -> anyhow::Result<(SearchResult, u32)> {
        let keyword = keyword.trim();
        let page = page.max(1);
        if keyword.is_empty() {
            return Ok((
                SearchResult {
                    list: Vec::new(),
                    total: 0,
                    page,
                    limit: 30,
                    source: Source::from_id(source),
                },
                0,
            ));
        }
        self.db.save_search_history(keyword)?;

        // Discovery uses built-in platform SDK (desktop `musicSdk`), not the JS user-api script.
        if source == "custom" {
            if self.custom.configured() {
                let list = self.custom.search(keyword, source, page)?;
                let list = self.db.filter_disliked(list)?;
                let total = list.len() as u32;
                return Ok((
                    SearchResult {
                        list,
                        total,
                        page,
                        limit: 30,
                        source: Source::from_id(source),
                    },
                    1,
                ));
            }
            anyhow::bail!("尚未配置 HTTP 音源");
        } else if source != "local" {
            let (result, pages) =
                crate::source::builtin_search::search(&self.http, keyword, source, page)?;
            let list = self.db.filter_disliked(result.list)?;
            return Ok((SearchResult { list, ..result }, pages));
        }

        let (list, total) = self.db.search_local(keyword, page)?;
        Ok((
            SearchResult {
                list,
                total,
                page,
                limit: 30,
                source: Source::Local,
            },
            total.div_ceil(30),
        ))
    }

    pub fn search_songlists(
        &self,
        keyword: &str,
        source: &str,
        page: u32,
    ) -> anyhow::Result<Vec<OnlineSongList>> {
        let keyword = keyword.trim();
        if keyword.is_empty() {
            return Ok(Vec::new());
        }
        let primary = if matches!(source, "all" | "custom" | "local") {
            builtin_songlist::search_all(&self.http, keyword, page)
        } else {
            builtin_songlist::search(&self.http, keyword, source, page)
        };
        match primary {
            Ok(lists) if !lists.is_empty() || !self.custom.configured() => Ok(lists),
            result if self.custom.configured() => self
                .custom
                .search_songlists(keyword, source, page)
                .map_err(|error| {
                    anyhow::anyhow!("歌单扩展请求失败: {error}; 内置结果: {:?}", result.err())
                }),
            result => result,
        }
    }

    /// Alternate platform copies of a track for the playbar “换源” picker.
    pub fn find_other_sources(&self, music: &MusicInfo) -> anyhow::Result<Vec<MusicInfo>> {
        self.db
            .filter_disliked(crate::source::builtin_search::find_music(&self.http, music))
    }

    pub fn music_url(&self, music: &MusicInfo) -> anyhow::Result<String> {
        let quality = self.settings.read().play_quality;
        self.music_url_quality(music, quality)
    }

    /// Resolve a play/download URL for an explicit quality (download tasks must
    /// not re-read the global default after the user changes it mid-queue).
    pub fn music_url_quality(
        &self,
        music: &MusicInfo,
        quality: crate::core::models::Quality,
    ) -> anyhow::Result<String> {
        if self.js_status().loading {
            return Err(PlaybackBlock::Loading.into());
        }
        self.ensure_js_loaded().map_err(|_| PlaybackBlock::Failed)?;
        if !self.playback_ready() {
            return Err(self
                .playback_hint()
                .unwrap_or(PlaybackBlock::Missing)
                .into());
        }
        let key = format!("{} / {}", self.js_status().api_id, music.source.alias());
        let started = std::time::Instant::now();
        self.health
            .check(&key, started)
            .map_err(|_| PlaybackBlock::Cooldown)?;
        let result = self.js.music_url(music, quality);
        self.health.record(
            &key,
            started,
            result.as_ref().err(),
            std::time::Instant::now(),
        );
        if self.health.check(&key, std::time::Instant::now()).is_err() {
            self.js.notify();
            return Err(PlaybackBlock::Cooldown.into());
        }
        result
    }

    pub fn source_health(&self) -> Vec<health::SourceHealth> {
        self.health.snapshot()
    }
    pub fn reset_source_cooldown(&self) {
        self.health.reset();
        self.js.notify();
    }
    pub fn find_music_cancellable(
        &self,
        music: &MusicInfo,
        cancelled: &dyn Fn() -> bool,
    ) -> anyhow::Result<Vec<MusicInfo>> {
        self.db
            .filter_disliked(builtin_search::find_music_cancellable(
                &self.http, music, cancelled,
            ))
    }

    pub fn lyric(&self, music: &MusicInfo) -> anyhow::Result<LyricInfo> {
        if let Some(manual) =
            crate::plugin::metadata::ManualLyricProvider::load(&self.db, &music.id)?
        {
            return Ok(manual);
        }
        if let Some(cached) = self.db.read_lyric(&music.id)? {
            if !cached.lyric.is_empty()
                && cached.lyric.chars().filter(|&c| c == '\u{FFFD}').count() < 3
            {
                return Ok(cached);
            }
        }
        if let Some(path) = &music.file_path {
            let audio_path = std::path::Path::new(path);
            let lrc = audio_path.with_extension("lrc");
            if let Ok(raw) = read_local_lyric(&lrc) {
                let info = LyricInfo {
                    lyric: raw,
                    ..LyricInfo::default()
                };
                self.db.save_lyric(&music.id, &info).ok();
                return Ok(info);
            }
            if let Some(info) = read_embedded_lyric(audio_path) {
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
        if let Ok(info) = crate::source::builtin_lyric::lyric(&self.http, music) {
            if !info.lyric.is_empty() {
                self.db.save_lyric(&music.id, &info).ok();
                return Ok(info);
            }
        }
        let _ = self.ensure_js_loaded();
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

    pub fn embedded_cover(&self, music: &MusicInfo) -> Option<Vec<u8>> {
        use crate::plugin::metadata::CoverProvider;
        self.embedded_cover.cover_bytes(music)
    }

    pub fn pic(&self, music: &MusicInfo) -> Option<String> {
        if let Some(pic) = &music.pic_url {
            if !pic.is_empty() {
                return Some(pic.clone());
            }
        }
        if let Some(url) = crate::source::builtin_lyric::pic_url(&self.http, music) {
            return Some(url);
        }
        if let Ok(url) = self.custom.get_pic(music) {
            if let Some(url) = url.filter(|u| !u.is_empty()) {
                return Some(url);
            }
        }
        let _ = self.ensure_js_loaded();
        self.js.pic(music).ok()
    }

    pub fn song_lists(
        &self,
        source: Source,
        sort: &str,
        tag_id: &str,
    ) -> anyhow::Result<Vec<OnlineSongList>> {
        require_capability(source, "歌单", builtin_songlist::supports(source))?;
        builtin_songlist::song_lists(&self.http, source, sort, tag_id, 1)
    }
    pub fn song_list_tags(&self, source: Source) -> anyhow::Result<SongListTags> {
        require_capability(source, "歌单标签", builtin_songlist::supports(source))?;
        builtin_songlist::song_list_tags(&self.http, source)
    }
    pub fn song_list_detail(&self, list: &OnlineSongList) -> anyhow::Result<Vec<MusicInfo>> {
        Ok(self.song_list_detail_page(list, 1)?.songs)
    }

    pub fn song_list_detail_page(
        &self,
        list: &OnlineSongList,
        page: u32,
    ) -> anyhow::Result<crate::core::models::MusicPage> {
        self.detail_page(list, page, &detail::DetailCache::default())
    }
    pub fn detail_page(
        &self,
        list: &OnlineSongList,
        page: u32,
        cache: &detail::DetailCache,
    ) -> anyhow::Result<crate::core::models::MusicPage> {
        require_capability(
            list.source,
            "歌单详情",
            builtin_songlist::supports(list.source),
        )?;
        builtin_songlist::song_list_detail(&self.http, list, page, cache)
    }
    pub fn boards(&self, source: Source) -> anyhow::Result<Vec<Board>> {
        require_capability(source, "榜单", builtin_board::supports(source))?;
        self.boards.boards(&self.http, source)
    }
    pub fn board_songs(&self, board: &Board) -> anyhow::Result<Vec<MusicInfo>> {
        require_capability(
            board.source,
            "榜单歌曲",
            builtin_board::supports(board.source),
        )?;
        builtin_board::board_songs(&self.http, board, 1)
    }

    pub fn user_apis(&self) -> anyhow::Result<Vec<UserApiInfo>> {
        self.registry.load()
    }

    pub fn import_user_api(
        &self,
        raw: &str,
        filename: Option<&str>,
    ) -> anyhow::Result<UserApiInfo> {
        let _selection = self.selection.lock();
        let (info, prepared) = self
            .registry
            .import_with(raw, filename, |info| {
                if info.is_js() {
                    self.js.pending(true);
                    self.js.prepare(info, raw).map(Some)
                } else {
                    Ok(None)
                }
            })
            .inspect_err(|_| {
                if self.js_status().loading {
                    self.js.pending(false);
                }
            })?;
        if let Some(prepared) = prepared {
            self.db
                .try_set_kv("api_source", &info.id)
                .inspect_err(|_| self.js.pending(false))?;
            self.health.reset();
            self.js.install(prepared);
        }
        Ok(info)
    }

    pub fn remove_user_api(&self, id: &str) -> anyhow::Result<Option<UserApiInfo>> {
        let _selection = self.selection.lock();
        let api = self.registry.remove(id)?;
        if api.is_some() && self.active_api_id()? == id {
            self.db.try_set_kv("api_source", "")?;
            self.js.unload();
        }
        Ok(api)
    }
}

fn read_embedded_lyric(path: &std::path::Path) -> Option<LyricInfo> {
    use lofty::prelude::{ItemKey, TaggedFileExt};
    let tagged = lofty::read_from_path(path).ok()?;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag())?;
    let mut info = LyricInfo::default();
    for item in tag.items() {
        match item.key() {
            ItemKey::Lyrics => {
                if let Some(text) = item.value().text() {
                    if info.lyric.is_empty() && !text.trim().is_empty() {
                        info.lyric = text.to_string();
                    }
                }
            }
            ItemKey::Comment => {
                if let Some(text) = item.value().text() {
                    if text.trim().is_empty() {
                        continue;
                    }
                    match item.description().to_ascii_lowercase().as_str() {
                        "translation" | "tlyric" => info.tlyric = Some(text.to_string()),
                        "roma" | "rlyric" => info.rlyric = Some(text.to_string()),
                        "lxlyric" => info.lxlyric = Some(text.to_string()),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    (!info.lyric.is_empty()).then_some(info)
}

pub(crate) fn read_local_lyric(path: &std::path::Path) -> anyhow::Result<String> {
    use std::io::Read;
    const LIMIT: u64 = 2 * 1024 * 1024;
    let file = fs::File::open(path)?;
    anyhow::ensure!(file.metadata()?.is_file(), "歌词路径不是普通文件");
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    anyhow::ensure!(bytes.len() as u64 <= LIMIT, "歌词超过 2 MiB 限制");
    if let Ok(text) = std::str::from_utf8(&bytes) {
        return Ok(text.trim_start_matches('\u{feff}').to_string());
    }
    // Downloads can explicitly write GBK sidecars; local playback must read them.
    let (text, _, malformed) = encoding_rs::GBK.decode(&bytes);
    anyhow::ensure!(!malformed, "歌词不是有效的 UTF-8 或 GBK 文本");
    Ok(text.into_owned())
}

#[derive(Debug, thiserror::Error)]
#[error("平台 {platform:?} 不支持 {capability}")]
pub struct UnsupportedCapability {
    pub platform: Source,
    pub capability: &'static str,
}

fn require_capability(
    platform: Source,
    capability: &'static str,
    supported: bool,
) -> anyhow::Result<()> {
    if supported {
        Ok(())
    } else {
        Err(UnsupportedCapability {
            platform,
            capability,
        }
        .into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORKING_SCRIPT: &str = r#"/** @name cross-module-fixture */
const { EVENT_NAMES, on, send } = lx;
on(EVENT_NAMES.request, () => Promise.resolve('https://example.invalid/track.mp3'));
send(EVENT_NAMES.inited, { status: true, sources: { kw: { type: 'music', actions: ['musicUrl'], qualitys: ['128k'] } } });
"#;

    fn fixture_hub(fixture: &crate::test_support::TestDb) -> SourceHub {
        SourceHub::with_registry(
            fixture.db(),
            Arc::new(RuntimeSettings::new(Default::default())),
            UserApiRegistry::new(fixture.dir.join("apis.json"), fixture.dir.join("scripts")),
        )
    }

    #[test]
    fn playback_guidance_tracks_real_events_and_only_counts_track_attempts() {
        use PlaybackBlock::*;
        let fixture = crate::test_support::TestDb::new();
        let hub = fixture_hub(&fixture);
        let music = MusicInfo {
            source: Source::Kw,
            ..Default::default()
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let _sub =
            hub.subscribe_js_status(move |status| tx.send((status.loading, status.ready)).unwrap());
        assert_eq!(hub.playback_hint(), Some(Missing));
        assert_eq!(
            hub.music_url(&music)
                .unwrap_err()
                .downcast::<PlaybackBlock>()
                .unwrap(),
            Missing
        );
        hub.set_endpoint("https://example.invalid").unwrap();
        assert_eq!(hub.playback_hint(), Some(HttpOnly));
        hub.startup_pending(true);
        assert_eq!(hub.playback_hint(), Some(Loading));
        assert_eq!(
            hub.music_url(&music)
                .unwrap_err()
                .downcast::<PlaybackBlock>()
                .unwrap(),
            Loading
        );
        hub.init_user_api().unwrap();
        assert_eq!(hub.playback_hint(), Some(HttpOnly));
        assert!(hub.source_health().is_empty());
        let api = hub
            .import_user_api(WORKING_SCRIPT, Some("fixture.js"))
            .unwrap();
        assert_eq!(hub.playback_hint(), None);
        let unsupported = MusicInfo {
            source: Source::Kg,
            ..Default::default()
        };
        for _ in 0..3 {
            assert!(hub.music_url(&unsupported).is_err());
        }
        assert_eq!(hub.playback_hint(), Some(Cooldown));
        assert!(hub.playback_cooldown_until().is_some());
        assert!(hub.music_url(&music).is_ok());
        hub.reset_source_cooldown();
        assert!(hub.playback_cooldown_until().is_none());
        assert_eq!(hub.playback_hint(), None);
        hub.activate_user_api("").unwrap();
        fs::remove_file(api.script_path.unwrap()).unwrap();
        hub.db.try_set_kv("api_source", &api.id).unwrap();
        assert!(hub.init_user_api().is_err());
        assert_eq!(hub.playback_hint(), Some(Failed));
        let events: Vec<_> = rx.try_iter().collect();
        assert!(events.contains(&(false, true)));
        assert!(events.ends_with(&[(true, false), (false, false)]));
    }

    #[test]
    fn cross_module_http_selection_preserves_js_playback_source() {
        let fixture = crate::test_support::TestDb::new();
        let hub = fixture_hub(&fixture);
        let js = hub
            .import_user_api(WORKING_SCRIPT, Some("fixture.js"))
            .unwrap();
        let http = hub
            .import_user_api("https://example.invalid/api", None)
            .unwrap();
        hub.activate_user_api(&http.id).unwrap();
        assert_eq!(hub.active_api_id().unwrap(), js.id);
        assert!(hub.playback_ready());
        assert_eq!(hub.endpoint(), http.endpoint);
        hub.init_user_api().unwrap();
        assert!(hub.playback_ready());
    }

    #[test]
    fn cross_module_failed_script_reimport_preserves_restartable_files() {
        let fixture = crate::test_support::TestDb::new();
        let hub = fixture_hub(&fixture);
        let api = hub
            .import_user_api(WORKING_SCRIPT, Some("fixture.js"))
            .unwrap();
        let before = fs::read(fixture.dir.join("apis.json")).unwrap();
        let broken = WORKING_SCRIPT.replace("const {", "throw new Error('broken'); const {");
        assert!(hub.import_user_api(&broken, Some("fixture.js")).is_err());
        assert_eq!(
            fs::read_to_string(api.script_path.as_ref().unwrap()).unwrap(),
            WORKING_SCRIPT
        );
        assert_eq!(fs::read(fixture.dir.join("apis.json")).unwrap(), before);
        assert_eq!(hub.active_api_id().unwrap(), api.id);
        let restarted = fixture_hub(&fixture);
        restarted.init_user_api().unwrap();
        assert!(restarted.playback_ready());
    }

    #[test]
    fn cross_module_failed_new_script_import_does_not_leave_an_index_entry() {
        let fixture = crate::test_support::TestDb::new();
        let hub = fixture_hub(&fixture);
        assert!(hub
            .import_user_api("throw new Error('broken');", Some("broken.js"))
            .is_err());
        assert!(hub.user_apis().unwrap().is_empty());
        assert!(!fixture.dir.join("apis.json").exists());
    }

    #[test]
    fn cross_module_fallback_source_uses_the_same_quality_negotiation_as_playback() {
        let fixture = crate::test_support::TestDb::new();
        let hub = fixture_hub(&fixture);
        let script = WORKING_SCRIPT.replace(
            "() => Promise.resolve('https://example.invalid/track.mp3')",
            "({ info }) => info.type === '128k' ? Promise.resolve('https://example.invalid/track.mp3') : Promise.reject('unsupported quality')",
        );
        let api = hub.import_user_api(&script, Some("fixture.js")).unwrap();
        let music = MusicInfo {
            id: "kw_1".into(),
            source: Source::Kw,
            ..Default::default()
        };
        let quality = crate::core::models::Quality::Flac;
        assert_eq!(
            hub.download_url_from_api(&api, &music, quality).unwrap(),
            hub.music_url_quality(&music, quality).unwrap()
        );
        assert_eq!(hub.active_api_id().unwrap(), api.id);
    }

    #[test]
    fn cross_module_gbk_downloaded_lyrics_are_readable_locally() {
        let fixture = crate::test_support::TestDb::new();
        let path = fixture.dir.join("download.lrc");
        let lyric = "[00:01.00]中文歌词";
        let (bytes, _, _) = encoding_rs::GBK.encode(lyric);
        fs::write(&path, bytes).unwrap();
        assert_eq!(read_local_lyric(&path).unwrap(), lyric);
        fs::write(&path, format!("\u{feff}{lyric}")).unwrap();
        assert_eq!(read_local_lyric(&path).unwrap(), lyric);
    }

    #[test]
    fn empty_unsupported_and_failed_requests_remain_distinct() {
        let fixture = crate::test_support::TestDb::new();
        let settings = Arc::new(RuntimeSettings::new(crate::core::settings::Settings {
            proxy_enable: true,
            proxy_host: String::new(),
            ..Default::default()
        }));
        let hub = SourceHub::with_registry(
            fixture.db(),
            settings,
            UserApiRegistry::new(fixture.dir.join("apis.json"), fixture.dir.join("scripts")),
        );
        assert!(hub.search_songlists("", "wy", 1).unwrap().is_empty());
        let unsupported = hub.boards(Source::Local).unwrap_err();
        assert!(unsupported
            .downcast_ref::<UnsupportedCapability>()
            .is_some());
        let failed = hub.boards(Source::Wy).unwrap_err();
        assert!(failed.downcast_ref::<UnsupportedCapability>().is_none());
        assert!(failed.to_string().contains("代理"));
    }

    #[test]
    fn failed_activation_does_not_commit_selected_source() {
        let fixture = crate::test_support::TestDb::new();
        let registry =
            UserApiRegistry::new(fixture.dir.join("apis.json"), fixture.dir.join("scripts"));
        let api = registry
            .import("throw new Error('broken');", Some("broken.js"))
            .unwrap();
        let hub = SourceHub::with_registry(
            fixture.db(),
            Arc::new(RuntimeSettings::new(Default::default())),
            registry,
        );
        assert!(hub.activate_user_api(&api.id).is_err());
        assert_eq!(hub.active_api_id().unwrap(), "");
    }

    #[test]
    fn local_lyric_read_is_bounded() {
        let fixture = crate::test_support::TestDb::new();
        let path = fixture.dir.join("large.lrc");
        fs::write(&path, vec![b'a'; 2 * 1024 * 1024 + 1]).unwrap();
        assert!(read_local_lyric(&path).is_err());
        fs::write(&path, "[00:01]hello").unwrap();
        assert_eq!(read_local_lyric(&path).unwrap(), "[00:01]hello");
    }
}
