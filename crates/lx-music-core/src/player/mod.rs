mod audio;
mod audio_mixer;
#[cfg(test)]
mod control_tests;
mod devices;
pub mod diagnostics;
pub mod download;
mod history;
mod later;
pub(crate) mod local;
pub mod queue;
mod replaygain;
pub mod resource;
mod session;
pub mod sound_effect;
pub mod stream;
mod timer;
use crate::core::runtime_settings::RuntimeSettings;
use crate::radio::models::{RadioStation, ResolvedStream, StreamKind};
use crate::radio::playlist::looks_like_hls_url;
use audio::{spawn_audio_thread, AudioCmd};
pub use local::{
    import_local_dir, import_local_dir_report, import_local_file, LOCAL_AUDIO_EXTENSIONS,
};
pub use resource::MediaResources;
use resource::SourceResources;

use crate::core::db::Db;
use crate::core::models::{LyricInfo, LyricLine, MusicInfo, PlayMode, LIST_DEFAULT, LIST_TEMP};
use crate::player::sound_effect::SharedFx;
use crate::source::SourceHub;
use crossbeam_channel::Sender;
use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender as StdSender};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Events published by [`Player`] on its `crossbeam-channel` bus so that MPRIS,
/// the system tray, the taskbar progress and the desktop-lyric visualizer can
/// react to a single source of truth instead of polling.
///
/// Payload fields are read by platform-specific subscribers (e.g. Linux MPRIS);
/// Windows builds may not match every variant's inner value.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub enum PlayerEvent {
    Play,
    Pause,
    Stop,
    /// Position changed due to a seek (ms after seek).
    Seek(u64),
    /// Track changed; payload is the new music id (empty when stopped).
    TrackChange(String),
    /// Audio sink reported the track finished on its own.
    TrackEnded,
    LoadFailed,
    /// A global block stops here rather than consuming the track retry budget.
    PlaybackBlocked(crate::source::PlaybackBlock),
    /// The local path now contains another recording. Wait for user action.
    RelinkRequired,
    Volume(f32),
    /// The order or identity of queue entries changed.
    QueueChange,
    PlaybackStateChanged,
    LyricChanged,
    /// Radio ICY StreamTitle updated.
    LiveMeta(String),
    /// Live stream buffering state changed.
    Buffering(bool),
}

#[derive(Debug, Clone)]
pub enum ActiveMedia {
    Track(Arc<MusicInfo>),
    Radio {
        station: Arc<RadioStation>,
        live_title: Option<String>,
    },
}

#[derive(Debug, Clone, Default)]
pub struct NowPlayingSnapshot {
    pub is_live: bool,
    pub is_playing: bool,
    pub is_loading: bool,
    pub is_buffering: bool,
    pub can_seek: bool,
    pub title: String,
    pub subtitle: String,
    pub cover_url: Option<String>,
    pub elapsed_ms: u64,
    pub duration_ms: u64,
    pub station: Option<Arc<RadioStation>>,
    pub track: Option<Arc<MusicInfo>>,
}

pub type RadioStreamResolver = Arc<dyn Fn(&RadioStation) -> Vec<ResolvedStream> + Send + Sync>;
pub type RadioPlayedCallback = Arc<dyn Fn(&RadioStation) + Send + Sync>;

pub struct Player {
    output_config: Mutex<(String, diagnostics::ReplayGainMode)>,
    diagnostics: Mutex<VecDeque<diagnostics::Diagnostic>>,
    radio_routes: Mutex<diagnostics::RadioRoutes>,
    /// One-shot in-memory route selected from a playlist child. Its parent URL
    /// is persisted, while this concrete child is only used for the reload.
    radio_route_override: Mutex<Option<(ResolvedStream, String)>>,
    audio: Mutex<Option<StdSender<AudioCmd>>>,
    audio_thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    closed: AtomicBool,
    db: Arc<Db>,
    settings: Arc<RuntimeSettings>,
    resources: Arc<dyn MediaResources>,
    current: Mutex<Option<Arc<MusicInfo>>>,
    queue: Mutex<queue::QueueSongs>,
    queue_index: Mutex<usize>,
    queue_revision: AtomicU64,
    queue_list_id: Mutex<String>,
    later: Mutex<VecDeque<MusicInfo>>,
    temporary: AtomicBool,
    session_writer: Arc<session::SessionWriter>,
    lyric_offset: AtomicI64,
    lyric_request: AtomicU64,
    remember_enabled: AtomicBool,
    played: Mutex<Vec<usize>>,
    mode: Mutex<PlayMode>,
    volume: Mutex<f32>,
    playback_rate: Mutex<f32>,
    pitch_rate: Mutex<f32>,
    muted: AtomicBool,
    playing: AtomicBool,
    /// True once a decoder actually holds the current track, so `toggle` can tell
    /// "paused" apart from "the last load failed" and retry instead of faking it.
    loaded: AtomicBool,
    duration_ms: AtomicU64,
    started_at: Mutex<Option<Instant>>,
    paused_at_ms: AtomicU64,
    status: Mutex<String>,
    lyric: Mutex<LyricInfo>,
    parsed_lrc: Mutex<Arc<[LyricLine]>>,
    parsed_lx: Mutex<Arc<[LyricLine]>>,
    /// Fan-out bus: each [`Player::subscribe`] call registers a sender that
    /// receives every subsequent [`PlayerEvent`]. Receivers poll with
    /// `try_recv` from the GTK main loop (or a worker).
    event_subs: Mutex<Vec<Sender<PlayerEvent>>>,
    last_emitted_id: Mutex<Option<String>>,
    /// Smoothed spectrum bars (0..1) for desktop lyric visualizer.
    spectrum: Arc<Mutex<[f32; 16]>>,
    /// Live EQ / reverb parameters shared with the audio thread.
    fx: Arc<SharedFx>,
    list_add_to_top: AtomicBool,
    /// SDK payloads keyed by music id; queue rows stay slim.
    meta_cache: Mutex<HashMap<String, serde_json::Value>>,
    /// Bumped on each `load`/`stop` so stale URL resolves are ignored.
    load_gen: Arc<AtomicU64>,
    external_gen: AtomicU64,
    control: Arc<Mutex<()>>,
    desired_playing: Arc<AtomicBool>,
    loading: AtomicBool,
    /// Generation-tagged errors consumed by the audio command loop.
    load_error: Mutex<Option<(u64, String)>>,
    /// Stops an endless skip loop when every track in the queue fails.
    consecutive_errors: AtomicU64,
    sleep_timer: Mutex<timer::PlaybackTimer>,
    stop_after_current: AtomicBool,
    active_audio_path: Mutex<Option<PathBuf>>,
    file_quality: Mutex<Option<(String, String)>>,
    listening: Mutex<history::ListeningSession>,
    history_writer: Arc<history::HistoryWriter>,
    active_radio: Mutex<Option<Arc<RadioStation>>>,
    radio_live_title: Mutex<Option<String>>,
    radio_context: Mutex<Arc<[RadioStation]>>,
    radio_index: Mutex<usize>,
    buffering: AtomicBool,
    radio_resolver: Mutex<Option<RadioStreamResolver>>,
    on_radio_played: Mutex<Option<RadioPlayedCallback>>,
}

/// How many consecutive load failures may auto-skip before we give up.
const MAX_CONSECUTIVE_ERRORS: u64 = 3;

const META_CACHE_MAX: usize = 96;
const MAX_PLAYED: usize = 128;

impl Player {
    pub fn new(
        db: Arc<Db>,
        sources: Arc<SourceHub>,
        settings: Arc<RuntimeSettings>,
    ) -> anyhow::Result<Arc<Self>> {
        let resources = Arc::new(SourceResources {
            db: db.clone(),
            sources,
        });
        Self::with_resources(db, settings, resources)
    }

    /// Integration harness: use the production resolver, decoder and control
    /// path, but let the caller acknowledge and pull the source without CPAL.
    #[cfg(feature = "test-support")]
    pub fn with_test_sink(
        db: Arc<Db>,
        sources: Arc<SourceHub>,
        settings: Arc<RuntimeSettings>,
    ) -> (Arc<Self>, impl Fn() -> stream::LiveAudioSource) {
        let resources = Arc::new(SourceResources {
            db: db.clone(),
            sources,
        });
        let player = Self::unstarted(db, resources, settings);
        let (tx, rx) = mpsc::channel();
        *player.audio.lock() = Some(tx);
        (player, move || loop {
            if let AudioCmd::PlayLive { source, reply, .. } = rx
                .recv_timeout(Duration::from_secs(3))
                .expect("missing live source")
            {
                reply.send(Ok(())).unwrap();
                return source;
            }
        })
    }

    pub fn with_resources(
        db: Arc<Db>,
        settings: Arc<RuntimeSettings>,
        resources: Arc<dyn MediaResources>,
    ) -> anyhow::Result<Arc<Self>> {
        let player = Self::unstarted(db, resources, settings);
        let (audio, thread) = spawn_audio_thread(
            Arc::downgrade(&player),
            player.fx.clone(),
            player.spectrum.clone(),
            player.load_gen.clone(),
            player.control.clone(),
            player.desired_playing.clone(),
        )?;
        *player.audio.lock() = Some(audio);
        *player.audio_thread.lock() = Some(thread);
        Ok(player)
    }

    pub fn shutdown(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        {
            let _control = self.control.lock();
            self.save_session_locked();
            self.stop_locked();
        }
        if let Err(error) = self.session_writer.flush() {
            eprintln!("退出时保存播放进度失败: {error}");
        }
        self.history_writer.flush();
        self.audio.lock().take();
        if let Some(thread) = self.audio_thread.lock().take() {
            // The final Weak upgrade can be released on the audio thread itself.
            if thread.thread().id() != std::thread::current().id() {
                let _ = thread.join();
            }
        }
    }

    fn unstarted(
        db: Arc<Db>,
        resources: Arc<dyn MediaResources>,
        settings: Arc<RuntimeSettings>,
    ) -> Arc<Self> {
        let fx = Arc::new(SharedFx::default());
        let spectrum = Arc::new(Mutex::new([0.0; 16]));
        let load_gen = Arc::new(AtomicU64::new(0));
        let control = Arc::new(Mutex::new(()));
        let desired_playing = Arc::new(AtomicBool::new(false));
        let remember_enabled = settings.read().is_save_play_time;
        let output_config = (
            settings.read().output_device.clone(),
            settings.read().replay_gain,
        );

        Arc::new(Self {
            output_config: Mutex::new(output_config),
            diagnostics: Mutex::new(VecDeque::new()),
            radio_routes: Mutex::new(diagnostics::RadioRoutes::default()),
            radio_route_override: Mutex::new(None),
            audio: Mutex::new(None),
            audio_thread: Mutex::new(None),
            closed: AtomicBool::new(false),
            session_writer: session::SessionWriter::new(db.clone()),
            history_writer: history::HistoryWriter::new(db.clone()),
            listening: Mutex::new(history::ListeningSession::default()),
            db,
            remember_enabled: AtomicBool::new(remember_enabled),
            settings,
            resources,
            current: Mutex::new(None),
            queue: Mutex::default(),
            queue_index: Mutex::new(0),
            queue_revision: AtomicU64::new(1),
            queue_list_id: Mutex::new(LIST_DEFAULT.into()),
            later: Mutex::new(VecDeque::new()),
            temporary: AtomicBool::new(false),
            lyric_offset: AtomicI64::new(0),
            lyric_request: AtomicU64::new(0),
            played: Mutex::new(Vec::new()),
            mode: Mutex::new(PlayMode::ListLoop),
            volume: Mutex::new(1.0),
            playback_rate: Mutex::new(1.0),
            pitch_rate: Mutex::new(1.0),
            muted: AtomicBool::new(false),
            playing: AtomicBool::new(false),
            loaded: AtomicBool::new(false),
            duration_ms: AtomicU64::new(0),
            started_at: Mutex::new(None),
            paused_at_ms: AtomicU64::new(0),
            status: Mutex::new("空闲".into()),
            lyric: Mutex::new(LyricInfo::default()),
            parsed_lrc: Mutex::new(Arc::from([])),
            parsed_lx: Mutex::new(Arc::from([])),
            event_subs: Mutex::new(Vec::new()),
            last_emitted_id: Mutex::new(None),
            spectrum,
            fx,
            list_add_to_top: AtomicBool::new(true),
            meta_cache: Mutex::new(HashMap::new()),
            load_gen,
            external_gen: AtomicU64::new(0),
            control,
            desired_playing,
            loading: AtomicBool::new(false),
            load_error: Mutex::new(None),
            consecutive_errors: AtomicU64::new(0),
            sleep_timer: Mutex::new(timer::PlaybackTimer::default()),
            stop_after_current: AtomicBool::new(false),
            active_audio_path: Mutex::new(None),
            file_quality: Mutex::new(None),
            active_radio: Mutex::new(None),
            radio_live_title: Mutex::new(None),
            radio_context: Mutex::new(Arc::from([])),
            radio_index: Mutex::new(0),
            buffering: AtomicBool::new(false),
            radio_resolver: Mutex::new(None),
            on_radio_played: Mutex::new(None),
        })
    }

    pub fn set_radio_hooks(&self, resolver: RadioStreamResolver, on_played: RadioPlayedCallback) {
        self.set_radio_scheduler(
            resolver,
            Arc::new(move |station| {
                let callback = on_played.clone();
                let station = station.clone();
                let _ = crate::core::worker::spawn_work(move || callback(&station));
            }),
        );
    }

    // Only the application scheduler may capture its epoch under control.
    // Public callbacks always run on a worker and may reenter the player.
    pub(crate) fn set_radio_scheduler(
        &self,
        resolver: RadioStreamResolver,
        on_played: RadioPlayedCallback,
    ) {
        *self.radio_resolver.lock() = Some(resolver);
        *self.on_radio_played.lock() = Some(on_played);
    }

    /// Subscribe to the player event bus. Each subscriber gets its own receiver;
    /// events are broadcast to all live subscribers. Dropped receivers are
    /// pruned on the next emit. Use `try_recv` from the GTK main loop.
    pub fn subscribe(&self) -> crossbeam_channel::Receiver<PlayerEvent> {
        let (tx, rx) = crossbeam_channel::unbounded();
        self.event_subs.lock().push(tx);
        rx
    }

    fn emit(&self, event: PlayerEvent) {
        if matches!(event, PlayerEvent::QueueChange) {
            self.queue_revision.fetch_add(1, Ordering::Relaxed);
        }
        let mut subs = self.event_subs.lock();
        subs.retain(|tx| tx.send(event.clone()).is_ok());
    }

    /// Publish a `TrackChange` if the id differs from the last one we announced,
    /// avoiding duplicate floods when multiple fields update together.
    fn emit_track_change(&self) {
        let id = if let Some(station) = self.active_radio.lock().as_ref() {
            format!("radio:{}", station.uuid)
        } else {
            self.current
                .lock()
                .as_ref()
                .map(|m| m.id.clone())
                .unwrap_or_default()
        };
        let mut last = self.last_emitted_id.lock();
        if last.as_deref() != Some(id.as_str()) {
            *last = if id.is_empty() {
                None
            } else {
                Some(id.clone())
            };
            drop(last);
            self.emit(PlayerEvent::TrackChange(id));
        }
    }

    fn send_audio(&self, cmd: AudioCmd) {
        if let Some(tx) = self.audio.lock().as_ref() {
            let _ = tx.send(cmd);
        }
    }

    pub fn set_status(&self, s: impl Into<String>) {
        *self.status.lock() = s.into();
    }

    pub fn status(&self) -> String {
        self.status.lock().clone()
    }

    pub fn current(&self) -> Option<Arc<MusicInfo>> {
        self.current.lock().clone()
    }

    /// Only remote streams use the configured quality. Never probe the filesystem on a UI tick.
    pub fn quality_label(&self, music: &MusicInfo) -> String {
        if let Some(path) = music.file_path.as_deref() {
            if let Some((active, quality)) = self.file_quality.lock().as_ref() {
                if active == path {
                    return quality.clone();
                }
            }
            if let Some(label) = music
                .meta
                .as_ref()
                .and_then(|m| m.get("lxLocalQuality"))
                .and_then(|q| q.as_str())
            {
                return label.to_owned();
            }
            return std::path::Path::new(path)
                .extension()
                .and_then(|ext| ext.to_str())
                .filter(|s| {
                    s.len() <= 8 && !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric())
                })
                .map(str::to_ascii_uppercase)
                .unwrap_or_else(|| "音频文件".into());
        }
        if music.source == crate::core::models::Source::Local {
            return "音频文件".into();
        }
        self.settings
            .read()
            .play_quality
            .as_str()
            .to_ascii_uppercase()
    }

    pub fn is_live(&self) -> bool {
        self.active_radio.lock().is_some()
    }

    pub fn is_buffering(&self) -> bool {
        self.buffering.load(Ordering::Relaxed)
    }

    pub fn current_radio(&self) -> Option<Arc<RadioStation>> {
        self.active_radio.lock().clone()
    }

    pub fn active_media(&self) -> Option<ActiveMedia> {
        if let Some(station) = self.active_radio.lock().clone() {
            let live_title = self.radio_live_title.lock().clone();
            return Some(ActiveMedia::Radio {
                station,
                live_title,
            });
        }
        self.current().map(ActiveMedia::Track)
    }

    pub fn now_playing_snapshot(&self) -> NowPlayingSnapshot {
        let is_playing = self.is_playing();
        let is_loading = self.is_loading();
        let is_buffering = self.is_buffering();
        let elapsed_ms = self.position_ms();
        if let Some(station) = self.current_radio() {
            let live_title = self.radio_live_title.lock().clone();
            let subtitle = live_title
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(|s| s.to_string())
                .unwrap_or_else(|| station.subtitle());
            return NowPlayingSnapshot {
                is_live: true,
                is_playing,
                is_loading,
                is_buffering,
                can_seek: false,
                title: station.name.clone(),
                subtitle,
                cover_url: (!station.favicon.trim().is_empty()).then(|| station.favicon.clone()),
                elapsed_ms,
                duration_ms: 0,
                station: Some(station),
                track: None,
            };
        }
        if let Some(track) = self.current() {
            let subtitle = if track.album.is_empty() {
                track.singer.clone()
            } else {
                format!("{} · {}", track.singer, track.album)
            };
            return NowPlayingSnapshot {
                is_live: false,
                is_playing,
                is_loading,
                is_buffering: false,
                can_seek: self.duration_ms() > 0,
                title: track.name.clone(),
                subtitle,
                cover_url: track.pic_url.clone().filter(|u| !u.trim().is_empty()),
                elapsed_ms,
                duration_ms: self.duration_ms(),
                station: None,
                track: Some(track),
            };
        }
        NowPlayingSnapshot {
            title: "未在播放".into(),
            subtitle: self.status(),
            ..Default::default()
        }
    }

    pub fn current_id_eq(&self, id: &str) -> bool {
        self.current.lock().as_ref().is_some_and(|m| m.id == id)
    }

    pub fn queue(&self) -> Arc<[MusicInfo]> {
        let songs = self.queue.lock().clone();
        songs.into_arc()
    }

    pub fn queue_len(&self) -> usize {
        self.queue.lock().len()
    }

    pub fn queue_list_id(&self) -> String {
        self.queue_list_id.lock().clone()
    }

    pub fn index(&self) -> usize {
        *self.queue_index.lock()
    }

    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Relaxed)
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded.load(Ordering::Relaxed)
    }

    pub fn is_loading(&self) -> bool {
        self.loading.load(Ordering::Relaxed)
    }

    pub fn mode(&self) -> PlayMode {
        *self.mode.lock()
    }

    pub fn set_mode(&self, mode: PlayMode) {
        *self.mode.lock() = mode;
        self.emit(PlayerEvent::PlaybackStateChanged);
    }

    pub fn cycle_mode(&self) -> PlayMode {
        let next = self.mode().next();
        self.set_mode(next);
        next
    }

    pub fn volume(&self) -> f32 {
        *self.volume.lock()
    }

    pub fn set_volume(&self, v: f32) {
        let _control = self.control.lock();
        if !v.is_finite() {
            return;
        }
        let v = v.clamp(0.0, 1.0);
        *self.volume.lock() = v;
        if !self.muted.load(Ordering::Relaxed) {
            self.send_audio(AudioCmd::SetVolume(v));
        }
        self.emit(PlayerEvent::Volume(v));
    }

    pub fn apply_playback_settings(self: &Arc<Self>, settings: &crate::core::settings::Settings) {
        if self
            .remember_enabled
            .swap(settings.is_save_play_time, Ordering::Relaxed)
            && !settings.is_save_play_time
        {
            self.session_writer.clear();
        }
        self.apply_output_settings(settings);
        self.set_list_add_to_top(settings.list_add_location == "top");
        self.sleep_timer.lock().update(
            settings.play_timeout_minutes,
            self.desired_playing.load(Ordering::Relaxed) || self.is_loaded(),
            Instant::now(),
        );
        self.send_audio(AudioCmd::ControlWake);
    }

    pub fn apply_fx_settings(&self, settings: &crate::core::settings::Settings) {
        let had_chain = self.fx.needs_chain();
        self.fx.apply_settings(settings);
        if had_chain != self.fx.needs_chain() {
            self.send_audio(AudioCmd::RefreshFx);
        }
        crate::player::sound_effect::apply_pitch_to_player(self, settings);
    }

    /// Enable spectrum sampling for the current frontend without changing settings.
    pub fn set_visualization_enabled(&self, enabled: bool) {
        self.fx
            .frontend_viz_enable
            .store(enabled, Ordering::Relaxed);
    }

    /// Runtime policy gate for spectrum sampling (disabled in lightweight mode).
    pub fn set_policy_visualization_allowed(&self, allowed: bool) {
        self.fx.policy_viz_allowed.store(allowed, Ordering::Relaxed);
    }

    pub fn set_stop_after_current(&self, enabled: bool) {
        self.stop_after_current.store(enabled, Ordering::Relaxed);
    }

    pub fn stop_after_current(&self) -> bool {
        self.stop_after_current.load(Ordering::Relaxed)
    }

    pub fn set_sleep_timer_minutes(&self, minutes: u32) {
        let active = self.desired_playing.load(Ordering::Relaxed) || self.is_loaded();
        self.sleep_timer
            .lock()
            .arm_now(minutes, active, Instant::now());
        self.send_audio(AudioCmd::ControlWake);
    }

    pub fn sleep_timer_remaining_secs(&self) -> Option<u64> {
        self.sleep_timer
            .lock()
            .remaining(Instant::now())
            .map(|d| d.as_secs())
    }

    pub fn active_audio_path(&self) -> Option<PathBuf> {
        self.active_audio_path.lock().clone()
    }

    pub fn clear_audio_cache(&self) -> anyhow::Result<resource::CacheCleanReport> {
        // Hold the same lock as track changes until cleanup finishes. A snapshot
        // alone can protect the old track while deleting the newly selected one.
        let _control = self.control.lock();
        anyhow::ensure!(!self.is_loading(), "歌曲正在加载，请加载完成后再清理缓存");
        let active = self.active_audio_path();
        Ok(resource::clear_cache(active.as_deref()))
    }

    /// Returns 16 normalized bars (0..1) for frontend visualizers.
    pub fn spectrum(&self) -> [f32; 16] {
        *self.spectrum.lock()
    }

    pub fn tick_spectrum(&self) {
        // Spectrum is filled by the audio FX chain when playing; when idle,
        // decay bars toward zero so the visualizer settles.
        if !self.is_playing() {
            let mut bars = self.spectrum.lock();
            for b in bars.iter_mut() {
                *b *= 0.85;
            }
        }
    }

    pub fn playback_rate(&self) -> f32 {
        *self.playback_rate.lock()
    }

    pub fn set_playback_rate(&self, rate: f32) {
        let _control = self.control.lock();
        if !rate.is_finite() {
            return;
        }
        let current = self.position_ms();
        let rate = rate.clamp(0.5, 3.0);
        *self.playback_rate.lock() = rate;
        if self.is_live() {
            return;
        }
        self.paused_at_ms.store(current, Ordering::Relaxed);
        if self.playing.load(Ordering::Relaxed) {
            *self.started_at.lock() = Some(Instant::now());
        }
        self.send_audio(AudioCmd::SetSpeed(self.effective_rate()));
    }

    fn effective_rate(&self) -> f32 {
        if self.is_live() {
            1.0
        } else {
            self.playback_rate() * *self.pitch_rate.lock()
        }
    }

    fn set_pitch_rate(&self, rate: f32) {
        let _control = self.control.lock();
        let position = self.position_ms();
        *self.pitch_rate.lock() = rate;
        if self.is_live() {
            return;
        }
        self.paused_at_ms.store(position, Ordering::Relaxed);
        if self.playing.load(Ordering::Relaxed) {
            *self.started_at.lock() = Some(Instant::now());
        }
        self.send_audio(AudioCmd::SetSpeed(self.effective_rate()));
    }

    pub fn is_muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }

    pub fn toggle_mute(&self) {
        let _control = self.control.lock();
        let muted = !self.muted.fetch_xor(true, Ordering::Relaxed);
        let out = if muted { 0.0 } else { self.volume() };
        self.send_audio(AudioCmd::SetVolume(out));
        self.emit(PlayerEvent::Volume(out));
    }

    /// Effective output gain for a new `Play` command (respects mute).
    fn output_volume(&self) -> f32 {
        if self.muted.load(Ordering::Relaxed) {
            0.0
        } else {
            self.volume()
        }
    }

    pub fn lyric(&self) -> LyricInfo {
        self.lyric.lock().clone()
    }

    /// Parsed lyric lines, cached when the track lyric is stored.
    pub fn lyric_lines(&self, prefer_lx: bool) -> Arc<[LyricLine]> {
        if prefer_lx {
            let lx = self.parsed_lx.lock().clone();
            if !lx.is_empty() {
                return lx;
            }
        }
        self.parsed_lrc.lock().clone()
    }

    fn store_lyric(&self, lyric: LyricInfo) {
        let offset = self.lyric_offset.load(Ordering::Relaxed);
        *self.parsed_lrc.lock() =
            Arc::from(crate::source::lyric::adjusted_lines(&lyric, false, offset));
        *self.parsed_lx.lock() =
            Arc::from(crate::source::lyric::adjusted_lines(&lyric, true, offset));
        *self.lyric.lock() = lyric;
    }

    pub fn lyric_offset_ms(&self) -> i64 {
        self.lyric_offset.load(Ordering::Relaxed)
    }

    /// Apply to the captured track only, so a menu cannot edit a subsequent song.
    pub fn adjust_lyric_offset(&self, track_id: &str, delta: Option<i64>) -> anyhow::Result<i64> {
        let _control = self.control.lock();
        anyhow::ensure!(
            self.current_id_eq(track_id),
            "歌曲已切换，请重新打开歌词菜单"
        );
        let offset = delta
            .map(|delta| {
                self.db
                    .lyric_offset(track_id)
                    .map(|saved| saved.saturating_add(delta))
            })
            .transpose()?
            .unwrap_or(0);
        self.db.set_lyric_offset(track_id, offset)?;
        self.lyric_offset.store(offset, Ordering::Relaxed);
        self.store_lyric(self.lyric());
        self.emit(PlayerEvent::LyricChanged);
        Ok(offset)
    }

    pub fn duration_ms(&self) -> u64 {
        self.duration_ms.load(Ordering::Relaxed)
    }

    pub fn position_ms(&self) -> u64 {
        let paused = self.paused_at_ms.load(Ordering::Relaxed);
        if !self.playing.load(Ordering::Relaxed) {
            return paused;
        }
        if let Some(start) = *self.started_at.lock() {
            return paused.saturating_add(
                (start.elapsed().as_secs_f64() * 1000.0 * self.effective_rate() as f64) as u64,
            );
        }
        paused
    }

    pub fn progress(&self) -> f64 {
        let d = self.duration_ms();
        if d == 0 {
            0.0
        } else {
            (self.position_ms() as f64 / d as f64).clamp(0.0, 1.0)
        }
    }

    /// Attempt to seek to an absolute position. Returns `false` if the audio
    /// sink can't honor the request (e.g. no source loaded, or the underlying
    /// rodio decoder doesn't support precise seeking). Callers should treat a
    /// `false` result as "seek not available" and surface it to the user.
    ///
    /// The audio thread acknowledges `Sink::try_seek`; bookkeeping changes
    /// only after success and only while the same load generation is current.
    pub fn seek(&self, pos_ms: u64) -> bool {
        let generation = self.load_gen.load(Ordering::Relaxed);
        self.seek_generation(pos_ms, generation)
    }

    /// A queued seek must target the same playback, even after replaying the same ID.
    pub fn seek_generation(&self, pos_ms: u64, generation: u64) -> bool {
        if self.is_live() || generation != self.load_gen.load(Ordering::Relaxed) {
            return false;
        }
        let dur = self.duration_ms.load(Ordering::Relaxed);
        let pos = if dur > 0 { pos_ms.min(dur) } else { pos_ms };
        let (reply, result) = mpsc::channel();
        self.send_audio(AudioCmd::Seek(
            Duration::from_millis(pos),
            generation,
            reply,
        ));
        if !result.recv_timeout(Duration::from_secs(1)).unwrap_or(false) {
            return false;
        }
        let _control = self.control.lock();
        if generation != self.load_gen.load(Ordering::Relaxed) {
            return false;
        }
        let playing = self.playing.load(Ordering::Relaxed);
        self.paused_at_ms.store(pos, Ordering::Relaxed);
        if playing {
            *self.started_at.lock() = Some(Instant::now());
        }
        self.emit(PlayerEvent::Seek(pos));
        self.save_session_locked();
        true
    }

    /// Reject a stale track id before seeking the current track.
    #[allow(dead_code)]
    pub fn set_position(&self, track_id: &str, pos_ms: u64) -> bool {
        let generation = self.load_gen.load(Ordering::Relaxed);
        if !self.current_id_eq(track_id) {
            return false;
        }
        self.seek_generation(pos_ms, generation)
    }

    pub fn play_list(self: &Arc<Self>, list_id: &str, musics: Arc<[MusicInfo]>, index: usize) {
        let _control = self.control.lock();
        self.play_list_locked(list_id, musics, index);
    }

    /// Startup may begin playback only before any load/stop/pause command.
    /// Checking and installing the queue must hold the same command lock.
    #[cfg(test)]
    fn play_startup_list(self: &Arc<Self>, list_id: &str, musics: Arc<[MusicInfo]>) -> bool {
        self.play_startup_list_if(list_id, musics, || true)
    }

    pub(crate) fn play_startup_list_if(
        self: &Arc<Self>,
        list_id: &str,
        musics: Arc<[MusicInfo]>,
        still_selected: impl FnOnce() -> bool,
    ) -> bool {
        let _control = self.control.lock();
        if self.load_gen.load(Ordering::Relaxed) != 0
            || self.external_gen.load(Ordering::Relaxed) != 0
            || self.current.lock().is_some()
            || self.closed.load(Ordering::Acquire)
            || musics.is_empty()
            || !still_selected()
        {
            return false;
        }
        self.play_list_locked(list_id, musics, 0);
        true
    }

    fn play_list_locked(self: &Arc<Self>, list_id: &str, musics: Arc<[MusicInfo]>, index: usize) {
        self.external_gen.fetch_add(1, Ordering::Relaxed);
        if self.closed.load(Ordering::Acquire) || index >= musics.len() {
            return;
        }
        self.later.lock().clear();
        // The shared queue already retains SDK metadata for every entry.
        self.cache_meta(&musics[index]);
        *self.queue_list_id.lock() = list_id.to_string();
        *self.queue.lock() = musics.into();
        self.played.lock().clear();
        self.emit(PlayerEvent::QueueChange);
        self.play_index_locked(index);
    }

    pub fn play_music(self: &Arc<Self>, music: MusicInfo) {
        let _control = self.control.lock();
        self.play_music_locked(music);
    }

    fn play_music_locked(self: &Arc<Self>, music: MusicInfo) {
        self.external_gen.fetch_add(1, Ordering::Relaxed);
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        self.cache_meta(&music);
        let slim = music.slim_for_queue();
        {
            let mut q = self.queue.lock();
            let position = q.iter().position(|m| m.id == slim.id);
            if let Some(i) = position {
                let mut next = q.to_vec();
                next[i] = slim;
                *q = next.into();
                drop(q);
                self.emit(PlayerEvent::QueueChange);
                self.play_index_locked(i);
                return;
            }
        }
        let mut q = self.queue.lock();
        let mut next = Vec::with_capacity(q.len() + 1);
        next.extend(q.iter().cloned());
        next.push(slim);
        let i = next.len() - 1;
        *q = next.into();
        drop(q);
        self.emit(PlayerEvent::QueueChange);
        self.play_index_locked(i);
    }

    /// Swap the current queue slot to another source copy and start playback.
    pub fn replace_current(self: &Arc<Self>, music: MusicInfo) {
        let _control = self.control.lock();
        self.replace_current_locked(music);
    }

    fn replace_current_locked(self: &Arc<Self>, music: MusicInfo) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        if self.temporary.load(Ordering::Relaxed) {
            self.load_locked(music);
            return;
        }
        self.cache_meta(&music);
        let slim = music.slim_for_queue();
        let index = *self.queue_index.lock();
        {
            let mut q = self.queue.lock();
            if index < q.len() {
                let mut next = q.to_vec();
                next[index] = slim;
                *q = next.into();
            } else {
                drop(q);
                self.play_music_locked(music);
                return;
            }
        }
        self.emit(PlayerEvent::QueueChange);
        self.play_index_locked(index);
    }

    pub fn play_index(self: &Arc<Self>, index: usize) {
        let _control = self.control.lock();
        self.play_index_locked(index);
    }

    // Queue selection, generation validation and load transition form one command.
    // Callers of the *_locked helpers must hold `control` throughout.
    fn play_index_locked(self: &Arc<Self>, index: usize) {
        self.external_gen.fetch_add(1, Ordering::Relaxed);
        let wrap = matches!(
            self.mode(),
            PlayMode::ListLoop | PlayMode::Random | PlayMode::SingleLoop
        );
        self.play_index_direction_locked(index, false, wrap);
    }

    fn play_index_direction_locked(self: &Arc<Self>, index: usize, backwards: bool, wrap: bool) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        let queue = self.queue.lock();
        if index >= queue.len() {
            self.set_status("列表为空");
            return;
        }
        let count = if wrap {
            queue.len()
        } else if backwards {
            index + 1
        } else {
            queue.len() - index
        };
        let selection = (|| -> anyhow::Result<Option<(usize, MusicInfo)>> {
            for offset in 0..count {
                let candidate = if backwards {
                    (index + queue.len() - offset) % queue.len()
                } else {
                    (index + offset) % queue.len()
                };
                if !self.db.check_disliked(&queue[candidate])? {
                    let music = self.enrich_meta(queue[candidate].clone())?;
                    let to_top = self.list_add_to_top.load(Ordering::Relaxed);
                    if !self.db.contains_music(LIST_TEMP, &music.id)? {
                        self.db
                            .add_musics(LIST_TEMP, std::slice::from_ref(&music), to_top)?;
                    }
                    return Ok(Some((candidate, music)));
                }
            }
            Ok(None)
        })();
        let (index, music) = match selection {
            Ok(Some(selected)) => selected,
            Err(error) => {
                self.set_status(format!("读取播放列表失败: {error}"));
                return;
            }
            Ok(None) => {
                drop(queue);
                self.stop_locked();
                self.set_status("没有可播放的歌曲（其余歌曲已标记为不喜欢）");
                return;
            }
        };
        drop(queue);
        self.temporary.store(false, Ordering::Relaxed);
        *self.queue_index.lock() = index;
        {
            let mut played = self.played.lock();
            played.push(index);
            if played.len() > MAX_PLAYED {
                let extra = played.len() - MAX_PLAYED;
                played.drain(0..extra);
            }
        }
        self.emit(PlayerEvent::PlaybackStateChanged);
        self.load_locked(music);
    }

    fn cache_meta(&self, music: &MusicInfo) {
        let Some(meta) = music.meta.as_ref() else {
            return;
        };
        let mut cache = self.meta_cache.lock();
        if cache.len() >= META_CACHE_MAX && !cache.contains_key(&music.id) {
            // Evict roughly half instead of wiping (avoids rebuild spikes).
            let drop_n = cache.len() / 2;
            let keys: Vec<String> = cache.keys().take(drop_n).cloned().collect();
            for key in keys {
                cache.remove(&key);
            }
        }
        cache.insert(music.id.clone(), meta.clone());
    }

    pub fn stash_and_slim(&self, musics: &[MusicInfo]) -> Arc<[MusicInfo]> {
        Arc::from(musics)
    }

    pub fn stash_and_slim_arc(&self, musics: Arc<[MusicInfo]>) -> Arc<[MusicInfo]> {
        musics
    }

    fn enrich_meta(&self, mut music: MusicInfo) -> anyhow::Result<MusicInfo> {
        if music.meta.is_some() {
            return Ok(music);
        }
        if let Some(meta) = self.meta_cache.lock().get(&music.id).cloned() {
            music.meta = Some(meta);
            return Ok(music);
        }
        if let Some(meta) = self.db.read_music_meta(&music.id)? {
            self.cache_meta(&MusicInfo {
                meta: Some(meta.clone()),
                ..music.clone()
            });
            music.meta = Some(meta);
        }
        Ok(music)
    }

    pub fn set_list_add_to_top(&self, to_top: bool) {
        self.list_add_to_top.store(to_top, Ordering::Relaxed);
    }

    pub fn toggle(self: &Arc<Self>) {
        let _control = self.control.lock();
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        // Snapshot through the accessor so no active_radio guard survives into
        // pause/reload, which both acquire that mutex again.
        if let Some(station) = self.current_radio() {
            if self.playing.load(Ordering::Relaxed)
                || (self.loading.load(Ordering::Relaxed)
                    && self.desired_playing.load(Ordering::Relaxed))
            {
                self.pause_locked();
            } else {
                self.load_radio_locked((*station).clone());
            }
            return;
        }
        if self.current().is_none() {
            if self.play_later_locked() {
                return;
            }
            if !self.queue.lock().is_empty() {
                let index = *self.queue_index.lock();
                self.play_index_locked(index);
            }
            return;
        }
        // A track whose URL never resolved (offline, source missing, expired link)
        // must reload rather than "resume" a decoder that was never opened — that
        // used to flip the bar to 播放中 while staying silent.
        if self.loading.load(Ordering::Relaxed) {
            if self.desired_playing.load(Ordering::Relaxed) {
                self.pause_locked();
            } else {
                self.resume_locked();
            }
            return;
        }
        if !self.loaded.load(Ordering::Relaxed) {
            if let Some(music) = self.current() {
                self.load_at_locked((*music).clone(), self.position_ms());
            }
            return;
        }
        if self.playing.load(Ordering::Relaxed) {
            self.pause_locked();
        } else {
            self.resume_locked();
        }
    }

    pub fn pause(&self) {
        let _control = self.control.lock();
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        self.pause_locked();
    }

    fn pause_locked(&self) {
        self.external_gen.fetch_add(1, Ordering::Relaxed);
        self.diagnose("控制", "暂停");
        if self.active_radio.lock().is_some() {
            self.desired_playing.store(false, Ordering::Relaxed);
            self.loading.store(false, Ordering::Relaxed);
            self.loaded.store(false, Ordering::Relaxed);
            self.buffering.store(false, Ordering::Relaxed);
            self.paused_at_ms
                .store(self.position_ms(), Ordering::Relaxed);
            *self.started_at.lock() = None;
            self.playing.store(false, Ordering::Relaxed);
            self.load_gen.fetch_add(1, Ordering::Relaxed);
            self.send_audio(AudioCmd::Stop);
            {
                let mut routes = self.radio_routes.lock();
                routes.generation = self.load_gen.load(Ordering::Relaxed);
                routes.phase = "已暂停".into();
            }
            self.set_status("已暂停（电台已断开）");
            self.emit(PlayerEvent::Pause);
            return;
        }
        self.history_writer
            .save(self.listening.lock().checkpoint(Instant::now(), true, true));
        if self.current.lock().is_none() {
            // An explicit pause before startup resolution is still user intent.
            self.load_gen.fetch_add(1, Ordering::Relaxed);
        }
        self.desired_playing.store(false, Ordering::Relaxed);
        self.paused_at_ms
            .store(self.position_ms(), Ordering::Relaxed);
        *self.started_at.lock() = None;
        self.playing.store(false, Ordering::Relaxed);
        self.send_audio(AudioCmd::Pause);
        self.set_status("已暂停");
        self.emit(PlayerEvent::Pause);
        self.save_session_locked();
    }

    /// External services (OpenAPI/MPRIS) must use the same entry point as the
    /// UI: without a loaded decoder, "play" has to reload the current track
    /// instead of flipping the bar to 播放中 while staying silent.
    pub fn resume(self: &Arc<Self>) {
        let _control = self.control.lock();
        self.resume_locked();
    }

    fn resume_locked(self: &Arc<Self>) {
        self.external_gen.fetch_add(1, Ordering::Relaxed);
        self.diagnose("控制", "恢复");
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        if let Some(station) = self.current_radio() {
            if !self.playing.load(Ordering::Relaxed) && !self.loading.load(Ordering::Relaxed) {
                self.load_radio_locked((*station).clone());
            }
            return;
        }
        if self.playing.load(Ordering::Relaxed) {
            return;
        }
        self.desired_playing.store(true, Ordering::Relaxed);
        if self.loading.load(Ordering::Relaxed) {
            return;
        }
        if !self.loaded.load(Ordering::Relaxed) {
            if let Some(music) = self.current() {
                self.load_at_locked((*music).clone(), self.position_ms());
            } else {
                if self.play_later_locked() {
                    return;
                }
                let index = self.index();
                self.play_index_locked(index);
            }
            return;
        }
        self.send_audio(AudioCmd::Resume);
        self.listening.lock().resume(Instant::now());
        *self.started_at.lock() = Some(Instant::now());
        self.playing.store(true, Ordering::Relaxed);
        self.set_status("播放中");
        self.emit(PlayerEvent::Play);
        self.save_session_locked();
    }

    pub fn stop(&self) {
        let _control = self.control.lock();
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        self.stop_locked();
        self.save_session_locked();
        self.consecutive_errors.store(0, Ordering::Relaxed);
    }

    fn stop_locked(&self) {
        self.external_gen.fetch_add(1, Ordering::Relaxed);
        self.diagnose("控制", "停止");
        self.sleep_timer.lock().reset();
        self.stop_after_current.store(false, Ordering::Relaxed);
        self.halt_audio_locked();
    }

    fn halt_audio_locked(&self) {
        self.history_writer
            .save(self.listening.lock().finish(Instant::now()));
        self.desired_playing.store(false, Ordering::Relaxed);
        self.loading.store(false, Ordering::Relaxed);
        self.buffering.store(false, Ordering::Relaxed);
        *self.load_error.lock() = None;
        *self.active_audio_path.lock() = None;
        *self.file_quality.lock() = None;
        self.load_gen.fetch_add(1, Ordering::Relaxed);
        self.send_audio(AudioCmd::Stop);
        {
            let mut routes = self.radio_routes.lock();
            routes.generation = self.load_gen.load(Ordering::Relaxed);
            routes.phase = "已停止".into();
        }
        self.loaded.store(false, Ordering::Relaxed);
        self.playing.store(false, Ordering::Relaxed);
        self.paused_at_ms.store(0, Ordering::Relaxed);
        self.duration_ms.store(0, Ordering::Relaxed);
        *self.started_at.lock() = None;
        self.set_status("已停止");
        self.emit(PlayerEvent::Stop);
        self.emit_track_change();
    }

    pub fn play_radio(self: &Arc<Self>, station: RadioStation, context: Vec<RadioStation>) {
        let _control = self.control.lock();
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        let ctx: Arc<[RadioStation]> = if context.is_empty() {
            Arc::from([station.clone()])
        } else {
            Arc::from(context)
        };
        let idx = ctx.iter().position(|s| s.uuid == station.uuid).unwrap_or(0);
        *self.radio_context.lock() = ctx;
        *self.radio_index.lock() = idx;
        self.load_radio_locked(station);
    }

    pub fn play_radio_index(self: &Arc<Self>, context: Vec<RadioStation>, index: usize) {
        let _control = self.control.lock();
        if self.closed.load(Ordering::Acquire) || index >= context.len() {
            return;
        }
        let station = context[index].clone();
        *self.radio_context.lock() = Arc::from(context);
        *self.radio_index.lock() = index;
        self.load_radio_locked(station);
    }

    fn play_radio_step_locked(self: &Arc<Self>, forward: bool) -> bool {
        let ctx = self.radio_context.lock().clone();
        if ctx.is_empty() {
            return false;
        }
        let cur = *self.radio_index.lock();
        let next = if forward {
            (cur + 1) % ctx.len()
        } else if cur == 0 {
            ctx.len() - 1
        } else {
            cur - 1
        };
        *self.radio_index.lock() = next;
        self.load_radio_locked(ctx[next].clone());
        true
    }

    // Under control: a natural end keeps its generation for the route UI,
    // but may still have delayed metadata or buffering notifications.
    fn accepts_live_event(&self, generation: u64) -> bool {
        self.load_gen.load(Ordering::Relaxed) == generation
            && (self.is_loading() || self.is_loaded())
    }

    fn radio_callbacks(self: &Arc<Self>, my_gen: u64) -> stream::LiveCallbacks {
        stream::LiveCallbacks {
            on_route: {
                let weak = Arc::downgrade(self);
                Arc::new(move |index, attempt, phase| {
                    if let Some(p) = weak.upgrade() {
                        p.update_radio_route(my_gen, index, attempt, phase);
                    }
                })
            },
            on_candidate: {
                let weak = Arc::downgrade(self);
                Arc::new(move |parent, candidate| {
                    weak.upgrade()
                        .map(|p| p.add_radio_route(my_gen, parent, candidate))
                        .unwrap_or(parent)
                })
            },
            on_meta: {
                let weak = Arc::downgrade(self);
                Arc::new(move |title| {
                    if let Some(p) = weak.upgrade() {
                        let _control = p.control.lock();
                        if p.accepts_live_event(my_gen) {
                            *p.radio_live_title.lock() = Some(title.clone());
                            p.emit(PlayerEvent::LiveMeta(title));
                        }
                    }
                })
            },
            on_buffering: {
                let weak = Arc::downgrade(self);
                Arc::new(move |buf| {
                    if let Some(p) = weak.upgrade() {
                        // Serialize delayed events with stop and station changes.
                        let _control = p.control.lock();
                        if p.accepts_live_event(my_gen) {
                            p.buffering.store(buf, Ordering::Relaxed);
                            p.emit(PlayerEvent::Buffering(buf));
                        }
                    }
                })
            },
            on_fatal: {
                let weak = Arc::downgrade(self);
                Arc::new(move |err| {
                    if let Some(p) = weak.upgrade() {
                        p.report_load_error(my_gen, err);
                    }
                })
            },
        }
    }

    fn load_radio_locked(self: &Arc<Self>, station: RadioStation) {
        self.external_gen.fetch_add(1, Ordering::Relaxed);
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        let same_station = self
            .active_radio
            .lock()
            .as_ref()
            .is_some_and(|active| active.uuid == station.uuid);
        if !same_station {
            *self.radio_route_override.lock() = None;
        }
        self.save_session_locked();
        self.halt_audio_locked();
        *self.current.lock() = None;
        let station_arc = Arc::new(station.clone());
        *self.active_radio.lock() = Some(station_arc.clone());
        *self.radio_live_title.lock() = None;
        self.duration_ms.store(0, Ordering::Relaxed);
        self.paused_at_ms.store(0, Ordering::Relaxed);
        self.lyric_offset.store(0, Ordering::Relaxed);
        self.store_lyric(LyricInfo::default());
        self.emit_track_change();
        self.set_status(format!("正在连接电台 · {}…", station.name));
        let my_gen = self.load_gen.fetch_add(1, Ordering::Relaxed) + 1;
        *self.radio_routes.lock() = diagnostics::RadioRoutes {
            station_id: station.uuid.clone(),
            generation: my_gen,
            phase: "解析中".into(),
            ..Default::default()
        };
        self.diagnose("电台", "开始解析线路");
        self.lyric_request.fetch_add(1, Ordering::Relaxed);
        self.desired_playing.store(true, Ordering::Relaxed);
        self.loading.store(true, Ordering::Relaxed);
        self.buffering.store(false, Ordering::Relaxed);
        let timeout_minutes = self.settings.read().play_timeout_minutes;
        self.sleep_timer
            .lock()
            .update(timeout_minutes, true, Instant::now());
        self.send_audio(AudioCmd::ControlWake);

        let player = Arc::clone(self);
        if !crate::core::worker::spawn_urgent(move || {
            if player.load_gen.load(Ordering::Relaxed) != my_gen {
                return;
            }
            let resolver = player.radio_resolver.lock().clone();
            let mut candidates = if let Some(resolver) = resolver {
                resolver(&station)
            } else {
                let raw = station.primary_url();
                if raw.is_empty() {
                    Vec::new()
                } else {
                    vec![ResolvedStream {
                        url: raw.to_string(),
                        kind: if looks_like_hls_url(raw) {
                            StreamKind::Hls
                        } else {
                            StreamKind::Progressive
                        },
                    }]
                }
            };
            if player.load_gen.load(Ordering::Relaxed) != my_gen {
                return;
            }

            let preferred = match player.db.read_kv(&format!("radio_route:{}", station.uuid)) {
                Ok(preferred) => preferred,
                Err(error) => {
                    player.report_load_error(my_gen, format!("读取电台线路失败: {error}"));
                    return;
                }
            };
            {
                let control = player.control.lock();
                if player.load_gen.load(Ordering::Relaxed) != my_gen {
                    return;
                }
                if let Some(index) = preferred
                    .as_ref()
                    .and_then(|url| candidates.iter().position(|route| &route.url == url))
                {
                    candidates.swap(0, index);
                }
                let override_route = player.radio_route_override.lock().take();
                if let Some((route, _)) = &override_route {
                    candidates.retain(|candidate| candidate.url != route.url);
                    candidates.insert(0, route.clone());
                }
                if candidates.is_empty() {
                    // report_load_error takes control again and rechecks the generation.
                    drop(control);
                    player.report_load_error(my_gen, "电台没有可用的流媒体地址".into());
                    return;
                }
                let mut routes = player.radio_routes.lock();
                routes.preferred = preferred.as_ref().and_then(|url| {
                    candidates
                        .iter()
                        .position(|candidate| &candidate.url == url)
                });
                routes.candidates = candidates.clone();
                routes.persist_urls = vec![None; candidates.len()];
                if let Some((_, parent)) = override_route {
                    routes.persist_urls[0] = Some(parent);
                }
            }

            let callbacks = player.radio_callbacks(my_gen);
            let proxy = match crate::core::http::proxy_fingerprint(&player.settings.read()) {
                Ok(p) => (!p.is_empty()).then_some(p),
                Err(e) => {
                    player.report_load_error(my_gen, e.to_string());
                    return;
                }
            };
            let source = match stream::open_live_source(
                candidates,
                proxy,
                my_gen,
                player.load_gen.clone(),
                callbacks,
            ) {
                Ok(src) => src,
                Err(e) => {
                    player.report_load_error(my_gen, e);
                    return;
                }
            };
            if player.load_gen.load(Ordering::Relaxed) != my_gen {
                return;
            }

            let (reply_tx, reply_rx) = mpsc::channel();
            {
                let _control = player.control.lock();
                if player.load_gen.load(Ordering::Relaxed) != my_gen {
                    return;
                }
                player.send_audio(AudioCmd::PlayLive {
                    generation: my_gen,
                    source,
                    volume: player.output_volume(),
                    reply: reply_tx,
                });
            }

            let outcome = reply_rx
                .recv_timeout(Duration::from_secs(10))
                .unwrap_or_else(|_| Err("音频线程未响应".into()));
            let control = player.control.lock();
            if player.load_gen.load(Ordering::Relaxed) != my_gen
                || !player.loading.load(Ordering::Relaxed)
            {
                return;
            }
            match outcome {
                Ok(()) => {
                    let playing = player.desired_playing.load(Ordering::Relaxed);
                    player.diagnose(
                        "音频",
                        if playing {
                            "音频设备已确认播放"
                        } else {
                            "音频已加载，保持暂停"
                        },
                    );
                    player.loading.store(false, Ordering::Relaxed);
                    player.loaded.store(true, Ordering::Relaxed);
                    player.playing.store(playing, Ordering::Relaxed);
                    player.paused_at_ms.store(0, Ordering::Relaxed);
                    *player.started_at.lock() = playing.then(Instant::now);
                    player.consecutive_errors.store(0, Ordering::Relaxed);
                    *player.load_error.lock() = None;
                    player.set_status(format!(
                        "{} · {}",
                        if playing { "直播中" } else { "已暂停" },
                        station.name
                    ));
                    drop(control);
                    if playing {
                        // The hook only schedules work, capturing the restore epoch
                        // after this acknowledgement is complete.
                        if let Some(cb) = player.on_radio_played.lock().clone() {
                            cb(&station);
                        }
                    }
                    player.emit(if playing {
                        PlayerEvent::Play
                    } else {
                        PlayerEvent::Pause
                    });
                }
                Err(e) => {
                    drop(control);
                    player.report_load_error(my_gen, e);
                }
            }
        }) {
            self.reject_load_locked();
        }
    }

    pub fn next(self: &Arc<Self>) {
        let _control = self.control.lock();
        self.next_locked(false);
    }

    fn next_locked(self: &Arc<Self>, natural_end: bool) {
        if !natural_end && self.active_radio.lock().is_some() {
            let _ = self.play_radio_step_locked(true);
            return;
        }
        if self.play_later_locked() {
            return;
        }
        let was_temporary = self.temporary.swap(false, Ordering::Relaxed);
        let mode = self.mode();
        if natural_end && mode == PlayMode::None {
            self.stop_locked();
            return;
        }
        let len = self.queue.lock().len();
        if len == 0 {
            if was_temporary {
                self.stop_locked();
            }
            return;
        }
        let cur = *self.queue_index.lock();
        let next = match mode {
            PlayMode::SingleLoop if natural_end => cur,
            PlayMode::Random if len > 1 => (cur + 1 + self.random_index(len - 1)) % len,
            PlayMode::Random => 0,
            PlayMode::List => {
                if cur + 1 >= len {
                    self.stop_locked();
                    return;
                }
                cur + 1
            }
            PlayMode::ListLoop | PlayMode::None | PlayMode::SingleLoop => (cur + 1) % len,
        };
        self.play_index_locked(next);
    }

    pub fn prev(self: &Arc<Self>) {
        let _control = self.control.lock();
        if self.active_radio.lock().is_some() {
            let _ = self.play_radio_step_locked(false);
            return;
        }
        if self.temporary.load(Ordering::Relaxed) && self.queue_len() > 0 {
            self.play_index_locked(self.index());
            return;
        }
        let len = self.queue.lock().len();
        if len == 0 {
            return;
        }
        let cur = *self.queue_index.lock();
        let prev = if cur == 0 { len - 1 } else { cur - 1 };
        self.play_index_direction_locked(prev, true, true);
    }

    fn random_index(&self, len: usize) -> usize {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};
        let mut hasher = DefaultHasher::new();
        crate::core::models::now_ms().hash(&mut hasher);
        (hasher.finish() as usize) % len
    }

    fn load_locked(self: &Arc<Self>, music: MusicInfo) {
        self.load_at_locked(music, 0);
    }

    fn load_at_locked(self: &Arc<Self>, music: MusicInfo, start_ms: u64) {
        self.external_gen.fetch_add(1, Ordering::Relaxed);
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        self.halt_audio_locked();
        *self.active_radio.lock() = None;
        *self.radio_live_title.lock() = None;
        self.buffering.store(false, Ordering::Relaxed);
        let music = match self.enrich_meta(music) {
            Ok(music) => music,
            Err(error) => {
                self.set_status(format!("读取歌曲元数据失败: {error}"));
                return;
            }
        };
        *self.current.lock() = Some(Arc::new(music.clone()));
        self.duration_ms.store(music.duration_ms, Ordering::Relaxed);
        self.paused_at_ms.store(start_ms, Ordering::Relaxed);
        self.lyric_offset.store(0, Ordering::Relaxed);
        self.store_lyric(LyricInfo::default());
        self.emit_track_change();
        self.set_status("正在获取播放地址…");
        let my_gen = self.load_gen.fetch_add(1, Ordering::Relaxed) + 1;
        self.diagnose("歌曲", "开始加载播放资源");
        let lyric_request = self.lyric_request.fetch_add(1, Ordering::Relaxed) + 1;
        self.desired_playing.store(true, Ordering::Relaxed);
        self.loading.store(true, Ordering::Relaxed);
        self.save_session_locked();
        let timeout_minutes = self.settings.read().play_timeout_minutes;
        self.sleep_timer
            .lock()
            .update(timeout_minutes, true, Instant::now());
        self.send_audio(AudioCmd::ControlWake);
        let player = Arc::clone(self);
        let music_r = music.clone();
        // Resolve + optional cache download off the UI thread — previously
        // blocked GTK for the whole HTTP round-trip (felt like a freeze).
        if !crate::core::worker::spawn_urgent(move || {
            if player.load_gen.load(Ordering::Relaxed) != my_gen {
                return;
            }
            let quality = player.settings.read().play_quality;
            let resolved = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                player.resources.resolve(&music_r, quality, &|| {
                    player.load_gen.load(Ordering::Relaxed) != my_gen
                })
            }))
            .unwrap_or_else(|_| Err("播放资源加载发生异常".into()));
            let path = match resolved {
                Ok(path) => path,
                Err(e) => {
                    player.report_failure(my_gen, e);
                    return;
                }
            };
            if player.load_gen.load(Ordering::Relaxed) != my_gen {
                return;
            }
            let (gain, file_quality) = if music_r.file_path.is_some() {
                let mode = if music_r.source == crate::core::models::Source::Local {
                    player.settings.read().replay_gain
                } else {
                    diagnostics::ReplayGainMode::Off
                };
                replaygain::read_playback_info(std::path::Path::new(&path), mode)
            } else {
                (1.0, None)
            };
            // Re-read mute/volume/speed here — user may have toggled mute
            // while the URL was still resolving.
            let (reply_tx, reply_rx) = mpsc::channel();
            {
                let _control = player.control.lock();
                if player.load_gen.load(Ordering::Relaxed) != my_gen {
                    return;
                }
                *player.active_audio_path.lock() = Some(PathBuf::from(&path));
                *player.file_quality.lock() = file_quality.map(|label| (path.clone(), label));
                player.send_audio(AudioCmd::Play {
                    generation: my_gen,
                    path,
                    volume: player.output_volume(),
                    speed: player.effective_rate(),
                    gain,
                    start_ms,
                    reply: reply_tx,
                });
            }
            // This is a dedicated worker, never the GTK thread: wait for the
            // audio thread to confirm the device/file/decoder really opened.
            let outcome = reply_rx
                .recv_timeout(Duration::from_secs(20))
                .unwrap_or_else(|_| Err("音频线程未响应".into()));
            let control = player.control.lock();
            if player.load_gen.load(Ordering::Relaxed) != my_gen {
                return;
            }
            match outcome {
                Ok((decoded_duration, start_ms)) => {
                    let playing = player.desired_playing.load(Ordering::Relaxed);
                    player.diagnose(
                        "音频",
                        if playing {
                            "音频设备已确认播放"
                        } else {
                            "音频已加载，保持暂停"
                        },
                    );
                    player.loading.store(false, Ordering::Relaxed);
                    player.duration_ms.store(
                        decoded_duration
                            .map(|d: Duration| d.as_millis().min(u64::MAX as u128) as u64)
                            .filter(|&duration| duration > 0)
                            .unwrap_or(music_r.duration_ms),
                        Ordering::Relaxed,
                    );
                    player.paused_at_ms.store(start_ms, Ordering::Relaxed);
                    *player.started_at.lock() = playing.then(Instant::now);
                    let mut heard_music = music_r.clone();
                    heard_music.duration_ms = player.duration_ms();
                    player.listening.lock().begin(
                        &heard_music,
                        player.db.history_epoch(),
                        playing,
                        Instant::now(),
                    );
                    player.loaded.store(true, Ordering::Relaxed);
                    player.playing.store(playing, Ordering::Relaxed);
                    player.consecutive_errors.store(0, Ordering::Relaxed);
                    *player.load_error.lock() = None;
                    player.set_status(format!(
                        "{} · {}",
                        if playing { "播放中" } else { "已暂停" },
                        music_r.display_title()
                    ));
                    player.emit(if playing {
                        PlayerEvent::Play
                    } else {
                        PlayerEvent::Pause
                    });
                }
                Err(e) => {
                    drop(control);
                    player.report_load_error(my_gen, e);
                }
            }
        }) {
            self.reject_load_locked();
            return;
        }
        // Lyric fetch off the play path so URL resolve isn't blocked by lyric HTTP.
        let player = Arc::clone(self);
        let music_l = music;
        if !crate::core::worker::spawn_urgent(move || {
            player.fetch_lyric_request(&music_l, my_gen, lyric_request);
        }) {
            self.diagnose("任务调度", "后台繁忙，歌词未加载，可稍后刷新");
        }
    }

    /// Refresh a binding or a restored track without invalidating audio playback.
    pub fn reload_lyric(self: &Arc<Self>, id: &str) {
        let _control = self.control.lock();
        let Some(music) = self.current().filter(|music| music.id == id) else {
            return;
        };
        let generation = self.load_gen.load(Ordering::Relaxed);
        let request = self.lyric_request.fetch_add(1, Ordering::Relaxed) + 1;
        let player = self.clone();
        if !crate::core::worker::spawn_urgent(move || {
            player.fetch_lyric_request(&music, generation, request);
        }) {
            self.diagnose("任务调度", "后台繁忙，歌词刷新未执行");
        }
    }

    fn fetch_lyric_request(&self, music: &MusicInfo, generation: u64, request: u64) {
        if self.load_gen.load(Ordering::Relaxed) != generation
            || self.lyric_request.load(Ordering::Relaxed) != request
        {
            return;
        }
        if let Ok(lyric) = self.resources.lyric(music) {
            self.apply_lyric_generation(&music.id, generation, request, lyric);
        }
    }

    pub fn apply_lyric_if_current(&self, id: &str, lyric: LyricInfo) {
        let _control = self.control.lock();
        if !self.current_id_eq(id) {
            return;
        }
        // A manual edit wins over any request that was already in flight.
        self.lyric_request.fetch_add(1, Ordering::Relaxed);
        self.store_current_lyric(id, lyric);
    }

    fn apply_lyric_generation(&self, id: &str, generation: u64, request: u64, lyric: LyricInfo) {
        let _control = self.control.lock();
        if generation != self.load_gen.load(Ordering::Relaxed)
            || request != self.lyric_request.load(Ordering::Relaxed)
            || !self.current_id_eq(id)
        {
            return;
        }
        self.store_current_lyric(id, lyric);
    }

    fn store_current_lyric(&self, id: &str, lyric: LyricInfo) {
        match self.db.lyric_offset(id) {
            Ok(offset) => self.lyric_offset.store(offset, Ordering::Relaxed),
            Err(error) => eprintln!("读取歌词微调失败: {error}"),
        }
        self.store_lyric(lyric);
        self.emit(PlayerEvent::LyricChanged);
    }

    // Called with control held. Queue pressure is temporary: preserve the item
    // and position for retry without feeding the track-error auto-skip policy.
    fn reject_load_locked(&self) {
        self.load_gen.fetch_add(1, Ordering::Relaxed);
        self.desired_playing.store(false, Ordering::Relaxed);
        self.loading.store(false, Ordering::Relaxed);
        self.loaded.store(false, Ordering::Relaxed);
        self.playing.store(false, Ordering::Relaxed);
        self.buffering.store(false, Ordering::Relaxed);
        *self.load_error.lock() = None;
        self.radio_routes.lock().phase = "后台繁忙".into();
        self.set_status("后台任务繁忙，请稍后按播放重试");
        self.diagnose("任务调度", "播放加载未入队，可稍后重试");
        self.emit(PlayerEvent::LoadFailed);
        self.emit(PlayerEvent::Pause);
        self.save_session_locked();
    }

    /// Publish a real error state for URL, cache, device, file and decoder
    /// failures alike. The audio loop advances policy without a GTK callback.
    fn report_load_error(&self, my_gen: u64, reason: String) {
        self.report_failure(my_gen, resource::PlaybackFailure::Track(reason));
    }

    fn report_failure(&self, my_gen: u64, failure: resource::PlaybackFailure) {
        let reason = failure.to_string();
        let _control = self.control.lock();
        if self.load_gen.load(Ordering::Relaxed) != my_gen {
            return;
        }
        eprintln!("playback: {reason}");
        // An output device can finish opening after the worker timed out. Revoke
        // that Play command before recording the error for the policy loop.
        let error_generation = self.load_gen.fetch_add(1, Ordering::Relaxed) + 1;
        {
            let mut routes = self.radio_routes.lock();
            routes.generation = error_generation;
            routes.phase = "连接失败".into();
        }
        self.send_audio(AudioCmd::Stop);
        self.loaded.store(false, Ordering::Relaxed);
        self.loading.store(false, Ordering::Relaxed);
        self.playing.store(false, Ordering::Relaxed);
        if self.buffering.swap(false, Ordering::Relaxed) {
            self.emit(PlayerEvent::Buffering(false));
        }
        *self.started_at.lock() = None;
        *self.active_audio_path.lock() = None;
        if !matches!(failure, resource::PlaybackFailure::Track(_)) {
            self.desired_playing.store(false, Ordering::Relaxed);
            self.consecutive_errors.store(0, Ordering::Relaxed);
            *self.load_error.lock() = None;
        } else {
            self.consecutive_errors.fetch_add(1, Ordering::Relaxed);
            *self.load_error.lock() = Some((error_generation, reason.clone()));
        }
        self.diagnose_failure(&reason);
        self.set_status(format!("播放失败: {reason}"));
        self.emit(PlayerEvent::Stop);
        self.emit(match failure {
            resource::PlaybackFailure::Blocked(block) => PlayerEvent::PlaybackBlocked(block),
            resource::PlaybackFailure::RelinkRequired => PlayerEvent::RelinkRequired,
            resource::PlaybackFailure::Track(_) => PlayerEvent::LoadFailed,
        });
        self.send_audio(AudioCmd::ControlWake);
    }

    /// Called by the existing audio thread at its command/decoder boundaries.
    /// Stale completion/error signals cannot advance a replacement track.
    fn advance_playback(self: &Arc<Self>, ended_generation: Option<u64>) {
        let _control = self.control.lock();
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        let generation = self.load_gen.load(Ordering::Relaxed);
        let (timeout_minutes, wait_play_end, auto_skip) = {
            let settings = self.settings.read();
            (
                settings.play_timeout_minutes,
                settings.wait_play_end_stop,
                settings.auto_skip_on_error,
            )
        };
        let ended = ended_generation == Some(generation);
        self.history_writer.save(
            self.listening
                .lock()
                .checkpoint(Instant::now(), ended, ended),
        );
        let timed_out = {
            let mut timer = self.sleep_timer.lock();
            let now = Instant::now();
            timer.update(
                timeout_minutes,
                self.desired_playing.load(Ordering::Relaxed) || self.is_loaded(),
                now,
            );
            timer.expired(now)
        };
        if timed_out
            && (!wait_play_end
                || ended
                || (!self.is_playing() && !self.loading.load(Ordering::Relaxed)))
        {
            self.stop_locked();
            self.set_status("播放已按超时设置停止");
            return;
        }
        let pending_error = self.load_error.lock().take();
        if let Some((failed_generation, reason)) = pending_error {
            if failed_generation != generation {
                return;
            }
            if self.active_radio.lock().is_some() {
                self.consecutive_errors.store(0, Ordering::Relaxed);
                self.desired_playing.store(false, Ordering::Relaxed);
                self.set_status(format!("电台连接失败: {reason}"));
                return;
            }
            let retry = self.desired_playing.load(Ordering::Relaxed)
                && auto_skip
                && self.consecutive_errors.load(Ordering::Relaxed) <= MAX_CONSECUTIVE_ERRORS
                && (self.queue_len() > 1
                    || !self.later.lock().is_empty()
                    || self.temporary.load(Ordering::Relaxed));
            if retry {
                self.next_locked(false);
            } else {
                self.consecutive_errors.store(0, Ordering::Relaxed);
                self.set_status(format!("播放失败: {reason}（已停止自动跳过）"));
            }
            return;
        }
        if ended {
            self.paused_at_ms
                .store(self.position_ms(), Ordering::Relaxed);
            *self.started_at.lock() = None;
            self.loaded.store(false, Ordering::Relaxed);
            self.playing.store(false, Ordering::Relaxed);
            if self.active_radio.lock().is_some() {
                self.desired_playing.store(false, Ordering::Relaxed);
                self.loading.store(false, Ordering::Relaxed);
                self.buffering.store(false, Ordering::Relaxed);
                let mut routes = self.radio_routes.lock();
                let complete = matches!(routes.phase.as_str(), "已连接" | "播放稳定");
                if complete {
                    routes.phase = "播放结束".into();
                }
                drop(routes);
                self.set_status(if complete {
                    "电台播放结束"
                } else {
                    "电台流已断开"
                });
                self.emit(PlayerEvent::Stop);
                return;
            }
            self.emit(PlayerEvent::TrackEnded);
            if self.stop_after_current.swap(false, Ordering::AcqRel) {
                self.stop_locked();
                self.set_status("已在本首播放完成后停止");
                return;
            }
        }
        let advance = ended && self.desired_playing.load(Ordering::Relaxed);
        if advance {
            self.next_locked(true);
        } else if ended {
            // A pause can race a very short source ending before its Play reply
            // is consumed. Revoke that reply so it cannot resurrect an empty sink.
            self.load_gen.fetch_add(1, Ordering::Relaxed);
            self.loading.store(false, Ordering::Relaxed);
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::models::Quality;
    use crate::{core::settings::Settings, test_support::TestDb};

    struct OfflineResources;
    impl MediaResources for OfflineResources {
        fn playable(
            &self,
            _: &MusicInfo,
            _: Quality,
            _: &dyn Fn() -> bool,
        ) -> Result<String, String> {
            Err("fixture unavailable".into())
        }
        fn lyric(&self, _: &MusicInfo) -> anyhow::Result<LyricInfo> {
            Ok(LyricInfo::default())
        }
    }

    pub(super) fn player(db: &TestDb) -> Arc<Player> {
        Player::unstarted(
            db.db(),
            Arc::new(OfflineResources),
            Arc::new(RuntimeSettings::new(Settings::default())),
        )
    }

    fn wait_loaded(player: &Player) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !player.is_loaded() {
            assert!(Instant::now() < deadline, "{}", player.status());
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn named_song(id: &str) -> MusicInfo {
        MusicInfo {
            id: id.into(),
            name: id.into(),
            duration_ms: 120_000,
            ..Default::default()
        }
    }

    #[test]
    fn local_quality_uses_the_playing_file_and_falls_back_to_legacy_extensions() {
        use crate::core::models::Source;
        let db = TestDb::new();
        let player = player(&db);
        let mut track = named_song("legacy");
        track.source = Source::Local;
        track.file_path = Some("first.flac".into());
        assert_eq!(player.quality_label(&track), "FLAC");
        let quality = "FLAC · 24 bit · 44.1 kHz";
        *player.file_quality.lock() = Some(("first.flac".into(), quality.into()));
        assert_eq!(player.quality_label(&track), quality);
        track.file_path = Some("second.wav".into());
        assert_eq!(player.quality_label(&track), "WAV");
        track.file_path = None;
        track.source = Source::Kw;
        assert_eq!(player.quality_label(&track), "128K");
    }

    #[test]
    fn frontend_visualization_toggles_live_without_restarting_or_changing_desktop_settings() {
        let db = TestDb::new();
        let player = player(&db);
        let (tx, rx) = std::sync::mpsc::channel();
        *player.audio.lock() = Some(tx);
        assert!(!player.fx.needs_chain());
        let input = rodio::buffer::SamplesBuffer::new(2, 8000, vec![0.125f32; 12_288]);
        let mut output =
            sound_effect::SpectrumSource::new(input, player.fx.clone(), player.spectrum.clone());
        let mut consume = || {
            for _ in 0..2048 {
                assert_eq!(output.next(), Some(0.125), "sampling must preserve PCM");
            }
        };
        consume();
        assert_eq!(player.spectrum(), [0.0; 16]);

        player.set_visualization_enabled(true);
        player.set_visualization_enabled(true);
        assert!(
            rx.try_recv().is_err(),
            "visualization toggles must not restart playback"
        );
        assert!(!player.fx.needs_chain());
        assert!(!player.settings.read().audio_visualization);
        // Applying ordinary settings must not turn off TUI sampling.
        player.fx.apply_settings(&Settings::default());
        consume();
        assert!(player.spectrum().iter().all(|bar| *bar > 0.0));
        let before = player.spectrum();
        player.tick_spectrum();
        assert!(player
            .spectrum()
            .iter()
            .zip(before)
            .all(|(bar, old)| *bar < old));

        player.set_visualization_enabled(false);
        assert!(rx.try_recv().is_err());
        assert!(!player.fx.needs_chain());
        *player.spectrum.lock() = [0.0; 16];
        consume();
        assert_eq!(player.spectrum(), [0.0; 16]);

        player.set_visualization_enabled(true);
        consume();
        assert!(player.spectrum().iter().all(|bar| *bar > 0.0));
        *player.spectrum.lock() = [0.0; 16];
        player.fx.apply_settings(&Settings {
            audio_visualization: true,
            ..Settings::default()
        });
        player.set_visualization_enabled(false);
        consume();
        assert!(
            player.spectrum().iter().all(|bar| *bar > 0.0),
            "desktop visualization must keep sampling"
        );
        assert!(rx.try_recv().is_err());
        player.shutdown();
    }

    #[test]
    fn feature_later_queue_returns_to_original_playlist_and_skips_disliked() {
        let db = TestDb::new();
        let player = fake_audio_player(&db, Arc::new(ReadyResources));
        player.play_list(
            LIST_DEFAULT,
            vec![named_song("a"), named_song("b")].into(),
            0,
        );
        wait_loaded(&player);
        player.enqueue_later(named_song("x"), false).unwrap();
        player.enqueue_later(named_song("y"), true).unwrap();
        player.enqueue_later(named_song("z"), false).unwrap();
        player.remove_later("z");
        db.db().try_add_dislike("blocked").unwrap();
        player.enqueue_later(named_song("blocked"), true).unwrap();
        assert_eq!(player.current().unwrap().id, "a");
        assert_eq!(player.queue_len(), 2);
        for wanted in ["y", "x", "b"] {
            player.next();
            wait_loaded(&player);
            assert_eq!(player.current().unwrap().id, wanted);
            assert_eq!(player.queue_list_id(), LIST_DEFAULT);
        }
        assert!(player.later_queue().is_empty());
        player.shutdown();
    }

    #[test]
    fn feature_later_queue_is_bounded_and_duplicate_moves_instead_of_growing() {
        let db = TestDb::new();
        let player = player(&db);
        for i in 0..later::MAX_LATER {
            player
                .enqueue_later(named_song(&i.to_string()), false)
                .unwrap();
        }
        assert!(player.enqueue_later(named_song("overflow"), false).is_err());
        player.enqueue_later(named_song("100"), true).unwrap();
        let queue = player.later_queue();
        assert_eq!(queue.len(), later::MAX_LATER);
        assert_eq!(queue[0].id, "100");
        let mut oversized = named_song("oversized");
        oversized.meta = Some(serde_json::json!({"data": "x".repeat(65536)}));
        assert!(player.enqueue_later(oversized, true).is_err());
        player.clear_later();
        assert!(player.later_queue().is_empty());
    }

    #[test]
    fn feature_natural_end_prioritizes_later_queue_then_honors_base_single_loop() {
        let db = TestDb::new();
        let player = fake_audio_player(&db, Arc::new(ReadyResources));
        player.set_mode(PlayMode::SingleLoop);
        player.play_list(
            LIST_DEFAULT,
            vec![named_song("a"), named_song("b")].into(),
            0,
        );
        wait_loaded(&player);
        player.enqueue_later(named_song("x"), false).unwrap();
        player.advance_playback(Some(player.load_gen.load(Ordering::Relaxed)));
        wait_loaded(&player);
        assert_eq!(player.current().unwrap().id, "x");
        player.advance_playback(Some(player.load_gen.load(Ordering::Relaxed)));
        wait_loaded(&player);
        assert_eq!(player.current().unwrap().id, "a");
        player.shutdown();
    }

    #[test]
    fn feature_later_without_base_plays_then_stops_and_previous_returns_to_anchor() {
        let db = TestDb::new();
        let player = fake_audio_player(&db, Arc::new(ReadyResources));
        player.enqueue_later(named_song("x"), false).unwrap();
        player.toggle();
        wait_loaded(&player);
        assert_eq!(player.current().unwrap().id, "x");
        player.next();
        assert!(!player.is_playing());
        player.play_list(
            LIST_DEFAULT,
            vec![named_song("a"), named_song("b")].into(),
            0,
        );
        wait_loaded(&player);
        player.enqueue_later(named_song("y"), false).unwrap();
        player.next();
        wait_loaded(&player);
        player.prev();
        wait_loaded(&player);
        assert_eq!(player.current().unwrap().id, "a");
        player.shutdown();
    }

    #[test]
    fn feature_session_restores_identity_position_and_pause_after_playlist_reorder() {
        let fixture = TestDb::new();
        let db = fixture.db();
        let original = fake_audio_player(&fixture, Arc::new(ReadyResources));
        original.settings.update(|s| s.is_save_play_time = true);
        db.add_musics(LIST_DEFAULT, &[named_song("a"), named_song("b")], false)
            .unwrap();
        original.play_list(
            LIST_DEFAULT,
            db.list_musics(LIST_DEFAULT).unwrap().into(),
            1,
        );
        wait_loaded(&original);
        original.pause();
        original.paused_at_ms.store(42000, Ordering::Relaxed);
        original.shutdown();
        db.add_musics(LIST_DEFAULT, &[named_song("b")], true)
            .unwrap();
        let restored = fake_audio_player(&fixture, Arc::new(ReadyResources));
        restored.settings.update(|s| s.is_save_play_time = true);
        assert!(restored.restore_session(true).unwrap());
        assert_eq!(restored.current().unwrap().id, "b");
        assert_eq!(restored.index(), 0);
        assert_eq!(restored.position_ms(), 42000);
        assert!(!restored.is_loaded());
        assert!(!restored.is_playing());
        restored.resume();
        wait_loaded(&restored);
        assert!(restored.position_ms() >= 42000);
        restored.shutdown();
    }

    #[test]
    fn feature_session_does_not_override_manual_pause_and_disable_clears_record() {
        let db = TestDb::new();
        let original = player(&db);
        original.settings.update(|s| s.is_save_play_time = true);
        seed(&original);
        original.shutdown();
        let restored = player(&db);
        restored.settings.update(|s| s.is_save_play_time = true);
        restored.apply_playback_settings(&restored.settings.snapshot());
        restored.pause();
        assert!(!restored.restore_session(true).unwrap());
        assert!(restored.current().is_none());
        restored.settings.update(|s| s.is_save_play_time = false);
        restored.apply_playback_settings(&restored.settings.snapshot());
        restored.session_writer.flush().unwrap();
        restored.settings.update(|s| s.is_save_play_time = true);
        assert!(!restored.restore_session(true).unwrap());
        assert_eq!(
            db.db().get_kv("playback_session_v1").as_deref(),
            Some("null")
        );
    }

    #[test]
    fn feature_shutdown_ignores_late_commands_and_keeps_final_progress() {
        let db = TestDb::new();
        let player = player(&db);
        player.settings.update(|s| s.is_save_play_time = true);
        seed(&player);
        player.paused_at_ms.store(4321, Ordering::Relaxed);
        player.shutdown();
        let before = db.db().get_kv("playback_session_v1").unwrap();
        player.pause();
        player.stop();
        player.session_writer.flush().unwrap();
        assert_eq!(db.db().get_kv("playback_session_v1").unwrap(), before);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&before).unwrap()["position_ms"],
            4321
        );
    }

    #[test]
    fn feature_session_auto_play_is_optional_and_temporary_track_keeps_return_anchor() {
        let fixture = TestDb::new();
        let db = fixture.db();
        let original = fake_audio_player(&fixture, Arc::new(ReadyResources));
        original.settings.update(|s| s.is_save_play_time = true);
        db.add_musics(LIST_DEFAULT, &[named_song("a"), named_song("b")], false)
            .unwrap();
        original.play_list(
            LIST_DEFAULT,
            db.list_musics(LIST_DEFAULT).unwrap().into(),
            0,
        );
        wait_loaded(&original);
        original.enqueue_later(named_song("x"), false).unwrap();
        original.next();
        wait_loaded(&original);
        original.paused_at_ms.store(10000, Ordering::Relaxed);
        original.shutdown();
        let paused = fake_audio_player(&fixture, Arc::new(ReadyResources));
        paused.settings.update(|s| s.is_save_play_time = true);
        assert!(paused.restore_session(false).unwrap());
        assert!(!paused.is_loaded() && !paused.is_playing());
        assert_eq!(paused.current().unwrap().id, "x");
        let autoplay = fake_audio_player(&fixture, Arc::new(ReadyResources));
        autoplay.settings.update(|s| s.is_save_play_time = true);
        assert!(autoplay.restore_session(true).unwrap());
        wait_loaded(&autoplay);
        assert!(autoplay.position_ms() >= 10000);
        autoplay.next();
        wait_loaded(&autoplay);
        assert_eq!(autoplay.current().unwrap().id, "b");
        autoplay.shutdown();
        paused.shutdown();
    }

    #[test]
    fn feature_lyric_offset_is_per_track_persistent_and_reset_preserves_file_offset() {
        let db = TestDb::new();
        let player = player(&db);
        seed(&player);
        let lyrics = LyricInfo {
            lyric: "[offset:500]\n[00:02.00]hello".into(),
            ..Default::default()
        };
        player.apply_lyric_if_current("first", lyrics.clone());
        assert_eq!(player.lyric_lines(false)[0].time_ms, 1500);
        player.adjust_lyric_offset("first", Some(100)).unwrap();
        assert_eq!(player.lyric_lines(false)[0].time_ms, 1600);
        player.apply_lyric_if_current("first", lyrics);
        assert_eq!(player.lyric_lines(false)[0].time_ms, 1600);
        assert_eq!(db.db().lyric_offset("first").unwrap(), 100);
        assert!(player.adjust_lyric_offset("second", Some(100)).is_err());
        player.adjust_lyric_offset("first", None).unwrap();
        assert_eq!(player.lyric_lines(false)[0].time_ms, 1500);
    }

    #[test]
    fn cross_module_playing_download_replaces_old_online_queue_entry() {
        let db = TestDb::new();
        let player = player(&db);
        let events = player.subscribe();
        let online = MusicInfo {
            id: "kw_same".into(),
            source: crate::core::models::Source::Kw,
            ..Default::default()
        };
        *player.queue.lock() = vec![online.clone()].into();
        let downloaded = MusicInfo {
            file_path: Some("downloaded.wav".into()),
            ..online
        };
        player.play_music(downloaded);
        assert_eq!(player.queue_len(), 1);
        assert_eq!(
            player.current().unwrap().file_path.as_deref(),
            Some("downloaded.wav")
        );
        assert_eq!(
            player.queue()[0].file_path.as_deref(),
            Some("downloaded.wav")
        );
        assert!(events
            .try_iter()
            .any(|event| matches!(event, PlayerEvent::QueueChange)));
        player.stop();
    }

    fn seed(player: &Player) -> u64 {
        let songs: Vec<_> = ["first", "second"]
            .into_iter()
            .map(|id| MusicInfo {
                id: id.into(),
                name: id.into(),
                duration_ms: 120_000,
                ..MusicInfo::default()
            })
            .collect();
        *player.current.lock() = Some(Arc::new(songs[0].clone()));
        *player.queue.lock() = songs.into();
        player.loaded.store(true, Ordering::Relaxed);
        player.playing.store(true, Ordering::Relaxed);
        player.desired_playing.store(true, Ordering::Relaxed);
        player.load_gen.fetch_add(1, Ordering::Relaxed) + 1
    }

    #[test]
    fn startup_checks_navigation_under_control_and_respects_a_changed_list() {
        crate::test_support::with_deadlock_timeout(|| {
            let fixture = TestDb::new();
            let player = player(&fixture);
            let nav = Mutex::new("other");
            let songs = Arc::from([MusicInfo {
                id: "startup".into(),
                ..Default::default()
            }]);
            assert!(!player.play_startup_list_if("startup", songs, || {
                assert!(player.control.try_lock().is_none());
                *nav.lock() == "startup"
            }));
            assert!(player.current().is_none());
        });
    }

    #[test]
    fn startup_playback_cannot_override_manual_play_pause_stop_or_shutdown() {
        for command in ["play", "pause", "stop", "shutdown"] {
            let fixture = TestDb::new();
            let player = player(&fixture);
            match command {
                "play" => {
                    seed(&player);
                }
                "pause" => player.pause(),
                "stop" => player.stop(),
                _ => player.shutdown(),
            }
            assert!(!player.play_startup_list(
                "startup",
                vec![MusicInfo {
                    id: "startup".into(),
                    ..Default::default()
                }]
                .into()
            ));
            assert!(!player.current_id_eq("startup"));
        }
        let fixture = TestDb::new();
        let player = player(&fixture);
        assert!(player.play_startup_list(
            "startup",
            vec![MusicInfo {
                id: "startup".into(),
                ..Default::default()
            }]
            .into()
        ));
        assert!(player.current_id_eq("startup"));
        player.shutdown();
    }

    #[test]
    fn simultaneous_startup_and_manual_play_always_leave_manual_track_selected() {
        for _ in 0..20 {
            let fixture = TestDb::new();
            let player = player(&fixture);
            let start = std::sync::Barrier::new(2);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    start.wait();
                    player.play_startup_list(
                        "startup",
                        vec![MusicInfo {
                            id: "startup".into(),
                            ..Default::default()
                        }]
                        .into(),
                    );
                });
                start.wait();
                player.play_list(
                    "manual",
                    vec![MusicInfo {
                        id: "manual".into(),
                        ..Default::default()
                    }]
                    .into(),
                    0,
                );
            });
            assert!(player.current_id_eq("manual"));
            assert_eq!(player.queue_list_id(), "manual");
            player.shutdown();
        }
    }

    #[test]
    fn natural_end_advances_without_a_view_and_stale_signals_do_not() {
        let db = TestDb::new();
        let player = player(&db);
        // This fixture deliberately fails URL resolution. Disable the independent
        // error-skip policy so a real failure of the next track cannot masquerade
        // as advancement caused by the stale natural-end signal under test.
        player
            .settings
            .update(|settings| settings.auto_skip_on_error = false);
        let generation = seed(&player);
        player.advance_playback(Some(generation));
        assert_eq!(player.index(), 1);
        assert!(player.current_id_eq("second"));
        player.advance_playback(Some(generation));
        player.report_load_error(generation, "stale".into());
        assert_eq!(player.index(), 1);
        player.stop();
        let stopped = player.load_gen.load(Ordering::Relaxed);
        player.advance_playback(Some(stopped - 1));
        assert_eq!(player.load_gen.load(Ordering::Relaxed), stopped);
        assert!(!player.is_playing());
    }

    #[test]
    fn auto_skip_reads_runtime_settings_without_save_or_fx_apply() {
        let db = TestDb::new();
        let player = player(&db);
        let generation = seed(&player);
        player
            .settings
            .update(|settings| settings.auto_skip_on_error = false);
        player.report_load_error(generation, "first failure".into());
        player.advance_playback(None);
        assert_eq!(player.index(), 0);
        player
            .settings
            .update(|settings| settings.auto_skip_on_error = true);
        player.report_load_error(
            player.load_gen.load(Ordering::Relaxed),
            "retry failure".into(),
        );
        player.advance_playback(None);
        assert_eq!(player.index(), 1);
        player.stop();
    }

    #[test]
    fn timeout_can_stop_immediately_or_wait_for_natural_end() {
        for wait in [false, true] {
            let db = TestDb::new();
            let player = player(&db);
            let generation = seed(&player);
            player.settings.update(|settings| {
                settings.play_timeout_minutes = 1;
                settings.wait_play_end_stop = wait;
            });
            player
                .sleep_timer
                .lock()
                .update(1, true, Instant::now() - Duration::from_secs(61));
            player.advance_playback(None);
            assert_eq!(player.is_playing(), wait);
            if wait {
                player.advance_playback(Some(generation));
            }
            assert!(!player.is_playing());
            assert_eq!(player.index(), 0);
            assert!(player.status().contains("超时"));
        }
    }

    #[test]
    fn cross_module_timer_ignores_seek_speed_and_track_changes() {
        let db = TestDb::new();
        let player = player(&db);
        seed(&player);
        player.settings.update(|settings| {
            settings.play_timeout_minutes = 1;
            settings.wait_play_end_stop = false;
        });
        player.apply_playback_settings(&player.settings.snapshot());
        player.paused_at_ms.store(120_000, Ordering::Relaxed);
        player.set_playback_rate(3.0);
        player.advance_playback(None);
        assert!(
            player.is_playing(),
            "seeking past one minute cannot expire the timer"
        );
        player.sleep_timer.lock().reset();
        player
            .sleep_timer
            .lock()
            .update(1, true, Instant::now() - Duration::from_secs(61));
        player.next();
        player.advance_playback(None);
        assert!(!player.is_playing());
        assert!(player.status().contains("超时"));
    }

    #[test]
    fn cross_module_applying_effects_preserves_live_speed_and_pitch_can_be_disabled() {
        let db = TestDb::new();
        let player = player(&db);
        let mut settings = Settings::default();
        player.set_playback_rate(1.5);
        player.apply_fx_settings(&settings);
        assert_eq!(player.playback_rate(), 1.5);
        assert_eq!(player.effective_rate(), 1.5);
        settings.sound_effect_pitch_enable = true;
        settings.sound_effect_pitch_semitones = 12.0;
        player.apply_fx_settings(&settings);
        assert_eq!(player.playback_rate(), 1.5);
        assert_eq!(player.effective_rate(), 3.0);
        settings.sound_effect_pitch_enable = false;
        player.apply_fx_settings(&settings);
        assert_eq!(player.effective_rate(), 1.5);
    }

    #[test]
    fn manual_replacement_and_natural_end_are_serialized() {
        let db = TestDb::new();
        let player = player(&db);
        for _ in 0..20 {
            let generation = seed(&player);
            let barrier = std::sync::Barrier::new(2);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    barrier.wait();
                    player.advance_playback(Some(generation));
                });
                scope.spawn(|| {
                    barrier.wait();
                    player.play_list(
                        "replacement",
                        vec![MusicInfo {
                            id: "manual".into(),
                            name: "manual".into(),
                            ..MusicInfo::default()
                        }]
                        .into(),
                        0,
                    );
                });
            });
            assert!(player.current_id_eq("manual"));
            assert_eq!(player.queue_list_id(), "replacement");
            player.stop();
        }
    }

    #[test]
    fn idle_audio_shutdown_joins_without_opening_a_device() {
        let db = TestDb::new();
        let player = Player::with_resources(
            db.db(),
            Arc::new(RuntimeSettings::new(Settings::default())),
            Arc::new(OfflineResources),
        )
        .unwrap();
        player.shutdown();
        assert!(player.audio_thread.lock().is_none());
        player.resume();
        assert!(!player.is_playing());
        player.shutdown();
    }

    #[test]
    fn online_queue_with_no_script_stays_on_selected_song_through_the_real_resolver() {
        let fixture = TestDb::new();
        let settings = Arc::new(RuntimeSettings::new(Settings::default()));
        settings.update(|s| s.auto_skip_on_error = true);
        let sources = Arc::new(SourceHub::with_registry(
            fixture.db(),
            settings.clone(),
            crate::source::registry::UserApiRegistry::new(
                fixture.dir.join("apis.json"),
                fixture.dir.join("scripts"),
            ),
        ));
        let player = Player::unstarted(
            fixture.db(),
            Arc::new(SourceResources {
                db: fixture.db(),
                sources,
            }),
            settings,
        );
        let rx = player.subscribe();
        let songs: Vec<_> = ["a", "b", "c"]
            .into_iter()
            .map(|id| MusicInfo {
                source: crate::core::models::Source::Kw,
                ..named_song(id)
            })
            .collect();
        player.play_list(LIST_TEMP, songs.into(), 1);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match rx.recv_deadline(deadline).unwrap() {
                PlayerEvent::PlaybackBlocked(block) => {
                    assert_eq!(block, crate::source::PlaybackBlock::Missing);
                    break;
                }
                PlayerEvent::LoadFailed => panic!("global error treated as a track error"),
                _ => {}
            }
        }
        player.advance_playback(None);
        assert_eq!(player.current().unwrap().id, "b");
        assert_eq!(player.index(), 1);
    }

    #[test]
    fn global_source_block_does_not_consume_queue_or_retry_budget() {
        use crate::source::PlaybackBlock::*;
        let db = TestDb::new();
        let player = player(&db);
        player.settings.update(|s| s.auto_skip_on_error = true);
        for reason in [Missing, HttpOnly, Loading, Failed, Cooldown] {
            let generation = seed(&player);
            player.report_failure(generation, reason.into());
            player.advance_playback(None);
            assert_eq!(player.current().unwrap().id, "first");
            assert!(!player.desired_playing.load(Ordering::Relaxed));
            assert_eq!(player.consecutive_errors.load(Ordering::Relaxed), 0);
            assert!(player.status().contains(&reason.to_string()));
        }
    }

    #[test]
    fn all_failed_tracks_stop_after_the_retry_budget() {
        let db = TestDb::new();
        let player = player(&db);
        player
            .settings
            .update(|settings| settings.auto_skip_on_error = true);
        let events = player.subscribe();
        seed(&player);
        player.play_index(0);
        for _ in 0..=MAX_CONSECUTIVE_ERRORS {
            loop {
                if matches!(
                    events.recv_timeout(Duration::from_secs(5)).unwrap(),
                    PlayerEvent::LoadFailed
                ) {
                    break;
                }
            }
            player.advance_playback(None);
        }
        assert!(player.status().contains("已停止自动跳过"));
        assert!(!player.loading.load(Ordering::Relaxed));
        assert!(!player.is_playing());
    }

    #[test]
    fn position_saturates_instead_of_overflowing() {
        let db = TestDb::new();
        let player = player(&db);
        seed(&player);
        player.paused_at_ms.store(u64::MAX, Ordering::Relaxed);
        *player.started_at.lock() = Some(Instant::now() - Duration::from_secs(1));
        assert_eq!(player.position_ms(), u64::MAX);
    }

    #[test]
    fn manual_next_advances_even_in_single_repeat_mode() {
        let db = TestDb::new();
        let player = player(&db);
        seed(&player);
        player.set_mode(PlayMode::SingleLoop);
        player.next();
        assert_eq!(player.index(), 1);
        player.stop();
    }

    #[test]
    fn loop_wraps_past_disliked_tail_but_exhausted_queue_stops() {
        let db = TestDb::new();
        let player = player(&db);
        let generation = seed(&player);
        db.db().try_add_dislike("second").unwrap();
        player.advance_playback(Some(generation));
        assert_ne!(player.load_gen.load(Ordering::Relaxed), generation);
        assert!(player.current_id_eq("first"));
        player.stop();
        let generation = seed(&player);
        db.db().try_add_dislike("first").unwrap();
        player.advance_playback(Some(generation));
        assert!(!player.is_playing());
        assert!(!player.is_loaded());
    }

    #[test]
    fn previous_skips_disliked_tracks_backwards() {
        let db = TestDb::new();
        let player = player(&db);
        seed(&player);
        let mut songs = player.queue().to_vec();
        songs.push(MusicInfo {
            id: "third".into(),
            name: "third".into(),
            ..MusicInfo::default()
        });
        *player.queue.lock() = songs.into();
        *player.queue_index.lock() = 2;
        db.db().try_add_dislike("second").unwrap();
        player.prev();
        assert_eq!(player.index(), 0);
        player.stop();
    }

    #[test]
    fn failed_audio_load_invalidates_late_device_acknowledgements() {
        let db = TestDb::new();
        let player = player(&db);
        let generation = seed(&player);
        player.report_load_error(generation, "device acknowledgement timed out".into());
        assert_ne!(player.load_gen.load(Ordering::Relaxed), generation);
        assert!(!player.is_playing());
    }

    struct ReadyResources;
    impl MediaResources for ReadyResources {
        fn playable(
            &self,
            _: &MusicInfo,
            _: Quality,
            _: &dyn Fn() -> bool,
        ) -> Result<String, String> {
            Ok("fixture.wav".into())
        }
        fn lyric(&self, _: &MusicInfo) -> anyhow::Result<LyricInfo> {
            Ok(LyricInfo::default())
        }
    }

    fn fake_audio_player(db: &TestDb, resources: Arc<dyn MediaResources>) -> Arc<Player> {
        fake_audio_player_with_duration(db, resources, None)
    }

    fn fake_audio_player_with_duration(
        db: &TestDb,
        resources: Arc<dyn MediaResources>,
        duration: Option<Duration>,
    ) -> Arc<Player> {
        let player = Player::unstarted(
            db.db(),
            resources,
            Arc::new(RuntimeSettings::new(Settings::default())),
        );
        let (tx, rx) = mpsc::channel();
        *player.audio.lock() = Some(tx);
        *player.audio_thread.lock() = Some(std::thread::spawn(move || {
            while let Ok(command) = rx.recv() {
                if let AudioCmd::Play {
                    reply, start_ms, ..
                } = command
                {
                    let _ = reply.send(Ok((duration, start_ms)));
                }
            }
        }));
        player
    }

    #[test]
    fn unknown_duration_remains_unknown_after_audio_load() {
        let db = TestDb::new();
        let player = fake_audio_player(&db, Arc::new(ReadyResources));
        let events = player.subscribe();
        player.play_music(MusicInfo {
            id: "unknown-duration".into(),
            ..MusicInfo::default()
        });
        loop {
            if matches!(
                events.recv_timeout(Duration::from_secs(5)).unwrap(),
                PlayerEvent::Play
            ) {
                break;
            }
        }
        assert_eq!(player.duration_ms(), 0);
        player.shutdown();
    }

    #[test]
    fn decoder_duration_overrides_source_metadata() {
        let db = TestDb::new();
        let player = fake_audio_player_with_duration(
            &db,
            Arc::new(ReadyResources),
            Some(Duration::from_secs(7)),
        );
        let events = player.subscribe();
        player.play_music(MusicInfo {
            id: "duration".into(),
            duration_ms: 2000,
            ..MusicInfo::default()
        });
        while !matches!(
            events.recv_timeout(Duration::from_secs(5)).unwrap(),
            PlayerEvent::Play
        ) {}
        assert_eq!(player.duration_ms(), 7000);
        player.shutdown();
        assert_eq!(player.duration_ms(), 0);
    }

    #[test]
    fn cache_cleanup_is_deferred_while_resolving_or_opening_audio() {
        let db = TestDb::new();
        let player = player(&db);
        player.loading.store(true, Ordering::Relaxed);
        assert!(player
            .clear_audio_cache()
            .unwrap_err()
            .to_string()
            .contains("加载"));
    }

    #[test]
    fn manual_lyric_edit_invalidates_inflight_automatic_result() {
        let db = TestDb::new();
        let player = player(&db);
        let generation = seed(&player);
        let request = player.lyric_request.load(Ordering::Relaxed);
        player.apply_lyric_if_current(
            "first",
            LyricInfo {
                lyric: "[00:02.00]manual".into(),
                ..Default::default()
            },
        );
        player.apply_lyric_generation(
            "first",
            generation,
            request,
            LyricInfo {
                lyric: "[00:01.00]stale automatic".into(),
                ..Default::default()
            },
        );
        assert_eq!(player.lyric_lines(false)[0].text, "manual");
        assert_eq!(player.lyric_lines(false)[0].time_ms, 2000);
        assert_eq!(player.load_gen.load(Ordering::Relaxed), generation);
    }

    #[test]
    fn old_lyrics_cannot_overwrite_a_new_load_of_the_same_track() {
        let db = TestDb::new();
        let player = player(&db);
        let old_generation = seed(&player);
        let current_generation = player.load_gen.fetch_add(1, Ordering::Relaxed) + 1;
        player.apply_lyric_generation(
            "first",
            current_generation,
            0,
            LyricInfo {
                lyric: "current".into(),
                ..LyricInfo::default()
            },
        );
        player.apply_lyric_generation(
            "first",
            old_generation,
            0,
            LyricInfo {
                lyric: "stale".into(),
                ..LyricInfo::default()
            },
        );
        assert_eq!(player.lyric().lyric, "current");
    }

    #[test]
    fn ending_during_pause_invalidates_the_pending_load_reply() {
        let db = TestDb::new();
        let player = player(&db);
        let generation = seed(&player);
        player.loading.store(true, Ordering::Relaxed);
        player.pause();
        player.advance_playback(Some(generation));
        assert_ne!(player.load_gen.load(Ordering::Relaxed), generation);
        assert!(!player.loading.load(Ordering::Relaxed));
        assert!(!player.is_loaded());
    }

    #[test]
    fn resource_panic_becomes_a_load_failure() {
        struct PanickingResources;
        impl MediaResources for PanickingResources {
            fn playable(
                &self,
                _: &MusicInfo,
                _: Quality,
                _: &dyn Fn() -> bool,
            ) -> Result<String, String> {
                panic!("fixture resource panic")
            }
            fn lyric(&self, _: &MusicInfo) -> anyhow::Result<LyricInfo> {
                Ok(LyricInfo::default())
            }
        }
        let db = TestDb::new();
        let player = fake_audio_player(&db, Arc::new(PanickingResources));
        let events = player.subscribe();
        player.play_music(MusicInfo {
            id: "panic".into(),
            ..MusicInfo::default()
        });
        while !matches!(
            events.recv_timeout(Duration::from_secs(5)).unwrap(),
            PlayerEvent::LoadFailed
        ) {}
        assert!(!player.loading.load(Ordering::Relaxed));
        assert!(player.status().contains("异常"));
        player.shutdown();
    }

    #[test]
    fn stop_after_current_stops_at_natural_end_and_resets() {
        let db = TestDb::new();
        let player = player(&db);
        let generation = seed(&player);
        player.settings.update(|settings| {
            settings.play_timeout_minutes = 0;
            settings.wait_play_end_stop = false;
        });
        player.set_stop_after_current(true);
        assert!(player.stop_after_current());
        player.advance_playback(Some(generation));
        assert!(!player.is_playing());
        assert!(!player.stop_after_current());
        assert_eq!(player.index(), 0);
        assert!(player.status().contains("本首播放完成后停止"));
    }

    #[test]
    fn radio_playback_preserves_song_queue_and_navigates_radio_context() {
        let db = TestDb::new();
        let player = player(&db);
        let song_gen = seed(&player);
        assert_eq!(player.queue_len(), 2);
        assert_eq!(player.current().unwrap().id, "first");

        let stations = vec![
            RadioStation {
                uuid: "r1".into(),
                name: "Station One".into(),
                url: "http://127.0.0.1:9/1.mp3".into(),
                ..Default::default()
            },
            RadioStation {
                uuid: "r2".into(),
                name: "Station Two".into(),
                url: "http://127.0.0.1:9/2.mp3".into(),
                ..Default::default()
            },
        ];
        player.play_radio(stations[0].clone(), stations.clone());
        assert!(player.is_live());
        assert!(player.current().is_none());
        assert_eq!(player.current_radio().unwrap().uuid, "r1");
        // Song queue remains completely intact.
        assert_eq!(player.queue_len(), 2);
        assert_eq!(player.queue()[0].id, "first");
        assert_ne!(player.load_gen.load(Ordering::Relaxed), song_gen);

        player.next();
        assert_eq!(player.current_radio().unwrap().uuid, "r2");
        player.prev();
        assert_eq!(player.current_radio().unwrap().uuid, "r1");
        assert!(!player.seek(5000));

        player.pause();
        assert!(!player.is_playing());
        assert!(player.status().contains("电台已断开"));

        player.play_index(1);
        assert!(!player.is_live());
        assert_eq!(player.current().unwrap().id, "second");
    }
}
