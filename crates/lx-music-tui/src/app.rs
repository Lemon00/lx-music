use crate::theme::{self, TuiTheme};
use crate::widgets::FxState;
use crossbeam_channel::Sender;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use lx_music_core::{
    application::state::AppState,
    core::{
        events::{DataEvent, Subscription},
        models::{
            is_builtin_list, Board, DownloadStatus, DownloadTask, MusicInfo, MusicPage,
            OnlineSongList, Playlist, Quality, Source, UserApiInfo,
        },
        worker,
    },
    player::PlayerEvent,
};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

mod radio;
#[cfg(test)]
mod tests;
mod tools;
use lx_music_core::application::commands::{CommandOutcome, ToolJobs, ToolPage, ToolRequest};
use lx_music_core::application::relink::Cancellation;
use lx_music_core::radio::models::{RadioCategory, RadioGroupSummary, RadioPage, SyncReport};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Search,
    Playlists,
    Leaderboard,
    SongList,
    Downloads,
    Lyrics,
    Settings,
    Radio,
}

impl Tab {
    pub const ALL: [Tab; 8] = [
        Tab::Search,
        Tab::Playlists,
        Tab::Leaderboard,
        Tab::SongList,
        Tab::Downloads,
        Tab::Lyrics,
        Tab::Settings,
        Tab::Radio,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Tab::Search => "1 搜索",
            Tab::Playlists => "2 歌单",
            Tab::Leaderboard => "3 榜单",
            Tab::SongList => "4 广场",
            Tab::Downloads => "5 下载",
            Tab::Lyrics => "6 歌词",
            Tab::Settings => "7 设置",
            Tab::Radio => "8 电台",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputMode {
    Normal,
    SearchQuery,
    PlaylistSearch,
    CreatePlaylist,
    RenamePlaylist,
    RadioSearch,
    RadioAddName,
    RadioAddUrl,
    RadioAddCountry,
    RadioAddTags,
    RadioAddIcon,
}

#[derive(Debug, Clone)]
pub enum Popup {
    None,
    Help,
    AddToPlaylist {
        music: Box<MusicInfo>,
        selected: usize,
    },
}

pub enum AsyncMsg {
    SourceChanged,
    LibraryLoaded {
        generation: u64,
        revision: u64,
        result: anyhow::Result<Vec<(Playlist, usize)>>,
    },
    HistoryCleared(anyhow::Result<()>),
    ToolsDone {
        generation: u64,
        result: anyhow::Result<ToolPage>,
    },
    ToolCommandDone {
        generation: u64,
        result: anyhow::Result<CommandOutcome>,
    },
    PlaylistSongsDone {
        gen: u64,
        result: anyhow::Result<MusicPage>,
    },
    SearchDone {
        gen: u64,
        result: anyhow::Result<(Vec<MusicInfo>, u32)>,
    },
    SearchSongListDone {
        gen: u64,
        result: anyhow::Result<Vec<OnlineSongList>>,
    },
    BoardsDone {
        gen: u64,
        source: Source,
        result: anyhow::Result<Vec<Board>>,
    },
    BoardSongsDone {
        gen: u64,
        board_id: String,
        result: anyhow::Result<Vec<MusicInfo>>,
    },
    SongListsDone {
        gen: u64,
        result: anyhow::Result<Vec<OnlineSongList>>,
    },
    SongListDetailDone {
        gen: u64,
        result: anyhow::Result<MusicPage>,
    },
    StateNotification,
    SeekDone {
        target: (u64, u64),
        success: bool,
    },
    SettingsChanged,
    LibraryChanged,
    DownloadsChanged,
    DownloadProgress {
        id: String,
        downloaded: u64,
        total: u64,
    },
    DownloadsLoaded {
        revision: u64,
        result: anyhow::Result<lx_music_core::core::db::DownloadList>,
    },
    RadioChanged,
    RadioLoaded {
        gen: u64,
        cat: RadioCategory,
        group: String,
        online: bool,
        groups: Vec<RadioGroupSummary>,
        result: Result<RadioPage, String>,
    },
    RadioSyncDone(Result<SyncReport, String>),
    Toast(String),
}

pub const SEARCH_SOURCES: &[Option<Source>] = &[
    Some(Source::Kw),
    Some(Source::Kg),
    Some(Source::Tx),
    Some(Source::Wy),
    Some(Source::Mg),
    None,
    Some(Source::Local),
    Some(Source::Custom),
];

const ONLINE_SOURCES: &[Source] = &[Source::Kw, Source::Kg, Source::Tx, Source::Wy, Source::Mg];
const QUALITIES: &[Quality] = &[Quality::Q128k, Quality::Q320k, Quality::Flac, Quality::Wav];

pub struct App {
    pub state: Arc<AppState>,
    pub playback_hint: Option<lx_music_core::source::PlaybackBlock>,
    cooldown_deadline: Option<Instant>,
    pub async_tx: Sender<AsyncMsg>,
    pub should_quit: bool,
    pub tab: Tab,
    pub input_mode: InputMode,
    pub input_buf: String,
    pub search_query: String,
    pub popup: Popup,
    pub tools: Option<tools::ToolState>,
    pub queue_view: Option<tools::QueueView>,
    tool_jobs: Arc<ToolJobs>,
    tool_generation: u64,
    tool_busy: bool,
    tool_cancel: Cancellation,
    pub tick: u64,
    seek_target: Option<(u64, u64)>,

    pub spectrum: [f32; 16],
    pub spectrum_peaks: [f32; 16],
    pub fx: FxState,
    // Session preference survives temporary policy suppression, including --no-fx.
    fx_requested: bool,
    pub toast: Option<(String, Instant)>,
    pub show_translation: bool,

    // Tab 1: Search
    pub search_source_idx: usize,
    pub search_is_songlist: bool,
    pub search_page: u32,
    pub search_total: u32,
    pub search_results: Vec<MusicInfo>,
    pub search_songlists: Vec<OnlineSongList>,
    pub search_selected: usize,
    pub search_loading: bool,
    pub search_gen: u64,
    pub search_history: Vec<String>,
    pub search_history_idx: usize,

    // Tab 2: Playlists
    pub playlists: Vec<(Playlist, usize)>,
    pub playlist_idx: usize,
    pub playlist_songs: Arc<[MusicInfo]>,
    library_generation: u64,
    library_loading: bool,
    requested_list: Option<String>,
    pub playlist_song_idx: usize,
    pub playlist_focus_right: bool,
    pub playlist_query: String,
    pub playlist_page: u32,
    pub playlist_has_more: bool,
    pub playlist_loading: bool,
    pub favorite_cache: std::cell::RefCell<FavoriteCache>,
    playlist_gen: Arc<AtomicU64>,
    playlist_loaded_id: Option<String>,

    // Tab 3: Leaderboard
    pub board_source_idx: usize,
    pub boards: Vec<Board>,
    pub board_idx: usize,
    pub board_songs: Vec<MusicInfo>,
    pub board_song_idx: usize,
    pub board_focus_right: bool,
    pub board_loading: bool,
    board_gen: Arc<AtomicU64>,

    // Tab 4: Online SongList
    pub songlist_source_idx: usize,
    pub songlists: Vec<OnlineSongList>,
    pub songlist_idx: usize,
    pub active_songlist: Option<OnlineSongList>,
    pub songlist_detail_songs: Arc<[MusicInfo]>,
    pub loaded_pages: lx_music_core::source::detail::LoadedPages,
    detail_cache: Arc<lx_music_core::source::detail::DetailCache>,
    appending: bool,
    pub songlist_detail_idx: usize,
    pub songlist_page: u32,
    pub songlist_requested_page: u32,
    pub songlist_has_more: bool,
    songlist_gen: Arc<AtomicU64>,
    songlist_from_search: bool,
    pub songlist_loading: bool,

    // Tab 5: Downloads
    pub downloads: Vec<DownloadTask>,
    pub download_idx: usize,
    download_revision: u64,
    next_download_poll: Instant,
    download_loading: bool,
    download_progress: Option<Subscription<DataEvent>>,
    download_running: std::collections::HashMap<String, usize>,
    download_pending: std::collections::HashMap<String, (u64, u64)>,

    // Tab 7: Settings
    pub settings_idx: usize,
    pub user_apis: Vec<UserApiInfo>,

    // Tab 8: Radio
    pub radio: radio::RadioState,
    radio_gen: Arc<AtomicU64>,

    pub lyric_fetched_for: Option<String>,
}

impl App {
    pub fn new(state: Arc<AppState>, async_tx: Sender<AsyncMsg>, no_fx: bool) -> Self {
        let lightweight = state.policy().lightweight;
        let (fx_requested, show_trans) = {
            let s = state.settings.read();
            (!no_fx && s.is_show_animation, s.is_show_lyric_translation)
        };
        let fx_on = fx_requested && !lightweight;
        state.player.set_visualization_enabled(fx_on);
        let tool_jobs = state.tool_jobs.clone();
        let mut app = Self {
            playback_hint: state.sources.playback_hint(),
            cooldown_deadline: state.sources.playback_cooldown_until(),
            state,
            async_tx,
            should_quit: false,
            tab: Tab::Playlists,
            input_mode: InputMode::Normal,
            input_buf: String::new(),
            search_query: String::new(),
            popup: Popup::None,
            tools: None,
            queue_view: None,
            tool_jobs,
            tool_generation: 0,
            tool_busy: false,
            tool_cancel: Cancellation::default(),
            tick: 0,
            seek_target: None,
            spectrum: [0.0; 16],
            spectrum_peaks: [0.0; 16],
            fx: FxState::with_enabled(fx_on),
            fx_requested,
            toast: None,
            show_translation: show_trans,
            search_source_idx: 0,
            search_is_songlist: false,
            search_page: 1,
            search_total: 0,
            search_results: Vec::new(),
            search_songlists: Vec::new(),
            search_selected: 0,
            search_loading: false,
            search_gen: 0,
            search_history: Vec::new(),
            search_history_idx: 0,
            playlists: Vec::new(),
            playlist_idx: 0,
            playlist_songs: Arc::from([]),
            library_generation: 0,
            library_loading: false,
            requested_list: None,
            playlist_song_idx: 0,
            playlist_focus_right: true,
            playlist_query: String::new(),
            playlist_page: 1,
            playlist_has_more: false,
            playlist_loading: false,
            favorite_cache: Default::default(),
            playlist_gen: Arc::new(AtomicU64::new(0)),
            playlist_loaded_id: None,
            board_source_idx: 0,
            boards: Vec::new(),
            board_idx: 0,
            board_songs: Vec::new(),
            board_song_idx: 0,
            board_focus_right: false,
            board_loading: false,
            board_gen: Arc::new(AtomicU64::new(0)),
            songlist_source_idx: 0,
            songlists: Vec::new(),
            songlist_idx: 0,
            active_songlist: None,
            songlist_detail_songs: Arc::from([]),
            loaded_pages: Default::default(),
            detail_cache: Default::default(),
            appending: false,
            songlist_detail_idx: 0,
            songlist_page: 1,
            songlist_requested_page: 1,
            songlist_has_more: false,
            songlist_gen: Arc::new(AtomicU64::new(0)),
            songlist_from_search: false,
            songlist_loading: false,
            downloads: Vec::new(),
            download_idx: 0,
            download_revision: 0,
            next_download_poll: Instant::now(),
            download_loading: false,
            download_progress: None,
            download_running: Default::default(),
            download_pending: Default::default(),
            settings_idx: 0,
            user_apis: Vec::new(),
            radio: radio::RadioState::default(),
            radio_gen: Arc::new(AtomicU64::new(0)),
            lyric_fetched_for: None,
        };
        app.refresh_history();
        app.refresh_user_apis();
        app.ensure_current_lyric_loaded();
        app.restore_startup_search();
        app.refresh_library();
        app
    }

    fn restore_startup_search(&mut self) {
        if self.state.navigation.search_nonce.load(Ordering::Relaxed) == 0 {
            return;
        }
        self.search_query = self.state.navigation.search_text.lock().clone();
        let source = self.state.navigation.search_source.lock().clone();
        self.search_source_idx = SEARCH_SOURCES
            .iter()
            .position(|candidate| candidate.map(Source::id).unwrap_or("all") == source)
            .unwrap_or_else(|| SEARCH_SOURCES.iter().position(Option::is_none).unwrap());
        self.search_is_songlist = *self.state.navigation.search_type.lock() == "songlist";
        self.tab = Tab::Search;
        self.run_search(self.search_query.clone());
    }

    pub fn ensure_current_lyric_loaded(&mut self) {
        let Some(music) = self.state.player.current() else {
            return;
        };
        if !self.state.player.lyric().lyric.is_empty() {
            self.lyric_fetched_for = Some(music.id.clone());
            return;
        }
        // Active playback/loading already fetches lyrics inside Player::load_at_locked.
        if self.state.player.is_playing()
            || self.state.player.is_loaded()
            || self.state.player.is_loading()
        {
            return;
        }
        if self.lyric_fetched_for.as_deref() == Some(music.id.as_str()) {
            return;
        }
        self.lyric_fetched_for = Some(music.id.clone());
        self.state.player.reload_lyric(&music.id);
    }

    pub fn theme(&self) -> &'static TuiTheme {
        let id = self.state.settings.read().theme_id.clone();
        theme::by_id(&id)
    }

    pub fn cycle_theme(&mut self, forward: bool) {
        let cur = self.state.settings.read().theme_id.clone();
        let next = if forward {
            theme::next_theme_id(&cur)
        } else {
            theme::prev_theme_id(&cur)
        };
        self.state
            .update_settings(|s| s.theme_id = next.id.to_string());
        self.show_toast(format!("主题已切换: {}", next.name));
    }

    pub fn toggle_fx(&mut self) {
        if self.state.policy().lightweight {
            self.fx.fx_enabled = false;
            self.state.player.set_visualization_enabled(false);
            self.show_toast("轻量模式下已禁用频谱特效");
            return;
        }
        let next = !self.fx.fx_enabled;
        self.fx_requested = next;
        self.fx.fx_enabled = next;
        self.state.player.set_visualization_enabled(next);
        self.state.update_settings(|s| s.is_show_animation = next);
        self.show_toast(if next {
            "已开启界面特效"
        } else {
            "已关闭界面特效"
        });
    }

    pub fn show_toast(&mut self, msg: impl Into<String>) {
        let text = msg.into();
        if !text.is_empty() {
            self.toast = Some((text, Instant::now()));
        }
    }

    pub fn on_tick(&mut self) {
        if self
            .cooldown_deadline
            .is_some_and(|deadline| deadline <= Instant::now())
        {
            self.on_async(AsyncMsg::SourceChanged);
        }
        if self.tab == Tab::Downloads && Instant::now() >= self.next_download_poll {
            self.next_download_poll = Instant::now() + Duration::from_secs(2);
            self.state.poll_visible_downloads();
            self.refresh_downloads();
        }
        self.tick = self.tick.wrapping_add(1);
        let playing = self.state.player.is_playing();
        if self.fx.fx_enabled {
            self.state.player.tick_spectrum();
            for (i, sample) in self.state.player.spectrum().into_iter().enumerate() {
                self.spectrum[i] = self.spectrum[i] * 0.45 + sample * 0.55;
                if self.spectrum[i] >= self.spectrum_peaks[i] {
                    self.spectrum_peaks[i] = self.spectrum[i];
                } else {
                    self.spectrum_peaks[i] = (self.spectrum_peaks[i] - 0.025).max(0.0);
                }
                // Exponential decay never reaches zero by itself. Stop idle
                // animation once both the bar and its peak are imperceptible.
                if !playing && self.spectrum[i].max(self.spectrum_peaks[i]) < 0.001 {
                    self.spectrum[i] = 0.0;
                    self.spectrum_peaks[i] = 0.0;
                }
            }
        } else {
            self.spectrum = [0.0; 16];
            self.spectrum_peaks = [0.0; 16];
        }
        self.fx.update(&self.spectrum, playing);
        if let Some((_, at)) = &self.toast {
            if at.elapsed() >= Duration::from_secs(3) {
                self.toast = None;
            }
        }
    }

    /// No periodic redraw when idle. Keep animation and lyric timing while
    /// playing, and use a single deadline to dismiss transient notifications.
    pub fn next_redraw(&self, last_tick: Instant, now: Instant) -> Option<Duration> {
        let playing = self.state.player.is_playing();
        let settling = self.fx.fx_enabled
            && self
                .spectrum
                .iter()
                .chain(&self.spectrum_peaks)
                .any(|v| *v > 0.0);
        let loading = self.state.player.is_loading()
            || (self.tab == Tab::Playlists && (self.playlist_loading || self.library_loading))
            || (self.tab == Tab::Search && self.search_loading)
            || (self.tab == Tab::Leaderboard && self.board_loading)
            || (self.tab == Tab::SongList && self.songlist_loading)
            || (self.tab == Tab::Radio && (self.radio.loading || self.radio.syncing));
        let interval = if loading || settling || (playing && self.fx.fx_enabled) {
            Some(Duration::from_millis(65))
        } else if playing {
            Some(Duration::from_millis(self.playing_redraw_ms()))
        } else {
            None
        };
        let frame = interval.map(|interval| last_tick + interval);
        let toast = self
            .toast
            .as_ref()
            .map(|(_, at)| *at + Duration::from_secs(3));
        frame
            .into_iter()
            .chain(toast)
            .chain(self.cooldown_deadline)
            .chain((self.tab == Tab::Downloads).then_some(self.next_download_poll))
            .min()
            .map(|at| at.saturating_duration_since(now))
    }

    pub(crate) fn playing_redraw_ms(&self) -> u64 {
        let policy = self.state.policy();
        if policy.lightweight {
            policy.ui_tick_ms
        } else if self.tab == Tab::Lyrics {
            200
        } else {
            1000
        }
    }

    pub fn on_player_event(&mut self, ev: PlayerEvent) {
        if matches!(
            ev,
            PlayerEvent::QueueChange | PlayerEvent::PlaybackStateChanged
        ) {
            if let Some(view) = self.queue_view.as_mut() {
                view.snapshot = self.state.player.queue_snapshot();
                let len = match view.section {
                    lx_music_core::player::queue::QueueSection::Later => view.snapshot.later.len(),
                    _ => view.snapshot.songs.len(),
                };
                view.selected = view.selected.min(len.saturating_sub(1));
            }
        }
        match ev {
            PlayerEvent::PlaybackBlocked(block) => {
                self.show_toast(format!("{block} · Ctrl+K → F4"))
            }
            PlayerEvent::RelinkRequired => {
                self.show_toast("本地文件内容已变化，请重新定位 · Ctrl+K → F5")
            }
            PlayerEvent::LoadFailed => {
                self.show_toast("播放加载失败，请检查音源或网络");
            }
            PlayerEvent::TrackChange(_) => {
                self.ensure_current_lyric_loaded();
            }
            _ => {}
        }
    }

    pub fn on_async(&mut self, msg: AsyncMsg) {
        match msg {
            AsyncMsg::LibraryLoaded {
                generation,
                revision,
                result,
            } => {
                if generation != self.library_generation || self.tab != Tab::Playlists {
                    return;
                }
                self.library_loading = false;
                if revision != self.state.db.revision() {
                    self.refresh_library();
                    return;
                }
                match result {
                    Ok(lists) => self.install_library(lists),
                    Err(error) => self.show_toast(format!("读取歌单列表失败: {error}")),
                }
            }
            AsyncMsg::HistoryCleared(result) => match result {
                Ok(()) => {
                    self.search_history.clear();
                    self.search_history_idx = 0;
                    self.refresh_history();
                    self.show_toast("已清空搜索历史");
                }
                Err(error) => self.show_toast(format!("清空失败: {error}")),
            },
            AsyncMsg::ToolsDone { generation, result } => self.on_tools_done(generation, result),
            AsyncMsg::ToolCommandDone { generation, result } => {
                self.on_tool_command_done(generation, result)
            }
            AsyncMsg::PlaylistSongsDone { gen, result } => {
                if gen != self.playlist_gen.load(Ordering::Relaxed) {
                    return;
                }
                self.playlist_loading = false;
                match result {
                    Ok(page) => {
                        if page.songs.is_empty() && self.playlist_page > 1 {
                            // Deleting the last result on a page reveals the
                            // previous page rather than stranding navigation.
                            self.playlist_page -= 1;
                            self.refresh_playlist_songs();
                            return;
                        }
                        self.playlist_songs = page.songs.into();
                        self.playlist_has_more = page.has_more;
                        self.playlist_song_idx = self
                            .playlist_song_idx
                            .min(self.playlist_songs.len().saturating_sub(1));
                    }
                    Err(error) => self.show_toast(format!("读取歌单失败: {error}")),
                }
            }
            AsyncMsg::SearchDone { gen, result } => {
                if gen != self.search_gen {
                    return;
                }
                self.search_loading = false;
                self.refresh_history();
                match result {
                    Ok((list, total)) => {
                        self.search_results = list;
                        self.search_total = total;
                        self.search_selected = 0;
                    }
                    Err(e) => self.show_toast(format!("搜索失败: {e}")),
                }
            }
            AsyncMsg::SearchSongListDone { gen, result } => {
                if gen != self.search_gen {
                    return;
                }
                self.search_loading = false;
                self.refresh_history();
                match result {
                    Ok(lists) => {
                        self.search_total = lists.len() as u32;
                        self.search_songlists = lists;
                        self.search_selected = 0;
                    }
                    Err(e) => self.show_toast(format!("歌单搜索失败: {e}")),
                }
            }
            AsyncMsg::BoardsDone {
                gen,
                source,
                result,
            } => {
                if gen != self.board_gen.load(Ordering::Relaxed)
                    || source != ONLINE_SOURCES[self.board_source_idx]
                {
                    return;
                }
                self.board_loading = false;
                match result {
                    Ok(boards) => {
                        self.boards = boards;
                        self.board_idx = 0;
                        self.board_songs.clear();
                        if let Some(first) = self.boards.first().cloned() {
                            self.fetch_board_songs(first);
                        }
                    }
                    Err(e) => self.show_toast(format!("获取榜单失败: {e}")),
                }
            }
            AsyncMsg::BoardSongsDone {
                gen,
                board_id,
                result,
            } => {
                if gen != self.board_gen.load(Ordering::Relaxed)
                    || self.boards.get(self.board_idx).map(|b| &b.id) != Some(&board_id)
                {
                    return;
                }
                self.board_loading = false;
                match result {
                    Ok(songs) => {
                        self.board_songs = songs;
                        self.board_song_idx = 0;
                    }
                    Err(e) => self.show_toast(format!("获取榜单歌曲失败: {e}")),
                }
            }
            AsyncMsg::SongListsDone { gen, result } => {
                if gen != self.songlist_gen.load(Ordering::Relaxed)
                    || self.active_songlist.is_some()
                {
                    return;
                }
                self.songlist_loading = false;
                match result {
                    Ok(lists) => {
                        self.songlists = lists;
                        self.songlist_idx = 0;
                    }
                    Err(e) => self.show_toast(format!("获取歌单广场失败: {e}")),
                }
            }
            AsyncMsg::SongListDetailDone { gen, result } => {
                if gen != self.songlist_gen.load(Ordering::Relaxed)
                    || self.active_songlist.is_none()
                {
                    return;
                }
                self.songlist_loading = false;
                // Empty filtered pages still have a real page number. Only an
                // explicitly terminal page closes forward navigation. Keep the
                // visible selection when probing beyond the last playable page.
                if result
                    .as_ref()
                    .is_ok_and(|p| p.songs.is_empty() && !p.has_more)
                    && self.songlist_requested_page > self.songlist_page
                {
                    self.loaded_pages.finish_at(self.songlist_requested_page);
                    if self.songlist_requested_page == self.songlist_page + 1 {
                        self.songlist_has_more = false;
                    }
                    self.appending = false;
                    self.songlist_requested_page = self.songlist_page;
                    self.show_toast("已到末页，已保留当前页");
                    return;
                }
                if self.appending {
                    if result.as_ref().is_ok_and(|p| p.songs.is_empty()) {
                        self.detail_cache = Default::default();
                        self.show_toast("该页没有可用歌曲，已保留歌曲；r 重试或 PageDown 手动翻页");
                        return;
                    }
                    match result.and_then(|page| {
                        self.loaded_pages
                            .append(self.songlist_requested_page, page)
                            .inspect_err(|_| self.detail_cache = Default::default())
                    }) {
                        Ok(()) => {
                            self.appending = false;
                            self.songlist_requested_page = self.songlist_page;
                            self.show_toast(format!(
                                "已加载 {} 首 · g 播放已加载",
                                self.loaded_pages.count()
                            ));
                        }
                        Err(_) => self.show_toast("追加失败或页面重复，已保留歌曲；r 重试"),
                    }
                    return;
                }
                match result {
                    Ok(page) => {
                        self.songlist_page = self.songlist_requested_page;
                        self.songlist_has_more = page.has_more && self.songlist_page < 100_000;
                        self.songlist_detail_songs = page.songs.into();
                        self.loaded_pages = lx_music_core::source::detail::LoadedPages::start(
                            self.songlist_page,
                            self.songlist_detail_songs.clone(),
                            self.songlist_has_more,
                        );
                        self.songlist_detail_idx = 0;
                    }
                    Err(e) => self.show_toast(format!("获取歌单详情失败: {e}")),
                }
            }
            AsyncMsg::SeekDone { target, success } => {
                if let Some(latest) = self.seek_target.take() {
                    if latest != target {
                        self.start_seek(latest);
                    } else if !success
                        && self
                            .state
                            .player
                            .current_request()
                            .is_some_and(|(_, gen)| gen == target.0)
                    {
                        self.show_toast("当前歌曲无法跳转");
                    }
                }
            }
            AsyncMsg::StateNotification => {
                let latest = self.state.toast.lock().clone();
                if !latest.is_empty() {
                    self.show_toast(latest);
                }
            }
            AsyncMsg::SourceChanged => {
                self.playback_hint = self.state.sources.playback_hint();
                self.cooldown_deadline = self.state.sources.playback_cooldown_until();
            }
            AsyncMsg::LibraryChanged => self.refresh_library(),
            AsyncMsg::SettingsChanged => {
                self.show_translation = self.state.settings.read().is_show_lyric_translation;
                let enabled = self.fx_requested && !self.state.policy().lightweight;
                self.fx.fx_enabled = enabled;
                self.state.player.set_visualization_enabled(enabled);
                if !enabled {
                    self.spectrum = [0.0; 16];
                    self.spectrum_peaks = [0.0; 16];
                }
            }
            AsyncMsg::DownloadsChanged => {
                if self.tab == Tab::Downloads {
                    self.refresh_downloads();
                }
            }
            AsyncMsg::DownloadProgress {
                id,
                downloaded,
                total,
            } => {
                if self.download_loading {
                    self.download_pending
                        .insert(id.clone(), (downloaded, total));
                }
                if let Some(&index) = self.download_running.get(&id) {
                    let task = &mut self.downloads[index];
                    task.downloaded = downloaded;
                    task.total = total;
                }
            }
            AsyncMsg::DownloadsLoaded { revision, result } => {
                self.install_downloads(revision, result)
            }
            AsyncMsg::RadioChanged => {
                self.radio.syncing = self.state.radio.sync_progress().active;
                if self.tab == Tab::Radio
                    && !self.radio.online
                    && self.state.radio.revision() != self.radio.last_revision
                {
                    self.refresh_radio();
                }
            }
            AsyncMsg::RadioLoaded {
                gen,
                cat,
                group,
                online,
                groups,
                result,
            } => self.on_radio_loaded(gen, cat, group, online, groups, result),
            AsyncMsg::RadioSyncDone(result) => {
                self.radio.syncing = false;
                match result {
                    Ok(report) => {
                        self.show_toast(format!(
                            "电台同步完成: {} 台 (国内 {} / 国外 {})",
                            report.unique, report.domestic, report.foreign
                        ));
                        self.refresh_radio();
                    }
                    Err(e) => self.show_toast(format!("同步失败: {e}")),
                }
            }
            AsyncMsg::Toast(msg) => self.show_toast(msg),
        }
    }

    pub fn refresh_library(&mut self) {
        if self.tab != Tab::Playlists || self.library_loading {
            return;
        }
        let db = self.state.db.clone();
        let tx = self.async_tx.clone();
        self.library_generation = self.library_generation.wrapping_add(1);
        let generation = self.library_generation;
        let revision = db.revision();
        self.library_loading = worker::spawn_work(move || {
            let _ = tx.send(AsyncMsg::LibraryLoaded {
                generation,
                revision,
                result: db.lists_with_counts(),
            });
        });
        if !self.library_loading {
            self.show_toast("后台任务繁忙，请稍后重试");
        }
    }

    fn install_library(&mut self, lists: Vec<(Playlist, usize)>) {
        // Preserve the selected list when a preceding list is removed.
        let requested = self.requested_list.take();
        let selected = requested
            .as_ref()
            .or_else(|| self.playlists.get(self.playlist_idx).map(|(pl, _)| &pl.id));
        if let Some(index) = selected.and_then(|id| lists.iter().position(|(pl, _)| &pl.id == id)) {
            self.playlist_idx = index;
        }
        self.playlists = lists;
        if self.playlist_idx >= self.playlists.len() {
            self.playlist_idx = self.playlists.len().saturating_sub(1);
        }
        self.refresh_playlist_songs();
    }

    fn refresh_playlist_songs(&mut self) {
        let list_id = self
            .playlists
            .get(self.playlist_idx)
            .map(|(pl, _)| pl.id.clone());
        if list_id != self.playlist_loaded_id {
            self.playlist_query.clear();
            self.playlist_page = 1;
            self.playlist_song_idx = 0;
            self.playlist_loaded_id = list_id.clone();
        }
        let gen = self
            .playlist_gen
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);
        self.playlist_has_more = false;
        // Release the previous result and disable actions until the new view
        // arrives, so switching lists cannot act on songs from the old list.
        self.playlist_songs = Arc::from([]);
        self.playlist_loading = list_id.is_some();
        let Some(list_id) = list_id else {
            return;
        };
        let generation = self.playlist_gen.clone();
        let query = self.playlist_query.clone();
        let page = self.playlist_page;
        let db = self.state.db.clone();
        let tx = self.async_tx.clone();
        if !worker::spawn_urgent(move || {
            if generation.load(Ordering::Relaxed) != gen {
                return;
            }
            let result = if query.is_empty() {
                // Preserve whole-playlist playback outside search mode.
                db.list_musics(&list_id).map(|songs| MusicPage {
                    songs,
                    has_more: false,
                })
            } else {
                db.search_list_musics(&list_id, &query, page)
            };
            if generation.load(Ordering::Relaxed) == gen {
                let _ = tx.send(AsyncMsg::PlaylistSongsDone { gen, result });
            }
        }) {
            self.playlist_loading = false;
            self.show_toast("后台任务繁忙，请稍后重试");
        }
    }

    fn begin_search(&mut self) {
        if self.tab == Tab::Playlists {
            self.playlist_focus_right = true;
            self.input_buf = self.playlist_query.clone();
            self.input_mode = InputMode::PlaylistSearch;
        } else if self.tab == Tab::Radio {
            self.radio.focus_right = true;
            self.input_buf = self.radio.query.clone();
            self.input_mode = InputMode::RadioSearch;
        } else {
            self.switch_tab(Tab::Search);
            self.input_buf = self.search_query.clone();
            self.input_mode = InputMode::SearchQuery;
        }
    }

    pub fn refresh_downloads(&mut self) {
        let revision = self.state.db.download_revision();
        if self.download_loading || revision == self.download_revision {
            return;
        }
        let db = self.state.db.clone();
        let tx = self.async_tx.clone();
        self.download_pending.clear();
        self.download_loading = worker::spawn_work(move || {
            let _ = tx.send(AsyncMsg::DownloadsLoaded {
                revision,
                result: db.download_list(),
            });
        });
        if !self.download_loading {
            self.show_toast("后台任务繁忙，请稍后重试");
        }
    }

    fn install_downloads(
        &mut self,
        revision: u64,
        result: anyhow::Result<lx_music_core::core::db::DownloadList>,
    ) {
        self.download_loading = false;
        let list = match result {
            Ok(list) => list,
            Err(error) => {
                self.show_toast(format!("读取下载失败: {error}"));
                return;
            }
        };
        if list.skipped > 0 {
            self.show_toast(format!("已跳过 {} 条损坏的下载记录", list.skipped));
        }
        self.download_revision = revision;
        self.download_running.clear();
        self.downloads = list.tasks;
        for (i, task) in self
            .downloads
            .iter_mut()
            .enumerate()
            .filter(|(_, t)| t.status == DownloadStatus::Run)
        {
            self.download_running.insert(task.id.clone(), i);
            if let Some(&(downloaded, total)) = self.download_pending.get(&task.id) {
                task.downloaded = downloaded;
                task.total = total;
            }
        }
        self.download_pending.clear();
        if self.download_idx >= self.downloads.len() {
            self.download_idx = self.downloads.len().saturating_sub(1);
        }
        if self.tab == Tab::Downloads {
            self.refresh_downloads();
        }
    }

    pub fn refresh_history(&mut self) {
        match self.state.db.try_history(12) {
            Ok(Some(history)) => self.search_history = history,
            Ok(None) => {}
            Err(error) => self.show_toast(format!("读取搜索历史失败: {error}")),
        }
        if self.search_history_idx >= self.search_history.len() {
            self.search_history_idx = self.search_history.len().saturating_sub(1);
        }
    }

    pub fn refresh_user_apis(&mut self) {
        self.user_apis = self.state.sources.user_apis().unwrap_or_default();
        let total = 10 + self.user_apis.len();
        if self.settings_idx >= total {
            self.settings_idx = total.saturating_sub(1);
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.should_quit = true;
            return;
        }

        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('k') {
            self.open_tools(ToolRequest::Palette(String::new()));
            return;
        }
        if self.tools.is_some() {
            self.handle_tools_key(key);
            return;
        }
        if self.queue_view.is_some() {
            self.handle_queue_key(key);
            return;
        }
        if self.input_mode != InputMode::Normal {
            self.handle_input_key(key);
            return;
        }

        if !matches!(self.popup, Popup::None) {
            self.handle_popup_key(key);
            return;
        }

        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('f') {
            self.begin_search();
            return;
        }

        match key.code {
            KeyCode::Char('q') => self.should_quit = true,
            KeyCode::Char('?') => self.popup = Popup::Help,
            KeyCode::Char('1') => self.switch_tab(Tab::Search),
            KeyCode::Char('2') => self.switch_tab(Tab::Playlists),
            KeyCode::Char('3') => self.switch_tab(Tab::Leaderboard),
            KeyCode::Char('4') => self.switch_tab(Tab::SongList),
            KeyCode::Char('5') => self.switch_tab(Tab::Downloads),
            KeyCode::Char('6') => self.switch_tab(Tab::Lyrics),
            KeyCode::Char('7') => self.switch_tab(Tab::Settings),
            KeyCode::Char('8') => self.switch_tab(Tab::Radio),
            KeyCode::Char(' ') => self.state.player.toggle(),
            KeyCode::Char('>') | KeyCode::Char('N') => self.state.player.next(),
            KeyCode::Char('<') | KeyCode::Char('P') => self.state.player.prev(),
            KeyCode::Left | KeyCode::Right if self.tab != Tab::Settings => {
                let player = &self.state.player;
                let Some((_, generation)) = player.current_request() else {
                    return;
                };
                let base = self
                    .seek_target
                    .filter(|&(gen, _)| gen == generation)
                    .map(|(_, pos)| pos)
                    .unwrap_or_else(|| player.position_ms());
                let pos = if key.code == KeyCode::Right {
                    base.saturating_add(5000)
                } else {
                    base.saturating_sub(5000)
                };
                let duration = player.duration_ms();
                let target = (
                    generation,
                    if duration == 0 {
                        pos
                    } else {
                        pos.min(duration)
                    },
                );
                if self.seek_target.is_some() {
                    self.seek_target = Some(target);
                } else {
                    self.start_seek(target);
                }
            }
            KeyCode::Char('+') | KeyCode::Char('=') => {
                let v = (self.state.player.volume() + 0.05).min(1.0);
                self.state.player.set_volume(v);
                self.state.persist();
                self.show_toast(format!("音量: {}%", (v * 100.0).round() as u32));
            }
            KeyCode::Char('-') => {
                let v = (self.state.player.volume() - 0.05).max(0.0);
                self.state.player.set_volume(v);
                self.state.persist();
                self.show_toast(format!("音量: {}%", (v * 100.0).round() as u32));
            }
            KeyCode::Char('m') => {
                let mode = self.state.player.cycle_mode();
                self.state.persist();
                self.show_toast(format!("播放模式: {}", mode.label()));
            }
            KeyCode::Char('M') => {
                self.state.player.toggle_mute();
                self.state.persist();
                let label = if self.state.player.is_muted() {
                    "已静音"
                } else {
                    "取消静音"
                };
                self.show_toast(label);
            }
            KeyCode::Char('L') => {
                self.open_queue();
            }
            KeyCode::Char('v') => {
                self.fx.viz_mode = self.fx.viz_mode.next();
                self.show_toast(format!("频谱模式: {}", self.fx.viz_mode.label()));
            }
            KeyCode::Char('e') => self.toggle_fx(),
            KeyCode::Char('C') => self.cycle_theme(true),
            KeyCode::Char('/') => self.begin_search(),
            _ => self.handle_tab_key(key),
        }
    }

    fn start_seek(&mut self, target: (u64, u64)) {
        let player = self.state.player.clone();
        let tx = self.async_tx.clone();
        if worker::spawn_urgent(move || {
            let success = player.seek_generation(target.1, target.0);
            let _ = tx.send(AsyncMsg::SeekDone { target, success });
        }) {
            self.seek_target = Some(target);
        } else {
            self.show_toast("后台任务繁忙，请稍后重试");
        }
    }

    fn switch_tab(&mut self, tab: Tab) {
        if self.tab == Tab::Playlists && tab != self.tab {
            self.library_generation = self.library_generation.wrapping_add(1);
            self.library_loading = false;
            self.requested_list = None;
            self.playlist_gen.fetch_add(1, Ordering::Relaxed);
            self.playlist_loading = false;
        }
        if tab != Tab::Downloads {
            self.download_progress = None;
        }
        if self.tab == Tab::SongList && tab != self.tab && self.songlist_loading {
            self.cancel_songlist_load();
            if self.songlist_detail_songs.is_empty() {
                self.active_songlist = None;
            }
        }
        self.tab = tab;
        match tab {
            Tab::Leaderboard if self.boards.is_empty() => self.fetch_boards(),
            Tab::SongList
                if self.active_songlist.is_none()
                    && !self.songlist_loading
                    && self.songlists.is_empty() =>
            {
                self.fetch_songlists()
            }
            Tab::Downloads => {
                let tx = self.async_tx.clone();
                self.download_progress = Some(self.state.db.subscribe(move |event| {
                    if let DataEvent::DownloadProgress {
                        id,
                        downloaded,
                        total,
                    } = event
                    {
                        let _ = tx.send(AsyncMsg::DownloadProgress {
                            id,
                            downloaded,
                            total,
                        });
                    }
                }));
                // A second frontend has its own revision counter and event bus.
                self.next_download_poll = Instant::now() + Duration::from_secs(2);
                self.state.poll_visible_downloads();
                self.download_revision = 0;
                self.refresh_downloads();
            }
            Tab::Settings => self.refresh_user_apis(),
            Tab::Playlists => self.refresh_library(),
            Tab::Radio => self.refresh_radio(),
            _ => {}
        }
    }

    fn handle_input_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.radio.draft = Default::default();
                self.input_mode = InputMode::Normal;
            }
            KeyCode::Enter => {
                let text = self.input_buf.trim().to_string();
                let mode = self.input_mode;
                self.input_mode = InputMode::Normal;
                match mode {
                    InputMode::PlaylistSearch => {
                        self.playlist_query = text;
                        self.playlist_page = 1;
                        self.playlist_song_idx = 0;
                        self.refresh_playlist_songs();
                    }
                    InputMode::SearchQuery => {
                        self.search_query = text.clone();
                        self.search_page = 1;
                        self.run_search(text);
                    }
                    InputMode::CreatePlaylist => {
                        if !text.is_empty() {
                            let id = format!("user_{}_{}", uuid_like_id(), self.playlists.len());
                            let pos = self.playlists.len() as i64;
                            let pl = Playlist {
                                id,
                                name: text.clone(),
                                source: None,
                                source_list_id: None,
                                position: pos,
                            };
                            match self.state.db.add_list(&pl) {
                                Ok(()) => {
                                    self.refresh_library();
                                    self.show_toast(format!("已创建歌单: {text}"));
                                }
                                Err(e) => self.show_toast(format!("创建失败: {e}")),
                            }
                        }
                    }
                    InputMode::RenamePlaylist => {
                        if !text.is_empty() {
                            if let Some((pl, _)) = self.playlists.get(self.playlist_idx) {
                                let id = pl.id.clone();
                                match self.state.db.rename_list(&id, &text) {
                                    Ok(()) => {
                                        self.refresh_library();
                                        self.show_toast(format!("已重命名为: {text}"));
                                    }
                                    Err(e) => self.show_toast(format!("重命名失败: {e}")),
                                }
                            }
                        }
                    }
                    InputMode::RadioSearch => {
                        self.radio.query = text;
                        self.radio.page = 1;
                        self.radio.station_idx = 0;
                        self.refresh_radio();
                    }
                    InputMode::RadioAddName | InputMode::RadioAddUrl if text.is_empty() => {
                        self.input_mode = mode;
                        self.show_toast("电台名称和流媒体地址不能为空");
                    }
                    InputMode::RadioAddName => {
                        self.radio.draft.name = text;
                        self.input_buf.clear();
                        self.input_mode = InputMode::RadioAddUrl;
                    }
                    InputMode::RadioAddUrl => {
                        self.radio.draft.url = text;
                        self.input_buf.clear();
                        self.input_mode = InputMode::RadioAddCountry;
                    }
                    InputMode::RadioAddCountry => {
                        self.radio.draft.country = text;
                        self.input_buf.clear();
                        self.input_mode = InputMode::RadioAddTags;
                    }
                    InputMode::RadioAddTags => {
                        self.radio.draft.tags = text;
                        self.input_buf.clear();
                        self.input_mode = InputMode::RadioAddIcon;
                    }
                    InputMode::RadioAddIcon => {
                        self.radio.draft.favicon = text;
                        self.input_buf.clear();
                        self.submit_custom_radio();
                    }
                    InputMode::Normal => {}
                }
            }
            KeyCode::Backspace => {
                self.input_buf.pop();
            }
            KeyCode::Char(c)
                if (self.input_mode != InputMode::PlaylistSearch
                    || self.input_buf.chars().count() < 256) =>
            {
                self.input_buf.push(c);
            }
            _ => {}
        }
    }

    fn handle_popup_key(&mut self, key: KeyEvent) {
        match &mut self.popup {
            Popup::Help => match key.code {
                KeyCode::Esc | KeyCode::Char('?') | KeyCode::Enter | KeyCode::Char('q') => {
                    self.popup = Popup::None;
                }
                _ => {}
            },
            Popup::AddToPlaylist { music, selected } => {
                let len = self.playlists.len();
                match key.code {
                    KeyCode::Esc | KeyCode::Char('q') => self.popup = Popup::None,
                    KeyCode::Down | KeyCode::Char('j') if len > 0 => {
                        *selected = (*selected + 1) % len;
                    }
                    KeyCode::Up | KeyCode::Char('k') if len > 0 => {
                        *selected = (*selected + len - 1) % len;
                    }
                    KeyCode::Enter => {
                        if let Some((pl, _)) = self.playlists.get(*selected) {
                            let list_id = pl.id.clone();
                            let list_name = pl.name.clone();
                            let song = music.clone();
                            match self.state.library.add(&list_id, &song) {
                                Ok(()) => self.show_toast(format!("已添加到 {list_name}")),
                                Err(e) => self.show_toast(format!("添加失败: {e}")),
                            }
                        }
                        self.popup = Popup::None;
                    }
                    _ => {}
                }
            }
            Popup::None => {}
        }
    }

    fn handle_tab_key(&mut self, key: KeyEvent) {
        match self.tab {
            Tab::Search => self.handle_search_key(key),
            Tab::Playlists => self.handle_playlist_key(key),
            Tab::Leaderboard => self.handle_leaderboard_key(key),
            Tab::SongList => self.handle_songlist_key(key),
            Tab::Downloads => self.handle_download_key(key),
            Tab::Lyrics => self.handle_lyric_key(key),
            Tab::Settings => self.handle_settings_key(key),
            Tab::Radio => self.handle_radio_key(key),
        }
    }

    fn handle_song_action(&mut self, key: KeyEvent, song: MusicInfo, group: &str) -> bool {
        match key.code {
            KeyCode::Char('f') => {
                self.toggle_favorite(&song);
                true
            }
            KeyCode::Char('a') => {
                self.popup = Popup::AddToPlaylist {
                    music: Box::new(song),
                    selected: 0,
                };
                true
            }
            KeyCode::Char('l') => {
                match self.state.player.enqueue_later(song, false) {
                    Ok(()) => self.show_toast("已加入稍后播放"),
                    Err(e) => self.show_toast(format!("加入失败: {e}")),
                }
                true
            }
            KeyCode::Char('d') => {
                self.enqueue_download(song, group);
                true
            }
            _ => false,
        }
    }

    fn handle_search_key(&mut self, key: KeyEvent) {
        let len = if self.search_is_songlist {
            self.search_songlists.len()
        } else {
            self.search_results.len()
        };

        if !self.search_loading
            && !self.search_is_songlist
            && len == 0
            && !self.search_history.is_empty()
        {
            match key.code {
                KeyCode::Down | KeyCode::Char('j') => {
                    self.search_history_idx =
                        (self.search_history_idx + 1) % self.search_history.len();
                    return;
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    self.search_history_idx = (self.search_history_idx + self.search_history.len()
                        - 1)
                        % self.search_history.len();
                    return;
                }
                KeyCode::Enter => {
                    if let Some(kw) = self.search_history.get(self.search_history_idx).cloned() {
                        self.search_query = kw.clone();
                        self.input_buf = kw.clone();
                        self.search_page = 1;
                        self.run_search(kw);
                    }
                    return;
                }
                KeyCode::Char('c') => {
                    let db = self.state.db.clone();
                    let tx = self.async_tx.clone();
                    if !worker::spawn_work(move || {
                        let _ = tx.send(AsyncMsg::HistoryCleared(db.clear_history()));
                    }) {
                        self.show_toast("后台任务繁忙，请稍后重试");
                    }
                    return;
                }
                _ => {}
            }
        }

        match key.code {
            KeyCode::Tab => {
                self.search_source_idx = (self.search_source_idx + 1) % SEARCH_SOURCES.len();
                if !self.search_query.trim().is_empty() {
                    self.search_page = 1;
                    self.run_search(self.search_query.trim().to_string());
                }
            }
            KeyCode::Char('t') => {
                self.search_is_songlist = !self.search_is_songlist;
                self.search_selected = 0;
                self.search_total = if self.search_is_songlist {
                    self.search_songlists.len() as u32
                } else {
                    self.search_results.len() as u32
                };
                if !self.search_query.trim().is_empty() {
                    self.search_page = 1;
                    self.run_search(self.search_query.trim().to_string());
                }
            }
            KeyCode::Down | KeyCode::Char('j') if len > 0 => {
                self.search_selected = (self.search_selected + 1) % len;
            }
            KeyCode::Up | KeyCode::Char('k') if len > 0 => {
                self.search_selected = (self.search_selected + len - 1) % len;
            }
            KeyCode::Char(']') | KeyCode::PageDown if !self.search_query.trim().is_empty() => {
                self.search_page += 1;
                self.run_search(self.search_query.trim().to_string());
            }
            KeyCode::Char('[') | KeyCode::PageUp
                if self.search_page > 1 && !self.search_query.trim().is_empty() =>
            {
                self.search_page -= 1;
                self.run_search(self.search_query.trim().to_string());
            }
            KeyCode::Enter => {
                if self.search_is_songlist {
                    if let Some(list) = self.search_songlists.get(self.search_selected).cloned() {
                        self.open_songlist_detail(list);
                        self.tab = Tab::SongList;
                    }
                } else if let Some(song) = self.search_results.get(self.search_selected).cloned() {
                    self.state.player.play_music(song);
                }
            }
            _ => {
                if !self.search_is_songlist {
                    if let Some(song) = self.search_results.get(self.search_selected).cloned() {
                        self.handle_song_action(key, song, "搜索");
                    }
                }
            }
        }
    }

    fn handle_playlist_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc if !self.playlist_query.is_empty() => {
                self.playlist_query.clear();
                self.playlist_page = 1;
                self.playlist_song_idx = 0;
                self.refresh_playlist_songs();
            }
            KeyCode::Char(']') | KeyCode::PageDown
                if !self.playlist_loading && self.playlist_has_more =>
            {
                self.playlist_page += 1;
                self.playlist_song_idx = 0;
                self.refresh_playlist_songs();
            }
            KeyCode::Char('[') | KeyCode::PageUp
                if !self.playlist_loading && self.playlist_page > 1 =>
            {
                self.playlist_page -= 1;
                self.playlist_song_idx = 0;
                self.refresh_playlist_songs();
            }
            KeyCode::Tab | KeyCode::Char('h') if !self.playlists.is_empty() => {
                self.playlist_focus_right = !self.playlist_focus_right;
            }
            KeyCode::Char('l') if !self.playlist_focus_right && !self.playlists.is_empty() => {
                self.playlist_focus_right = true;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.playlist_focus_right {
                    let len = self.playlist_songs.len();
                    if len > 0 {
                        self.playlist_song_idx = (self.playlist_song_idx + 1) % len;
                    }
                } else {
                    let len = self.playlists.len();
                    if len > 0 {
                        self.playlist_idx = (self.playlist_idx + 1) % len;
                        self.playlist_song_idx = 0;
                        self.refresh_playlist_songs();
                    }
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if self.playlist_focus_right {
                    let len = self.playlist_songs.len();
                    if len > 0 {
                        self.playlist_song_idx = (self.playlist_song_idx + len - 1) % len;
                    }
                } else {
                    let len = self.playlists.len();
                    if len > 0 {
                        self.playlist_idx = (self.playlist_idx + len - 1) % len;
                        self.playlist_song_idx = 0;
                        self.refresh_playlist_songs();
                    }
                }
            }
            KeyCode::Enter => {
                if self.playlist_focus_right {
                    if let Some((pl, _)) = self.playlists.get(self.playlist_idx) {
                        if !self.playlist_songs.is_empty() {
                            let list_id = pl.id.clone();
                            let songs = self.playlist_songs.clone();
                            self.state
                                .play_from_list(&list_id, songs, self.playlist_song_idx);
                        }
                    }
                } else {
                    self.playlist_focus_right = true;
                }
            }
            KeyCode::Char('c') => {
                self.input_buf.clear();
                self.input_mode = InputMode::CreatePlaylist;
            }
            KeyCode::Char('r') => {
                if let Some((pl, _)) = self.playlists.get(self.playlist_idx) {
                    if !is_builtin_list(&pl.id) {
                        self.input_buf = pl.name.clone();
                        self.input_mode = InputMode::RenamePlaylist;
                    } else {
                        self.show_toast("内置歌单不可重命名");
                    }
                }
            }
            KeyCode::Char('x') | KeyCode::Delete => {
                if self.playlist_focus_right {
                    if let (Some((pl, _)), Some(song)) = (
                        self.playlists.get(self.playlist_idx),
                        self.playlist_songs.get(self.playlist_song_idx),
                    ) {
                        if let Err(e) = self
                            .state
                            .db
                            .remove_musics(&pl.id, std::slice::from_ref(&song.id))
                        {
                            self.show_toast(format!("移除失败: {e}"));
                        } else {
                            self.refresh_library();
                            self.show_toast("已从歌单移除");
                        }
                    }
                } else if let Some((pl, _)) = self.playlists.get(self.playlist_idx) {
                    if !is_builtin_list(&pl.id) {
                        let id = pl.id.clone();
                        if let Err(e) = self.state.db.remove_list(&id) {
                            self.show_toast(format!("删除歌单失败: {e}"));
                        } else {
                            self.refresh_library();
                            self.show_toast("已删除歌单");
                        }
                    } else {
                        self.show_toast("内置歌单不可删除");
                    }
                }
            }
            _ => {
                if self.playlist_focus_right {
                    if let Some(song) = self.playlist_songs.get(self.playlist_song_idx).cloned() {
                        let group = self
                            .playlists
                            .get(self.playlist_idx)
                            .map(|(p, _)| p.name.clone())
                            .unwrap_or_else(|| "歌单".into());
                        self.handle_song_action(key, song, &group);
                    }
                }
            }
        }
    }

    fn handle_leaderboard_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Tab => {
                self.board_source_idx = (self.board_source_idx + 1) % ONLINE_SOURCES.len();
                self.fetch_boards();
            }
            KeyCode::Char('h') => self.board_focus_right = !self.board_focus_right,
            KeyCode::Char('l') if !self.board_focus_right => self.board_focus_right = true,
            KeyCode::Down | KeyCode::Char('j') => {
                if self.board_focus_right {
                    let len = self.board_songs.len();
                    if len > 0 {
                        self.board_song_idx = (self.board_song_idx + 1) % len;
                    }
                } else {
                    let len = self.boards.len();
                    if len > 0 {
                        self.board_idx = (self.board_idx + 1) % len;
                        if let Some(b) = self.boards.get(self.board_idx).cloned() {
                            self.fetch_board_songs(b);
                        }
                    }
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if self.board_focus_right {
                    let len = self.board_songs.len();
                    if len > 0 {
                        self.board_song_idx = (self.board_song_idx + len - 1) % len;
                    }
                } else {
                    let len = self.boards.len();
                    if len > 0 {
                        self.board_idx = (self.board_idx + len - 1) % len;
                        if let Some(b) = self.boards.get(self.board_idx).cloned() {
                            self.fetch_board_songs(b);
                        }
                    }
                }
            }
            KeyCode::Enter => {
                if self.board_focus_right {
                    if !self.board_songs.is_empty() {
                        let songs: Arc<[MusicInfo]> = self.board_songs.clone().into();
                        self.state
                            .player
                            .play_list("board", songs, self.board_song_idx);
                    }
                } else {
                    self.board_focus_right = true;
                }
            }
            _ => {
                if self.board_focus_right {
                    if let Some(song) = self.board_songs.get(self.board_song_idx).cloned() {
                        self.handle_song_action(key, song, "排行榜");
                    }
                }
            }
        }
    }

    fn handle_songlist_key(&mut self, key: KeyEvent) {
        if self.active_songlist.is_some() {
            let len = self.songlist_detail_songs.len();
            match key.code {
                KeyCode::Esc | KeyCode::Backspace => {
                    self.cancel_songlist_load();
                    self.active_songlist = None;
                    self.songlist_detail_songs = Arc::from([]);
                    self.loaded_pages = Default::default();
                    self.detail_cache = Default::default();
                    self.appending = false;
                    self.songlist_detail_idx = 0;
                    if self.songlist_from_search {
                        self.switch_tab(Tab::Search);
                    }
                }
                _ if self.songlist_loading => {}
                KeyCode::Char('c') => {
                    if let Some(next) = self.loaded_pages.next() {
                        self.request_detail(next, true);
                    } else {
                        self.show_toast("已到末页或 5 页 / 500 首上限");
                    }
                }
                KeyCode::Char('g') if self.loaded_pages.count() > 0 => {
                    self.state.player.play_list(
                        "online_loaded",
                        self.loaded_pages.songs(),
                        self.songlist_detail_idx,
                    );
                }
                KeyCode::Char(']') | KeyCode::PageDown if self.songlist_has_more => {
                    self.fetch_songlist_page(self.songlist_page + 1);
                }
                KeyCode::Char('[') | KeyCode::PageUp if self.songlist_page > 1 => {
                    self.fetch_songlist_page(self.songlist_page - 1);
                }
                KeyCode::Char('r') => {
                    // Refresh the visible page, but keep the playlist snapshot
                    // when retrying a failed network request for another page.
                    if !self.appending && self.songlist_requested_page == self.songlist_page {
                        self.detail_cache = Default::default();
                    }
                    self.request_detail(self.songlist_requested_page, self.appending);
                }
                KeyCode::Down | KeyCode::Char('j') if len > 0 => {
                    self.songlist_detail_idx = (self.songlist_detail_idx + 1) % len;
                }
                KeyCode::Up | KeyCode::Char('k') if len > 0 => {
                    self.songlist_detail_idx = (self.songlist_detail_idx + len - 1) % len;
                }
                KeyCode::Enter => {
                    if !self.songlist_detail_songs.is_empty() {
                        let songs = self.songlist_detail_songs.clone();
                        self.state.player.play_list(
                            "online_songlist",
                            songs,
                            self.songlist_detail_idx,
                        );
                    }
                }
                _ => {
                    if let Some(song) = self
                        .songlist_detail_songs
                        .get(self.songlist_detail_idx)
                        .cloned()
                    {
                        self.handle_song_action(key, song, "歌单广场");
                    }
                }
            }
            return;
        }

        let len = self.songlists.len();
        match key.code {
            KeyCode::Esc | KeyCode::Backspace => self.cancel_songlist_load(),
            KeyCode::Char('r') if !self.songlist_loading => self.fetch_songlists(),
            KeyCode::Tab => {
                self.songlist_source_idx = (self.songlist_source_idx + 1) % ONLINE_SOURCES.len();
                self.songlists.clear();
                self.songlist_idx = 0;
                self.fetch_songlists();
            }
            KeyCode::Down | KeyCode::Char('j') if len > 0 => {
                self.songlist_idx = (self.songlist_idx + 1) % len;
            }
            KeyCode::Up | KeyCode::Char('k') if len > 0 => {
                self.songlist_idx = (self.songlist_idx + len - 1) % len;
            }
            KeyCode::Enter => {
                if let Some(list) = self.songlists.get(self.songlist_idx).cloned() {
                    self.open_songlist_detail(list);
                }
            }
            _ => {}
        }
    }

    fn open_songlist_detail(&mut self, list: OnlineSongList) {
        self.songlist_from_search = self.tab == Tab::Search;
        self.active_songlist = Some(list);
        self.songlist_detail_songs = Arc::from([]);
        self.loaded_pages = Default::default();
        self.detail_cache = Default::default();
        self.appending = false;
        self.songlist_detail_idx = 0;
        self.songlist_page = 1;
        self.songlist_has_more = false;
        self.fetch_songlist_page(1);
    }

    fn cancel_songlist_load(&mut self) {
        self.songlist_gen.fetch_add(1, Ordering::Relaxed);
        self.songlist_loading = false;
    }

    fn fetch_songlist_page(&mut self, page: u32) {
        self.request_detail(page, false);
    }
    fn request_detail(&mut self, page: u32, append: bool) {
        let Some(list) = self.active_songlist.clone() else {
            return;
        };
        self.appending = append;
        let cache = self.detail_cache.clone();
        self.songlist_requested_page = page;
        let generation = self.songlist_gen.clone();
        let gen = generation.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        self.songlist_loading = true;
        let sources = self.state.sources.clone();
        let tx = self.async_tx.clone();
        if !worker::spawn_work(move || {
            if generation.load(Ordering::Relaxed) != gen {
                return;
            }
            let result = sources.detail_page(&list, page, &cache);
            if generation.load(Ordering::Relaxed) == gen {
                let _ = tx.send(AsyncMsg::SongListDetailDone { gen, result });
            }
        }) {
            self.songlist_loading = false;
            self.show_toast("后台任务繁忙，请稍后重试");
        }
    }

    fn handle_download_key(&mut self, key: KeyEvent) {
        let len = self.downloads.len();
        match key.code {
            KeyCode::Down | KeyCode::Char('j') if len > 0 => {
                self.download_idx = (self.download_idx + 1) % len;
            }
            KeyCode::Up | KeyCode::Char('k') if len > 0 => {
                self.download_idx = (self.download_idx + len - 1) % len;
            }
            KeyCode::Char('p' | 'x') | KeyCode::Delete => {
                if let Some(task) = self.downloads.get(self.download_idx) {
                    let state = self.state.clone();
                    let id = task.id.clone();
                    let status = task.status;
                    let remove = key.code != KeyCode::Char('p');
                    if !worker::spawn_work(move || {
                        let result = match status {
                            _ if remove => state.downloads.remove(&id).map(|_| "已移除下载任务"),
                            DownloadStatus::Pause | DownloadStatus::Error => {
                                state.downloads.resume(&id).map(|_| "已恢复下载")
                            }
                            DownloadStatus::Waiting | DownloadStatus::Run => {
                                state.downloads.pause(&id).map(|_| "已暂停下载")
                            }
                            DownloadStatus::Completed => {
                                state.downloads.retry_sidecars(&id).map(|_| "歌词已保存")
                            }
                        };
                        match result {
                            Ok(msg) => state.toast(msg),
                            Err(error) => state.toast(format!("操作失败: {error}")),
                        }
                    }) {
                        self.show_toast("后台任务繁忙，请重试");
                    }
                }
            }
            _ => {}
        }
    }

    fn handle_lyric_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('[') => self.adjust_lyric_offset(Some(-100)),
            KeyCode::Char(']') => self.adjust_lyric_offset(Some(100)),
            KeyCode::Char('0') => self.adjust_lyric_offset(None),
            KeyCode::Char('T') => {
                let next = !self.show_translation;
                self.show_translation = next;
                self.state
                    .update_settings(|s| s.is_show_lyric_translation = next);
                self.show_toast(if next {
                    "已开启翻译歌词"
                } else {
                    "已隐藏翻译歌词"
                });
            }
            _ => {}
        }
    }

    fn handle_settings_key(&mut self, key: KeyEvent) {
        let total_items = 10 + self.user_apis.len();
        match key.code {
            KeyCode::Down | KeyCode::Char('j') if total_items > 0 => {
                self.settings_idx = (self.settings_idx + 1) % total_items;
            }
            KeyCode::Up | KeyCode::Char('k') if total_items > 0 => {
                self.settings_idx = (self.settings_idx + total_items - 1) % total_items;
            }
            KeyCode::Enter | KeyCode::Right | KeyCode::Left => {
                let forward = key.code != KeyCode::Left;
                match self.settings_idx {
                    0 => self.cycle_theme(forward),
                    1 => self.toggle_fx(),
                    2 => {
                        self.fx.viz_mode = if forward {
                            self.fx.viz_mode.next()
                        } else {
                            self.fx.viz_mode.prev()
                        };
                        self.show_toast(format!("频谱模式: {}", self.fx.viz_mode.label()));
                    }
                    3 => {
                        let cur = self.state.settings.read().play_quality;
                        let idx = QUALITIES.iter().position(|q| *q == cur).unwrap_or(0);
                        let next_idx = if forward {
                            (idx + 1) % QUALITIES.len()
                        } else {
                            (idx + QUALITIES.len() - 1) % QUALITIES.len()
                        };
                        let next = QUALITIES[next_idx];
                        self.state.update_settings(|s| s.play_quality = next);
                        self.show_toast(format!("默认音质: {}", next.as_str()));
                    }
                    4 => {
                        let mode = if forward {
                            self.state.player.cycle_mode()
                        } else {
                            // Step backward by cycling 4 times over 5-variant PlayMode.
                            let mut cur = self.state.player.mode();
                            for _ in 0..4 {
                                cur = cur.next();
                            }
                            self.state.player.set_mode(cur);
                            cur
                        };
                        self.state.persist();
                        self.show_toast(format!("播放模式: {}", mode.label()));
                    }
                    5 => {
                        let next = !self.state.settings.read().is_save_play_time;
                        self.state.update_settings(|s| s.is_save_play_time = next);
                        self.show_toast(if next {
                            "已开启记住播放进度"
                        } else {
                            "已关闭记住播放进度"
                        });
                    }
                    6 => {
                        let next = !self.state.settings.read().startup_auto_play;
                        self.state.update_settings(|s| s.startup_auto_play = next);
                        self.show_toast(if next {
                            "已开启启动自动播放"
                        } else {
                            "已关闭启动自动播放"
                        });
                    }
                    7 => {
                        let next = !self.show_translation;
                        self.show_translation = next;
                        self.state
                            .update_settings(|s| s.is_show_lyric_translation = next);
                        self.show_toast(if next {
                            "已开启翻译歌词"
                        } else {
                            "已关闭翻译歌词"
                        });
                    }
                    8 => {
                        let next = !self.state.settings.read().download_enable;
                        self.state.update_settings(|s| s.download_enable = next);
                        self.show_toast(if next {
                            "已启用下载"
                        } else {
                            "已禁用下载"
                        });
                    }
                    9 => {
                        let next = !self.state.settings.read().open_api_enable;
                        self.state.update_settings(|s| s.open_api_enable = next);
                        self.show_toast("OpenAPI 设置已更新，服务正在自动应用");
                    }
                    idx => {
                        if let Some(api) = self.user_apis.get(idx - 10).cloned() {
                            let id = api.id.clone();
                            let name = api.name.clone();
                            let sources = self.state.sources.clone();
                            let tx = self.async_tx.clone();
                            if !worker::spawn_work(move || {
                                let msg = match sources.activate_user_api(&id) {
                                    Ok(()) => format!("已切换音源: {name}"),
                                    Err(_) => "切换音源失败，请检查脚本和网络设置".into(),
                                };
                                let _ = tx.send(AsyncMsg::Toast(msg));
                            }) {
                                self.show_toast("后台任务繁忙，请稍后重试");
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn adjust_lyric_offset(&mut self, delta: Option<i64>) {
        let Some(music) = self.state.player.current() else {
            self.show_toast("当前没有播放歌曲");
            return;
        };
        match self.state.player.adjust_lyric_offset(&music.id, delta) {
            Ok(offset) => self.show_toast(format!("歌词微调 {offset:+} ms")),
            Err(e) => self.show_toast(format!("微调失败: {e}")),
        }
    }

    fn toggle_favorite(&mut self, song: &MusicInfo) {
        match self.state.library.toggle_favorite(song) {
            Ok(true) => self.show_toast(format!("♥ 已收藏: {}", song.name)),
            Ok(false) => self.show_toast(format!("♡ 已取消收藏: {}", song.name)),
            Err(e) => self.show_toast(format!("收藏失败: {e}")),
        }
        self.refresh_library();
    }

    fn enqueue_download(&mut self, song: MusicInfo, group: &str) {
        let state = self.state.clone();
        let group = group.to_owned();
        if !worker::spawn_work(move || state.enqueue_download_in_group(song, &group)) {
            self.show_toast("后台任务繁忙，请重试");
        }
    }

    fn run_search(&mut self, keyword: String) {
        self.search_gen = self.search_gen.wrapping_add(1);
        self.search_results.clear();
        self.search_songlists.clear();
        self.search_selected = 0;
        self.search_total = 0;
        if keyword.trim().is_empty() {
            self.search_loading = false;
            return;
        }
        let gen = self.search_gen;
        let page = self.search_page;
        let source = SEARCH_SOURCES[self.search_source_idx];
        let is_songlist = self.search_is_songlist;
        self.search_loading = true;
        let db = self.state.db.clone();
        let sources = self.state.sources.clone();
        let tx = self.async_tx.clone();
        if !worker::spawn_work(move || {
            let source_id = source.map(|s| s.id()).unwrap_or("all");
            if is_songlist {
                let res = db
                    .save_search_history(&keyword)
                    .and_then(|_| sources.search_songlists(&keyword, source_id, page));
                let _ = tx.send(AsyncMsg::SearchSongListDone { gen, result: res });
            } else {
                let res = sources
                    .search(&keyword, source_id, page)
                    .map(|(r, _)| (r.list, r.total));
                let _ = tx.send(AsyncMsg::SearchDone { gen, result: res });
            }
        }) {
            self.search_loading = false;
            self.show_toast("后台任务繁忙，请稍后重试");
        }
    }

    fn fetch_boards(&mut self) {
        let generation = self.board_gen.clone();
        let gen = generation.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        self.boards.clear();
        self.board_songs.clear();
        self.board_idx = 0;
        self.board_song_idx = 0;
        self.board_focus_right = false;
        let source = ONLINE_SOURCES[self.board_source_idx];
        self.board_loading = true;
        let sources = self.state.sources.clone();
        let tx = self.async_tx.clone();
        if !worker::spawn_work(move || {
            if generation.load(Ordering::Relaxed) != gen {
                return;
            }
            let res = sources.boards(source);
            let _ = tx.send(AsyncMsg::BoardsDone {
                gen,
                source,
                result: res,
            });
        }) {
            self.board_loading = false;
            self.show_toast("后台任务繁忙，请稍后重试");
        }
    }

    fn fetch_board_songs(&mut self, board: Board) {
        let generation = self.board_gen.clone();
        let gen = generation.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        self.board_songs.clear();
        self.board_song_idx = 0;
        self.board_loading = true;
        let board_id = board.id.clone();
        let sources = self.state.sources.clone();
        let tx = self.async_tx.clone();
        if !worker::spawn_work(move || {
            if generation.load(Ordering::Relaxed) != gen {
                return;
            }
            let res = sources.board_songs(&board);
            let _ = tx.send(AsyncMsg::BoardSongsDone {
                gen,
                board_id,
                result: res,
            });
        }) {
            self.board_loading = false;
            self.show_toast("后台任务繁忙，请稍后重试");
        }
    }

    fn fetch_songlists(&mut self) {
        let source = ONLINE_SOURCES[self.songlist_source_idx];
        let generation = self.songlist_gen.clone();
        let gen = generation.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        self.songlist_loading = true;
        let sources = self.state.sources.clone();
        let tx = self.async_tx.clone();
        if !worker::spawn_work(move || {
            if generation.load(Ordering::Relaxed) != gen {
                return;
            }
            let result = sources.song_lists(source, "hot", "");
            if generation.load(Ordering::Relaxed) == gen {
                let _ = tx.send(AsyncMsg::SongListsDone { gen, result });
            }
        }) {
            self.songlist_loading = false;
            self.show_toast("后台任务繁忙，请稍后重试");
        }
    }
}

#[derive(Default)]
pub struct FavoriteCache {
    revision: u64,
    ids: Vec<String>,
    favorites: std::collections::HashSet<String>,
}

impl FavoriteCache {
    pub fn for_rows(
        &mut self,
        db: &lx_music_core::core::db::Db,
        rows: &[MusicInfo],
    ) -> Option<&std::collections::HashSet<String>> {
        let revision = db.revision();
        if revision != self.revision || !self.ids.iter().eq(rows.iter().map(|m| &m.id)) {
            self.favorites = db.try_favorites(rows).ok()??;
            self.ids = rows.iter().map(|m| m.id.clone()).collect();
            self.revision = revision;
        }
        Some(&self.favorites)
    }
}

fn uuid_like_id() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{nanos:x}")
}
