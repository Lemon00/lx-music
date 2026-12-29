#[path = "backup.rs"]
mod backup;
use super::downloads::{DownloadService, EnqueueResult};
use super::library::LibraryService;
use super::navigation::NavigationState;
use crate::core::db::Db;
use crate::core::events::{EventBus, Subscription};
use crate::core::models::{MusicInfo, Page};
use crate::core::runtime_settings::{
    fx_settings_for, EffectivePolicy, RuntimeHints, RuntimeSettings,
};
use crate::core::settings::{Settings, SettingsFile};
use crate::player::Player;
use crate::plugin::PluginSnapshot;
use crate::radio::{RadioEvent, RadioService};
use crate::source::SourceHub;
pub use backup::Backup;
use parking_lot::{Mutex, RwLock};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

#[derive(Clone, Copy, Debug)]
pub enum AppEvent {
    NavigationChanged,
    SearchRequested,
    SourcesChanged,
    SettingsChanged,
    Notification,
    RadioChanged,
}

pub struct AppState {
    backup_lock: Mutex<()>,
    pub events: EventBus<AppEvent>,
    pub downloads: DownloadService,
    polling_downloads: AtomicBool,
    pub library: LibraryService,
    pub radio: Arc<RadioService>,
    pub tool_jobs: Arc<super::commands::ToolJobs>,
    pub db: Arc<Db>,
    pub player: Arc<Player>,
    pub settings: Arc<RuntimeSettings>,
    pub sources: Arc<SourceHub>,
    pub navigation: NavigationState,
    pub toast: Mutex<String>,
    /// Last `play_from_list` request, used to swallow the duplicate call that a
    /// single double-click can emit (row gesture + list activate).
    last_play_req: Mutex<Option<(std::time::Instant, String, usize, String)>>,
    /// Bumped when custom source / online backend config changes.
    pub source_epoch: AtomicU64,
    /// Bumped when settings UI should rebuild in place.
    pub settings_ui_epoch: AtomicU64,
    /// Coalesce frequent settings writes onto a short delay.
    persist_scheduled: AtomicBool,
    persist_dirty: AtomicBool,
    /// Serializes snapshots as well as disk writes, including import and exit.
    persist_lock: Mutex<()>,
    hints: Mutex<RuntimeHints>,
    plugin_statuses: RwLock<Vec<PluginSnapshot>>,
    manual_lyric_lock: Mutex<()>,
    _radio_sub: Subscription<RadioEvent>,
    self_weak: Weak<AppState>,
    settings_file: SettingsFile,
}

impl AppState {
    pub fn new() -> anyhow::Result<Arc<Self>> {
        let settings_file = SettingsFile::default();
        let db = Arc::new(Db::open(crate::core::paths::db_path())?);
        backup::recover_pending_restore(&db, &settings_file)?;
        let settings = settings_file.load()?;
        let runtime_settings = Arc::new(RuntimeSettings::new(settings.clone()));
        let sources = Arc::new(SourceHub::new(db.clone(), runtime_settings.clone()));
        // Validate the shared endpoint before constructing the playback service.
        sources.set_endpoint(&settings.custom_source_endpoint)?;
        let player = Player::new(db.clone(), sources.clone(), runtime_settings.clone())?;
        Ok(Self::from_components(
            db,
            runtime_settings,
            sources,
            player,
            settings_file,
        ))
    }

    /// Assemble supplied services without starting API/sync/download runtimes.
    /// Components must share the same database and runtime configuration.
    pub fn from_components(
        db: Arc<Db>,
        runtime_settings: Arc<RuntimeSettings>,
        sources: Arc<SourceHub>,
        player: Arc<Player>,
        settings_file: SettingsFile,
    ) -> Arc<Self> {
        let settings = runtime_settings.snapshot();
        player.set_volume(settings.volume);
        player.set_playback_rate(settings.playback_rate);
        player.set_mode(settings.play_mode);
        player.set_list_add_to_top(settings.list_add_location == "top");
        if player.is_muted() != settings.is_mute {
            player.toggle_mute();
        }
        player.apply_playback_settings(&settings);
        let radio = Arc::new(RadioService::new(
            db.path().with_file_name("radio.db"),
            runtime_settings.clone(),
        ));
        {
            let radio_resolve = radio.clone();
            let radio_recent = radio.clone();
            player.set_radio_scheduler(
                Arc::new(move |station| radio_resolve.resolve_candidates(station)),
                Arc::new(move |station| {
                    let _ =
                        crate::core::worker::spawn_work(radio_recent.recent_job(station.clone()));
                }),
            );
        }
        Arc::new_cyclic(|weak: &Weak<AppState>| {
            let weak_radio = weak.clone();
            let _radio_sub = radio.subscribe(move |_| {
                if let Some(state) = weak_radio.upgrade() {
                    state.events.emit(AppEvent::RadioChanged);
                }
            });
            Self {
                backup_lock: Mutex::new(()),
                events: EventBus::default(),
                navigation: NavigationState::new(&settings),
                polling_downloads: AtomicBool::new(false),
                downloads: DownloadService::new(
                    db.clone(),
                    sources.clone(),
                    runtime_settings.clone(),
                ),
                library: LibraryService::new(db.clone(), runtime_settings.clone()),
                radio,
                tool_jobs: Arc::new(super::commands::ToolJobs::default()),
                db,
                player,
                sources,
                settings: runtime_settings,
                toast: Mutex::new(String::new()),
                last_play_req: Mutex::new(None),
                source_epoch: AtomicU64::new(0),
                settings_ui_epoch: AtomicU64::new(0),
                persist_scheduled: AtomicBool::new(false),
                persist_dirty: AtomicBool::new(false),
                persist_lock: Mutex::new(()),
                hints: Mutex::new(RuntimeHints::default()),
                plugin_statuses: RwLock::new(Vec::new()),
                manual_lyric_lock: Mutex::new(()),
                _radio_sub,
                self_weak: weak.clone(),
                settings_file,
            }
        })
    }

    pub fn hints(&self) -> RuntimeHints {
        *self.hints.lock()
    }

    pub fn policy(&self) -> EffectivePolicy {
        EffectivePolicy::compute(&self.settings.read(), self.hints())
    }

    pub fn set_hints(&self, hints: RuntimeHints) {
        let before_fx = self.fx_policy_key();
        {
            let mut guard = self.hints.lock();
            if *guard == hints {
                return;
            }
            *guard = hints;
        }
        if before_fx != self.fx_policy_key() {
            self.apply_effective_fx();
        }
        self.events.emit(AppEvent::SettingsChanged);
    }

    fn fx_policy_key(&self) -> (bool, bool, bool) {
        let policy = self.policy();
        let viz = self.settings.read().audio_visualization;
        (policy.lightweight, policy.audio_dsp, viz)
    }

    pub fn apply_effective_fx(&self) {
        let settings = self.settings.snapshot();
        let policy = self.policy();
        let effective = fx_settings_for(&settings, &policy);
        self.player
            .set_policy_visualization_allowed(!policy.lightweight);
        self.player.apply_fx_settings(&effective);
    }

    pub fn plugin_statuses(&self) -> Vec<PluginSnapshot> {
        self.plugin_statuses.read().clone()
    }

    pub fn cache_stats(&self) -> crate::player::resource::CacheStats {
        crate::player::resource::cache_stats()
    }

    pub fn clear_audio_cache(&self) -> anyhow::Result<crate::player::resource::CacheCleanReport> {
        self.player.clear_audio_cache()
    }

    pub fn export_playlist_m3u(
        &self,
        list_id: &str,
        dest: &std::path::Path,
    ) -> anyhow::Result<crate::plugin::exchange::ExportReport> {
        use crate::plugin::exchange::{ExchangePlugin, M3uExchangePlugin};
        let songs = self.db.list_musics(list_id)?;
        let report = M3uExchangePlugin.export_playlist(&songs, dest.parent())?;
        crate::core::storage::atomic_write(dest, report.content.as_bytes())?;
        Ok(report)
    }

    pub fn import_playlist_m3u(
        &self,
        list_id: &str,
        src: &std::path::Path,
    ) -> anyhow::Result<crate::plugin::exchange::ImportReport> {
        use crate::plugin::exchange::{ExchangePlugin, M3uExchangePlugin};
        use std::io::Read;
        let file = std::fs::File::open(src)?;
        anyhow::ensure!(file.metadata()?.is_file(), "歌单路径不是普通文件");
        let mut raw = String::new();
        let limit = crate::core::storage::MAX_JSON_BYTES as u64;
        file.take(limit + 1).read_to_string(&mut raw)?;
        anyhow::ensure!(
            raw.len() <= crate::core::storage::MAX_JSON_BYTES,
            "歌单文件过大"
        );
        let mut report = M3uExchangePlugin.import_playlist(&raw, src.parent())?;
        if !report.tracks.is_empty() {
            let result = self.library.import_tracks(list_id, &report.tracks)?;
            report.stats = result.local;
            for (index, id) in result.resolved_ids {
                report.tracks[index].id = id;
            }
        }
        Ok(report)
    }

    pub fn bind_manual_lyric_file(
        &self,
        music_id: &str,
        path: &std::path::Path,
    ) -> anyhow::Result<()> {
        let raw = crate::source::read_local_lyric(path)?;
        let info = crate::core::models::LyricInfo {
            lyric: raw,
            ..Default::default()
        };
        let _binding = self.manual_lyric_lock.lock();
        crate::plugin::metadata::ManualLyricProvider::save(&self.db, music_id, &info)?;
        self.player.apply_lyric_if_current(music_id, info);
        Ok(())
    }

    pub fn clear_manual_lyric(&self, music_id: &str) -> anyhow::Result<()> {
        let _binding = self.manual_lyric_lock.lock();
        crate::plugin::metadata::ManualLyricProvider::clear(&self.db, music_id)?;
        self.player.reload_lyric(music_id);
        Ok(())
    }

    pub(crate) fn set_plugin_statuses(&self, statuses: Vec<PluginSnapshot>) {
        {
            let mut guard = self.plugin_statuses.write();
            if *guard == statuses {
                return;
            }
            *guard = statuses;
        }
        self.settings_ui_epoch.fetch_add(1, Ordering::Relaxed);
        self.events.emit(AppEvent::SettingsChanged);
    }

    pub fn goto_page(&self, page: Page) {
        if page != Page::PlayDetail {
            *self.navigation.last_non_detail_page.lock() = page;
        }
        *self.navigation.page.lock() = page;
        self.events.emit(AppEvent::NavigationChanged);
    }

    pub fn toggle_play_detail(&self) {
        let target = if *self.navigation.page.lock() == Page::PlayDetail {
            *self.navigation.last_non_detail_page.lock()
        } else {
            Page::PlayDetail
        };
        self.goto_page(target);
    }

    /// Navigate to the search page and run a fresh query (supports re-search).
    pub fn request_search(&self) {
        self.navigation.search_nonce.fetch_add(1, Ordering::Relaxed);
        self.navigation.search_page.store(1, Ordering::Relaxed);
        self.goto_page(Page::Search);
        self.events.emit(AppEvent::SearchRequested);
    }

    pub fn bump_source_epoch(&self) {
        self.source_epoch.fetch_add(1, Ordering::Relaxed);
        self.events.emit(AppEvent::SearchRequested);
        self.events.emit(AppEvent::SourcesChanged);
    }

    pub fn bump_settings_ui(&self) {
        self.settings_ui_epoch.fetch_add(1, Ordering::Relaxed);
        self.events.emit(AppEvent::SettingsChanged);
    }

    pub fn set_custom_source(&self, endpoint: &str) -> anyhow::Result<String> {
        let normalized = crate::core::http::source_endpoint(&normalize_endpoint(endpoint))?;
        let previous = self.settings.read().custom_source_endpoint.clone();
        // Saving an unchanged endpoint must not re-import and churn the id.
        if !normalized.is_empty() && normalized != previous {
            self.sources.import_user_api(&normalized, None)?;
        }
        self.sources.set_endpoint(&normalized)?;
        self.settings
            .update(|settings| settings.custom_source_endpoint = normalized.clone());
        self.persist();
        self.bump_source_epoch();
        self.bump_settings_ui();
        Ok(normalized)
    }

    pub fn remove_user_api(&self, id: &str) -> anyhow::Result<()> {
        let active_endpoint = self.settings.read().custom_source_endpoint.clone();
        let api = self.sources.remove_user_api(id)?;
        if let Some(api) = api {
            if !api.is_js() && !api.endpoint.is_empty() && api.endpoint == active_endpoint {
                self.set_custom_source("")?;
            } else {
                self.bump_settings_ui();
                self.bump_source_epoch();
            }
        }
        Ok(())
    }

    pub fn toast(&self, msg: impl Into<String>) {
        *self.toast.lock() = msg.into();
        self.events.emit(AppEvent::Notification);
    }

    /// All normal settings edits enter here; applying runtime policy never waits
    /// for the debounced disk write. Audio effects retain their explicit Apply action.
    pub fn update_settings<R>(&self, change: impl FnOnce(&mut Settings) -> R) -> R {
        let before = self.source_configuration();
        let before_fx = self.fx_policy_key();
        let downloads_enabled = self.settings.read().download_enable;
        let result = self.settings.update(change);
        self.player
            .apply_playback_settings(&self.settings.snapshot());
        if before_fx != self.fx_policy_key() {
            self.apply_effective_fx();
        }
        if !downloads_enabled && self.settings.read().download_enable {
            self.start_download_worker_if_needed();
        }
        if before != self.source_configuration() {
            self.bump_source_epoch();
        }
        self.persist();
        // Live edits keep the current controls alive; imports/source changes
        // explicitly bump the rebuild epoch when a new form is needed.
        self.events.emit(AppEvent::SettingsChanged);
        result
    }

    fn source_configuration(&self) -> (String, bool, String, String) {
        let settings = self.settings.read();
        (
            settings.custom_source_endpoint.clone(),
            settings.proxy_enable,
            settings.proxy_host.clone(),
            settings.proxy_port.clone(),
        )
    }

    /// Geometry changes should not reapply audio, theme, or download settings.
    pub fn remember_window(&self, normal_size: Option<(i32, i32)>, maximized: bool) {
        {
            let s = self.settings.read();
            if s.window_maximized == maximized
                && normal_size.is_none_or(|size| size == (s.window_width, s.window_height))
            {
                return;
            }
        }
        self.settings.update(|s| {
            if let Some((width, height)) = normal_size {
                s.window_width = width;
                s.window_height = height;
            }
            s.window_maximized = maximized;
        });
        self.persist();
    }

    pub fn persist(&self) {
        self.persist_dirty.store(true, Ordering::Release);
        if self
            .persist_scheduled
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        let weak = self.self_weak.clone();
        let result = std::thread::Builder::new()
            .name("lx-persist".into())
            .stack_size(crate::core::mem::WORKER_STACK)
            .spawn(move || {
                std::thread::sleep(Duration::from_millis(400));
                if let Some(state) = weak.upgrade() {
                    let saved = match state.flush_settings() {
                        Ok(()) => true,
                        Err(error) => {
                            state.toast(format!("保存设置失败: {error}"));
                            false
                        }
                    };
                    state.persist_scheduled.store(false, Ordering::Release);
                    // Do not spin on a disk/lock error. Keep dirty for the next
                    // user change or explicit exit flush instead.
                    if saved && state.persist_dirty.load(Ordering::Acquire) {
                        state.persist();
                    }
                }
            });
        if let Err(error) = result {
            self.persist_scheduled.store(false, Ordering::Release);
            self.toast(format!("无法调度设置保存: {error}"));
        }
    }

    pub fn persist_now(&self) -> anyhow::Result<()> {
        self.persist_dirty.store(true, Ordering::Release);
        self.flush_settings()
    }

    /// Apply an imported settings snapshot to every runtime module before
    /// saving it. Using `persist()` here would let its debounced flush put
    /// stale Player/UI values back over the imported ones.
    pub fn apply_settings(&self, mut settings: Settings) -> anyhow::Result<()> {
        settings.normalize();
        settings
            .validate()
            .map_err(|error| anyhow::anyhow!("设置未应用，配置无效: {error}"))?;
        self.install_settings(settings, self.persist_lock.lock());
        self.persist_now()
            .map_err(|error| anyhow::anyhow!("设置已应用，但保存失败: {error}"))
    }

    // Keep the live controls and settings snapshot in sync before a pending flush can run.
    fn install_settings(&self, settings: Settings, serial: parking_lot::MutexGuard<'_, ()>) {
        let before = self.source_configuration();
        let downloads_enabled = self.settings.read().download_enable;
        self.player.set_volume(settings.volume);
        self.player.set_playback_rate(settings.playback_rate);
        self.player.set_mode(settings.play_mode);
        if self.player.is_muted() != settings.is_mute {
            self.player.toggle_mute();
        }
        self.player
            .set_list_add_to_top(settings.list_add_location == "top");
        *self.navigation.current_list_id.lock() = settings.last_list_id.clone();
        *self.navigation.search_source.lock() = settings.last_search_source.clone();
        *self.navigation.search_type.lock() = settings.last_search_type.clone();
        *self.navigation.songlist_source.lock() = settings.last_songlist_source.clone();
        *self.navigation.songlist_sort.lock() = settings.last_songlist_sort.clone();
        *self.navigation.board_source.lock() = settings.last_leaderboard_source.clone();
        *self.navigation.selected_board_id.lock() = settings.last_leaderboard_id.clone();
        self.settings.replace(settings);
        self.apply_effective_fx();
        self.player
            .apply_playback_settings(&self.settings.snapshot());
        drop(serial);
        if !downloads_enabled && self.settings.read().download_enable {
            self.start_download_worker_if_needed();
        }
        if before != self.source_configuration() {
            self.bump_source_epoch();
        }
        self.bump_settings_ui();
    }

    fn flush_settings(&self) -> anyhow::Result<()> {
        flush_if_dirty(&self.persist_dirty, &self.persist_lock, || {
            self.settings_file.save(&self.settings_snapshot())
        })
    }

    /// Persistence and export use the same snapshot of live playback/navigation.
    pub fn settings_snapshot(&self) -> Settings {
        let mut settings = self.settings.snapshot();
        settings.volume = self.player.volume();
        settings.playback_rate = self.player.playback_rate();
        settings.play_mode = self.player.mode();
        settings.is_mute = self.player.is_muted();
        settings.last_list_id = self.navigation.current_list_id.lock().clone();
        settings.last_search_source = self.navigation.search_source.lock().clone();
        settings.last_search_type = self.navigation.search_type.lock().clone();
        settings.last_songlist_source = self.navigation.songlist_source.lock().clone();
        settings.last_songlist_sort = self.navigation.songlist_sort.lock().clone();
        settings.last_leaderboard_source = self.navigation.board_source.lock().clone();
        settings.last_leaderboard_id = self.navigation.selected_board_id.lock().clone();
        settings
    }

    /// Use the target captured before scanning. LibraryChanged refreshes the
    /// visible list without undoing navigation during a background import.
    pub fn finish_local_import(&self, target: &str, tracks: &[MusicInfo], failed: usize) {
        if tracks.is_empty() {
            self.toast(format!("没有可导入的音频文件，跳过 {failed} 项"));
            return;
        }
        let stats = match self.library.import_tracks(target, tracks) {
            Ok(report) => report.local,
            Err(error) => {
                self.toast(format!("导入失败: {error}"));
                return;
            }
        };
        let name = if crate::core::models::is_builtin_list(target) {
            list_label(target).to_owned()
        } else {
            self.db
                .lists()
                .ok()
                .and_then(|lists| lists.into_iter().find(|l| l.id == target))
                .map(|list| list.name)
                .unwrap_or_else(|| "目标歌单".into())
        };
        let mut message = format!("「{name}」{stats}");
        if failed > 0 {
            message.push_str(&format!("，跳过 {failed} 项"));
        }
        self.toast(message);
    }

    pub fn add_to_list(&self, list_id: &str, music: &MusicInfo) {
        match self.library.add(list_id, music) {
            Ok(()) => self.toast(format!("已添加到 {}", list_label(list_id))),
            Err(error) => self.toast(format!("添加歌曲失败: {error}")),
        }
    }

    pub fn play_from_list(&self, list_id: &str, musics: Arc<[MusicInfo]>, index: usize) {
        if index >= musics.len() {
            self.toast("播放位置无效");
            return;
        }
        // One double-click can reach us twice (the row's own gesture plus
        // GtkListView's activate). The second call tears down and re-resolves the
        // track, which made double-click feel like it did nothing.
        {
            let mut last = self.last_play_req.lock();
            if let Some((at, prev_list, prev_index, prev_music)) = last.as_ref() {
                if prev_list == list_id
                    && *prev_index == index
                    && *prev_music == musics[index].id
                    && at.elapsed() < std::time::Duration::from_millis(500)
                {
                    return;
                }
            }
            *last = Some((
                std::time::Instant::now(),
                list_id.to_string(),
                index,
                musics[index].id.clone(),
            ));
        }
        *self.navigation.current_list_id.lock() = list_id.to_string();
        self.player.play_list(list_id, musics, index);
    }

    pub fn enqueue_download(&self, music: MusicInfo) {
        let group = self.navigation.current_list_id.lock().clone();
        self.enqueue_download_in_group(music, &group);
    }

    pub fn enqueue_download_in_group(&self, music: MusicInfo, group: &str) {
        match self.downloads.enqueue(music, group) {
            Ok(EnqueueResult::Added) => self.toast("已加入下载队列，后台开始拉取"),
            Ok(EnqueueResult::AlreadyQueued) => self.toast("已在下载队列中"),
            Ok(EnqueueResult::AlreadyExists) => self.toast("文件已存在，已跳过"),
            Err(error) => self.toast(format!("加入下载队列失败: {error}")),
        }
    }

    /// Called only by visible download pages. Never queue a second probe behind
    /// a slow database operation or keep an otherwise closed frontend alive.
    pub fn poll_visible_downloads(&self) {
        if self.polling_downloads.swap(true, Ordering::AcqRel) {
            return;
        }
        let weak = self.self_weak.clone();
        if !crate::core::worker::spawn_work(move || {
            if let Some(state) = weak.upgrade() {
                if let Err(error) = state.downloads.poll_peer() {
                    eprintln!("检查外部下载变化失败: {error}");
                }
                state.polling_downloads.store(false, Ordering::Release);
            }
        }) {
            self.polling_downloads.store(false, Ordering::Release);
        }
    }

    pub fn start_download_worker_if_needed(&self) {
        if let Err(error) = self.downloads.start_if_needed() {
            self.toast(format!("下载服务启动失败: {error}"));
        }
    }

    pub fn stop_download_worker(&self) {
        self.downloads.stop();
    }
}

fn flush_if_dirty(
    dirty: &AtomicBool,
    serial: &Mutex<()>,
    save: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let _serial = serial.lock();
    if !dirty.swap(false, Ordering::AcqRel) {
        return Ok(());
    }
    let result = save();
    if result.is_err() {
        dirty.store(true, Ordering::Release);
    }
    result
}

pub fn list_label(id: &str) -> &'static str {
    match id {
        crate::core::models::LIST_DEFAULT => "试听与缓存",
        crate::core::models::LIST_LOCAL => "本地歌曲",
        crate::core::models::LIST_LOVE => "我喜欢的音乐",
        crate::core::models::LIST_TEMP => "临时列表",
        crate::core::models::LIST_DOWNLOAD => "下载",
        _ => "自建列表",
    }
}

pub fn normalize_endpoint(raw: &str) -> String {
    let mut v = raw.trim().trim_end_matches('/').to_string();
    if v.is_empty() {
        return v;
    }
    if !v.contains("://") {
        v = format!("http://{v}");
    }
    v
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::super::downloads::prepare_download_dir;
    use super::super::downloads::sanitize_path_segment;
    use super::*;

    struct OfflineResources;
    impl crate::player::MediaResources for OfflineResources {
        fn playable(
            &self,
            _: &MusicInfo,
            _: crate::core::models::Quality,
            _: &dyn Fn() -> bool,
        ) -> Result<String, String> {
            Err("offline fixture".into())
        }
        fn lyric(&self, _: &MusicInfo) -> anyhow::Result<crate::core::models::LyricInfo> {
            Ok(Default::default())
        }
    }

    pub(super) fn app(fixture: &crate::test_support::TestDb) -> Arc<AppState> {
        app_with_db(fixture, fixture.db())
    }

    pub(super) fn app_with_db(fixture: &crate::test_support::TestDb, db: Arc<Db>) -> Arc<AppState> {
        let file = SettingsFile::new(fixture.dir.join("settings.json"));
        let settings = Arc::new(RuntimeSettings::new(file.load().unwrap()));
        let sources = Arc::new(SourceHub::with_registry(
            db.clone(),
            settings.clone(),
            crate::source::registry::UserApiRegistry::new(
                fixture.dir.join("apis.json"),
                fixture.dir.join("scripts"),
            ),
        ));
        let player =
            Player::with_resources(db.clone(), settings.clone(), Arc::new(OfflineResources))
                .unwrap();
        AppState::from_components(db, settings, sources, player, file)
    }

    #[test]
    fn completed_import_keeps_the_current_page_and_playlist_selection() {
        use crate::core::models::{LIST_LOCAL, LIST_LOVE};
        let fixture = crate::test_support::TestDb::new();
        let state = app(&fixture);
        let path = fixture.dir.join("song.wav");
        std::fs::write(&path, crate::test_support::wav()).unwrap();
        let tracks = crate::player::import_local_dir(&fixture.dir);
        *state.navigation.current_list_id.lock() = LIST_LOVE.into();
        state.goto_page(Page::Search);
        state.finish_local_import(LIST_LOCAL, &tracks, 1);
        assert_eq!(*state.navigation.page.lock(), Page::Search);
        assert_eq!(*state.navigation.current_list_id.lock(), LIST_LOVE);
        assert_eq!(state.db.list_musics(LIST_LOCAL).unwrap().len(), 1);
        assert!(state.db.list_musics(LIST_LOVE).unwrap().is_empty());
        assert_eq!(*state.toast.lock(), "「本地歌曲」新增 1 首，跳过 1 项");
    }

    #[test]
    fn local_import_counts_target_membership_after_id_resolution() {
        use crate::core::models::{LIST_LOCAL, LIST_LOVE};
        let fixture = crate::test_support::TestDb::new();
        let state = app(&fixture);
        let root = fixture.dir.join("music");
        std::fs::create_dir(&root).unwrap();
        let path = root.join("first.wav");
        std::fs::write(&path, crate::test_support::wav()).unwrap();
        let mut existing = crate::player::import_local_file(&path).unwrap();
        // A previously relocated recording keeps its original ID.
        existing.id = "before-move".into();
        state.db.toggle_favorite(&existing, false).unwrap();
        let import = || {
            let (tracks, failed) = crate::player::import_local_dir_report(&root);
            state.finish_local_import(LIST_LOCAL, &tracks, failed);
            state.toast.lock().clone()
        };
        assert_eq!(import(), "「本地歌曲」新增 1 首");
        assert_eq!(import(), "「本地歌曲」新增 0 首，已存在 1 首");
        std::fs::write(root.join("second.wav"), crate::test_support::wav()).unwrap();
        std::fs::write(root.join("broken.wav"), b"bad").unwrap();
        assert_eq!(import(), "「本地歌曲」新增 1 首，已存在 1 首，跳过 1 项");
        assert_eq!(state.db.list_musics(LIST_LOCAL).unwrap().len(), 2);
        let mut changed = crate::test_support::wav();
        changed[46] ^= 1;
        std::fs::write(&path, changed).unwrap();
        let replacement = crate::player::import_local_file(&path).unwrap();
        state.finish_local_import(LIST_LOCAL, &[replacement.clone(), replacement], 0);
        assert_eq!(
            *state.toast.lock(),
            "「本地歌曲」新增 0 首，已存在 1 首，替换 1 首"
        );
        assert_eq!(state.db.list_musics(LIST_LOCAL).unwrap().len(), 2);
        assert_eq!(state.db.list_musics(LIST_LOVE).unwrap()[0].id, existing.id);
    }

    #[test]
    fn restored_alias_reimport_counts_one_recording_and_preserves_its_id() {
        use crate::core::models::{LIST_LOCAL, LIST_LOVE};
        let fixture = crate::test_support::TestDb::new();
        let state = app(&fixture);
        let root = fixture.dir.join("album");
        std::fs::create_dir(&root).unwrap();
        let file = root.join("Song.WaVe");
        let mut audio = crate::test_support::wav();
        std::fs::write(&file, &audio).unwrap();
        let mut original = crate::player::import_local_file(&file).unwrap();
        original.id = "before-restore".into();
        original.file_path = Some(format!("{}/./album//Song.WaVe", fixture.dir.display()));
        state
            .db
            .add_musics(LIST_LOCAL, std::slice::from_ref(&original), false)
            .unwrap();
        state.db.toggle_favorite(&original, false).unwrap();
        let import = || {
            let (tracks, failed) = crate::player::import_local_dir_report(&root);
            state.finish_local_import(LIST_LOCAL, &tracks, failed);
            state.toast.lock().clone()
        };
        assert_eq!(import(), "「本地歌曲」新增 0 首，已存在 1 首");
        let songs = state.db.list_musics(LIST_LOCAL).unwrap();
        assert_eq!(songs.len(), 1);
        assert_eq!(songs[0].id, original.id);
        audio[46] ^= 1;
        std::fs::write(&file, audio).unwrap();
        assert_eq!(import(), "「本地歌曲」新增 0 首，替换 1 首");
        let songs = state.db.list_musics(LIST_LOCAL).unwrap();
        assert_eq!(songs.len(), 1);
        assert_ne!(songs[0].id, original.id);
        assert_eq!(state.db.list_musics(LIST_LOVE).unwrap()[0].id, original.id);
    }

    #[test]
    fn normal_size_survives_maximize_and_settings_reload() {
        let fixture = crate::test_support::TestDb::new();
        let state = app(&fixture);
        state.remember_window(Some((1180, 760)), false);
        state.remember_window(None, true);
        state.persist_now().unwrap();
        let saved = SettingsFile::new(fixture.dir.join("settings.json"))
            .load()
            .unwrap();
        assert_eq!((saved.window_width, saved.window_height), (1180, 760));
        assert!(saved.window_maximized);
    }

    #[test]
    fn m3u_reimport_uses_relinked_identity_until_content_changes() {
        use crate::core::models::{LIST_DEFAULT, LIST_LOVE};
        use crate::plugin::metadata::ManualLyricProvider;
        let fixture = crate::test_support::TestDb::new();
        let state = app(&fixture);
        let moved = fixture.dir.join("moved");
        std::fs::create_dir(&moved).unwrap();
        let original = fixture.dir.join("song.wav");
        let path = moved.join("song.wav");
        let playlist = moved.join("list.m3u");
        let mut audio = crate::test_support::wav();
        std::fs::write(&original, &audio).unwrap();
        std::fs::write(&playlist, "song.wav\n").unwrap();
        let song = crate::player::import_local_file(&original).unwrap();
        let id = song.id.clone();
        state.db.toggle_favorite(&song, false).unwrap();
        state.db.add_musics(LIST_DEFAULT, &[song], false).unwrap();
        let lyric = fixture.dir.join("song.lrc");
        std::fs::write(&lyric, "[00:01]original").unwrap();
        state.bind_manual_lyric_file(&id, &lyric).unwrap();
        std::fs::rename(&original, &path).unwrap();
        let cancel = crate::application::relink::Cancellation::default();
        let preview =
            crate::application::relink::preview(&state.db, Some(&moved), &cancel).unwrap();
        crate::application::relink::apply(
            &state.db,
            &[(preview.entries[0].clone(), path.clone())],
            &cancel,
        )
        .unwrap();
        let report = state.import_playlist_m3u(LIST_DEFAULT, &playlist).unwrap();
        assert_eq!(report.tracks[0].id, id);
        assert_eq!(report.stats.existing, 1);
        assert_eq!(report.stats.added, 0);
        *audio.last_mut().unwrap() = 1;
        std::fs::write(&path, audio).unwrap();
        let report = state.import_playlist_m3u(LIST_DEFAULT, &playlist).unwrap();
        assert_eq!(report.stats.replaced, 1);
        assert_eq!(report.stats.added, 0);
        let replacement = &report.tracks[0].id;
        assert_ne!(replacement, &id);
        assert!(ManualLyricProvider::load(&state.db, replacement)
            .unwrap()
            .is_none());
        assert!(ManualLyricProvider::load(&state.db, &id).unwrap().is_some());
        let songs = state.db.list_musics(LIST_DEFAULT).unwrap();
        assert_eq!(songs.len(), 1);
        assert_eq!(songs[0].id, *replacement);
        assert_eq!(state.db.list_musics(LIST_LOVE).unwrap()[0].id, id);
        state.player.shutdown();
    }

    #[test]
    fn scheme_play_defaults_to_all_even_after_a_platform_search() {
        crate::test_support::with_deadlock_timeout(|| {
            let fixture = crate::test_support::TestDb::new();
            let state = app(&fixture);
            // Keep the real startup argument path offline.
            let _busy = crate::core::worker::saturate_for_test();
            let apply = |url: &str| super::super::scheme::apply_args(&state, [url.into()]);
            apply("lxmusic://search?q=first&source=kw");
            apply("lxmusic://search?q=second");
            assert_eq!(&*state.navigation.search_source.lock(), "kw");
            apply("lxmusic://play?q=third");
            assert_eq!(&*state.navigation.search_source.lock(), "all");
            apply("lxmusic://play?q=fourth&source=wy");
            assert_eq!(&*state.navigation.search_source.lock(), "wy");
            state.player.shutdown();
        });
    }

    #[test]
    fn new_song_at_same_list_position_is_not_a_duplicate_click() {
        let fixture = crate::test_support::TestDb::new();
        let state = app(&fixture);
        let song = |id: &str| MusicInfo {
            id: id.into(),
            ..Default::default()
        };
        state.play_from_list("results", vec![song("first")].into(), 0);
        state.play_from_list("results", vec![song("second")].into(), 0);
        assert_eq!(state.player.current().unwrap().id, "second");
        state.player.shutdown();
    }

    #[test]
    fn invalid_import_cannot_modify_runtime_or_persist_a_broken_startup() {
        let fixture = crate::test_support::TestDb::new();
        let state = app(&fixture);
        let before = state.settings_snapshot().export_json().unwrap();
        let imported = Settings {
            custom_source_endpoint: "file:///not-an-http-source".into(),
            volume: 0.1,
            last_list_id: "replacement".into(),
            ..Settings::default()
        };
        assert!(Settings::import_json(&serde_json::to_string(&imported).unwrap()).is_err());
        assert!(imported.export_json().is_err());
        let error = state.apply_settings(imported).unwrap_err();
        assert!(error.to_string().contains("设置未应用"));
        assert_eq!(state.settings_snapshot().export_json().unwrap(), before);
        assert!(!fixture.dir.join("settings.json").exists());
        state.player.shutdown();
    }

    #[test]
    fn cross_module_http_endpoint_import_and_live_edit_share_validation() {
        let fixture = crate::test_support::TestDb::new();
        let state = app(&fixture);
        let imported = Settings::import_json(
            r#"{"custom_source_endpoint":"  HTTP://LOCALHOST:8787/base/  "}"#,
        )
        .unwrap();
        state.apply_settings(imported).unwrap();
        assert_eq!(state.sources.endpoint(), "http://localhost:8787/base");
        for endpoint in ["https://example.test/?q=1", "https://example.test/#base"] {
            assert!(state.set_custom_source(endpoint).is_err());
            assert!(Settings::import_json(
                &serde_json::json!({"custom_source_endpoint": endpoint}).to_string()
            )
            .is_err());
        }
        assert_eq!(state.sources.endpoint(), "http://localhost:8787/base");
        state.player.shutdown();
    }

    #[test]
    fn shared_download_lease_delegates_and_external_writes_refresh_once() {
        use crate::core::models::DownloadStatus;
        let fixture = crate::test_support::TestDb::new();
        let state = app(&fixture);
        let other = Db::open(state.db.path().to_path_buf()).unwrap();
        let _lease = other.lock_download_worker().unwrap();
        state.db.poll_external_downloads().unwrap();
        state.settings.update(|s| {
            s.download_enable = true;
            s.download_save_path = fixture.dir.to_string_lossy().into_owned();
        });
        let song = MusicInfo {
            id: "job-song".into(),
            name: "a".into(),
            ..Default::default()
        };
        assert_eq!(
            state.downloads.enqueue(song, "group").unwrap(),
            EnqueueResult::Added
        );
        let mut task = other.download_list().unwrap().tasks.remove(0);
        state.downloads.pause(&task.id).unwrap();
        state.downloads.resume(&task.id).unwrap();
        assert!(!state.db.poll_external_downloads().unwrap());
        let revision = state.db.download_revision();
        assert!(other.claim_download(&task.id).unwrap());
        task.status = DownloadStatus::Completed;
        other.finish_download(&task).unwrap();
        assert!(state.db.poll_external_downloads().unwrap());
        assert!(!state.db.poll_external_downloads().unwrap());
        assert_eq!(state.db.download_revision(), revision + 1);
        assert_eq!(
            state.db.download_status(&task.id),
            Some(DownloadStatus::Completed)
        );
        state.player.shutdown();
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "offline local list and session RSS/PSS measurement"]
    fn local_memory_benchmark() {
        use crate::core::{db::backup::PLAYBACK_SESSION_KEY, models::LIST_LOCAL};
        fn measure(label: &str, n: usize) {
            let stats = std::fs::read_to_string("/proc/self/smaps_rollup").unwrap();
            for line in stats
                .lines()
                .filter(|line| line.starts_with("Rss:") || line.starts_with("Pss:"))
            {
                eprintln!("n={n} {label} {line}");
            }
        }
        for n in [10_000, 50_000] {
            let fixture = crate::test_support::TestDb::new();
            let state = app(&fixture);
            state.settings.update(|s| s.is_save_play_time = true);
            let make = |i| MusicInfo {
                id: format!("local-{i}"),
                name: format!("title {i}"),
                file_path: Some(format!("/fixture/{i}.wav")),
                meta: Some(
                    serde_json::json!({"lxLocalFingerprint":"a".repeat(64),"lxLocalQuality":"WAV","album_artist":"fixture","disc_number":1,"track_number":i}),
                ),
                ..Default::default()
            };
            for start in (0..n).step_by(500) {
                state
                    .db
                    .add_musics(
                        LIST_LOCAL,
                        &(start..start + 500).map(make).collect::<Vec<_>>(),
                        false,
                    )
                    .unwrap();
            }
            state.db.try_set_kv(PLAYBACK_SESSION_KEY,&serde_json::json!({"music":make(0),"list_id":LIST_LOCAL,"temporary":false,"position_ms":0,"playing":false}).to_string()).unwrap();
            crate::core::mem::trim_rss_now();
            measure("baseline", n);
            let songs = state.db.list_musics(LIST_LOCAL).unwrap();
            measure("open", n);
            assert_eq!(songs.len(), n);
            drop(songs);
            crate::core::mem::trim_rss_now();
            measure("before_restore", n);
            assert!(state.player.restore_session(false).unwrap());
            measure("restored", n);
            assert_eq!(state.player.queue_len(), n);
            state.player.shutdown();
        }
    }

    #[test]
    #[ignore = "offline 10k/50k library benchmark; run explicitly with release-fast"]
    fn library_queue_benchmark() {
        use crate::core::models::LIST_DEFAULT;
        use crate::player::queue::QueueSection;
        use std::time::Instant;
        for n in [10_000, 50_000] {
            let fixture = crate::test_support::TestDb::new();
            let state = app(&fixture);
            let songs: Arc<[MusicInfo]> = (0..n)
                .map(|i| MusicInfo {
                    id: format!("s-{i}"),
                    name: format!("song {i}"),
                    meta: Some(serde_json::json!({"payload": "x".repeat(2048)})),
                    ..Default::default()
                })
                .collect::<Vec<_>>()
                .into();
            state.db.add_musics(LIST_DEFAULT, &songs, false).unwrap();
            for page in 1..=3 {
                let start = Instant::now();
                let local = state.sources.search("song", "local", page).unwrap().0;
                let elapsed = start.elapsed();
                let start = Instant::now();
                let list = state
                    .db
                    .search_list_musics(LIST_DEFAULT, "song", page)
                    .unwrap();
                eprintln!(
                    "n={n} page={page} local={elapsed:?} list={:?}",
                    start.elapsed()
                );
                assert_eq!(
                    (local.total, local.list.len(), list.songs.len()),
                    (n, 30, 100)
                );
                assert_eq!(local.list[0].id, format!("s-{}", (page - 1) * 30));
                assert_eq!(list.songs[0].id, format!("s-{}", (page - 1) * 100));
            }
            state.settings.update(|s| s.auto_skip_on_error = false);
            let start = Instant::now();
            state.player.play_list(LIST_DEFAULT, songs.clone(), 0);
            let play = start.elapsed();
            state.player.stop();
            let before = state.player.queue_snapshot();
            let start = Instant::now();
            state
                .player
                .move_queue_item(before.key(QueueSection::Playlist, 5), 4)
                .unwrap();
            let moved = start.elapsed();
            let snapshot = state.player.queue_snapshot();
            let start = Instant::now();
            state
                .player
                .remove_queue_item(snapshot.key(QueueSection::Playlist, 4))
                .unwrap();
            eprintln!(
                "n={n} play={play:?} move={moved:?} remove={:?}",
                start.elapsed()
            );
            assert!(std::ptr::eq(&snapshot.songs[4], &songs[5]));
            assert_eq!(state.player.queue_len(), songs.len() - 1);
            state.player.shutdown();
        }
    }

    #[test]
    fn unreadable_download_queue_is_reported_by_scheduler_start() {
        let fixture = crate::test_support::TestDb::new();
        let state = app(&fixture);
        state
            .settings
            .update(|settings| settings.download_enable = true);
        let conn = rusqlite::Connection::open(fixture.dir.join("test.sqlite")).unwrap();
        conn.execute_batch("DROP TABLE download_list").unwrap();
        assert!(state.downloads.start_if_needed().is_err());
        state.player.shutdown();
    }

    #[test]
    fn shutdown_download_service_rejects_late_start_and_enqueue() {
        let fixture = crate::test_support::TestDb::new();
        let state = app(&fixture);
        state.downloads.stop();
        assert!(state.downloads.start_if_needed().is_err());
        assert!(state
            .downloads
            .enqueue(MusicInfo::default(), "list")
            .is_err());
        assert!(state.downloads.resume("missing").is_err());
        assert!(state.db.try_downloads().unwrap().is_empty());
        state.player.shutdown();
    }

    #[test]
    fn live_config_updates_do_not_rebuild_controls_and_export_uses_player_values() {
        let fixture = crate::test_support::TestDb::new();
        let state = app(&fixture);
        state.player.set_volume(0.25);
        state.update_settings(|settings| {
            settings.auto_skip_on_error = false;
            settings.proxy_enable = true;
            settings.proxy_host = "127.0.0.1".into();
            settings.proxy_port = "45678".into();
        });
        assert_eq!(state.settings_ui_epoch.load(Ordering::Relaxed), 0);
        assert_eq!(state.source_epoch.load(Ordering::Relaxed), 1);
        assert_eq!(
            state.sources.http().proxy_url().unwrap().as_deref(),
            Some("http://127.0.0.1:45678/")
        );
        assert_eq!(state.settings_snapshot().volume, 0.25);
        state.persist_now().unwrap();
        let saved = Settings::import_json(
            &std::fs::read_to_string(fixture.dir.join("settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(saved.volume, 0.25);
        assert!(!saved.auto_skip_on_error);
    }

    #[test]
    fn failed_import_save_is_reported_without_overwriting_external_changes() {
        let fixture = crate::test_support::TestDb::new();
        let state = app(&fixture);
        let external = Settings {
            volume: 0.7,
            ..Default::default()
        }
        .export_json()
        .unwrap();
        std::fs::write(fixture.dir.join("settings.json"), &external).unwrap();
        let imported = Settings {
            volume: 0.3,
            ..Default::default()
        };
        assert!(state.apply_settings(imported).is_err());
        assert_eq!(state.player.volume(), 0.3);
        assert!(state.persist_dirty.load(Ordering::Relaxed));
        assert_eq!(
            std::fs::read_to_string(fixture.dir.join("settings.json")).unwrap(),
            external
        );
    }

    #[test]
    fn enabling_downloads_starts_previously_waiting_jobs() {
        use crate::core::models::{DownloadStatus, DownloadTask, Quality};
        let fixture = crate::test_support::TestDb::new();
        let state = app(&fixture);
        state.update_settings(|settings| settings.download_enable = false);
        state
            .db
            .save_download(&DownloadTask {
                id: "waiting".into(),
                music: MusicInfo {
                    id: "missing-local-file".into(),
                    ..Default::default()
                },
                status: DownloadStatus::Waiting,
                status_text: String::new(),
                downloaded: 0,
                total: 0,
                quality: Quality::Q128k,
                save_path: fixture
                    .dir
                    .join("missing.mp3")
                    .to_string_lossy()
                    .into_owned(),
            })
            .unwrap();
        state.update_settings(|settings| settings.download_enable = true);
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while state.db.download_status("waiting") != Some(DownloadStatus::Error) {
            assert!(
                std::time::Instant::now() < deadline,
                "pending job was not processed"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        state.stop_download_worker();
        state.persist_now().unwrap();
    }

    #[test]
    fn failed_save_and_changes_during_save_keep_dirty_for_retry() {
        let dirty = AtomicBool::new(true);
        let serial = Mutex::new(());
        assert!(flush_if_dirty(&dirty, &serial, || anyhow::bail!("disk failure")).is_err());
        assert!(dirty.load(Ordering::Acquire));
        flush_if_dirty(&dirty, &serial, || {
            dirty.store(true, Ordering::Release);
            Ok(())
        })
        .unwrap();
        assert!(dirty.load(Ordering::Acquire));
        flush_if_dirty(&dirty, &serial, || Ok(())).unwrap();
        assert!(!dirty.load(Ordering::Acquire));
        flush_if_dirty(&dirty, &serial, || panic!("clean settings must not write")).unwrap();
    }

    #[test]
    fn concurrent_flushes_serialize_snapshot_and_write() {
        let dirty = AtomicBool::new(true);
        let serial = Mutex::new(());
        let active = std::sync::atomic::AtomicUsize::new(0);
        let count = std::sync::atomic::AtomicUsize::new(0);
        let barrier = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    barrier.wait();
                    dirty.store(true, Ordering::Release);
                    flush_if_dirty(&dirty, &serial, || {
                        assert_eq!(active.fetch_add(1, Ordering::SeqCst), 0);
                        std::thread::yield_now();
                        count.fetch_add(1, Ordering::SeqCst);
                        active.fetch_sub(1, Ordering::SeqCst);
                        Ok(())
                    })
                    .unwrap();
                });
            }
        });
        assert!(count.load(Ordering::SeqCst) > 0);
        assert!(!dirty.load(Ordering::Acquire));
    }

    #[test]
    fn filename_sanitizer_handles_unicode_reserved_names_and_truncation() {
        for raw in ["../CON", "..", "CON.txt", "NUL", "a:b/c\\d", "name. "] {
            let name = sanitize_path_segment(raw, "歌曲");
            assert!(!name.is_empty());
            assert!(!name.contains(['/', '\\', ':']));
            assert!(!name.ends_with(['.', ' ']));
        }
        assert_eq!(sanitize_path_segment("CON.txt", "歌曲"), "歌曲");
        assert!(sanitize_path_segment(&"歌".repeat(120), "歌曲").len() <= 200);
        let name = format!("{}.tail", "a".repeat(199));
        assert!(!sanitize_path_segment(&name, "歌曲").ends_with('.'));
        assert_eq!(crate::core::models::Quality::Wav.extension(), "wav");
    }

    #[test]
    fn endpoint_normalization_preserves_explicit_schemes_for_validation() {
        assert_eq!(normalize_endpoint(" EXAMPLE.com/ "), "http://EXAMPLE.com");
        assert_eq!(
            normalize_endpoint("HTTPS://example.com/"),
            "HTTPS://example.com"
        );
        assert_eq!(normalize_endpoint("ftp://example.com"), "ftp://example.com");
    }

    #[cfg(unix)]
    #[test]
    fn symlink_escape_does_not_create_directories_outside_download_root() {
        let fixture = std::env::temp_dir().join(format!("lx-path-{}", uuid::Uuid::new_v4()));
        let root = fixture.join("downloads");
        let outside = fixture.join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        assert!(prepare_download_dir(&root, &root.join("link/new")).is_err());
        assert!(!outside.join("new").exists());
        std::fs::remove_dir_all(fixture).unwrap();
    }
}
