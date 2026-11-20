use crate::core::db::Db;
use crate::player::download::DownloadWorker;
use crate::core::models::{DownloadTask, MusicInfo, OnlineSongList, Page, SettingTab};
use crate::player::Player;
use crate::core::settings::Settings;
use crate::source::SourceHub;
use crate::ui::bus::UiWake;
use parking_lot::Mutex;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

pub struct AppState {
    pub db: Arc<Db>,
    pub player: Arc<Player>,
    pub settings: Arc<Mutex<Settings>>,
    pub sources: Arc<SourceHub>,
    pub page: Mutex<Page>,
    pub setting_tab: Mutex<SettingTab>,
    pub current_list_id: Mutex<String>,
    pub search_source: Mutex<String>,
    pub search_type: Mutex<String>,
    pub search_text: Mutex<String>,
    /// Bumped when the user explicitly requests a search (toolbar, Enter, hot word).
    pub search_nonce: AtomicU64,
    /// 1-based page of the current search (server side paging, 30 results each).
    pub search_page: AtomicU32,
    pub songlist_source: Mutex<String>,
    pub songlist_sort: Mutex<String>,
    /// Empty = desktop「默认」; otherwise platform tag id / NetEase cat name.
    pub songlist_tag_id: Mutex<String>,
    pub selected_songlist: Mutex<Option<OnlineSongList>>,
    /// Where 「返回」from songlist detail should go (`Search` or `SongList`).
    pub songlist_return_page: Mutex<Page>,
    pub board_source: Mutex<String>,
    pub selected_board_id: Mutex<String>,
    pub download_tab: Mutex<String>,
    pub toast: Mutex<String>,
    /// Last `play_from_list` request, used to swallow the duplicate call that a
    /// single double-click can emit (row gesture + list activate).
    last_play_req: Mutex<Option<(std::time::Instant, String, usize)>>,
    /// Bumped when custom source / online backend config changes.
    pub source_epoch: AtomicU64,
    /// Bumped when settings UI should rebuild in place.
    pub settings_ui_epoch: AtomicU64,
    /// Coalesce frequent settings writes onto a short delay.
    persist_scheduled: AtomicBool,
    persist_dirty: AtomicBool,
    self_weak: Weak<AppState>,
    download_worker: Mutex<Option<DownloadWorker>>,
}

impl AppState {
    pub fn new() -> anyhow::Result<Arc<Self>> {
        let settings = Settings::load();
        let db = Arc::new(Db::open(crate::core::paths::db_path())?);
        let sources = Arc::new(SourceHub::new(db.clone()));
        if !settings.custom_source_endpoint.is_empty() {
            let _ = sources.set_endpoint(&settings.custom_source_endpoint);
        }
        let player = Player::new(db.clone(), sources.clone());
        player.set_volume(settings.volume);
        player.set_playback_rate(settings.playback_rate);
        player.set_mode(settings.play_mode);
        player.set_list_add_to_top(settings.list_add_location == "top");
        if settings.is_mute {
            player.toggle_mute();
        }
        Ok(Arc::new_cyclic(|weak| Self {
            current_list_id: Mutex::new(settings.last_list_id.clone()),
            search_source: Mutex::new(settings.last_search_source.clone()),
            search_type: Mutex::new(settings.last_search_type.clone()),
            songlist_source: Mutex::new(settings.last_songlist_source.clone()),
            songlist_sort: Mutex::new(settings.last_songlist_sort.clone()),
            songlist_tag_id: Mutex::new(String::new()),
            board_source: Mutex::new(settings.last_leaderboard_source.clone()),
            selected_board_id: Mutex::new(settings.last_leaderboard_id.clone()),
            db,
            player,
            sources,
            settings: Arc::new(Mutex::new(settings)),
            page: Mutex::new(Page::Search),
            setting_tab: Mutex::new(SettingTab::Basic),
            search_text: Mutex::new(String::new()),
            search_nonce: AtomicU64::new(0),
            search_page: AtomicU32::new(1),
            selected_songlist: Mutex::new(None),
            songlist_return_page: Mutex::new(Page::SongList),
            download_tab: Mutex::new("all".into()),
            toast: Mutex::new(String::new()),
            last_play_req: Mutex::new(None),
            source_epoch: AtomicU64::new(0),
            settings_ui_epoch: AtomicU64::new(0),
            persist_scheduled: AtomicBool::new(false),
            persist_dirty: AtomicBool::new(false),
            self_weak: weak.clone(),
            download_worker: Mutex::new(None),
        }))
    }

    pub fn goto_page(&self, page: Page) {
        *self.page.lock() = page;
        crate::ui::bus::emit(UiWake::Page);
    }

    /// Navigate to the search page and run a fresh query (supports re-search).
    pub fn request_search(&self) {
        self.search_nonce.fetch_add(1, Ordering::Relaxed);
        self.search_page.store(1, Ordering::Relaxed);
        self.goto_page(Page::Search);
        crate::ui::bus::emit(UiWake::Search);
    }

    pub fn bump_source_epoch(&self) {
        self.source_epoch.fetch_add(1, Ordering::Relaxed);
        crate::ui::bus::emit(UiWake::Search);
        crate::ui::bus::emit(UiWake::Data);
    }

    pub fn bump_settings_ui(&self) {
        self.settings_ui_epoch.fetch_add(1, Ordering::Relaxed);
        crate::ui::bus::emit(UiWake::Settings);
    }

    pub fn set_custom_source(&self, endpoint: &str) -> anyhow::Result<String> {
        let normalized = normalize_endpoint(endpoint);
        let previous = self.settings.lock().custom_source_endpoint.clone();
        self.sources.set_endpoint(&normalized)?;
        self.settings.lock().custom_source_endpoint = normalized.clone();
        // Saving an unchanged endpoint must not re-import and churn the id.
        if !normalized.is_empty() && normalized != previous {
            let _ = self.sources.import_user_api(&normalized, None);
        }
        self.persist();
        self.bump_source_epoch();
        self.bump_settings_ui();
        Ok(normalized)
    }

    pub fn remove_user_api(&self, id: &str) {
        let active_endpoint = self.settings.lock().custom_source_endpoint.clone();
        if let Some(api) = self.sources.remove_user_api(id) {
            if !api.is_js() && !api.endpoint.is_empty() && api.endpoint == active_endpoint {
                let _ = self.set_custom_source("");
            } else {
                self.bump_settings_ui();
            }
        }
    }

    pub fn toast(&self, msg: impl Into<String>) {
        *self.toast.lock() = msg.into();
        crate::ui::bus::emit(UiWake::Toast);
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
        let _ = std::thread::Builder::new()
            .name("lx-persist".into())
            .stack_size(crate::core::mem::WORKER_STACK)
            .spawn(move || {
                std::thread::sleep(Duration::from_millis(400));
                if let Some(state) = weak.upgrade() {
                    state.persist_scheduled.store(false, Ordering::Release);
                    if state.persist_dirty.swap(false, Ordering::AcqRel) {
                        state.flush_settings();
                    }
                    if state.persist_dirty.load(Ordering::Acquire) {
                        state.persist();
                    }
                }
            });
    }

    pub fn persist_now(&self) {
        self.persist_scheduled.store(false, Ordering::Release);
        self.persist_dirty.store(false, Ordering::Release);
        self.flush_settings();
    }

    /// Apply an imported settings snapshot to every runtime module before
    /// saving it. Using `persist()` here would let its debounced flush put
    /// stale Player/UI values back over the imported ones.
    pub fn apply_settings(&self, settings: Settings) {
        self.player.set_volume(settings.volume);
        self.player.set_playback_rate(settings.playback_rate);
        self.player.set_mode(settings.play_mode);
        if self.player.is_muted() != settings.is_mute {
            self.player.toggle_mute();
        }
        self.player
            .set_list_add_to_top(settings.list_add_location == "top");
        *self.current_list_id.lock() = settings.last_list_id.clone();
        *self.search_source.lock() = settings.last_search_source.clone();
        *self.search_type.lock() = settings.last_search_type.clone();
        *self.songlist_source.lock() = settings.last_songlist_source.clone();
        *self.songlist_sort.lock() = settings.last_songlist_sort.clone();
        *self.board_source.lock() = settings.last_leaderboard_source.clone();
        *self.selected_board_id.lock() = settings.last_leaderboard_id.clone();
        *self.settings.lock() = settings;
        self.persist_now();
        self.bump_settings_ui();
    }

    fn flush_settings(&self) {
        let mut s = self.settings.lock();
        s.volume = self.player.volume();
        s.playback_rate = self.player.playback_rate();
        s.play_mode = self.player.mode();
        s.is_mute = self.player.is_muted();
        s.last_list_id = self.current_list_id.lock().clone();
        s.last_search_source = self.search_source.lock().clone();
        s.last_search_type = self.search_type.lock().clone();
        s.last_songlist_source = self.songlist_source.lock().clone();
        s.last_songlist_sort = self.songlist_sort.lock().clone();
        s.last_leaderboard_source = self.board_source.lock().clone();
        s.last_leaderboard_id = self.selected_board_id.lock().clone();
        self.player.set_list_add_to_top(s.list_add_location == "top");
        s.save();
    }

    pub fn add_to_list(&self, list_id: &str, music: &MusicInfo) {
        let to_top = self.settings.lock().list_add_location == "top";
        if self.db.add_musics(list_id, std::slice::from_ref(music), to_top).is_ok() {
            self.toast(format!("已添加到 {}", list_label(list_id)));
        }
    }

    pub fn play_from_list(&self, list_id: &str, musics: Arc<[MusicInfo]>, index: usize) {
        // One double-click can reach us twice (the row's own gesture plus
        // GtkListView's activate). The second call tears down and re-resolves the
        // track, which made double-click feel like it did nothing.
        {
            let mut last = self.last_play_req.lock();
            if let Some((at, prev_list, prev_index)) = last.as_ref() {
                if prev_list == list_id
                    && *prev_index == index
                    && at.elapsed() < std::time::Duration::from_millis(500)
                {
                    return;
                }
            }
            *last = Some((std::time::Instant::now(), list_id.to_string(), index));
        }
        *self.current_list_id.lock() = list_id.to_string();
        self.player.play_list(list_id, musics, index);
    }

    pub fn enqueue_download(&self, music: MusicInfo) {
        let settings = self.settings.lock().clone();
        if !settings.download_enable {
            self.toast("下载未启用，请先在设置里打开");
            return;
        }
        // Remote metadata is sanitized *before* substitution so it can never
        // introduce a new path segment. Template separators (e.g. 歌手/歌名)
        // stay as explicit segments and are sanitized individually.
        let name = sanitize_path_segment(&music.name, "未知歌曲");
        let singer = sanitize_path_segment(&music.singer, "未知歌手");
        let template = settings
            .download_file_name
            .replace("歌名", &name)
            .replace("歌手", &singer);
        let root = std::path::PathBuf::from(&settings.download_save_path);
        let mut dir = root.clone();
        if settings.download_save_group {
            dir.push(sanitize_path_segment(self.current_list_id.lock().as_str(), "列表"));
        }
        let mut relative = std::path::PathBuf::new();
        for segment in template.split(|c| c == '/' || c == '\\') {
            if !segment.trim().is_empty() {
                relative.push(sanitize_path_segment(segment, "歌曲"));
            }
        }
        if relative.as_os_str().is_empty() {
            relative.push("歌曲");
        }
        let quality = settings.play_quality;
        let ext = match quality {
            crate::core::models::Quality::Flac | crate::core::models::Quality::Wav => "flac",
            _ => "mp3",
        };
        // Stable short hash keeps two different songs with the same title from
        // overwriting each other's file.
        let mut hasher = DefaultHasher::new();
        music.id.hash(&mut hasher);
        let tag = format!("{:08x}", hasher.finish() as u32);
        let stem = relative
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("歌曲");
        let file_name = format!("{stem}_{tag}.{ext}");
        // Materialize the directory then canonicalize so a symlink under the
        // download root cannot escape outside it.
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.toast(format!("无法创建下载目录: {e}"));
            return;
        }
        let Ok(root_can) = root.canonicalize() else {
            self.toast("下载根目录无效，已取消");
            return;
        };
        let Ok(dir_can) = dir.canonicalize() else {
            self.toast("下载路径无效，已取消");
            return;
        };
        if !dir_can.starts_with(&root_can) {
            self.toast("下载路径无效，已取消");
            return;
        }
        let path = dir_can.join(file_name);
        if settings.download_skip_exist && path.exists() {
            self.toast("文件已存在，已跳过");
            return;
        }
        if self.db.has_download_path(&path.to_string_lossy()) {
            self.toast("已在下载队列中");
            return;
        }
        let task = DownloadTask {
            id: uuid::Uuid::new_v4().to_string(),
            music,
            status: crate::core::models::DownloadStatus::Waiting,
            status_text: "等待下载".into(),
            downloaded: 0,
            total: 0,
            quality,
            save_path: path.to_string_lossy().into(),
        };
        let _ = self.db.save_download(&task);
        self.ensure_download_worker();
        self.toast("已加入下载队列，后台开始拉取");
    }

    pub fn ensure_download_worker(&self) {
        if !self.settings.lock().download_enable {
            return;
        }
        let mut slot = self.download_worker.lock();
        // A worker whose thread died must be recreated; keeping a dead `Some`
        // slot used to leave the queue stalled forever.
        if slot.as_ref().is_some_and(|w| w.is_alive()) {
            return;
        }
        *slot = Some(DownloadWorker::spawn(
            self.db.clone(),
            self.sources.clone(),
            self.settings.lock().download_max_num,
        ));
    }

    pub fn start_download_worker_if_needed(&self) {
        if !self.settings.lock().download_enable {
            return;
        }
        if self.db.has_pending_downloads() {
            self.ensure_download_worker();
        }
    }

    pub fn stop_download_worker(&self) {
        if let Some(worker) = self.download_worker.lock().take() {
            worker.stop();
        }
    }
}

pub fn list_label(id: &str) -> &'static str {
    match id {
        crate::core::models::LIST_DEFAULT => "试听与缓存",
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
    if !v.starts_with("http://") && !v.starts_with("https://") {
        v = format!("http://{v}");
    }
    v
}

/// Make one path segment safe on Windows and POSIX. Remote titles must never
/// be able to escape the configured download directory or produce an invalid
/// / reserved / over-long file name.
fn sanitize_path_segment(raw: &str, fallback: &str) -> String {
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
        "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    let cleaned: String = raw
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_end_matches(|c: char| c == '.' || c == ' ');
    let stem = trimmed.split('.').next().unwrap_or("").to_ascii_uppercase();
    let mut segment = if trimmed.is_empty() || RESERVED.contains(&stem.as_str()) {
        fallback.to_string()
    } else {
        trimmed.to_string()
    };
    if segment.chars().count() > 120 {
        segment = segment.chars().take(120).collect();
    }
    segment
}
