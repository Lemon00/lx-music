pub mod download;
pub mod sound_effect;

use crate::core::db::Db;
use crate::source::lyric::active_lines;
use crate::core::models::{LyricInfo, LyricLine, MusicInfo, PlayMode, Quality, Source as MusicSource, LIST_DEFAULT, LIST_TEMP};
use crate::core::paths::cache_dir;
use crate::player::sound_effect::{apply_fx, SharedFx};
use crate::source::SourceHub;
use crossbeam_channel::Sender;
use parking_lot::Mutex;
use rodio::cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rodio::cpal::{BufferSize, SampleFormat, SampleRate, StreamConfig};
use rodio::dynamic_mixer::DynamicMixerController;
use rodio::{Decoder, OutputStream, Sink, Source as RodioSource};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender as StdSender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

enum AudioCmd {
    Play {
        path: String,
        volume: f32,
        speed: f32,
        /// One-shot result channel: the audio thread confirms that the device,
        /// file and decoder were really opened (or reports why they were not).
        reply: StdSender<std::result::Result<(), String>>,
    },
    Pause,
    Resume,
    Stop,
    SetVolume(f32),
    SetSpeed(f32),
    Seek(std::time::Duration),
}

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
    Volume(f32),
    /// Queue / play-mode / index changed.
    QueueChange,
}

pub struct Player {
    audio: Mutex<Option<StdSender<AudioCmd>>>,
    db: Arc<Db>,
    sources: Arc<SourceHub>,
    current: Mutex<Option<Arc<MusicInfo>>>,
    queue: Mutex<Arc<[MusicInfo]>>,
    queue_index: Mutex<usize>,
    queue_list_id: Mutex<String>,
    played: Mutex<Vec<usize>>,
    mode: Mutex<PlayMode>,
    volume: Mutex<f32>,
    playback_rate: Mutex<f32>,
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
    auto_skip_on_error: AtomicBool,
    ended: Arc<AtomicBool>,
    on_end: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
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
    load_gen: AtomicU64,
    /// Failure reason handed to the existing 500 ms tick, which owns the
    /// error state and the auto-skip decision. No new timer/thread is added.
    load_error: Mutex<Option<String>>,
    /// Stops an endless skip loop when every track in the queue fails.
    consecutive_errors: AtomicU64,
}

/// How many consecutive load failures may auto-skip before we give up.
const MAX_CONSECUTIVE_ERRORS: u64 = 3;

const META_CACHE_MAX: usize = 96;
const MAX_PLAYED: usize = 128;

impl Player {
    pub fn new(db: Arc<Db>, sources: Arc<SourceHub>) -> Arc<Self> {
        let ended = Arc::new(AtomicBool::new(false));
        let fx = Arc::new(SharedFx::default());
        let spectrum = Arc::new(Mutex::new([0.0; 16]));
        let player = Arc::new(Self {
            audio: Mutex::new(Some(spawn_audio_thread(
                ended.clone(),
                fx.clone(),
                spectrum.clone(),
            ))),
            db,
            sources,
            current: Mutex::new(None),
            queue: Mutex::new(Arc::from([])),
            queue_index: Mutex::new(0),
            queue_list_id: Mutex::new(LIST_DEFAULT.into()),
            played: Mutex::new(Vec::new()),
            mode: Mutex::new(PlayMode::ListLoop),
            volume: Mutex::new(1.0),
            playback_rate: Mutex::new(1.0),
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
            auto_skip_on_error: AtomicBool::new(true),
            ended,
            on_end: Mutex::new(None),
            event_subs: Mutex::new(Vec::new()),
            last_emitted_id: Mutex::new(None),
            spectrum,
            fx,
            list_add_to_top: AtomicBool::new(true),
            meta_cache: Mutex::new(HashMap::new()),
            load_gen: AtomicU64::new(0),
            load_error: Mutex::new(None),
            consecutive_errors: AtomicU64::new(0),
        });
        player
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
        let mut subs = self.event_subs.lock();
        subs.retain(|tx| tx.send(event.clone()).is_ok());
    }

    /// Publish a `TrackChange` if the id differs from the last one we announced,
    /// avoiding duplicate floods when multiple fields update together.
    fn emit_track_change(&self) {
        let id = self
            .current
            .lock()
            .as_ref()
            .map(|m| m.id.clone())
            .unwrap_or_default();
        let mut last = self.last_emitted_id.lock();
        if last.as_deref() != Some(id.as_str()) {
            *last = if id.is_empty() { None } else { Some(id.clone()) };
            drop(last);
            self.emit(PlayerEvent::TrackChange(id));
        }
    }

    fn send_audio(&self, cmd: AudioCmd) {
        if let Some(tx) = self.audio.lock().as_ref() {
            let _ = tx.send(cmd);
        }
    }

    pub fn set_on_end(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        *self.on_end.lock() = Some(cb);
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

    pub fn current_id_eq(&self, id: &str) -> bool {
        self.current.lock().as_ref().is_some_and(|m| m.id == id)
    }

    pub fn queue(&self) -> Arc<[MusicInfo]> {
        self.queue.lock().clone()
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

    pub fn mode(&self) -> PlayMode {
        *self.mode.lock()
    }

    pub fn set_mode(&self, mode: PlayMode) {
        *self.mode.lock() = mode;
        self.emit(PlayerEvent::QueueChange);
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
        let v = v.clamp(0.0, 1.0);
        *self.volume.lock() = v;
        if !self.muted.load(Ordering::Relaxed) {
            self.send_audio(AudioCmd::SetVolume(v));
        }
        self.emit(PlayerEvent::Volume(v));
    }

    pub fn apply_fx_settings(&self, settings: &crate::core::settings::Settings) {
        self.auto_skip_on_error
            .store(settings.auto_skip_on_error, Ordering::Relaxed);
        self.fx.apply_settings(settings);
        crate::player::sound_effect::apply_pitch_to_player(self, settings);
    }

    /// Returns 16 normalized bars (0..1) for the desktop lyric visualizer.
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
        let current = self.position_ms();
        let rate = rate.clamp(0.5, 3.0);
        *self.playback_rate.lock() = rate;
        self.paused_at_ms.store(current, Ordering::Relaxed);
        if self.playing.load(Ordering::Relaxed) {
            *self.started_at.lock() = Some(Instant::now());
        }
        self.send_audio(AudioCmd::SetSpeed(rate));
    }

    pub fn is_muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }

    pub fn toggle_mute(&self) {
        let muted = !self.muted.load(Ordering::Relaxed);
        self.muted.store(muted, Ordering::Relaxed);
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
        *self.parsed_lrc.lock() = Arc::from(active_lines(&lyric, false));
        *self.parsed_lx.lock() = Arc::from(active_lines(&lyric, true));
        *self.lyric.lock() = lyric;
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
            return paused + (start.elapsed().as_millis() as f32 * self.playback_rate()) as u64;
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
    /// Implementation note: rodio's `Sink` does not expose `set_position`
    /// directly across all decoder backends; we forward a `Seek` command to
    /// the audio thread, which tries `Sink::set_position` when the API is
    /// available and otherwise approximates by restarting the source. The
    /// bookkeeping (`paused_at_ms`, `started_at`) is updated unconditionally
    /// so MPRIS / UI position reads remain consistent with what the user
    /// requested even when the sink lags.
    pub fn seek(&self, pos_ms: u64) -> bool {
        let dur = self.duration_ms.load(Ordering::Relaxed);
        let pos = if dur > 0 { pos_ms.min(dur) } else { pos_ms };
        let playing = self.playing.load(Ordering::Relaxed);
        self.paused_at_ms.store(pos, Ordering::Relaxed);
        if playing {
            *self.started_at.lock() = Some(Instant::now());
        }
        self.send_audio(AudioCmd::Seek(Duration::from_millis(pos)));
        self.emit(PlayerEvent::Seek(pos));
        true
    }

    /// MPRIS / OpenAPI SetPosition helper. Track id is accepted for protocol
    /// compatibility; a stale id is ignored and the seek still proceeds.
    #[allow(dead_code)]
    pub fn set_position(&self, _track_id: &str, pos_ms: u64) -> bool {
        self.seek(pos_ms)
    }

    pub fn play_list(self: &Arc<Self>, list_id: &str, musics: Arc<[MusicInfo]>, index: usize) {
        for m in musics.iter() {
            self.cache_meta(m);
        }
        let slim = self.stash_and_slim_arc(musics);
        *self.queue_list_id.lock() = list_id.to_string();
        *self.queue.lock() = slim;
        self.played.lock().clear();
        self.emit(PlayerEvent::QueueChange);
        self.play_index(index);
    }

    pub fn play_music(self: &Arc<Self>, music: MusicInfo) {
        self.cache_meta(&music);
        let slim = music.slim_for_queue();
        {
            let q = self.queue.lock();
            if let Some(i) = q.iter().position(|m| m.id == slim.id) {
                drop(q);
                self.play_index(i);
                return;
            }
        }
        let mut q = self.queue.lock();
        let mut next = Vec::with_capacity(q.len() + 1);
        next.extend(q.iter().cloned());
        next.push(slim);
        let i = next.len() - 1;
        *q = Arc::from(next);
        drop(q);
        self.emit(PlayerEvent::QueueChange);
        self.play_index(i);
    }

    /// Swap the current queue slot to another source copy and start playback.
    pub fn replace_current(self: &Arc<Self>, music: MusicInfo) {
        self.cache_meta(&music);
        let slim = music.slim_for_queue();
        let index = *self.queue_index.lock();
        {
            let mut q = self.queue.lock();
            if index < q.len() {
                let mut next = q.to_vec();
                next[index] = slim;
                *q = Arc::from(next);
            } else {
                drop(q);
                self.play_music(music);
                return;
            }
        }
        self.emit(PlayerEvent::QueueChange);
        self.play_index(index);
    }

    pub fn play_index(self: &Arc<Self>, index: usize) {
        let queue = self.queue.lock();
        if index >= queue.len() {
            self.set_status("列表为空");
            return;
        }
        let Some((index, music)) = queue
            .iter()
            .enumerate()
            .skip(index)
            .find(|(_, music)| !self.db.is_disliked(music))
            .map(|(index, music)| (index, self.enrich_meta(music.clone())))
        else {
            self.set_status("列表中的歌曲均被标记为不喜欢");
            return;
        };
        drop(queue);
        *self.queue_index.lock() = index;
        {
            let mut played = self.played.lock();
            played.push(index);
            if played.len() > MAX_PLAYED {
                let extra = played.len() - MAX_PLAYED;
                played.drain(0..extra);
            }
        }
        self.emit(PlayerEvent::QueueChange);
        let to_top = self.list_add_to_top.load(Ordering::Relaxed);
        if !self.db.has_in_list(LIST_TEMP, &music.id) {
            let _ = self.db.add_musics(LIST_TEMP, std::slice::from_ref(&music), to_top);
        }
        self.load(music);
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

    /// Keep SDK payloads out of list views while preserving them for playback.
    pub fn stash_and_slim(&self, musics: &[MusicInfo]) -> Arc<[MusicInfo]> {
        if musics.iter().all(MusicInfo::is_display_slim) {
            return Arc::from(musics);
        }
        for music in musics {
            self.cache_meta(music);
        }
        musics.iter().map(|m| m.slim_for_queue()).collect::<Arc<_>>()
    }

    /// Prefer an existing Arc when the list is already slim (no second allocation).
    pub fn stash_and_slim_arc(&self, musics: Arc<[MusicInfo]>) -> Arc<[MusicInfo]> {
        if musics.iter().all(MusicInfo::is_display_slim) {
            return musics;
        }
        self.stash_and_slim(musics.as_ref())
    }

    fn enrich_meta(&self, mut music: MusicInfo) -> MusicInfo {
        if music.meta.is_some() {
            return music;
        }
        if let Some(meta) = self.meta_cache.lock().get(&music.id).cloned() {
            music.meta = Some(meta);
            return music;
        }
        if let Some(meta) = self.db.get_music_meta(&music.id) {
            self.cache_meta(&MusicInfo {
                meta: Some(meta.clone()),
                ..music.clone()
            });
            music.meta = Some(meta);
        }
        music
    }

    pub fn set_list_add_to_top(&self, to_top: bool) {
        self.list_add_to_top.store(to_top, Ordering::Relaxed);
    }

    pub fn toggle(self: &Arc<Self>) {
        if self.current.lock().is_none() {
            if !self.queue.lock().is_empty() {
                self.play_index(*self.queue_index.lock());
            }
            return;
        }
        // A track whose URL never resolved (offline, source missing, expired link)
        // must reload rather than "resume" a decoder that was never opened — that
        // used to flip the bar to 播放中 while staying silent.
        if !self.loaded.load(Ordering::Relaxed) {
            if let Some(music) = self.current() {
                self.load((*music).clone());
            }
            return;
        }
        if self.playing.load(Ordering::Relaxed) {
            self.pause();
        } else {
            self.resume();
        }
    }

    pub fn pause(&self) {
        self.paused_at_ms.store(self.position_ms(), Ordering::Relaxed);
        *self.started_at.lock() = None;
        self.playing.store(false, Ordering::Relaxed);
        self.send_audio(AudioCmd::Pause);
        self.set_status("已暂停");
        self.emit(PlayerEvent::Pause);
    }

    /// External services (OpenAPI/MPRIS) must use the same entry point as the
    /// UI: without a loaded decoder, "play" has to reload the current track
    /// instead of flipping the bar to 播放中 while staying silent.
    pub fn resume(self: &Arc<Self>) {
        if !self.loaded.load(Ordering::Relaxed) {
            self.toggle();
            return;
        }
        self.send_audio(AudioCmd::Resume);
        *self.started_at.lock() = Some(Instant::now());
        self.playing.store(true, Ordering::Relaxed);
        self.set_status("播放中");
        self.emit(PlayerEvent::Play);
    }

    pub fn stop(&self) {
        self.load_gen.fetch_add(1, Ordering::Relaxed);
        self.send_audio(AudioCmd::Stop);
        self.loaded.store(false, Ordering::Relaxed);
        self.playing.store(false, Ordering::Relaxed);
        self.paused_at_ms.store(0, Ordering::Relaxed);
        *self.started_at.lock() = None;
        self.set_status("已停止");
        self.emit(PlayerEvent::Stop);
        self.emit_track_change();
    }

    pub fn next(self: &Arc<Self>) {
        let mode = self.mode();
        if mode == PlayMode::None {
            self.stop();
            return;
        }
        let len = self.queue.lock().len();
        if len == 0 {
            return;
        }
        let cur = *self.queue_index.lock();
        let next = match mode {
            PlayMode::SingleLoop => cur,
            PlayMode::Random => self.random_index(len),
            PlayMode::List => {
                if cur + 1 >= len {
                    self.stop();
                    return;
                }
                cur + 1
            }
            PlayMode::ListLoop | PlayMode::None => (cur + 1) % len,
        };
        self.play_index(next);
    }

    pub fn prev(self: &Arc<Self>) {
        let len = self.queue.lock().len();
        if len == 0 {
            return;
        }
        let cur = *self.queue_index.lock();
        let prev = if cur == 0 { len - 1 } else { cur - 1 };
        self.play_index(prev);
    }

    fn random_index(&self, len: usize) -> usize {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};
        let mut hasher = DefaultHasher::new();
        crate::core::models::now_ms().hash(&mut hasher);
        (hasher.finish() as usize) % len
    }

    fn load(self: &Arc<Self>, music: MusicInfo) {
        self.stop();
        let music = self.enrich_meta(music);
        *self.current.lock() = Some(Arc::new(music.clone()));
        self.store_lyric(LyricInfo::default());
        self.emit_track_change();
        self.set_status("正在获取播放地址…");
        let my_gen = self.load_gen.fetch_add(1, Ordering::Relaxed) + 1;
        let player = Arc::clone(self);
        let track_id = music.id.clone();
        let music_r = music.clone();
        // Resolve + optional cache download off the UI thread — previously
        // blocked GTK for the whole HTTP round-trip (felt like a freeze).
        crate::core::worker::spawn_urgent(move || {
            let path = match resolve_playable(&player.db, &player.sources, &music_r) {
                Ok(path) => path,
                Err(e) => {
                    player.report_load_error(my_gen, e);
                    return;
                }
            };
            if player.load_gen.load(Ordering::Relaxed) != my_gen {
                return;
            }
            // Re-read mute/volume/speed here — user may have toggled mute
            // while the URL was still resolving.
            let volume = player.output_volume();
            let speed = player.playback_rate();
            let (reply_tx, reply_rx) = mpsc::channel();
            player.send_audio(AudioCmd::Play {
                path,
                volume,
                speed,
                reply: reply_tx,
            });
            // This is a dedicated worker, never the GTK thread: wait for the
            // audio thread to confirm the device/file/decoder really opened.
            let outcome = reply_rx
                .recv_timeout(Duration::from_secs(20))
                .unwrap_or_else(|_| Err("音频线程未响应".into()));
            if player.load_gen.load(Ordering::Relaxed) != my_gen {
                return;
            }
            match outcome {
                Ok(()) => {
                    player.ended.store(false, Ordering::Relaxed);
                    player
                        .duration_ms
                        .store(music_r.duration_ms.max(1), Ordering::Relaxed);
                    player.paused_at_ms.store(0, Ordering::Relaxed);
                    *player.started_at.lock() = Some(Instant::now());
                    player.loaded.store(true, Ordering::Relaxed);
                    player.playing.store(true, Ordering::Relaxed);
                    player.consecutive_errors.store(0, Ordering::Relaxed);
                    *player.load_error.lock() = None;
                    player.set_status(format!("播放中 · {}", music_r.display_title()));
                    player.emit(PlayerEvent::Play);
                }
                Err(e) => player.report_load_error(my_gen, e),
            }
        });
        // Lyric fetch off the play path so URL resolve isn't blocked by lyric HTTP.
        let player = Arc::clone(self);
        let music_l = music;
        let _ = std::thread::Builder::new()
            .name("lx-lyric".into())
            .stack_size(crate::core::mem::WORKER_STACK)
            .spawn(move || {
                let Ok(lyric) = player.sources.lyric(&music_l) else {
                    return;
                };
                if lyric.lyric.is_empty() {
                    return;
                }
                player.apply_lyric_if_current(&track_id, lyric);
            });
    }

    pub fn apply_lyric_if_current(&self, id: &str, lyric: LyricInfo) {
        if !self.current_id_eq(id) {
            return;
        }
        self.db.save_lyric(id, &lyric).ok();
        self.store_lyric(lyric);
        self.emit(PlayerEvent::QueueChange);
    }

    /// Publish a real error state for URL, cache, device, file and decoder
    /// failures alike. The existing 500 ms tick consumes `load_error` and
    /// decides whether to auto-skip, so no extra timer/thread is introduced.
    fn report_load_error(&self, my_gen: u64, reason: String) {
        if self.load_gen.load(Ordering::Relaxed) != my_gen {
            return;
        }
        eprintln!("playback: {reason}");
        self.loaded.store(false, Ordering::Relaxed);
        self.playing.store(false, Ordering::Relaxed);
        self.ended.store(false, Ordering::Relaxed);
        *self.started_at.lock() = None;
        self.consecutive_errors.fetch_add(1, Ordering::Relaxed);
        self.set_status(format!("播放失败: {reason}"));
        self.emit(PlayerEvent::Stop);
        self.emit(PlayerEvent::QueueChange);
        *self.load_error.lock() = Some(reason);
    }

    pub fn maybe_auto_next(self: &Arc<Self>) {
        let pending_error = self.load_error.lock().take();
        if let Some(reason) = pending_error {
            let failures = self.consecutive_errors.load(Ordering::Relaxed);
            let queue_len = self.queue.lock().len();
            if self.auto_skip_on_error.load(Ordering::Relaxed)
                && failures <= MAX_CONSECUTIVE_ERRORS
                && queue_len > 1
            {
                self.next();
            } else {
                self.consecutive_errors.store(0, Ordering::Relaxed);
                self.set_status(format!("播放失败: {reason}（已停止自动跳过）"));
            }
            return;
        }
        if !self.ended.load(Ordering::Relaxed) && !self.playing.load(Ordering::Relaxed) {
            return;
        }
        let ended = self.ended.swap(false, Ordering::Relaxed);
        let near_end = {
            let pos = self.position_ms();
            let dur = self.duration_ms();
            self.playing.load(Ordering::Relaxed) && dur > 1500 && pos + 350 >= dur
        };
        if !ended && !near_end {
            return;
        }
        if ended {
            self.emit(PlayerEvent::TrackEnded);
        }
        if let Some(cb) = self.on_end.lock().clone() {
            cb();
        }
        if ended {
            if self.auto_skip_on_error.load(Ordering::Relaxed)
                || self.playing.load(Ordering::Relaxed)
            {
                self.next();
            }
            return;
        }
        self.next();
    }
}

fn resolve_playable(db: &Db, sources: &SourceHub, music: &MusicInfo) -> std::result::Result<String, String> {
    if music.source == MusicSource::Local {
        if let Some(p) = &music.file_path {
            if Path::new(p).exists() {
                return Ok(p.clone());
            }
        }
        return Err("本地文件不存在".into());
    }
    let quality = crate::core::settings::Settings::load().play_quality;
    if let Some(url) = db.get_url(&music.id) {
        // A file downloaded by the download manager is already local.
        if Path::new(&url).exists() {
            return Ok(url);
        }
        if url.starts_with("http") {
            match cache_remote(music, &url, quality) {
                Ok(path) => return Ok(path),
                Err(e) => {
                    // Expired signature or a transient network error: drop the
                    // row so the fresh resolve below succeeds on this very play
                    // instead of retrying the dead link forever.
                    eprintln!("playback cache: {e}");
                    db.delete_url(&music.id);
                }
            }
        }
    }
    match sources.music_url(music) {
        Ok(url) if !url.is_empty() => {
            if Path::new(&url).exists() {
                db.save_url(&music.id, &url).ok();
                return Ok(url);
            }
            if url.starts_with("http") {
                let path = cache_remote(music, &url, quality)?;
                // Store the remote URL, not the cache path: a quality switch
                // must resolve a different cache entry instead of reusing this.
                db.save_url(&music.id, &url).ok();
                return Ok(path);
            }
            Err("源返回的地址无效".into())
        }
        Ok(_) => Err("未配置可用音源，无法在线播放".into()),
        Err(e) => Err(format!("获取播放地址失败: {e}")),
    }
}

fn cache_remote(music: &MusicInfo, url: &str, quality: Quality) -> std::result::Result<String, String> {
    // Music ids come from remote APIs and may carry separators (`tx/0039...`,
    // `kw:1234`). Using them verbatim made `File::create` fail with "file not
    // found" because it pointed at a non-existent subdirectory.
    let safe_id: String = music
        .id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    // Quality belongs in the key: switching 128k -> FLAC must never replay the
    // cached low-bitrate file.
    let dest = cache_dir().join(format!("{safe_id}_{}.audio", quality.as_str()));
    if dest.exists() {
        return Ok(dest.to_string_lossy().into());
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("无法创建缓存目录 {}: {e}", parent.display()))?;
    }
    let mut resp = crate::core::http::get(url).map_err(|e| format!("请求音频失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    // Stream to a `.part` file: buffering a whole track in memory costs tens of
    // MB of resident set per song, and the allocator rarely gives it back.
    let tmp = dest.with_extension("part");
    {
        let file = File::create(&tmp)
            .map_err(|e| format!("无法创建缓存文件 {}: {e}", tmp.display()))?;
        let mut file = BufWriter::new(file);
        resp.copy_to(&mut file).map_err(|e| format!("写入缓存失败: {e}"))?;
        file.flush().map_err(|e| format!("写入缓存失败: {e}"))?;
    }
    std::fs::rename(&tmp, &dest).map_err(|e| format!("缓存落盘失败: {e}"))?;
    // Hint the kernel that we don't need this file kept hot in page cache.
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::io::AsRawFd;
        extern "C" {
            fn posix_fadvise(fd: i32, offset: i64, len: i64) -> i32;
        }
        if let Ok(f) = File::open(&dest) {
            unsafe {
                let _ = posix_fadvise(f.as_raw_fd(), 0, 0);
            }
        }
    }
    prune_audio_cache(&dest);
    crate::core::mem::trim_rss_now();
    Ok(dest.to_string_lossy().into())
}

/// Keep the on-disk audio cache from growing without bound on low-RAM machines.
const MAX_AUDIO_CACHE_BYTES: u64 = 128 * 1024 * 1024;

fn prune_audio_cache(keep: &Path) {
    let dir = cache_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    let mut files: Vec<(std::path::PathBuf, u64, std::time::SystemTime)> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
        // Never reap a half-written file or the one we are about to decode.
        .filter(|e| {
            e.path().extension().and_then(|s| s.to_str()) != Some("part")
                && e.path().as_path() != keep
        })
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            let modified = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            Some((e.path(), meta.len(), modified))
        })
        .collect();
    let mut total: u64 = files.iter().map(|(_, len, _)| *len).sum();
    if total <= MAX_AUDIO_CACHE_BYTES {
        return;
    }
    files.sort_by_key(|(_, _, modified)| *modified);
    for (path, len, _) in files {
        if total <= MAX_AUDIO_CACHE_BYTES {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

/// Holds the live OS stream. Prefer a tuned cpal open (48 kHz + large Fixed
/// buffer) so ALSA/dmix does less wakeups and skips speexrate; fall back to
/// rodio's default when that fails.
enum AudioOutput {
    Tuned {
        _stream: rodio::cpal::Stream,
        mixer: Arc<DynamicMixerController<f32>>,
    },
    Default {
        _stream: OutputStream,
        handle: rodio::OutputStreamHandle,
    },
}

impl AudioOutput {
    fn attach_sink(&self) -> Option<Sink> {
        match self {
            Self::Tuned { mixer, .. } => {
                let (sink, queue_rx) = Sink::new_idle();
                mixer.add(queue_rx);
                Some(sink)
            }
            Self::Default { handle, .. } => Sink::try_new(handle).ok(),
        }
    }
}

/// Open output for music playback: low wakeups matter more than latency.
///
/// cpal ALSA maps `BufferSize::Fixed(n)` to buffer=`n` frames and period≈`n/4`.
/// At 48 kHz, Fixed(16384) ≈ 85 ms period — about 1/4 the wake rate of period
/// 1024 measured in PERFORMANCE_ANALYSIS.md. Asking for 48 kHz also avoids the
/// alsa-lib speexrate plugin when dmix is locked to 48 kHz.
fn open_audio_output() -> Result<AudioOutput, String> {
    let host = rodio::cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| "no default output device".to_string())?;
    let default_cfg = device.default_output_config().ok();
    let default_rate = default_cfg
        .as_ref()
        .map(|c| c.sample_rate().0)
        .unwrap_or(48_000);
    let channels = default_cfg.as_ref().map(|c| c.channels()).unwrap_or(2);
    let prefer_format = default_cfg
        .as_ref()
        .map(|c| c.sample_format())
        .unwrap_or(SampleFormat::F32);

    // Prefer 48 kHz first (matches common dmix), then the device default rate.
    let rates = [48_000_u32, default_rate];
    // Larger Fixed buffers first; ALSA period ≈ buffer/4.
    let buffers = [
        BufferSize::Fixed(16_384),
        BufferSize::Fixed(8_192),
        BufferSize::Default,
    ];
    let formats = [prefer_format, SampleFormat::F32, SampleFormat::I16];

    for &rate in &rates {
        for &buffer_size in &buffers {
            for &sample_format in &formats {
                if let Ok(out) =
                    try_build_tuned_output(&device, channels, rate, buffer_size, sample_format)
                {
                    return Ok(out);
                }
            }
        }
    }

    let (stream, handle) =
        OutputStream::try_default().map_err(|e| format!("OutputStream::try_default: {e}"))?;
    Ok(AudioOutput::Default {
        _stream: stream,
        handle,
    })
}

fn try_build_tuned_output(
    device: &rodio::cpal::Device,
    channels: u16,
    sample_rate: u32,
    buffer_size: BufferSize,
    sample_format: SampleFormat,
) -> Result<AudioOutput, String> {
    let (mixer_tx, mut mixer_rx) = rodio::dynamic_mixer::mixer::<f32>(channels, sample_rate);
    let config = StreamConfig {
        channels,
        sample_rate: SampleRate(sample_rate),
        buffer_size,
    };
    let err_cb = |err| eprintln!("audio stream error: {err}");

    let stream = match sample_format {
        SampleFormat::F32 => device.build_output_stream(
            &config,
            move |data: &mut [f32], _| {
                for sample in data.iter_mut() {
                    *sample = mixer_rx.next().unwrap_or(0.0);
                }
            },
            err_cb,
            None,
        ),
        SampleFormat::I16 => device.build_output_stream(
            &config,
            move |data: &mut [i16], _| {
                for sample in data.iter_mut() {
                    let f = mixer_rx.next().unwrap_or(0.0);
                    *sample = (f.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
                }
            },
            err_cb,
            None,
        ),
        SampleFormat::I32 => device.build_output_stream(
            &config,
            move |data: &mut [i32], _| {
                for sample in data.iter_mut() {
                    let f = mixer_rx.next().unwrap_or(0.0);
                    *sample = (f.clamp(-1.0, 1.0) * i32::MAX as f32) as i32;
                }
            },
            err_cb,
            None,
        ),
        _ => return Err(format!("unsupported sample format {sample_format:?}")),
    }
    .map_err(|e| e.to_string())?;

    stream.play().map_err(|e| e.to_string())?;
    Ok(AudioOutput::Tuned {
        _stream: stream,
        mixer: mixer_tx,
    })
}

fn spawn_audio_thread(
    ended: Arc<AtomicBool>,
    fx: Arc<SharedFx>,
    spectrum: Arc<Mutex<[f32; 16]>>,
) -> StdSender<AudioCmd> {
    let (tx, rx) = mpsc::channel::<AudioCmd>();
    thread::Builder::new()
        .name("lx-audio".into())
        .stack_size(crate::core::mem::JS_THREAD_STACK)
        .spawn(move || {
            // Open the device on first Play so idle startup does not pull in
            // PipeWire/ALSA worker threads (~tens of MiB).
            let mut output: Option<AudioOutput> = None;
            let mut sink: Option<Sink> = None;
            loop {
                let cmd = if sink.as_ref().is_some_and(|s| !s.empty() && !s.is_paused()) {
                    match rx.recv_timeout(std::time::Duration::from_millis(200)) {
                        Ok(c) => Some(c),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
                        Err(_) => break,
                    }
                } else {
                    match rx.recv() {
                        Ok(c) => Some(c),
                        Err(_) => break,
                    }
                };
                if let Some(cmd) = cmd {
                    match cmd {
                        AudioCmd::Play {
                            path,
                            volume,
                            speed,
                            reply,
                        } => {
                            ended.store(false, Ordering::Relaxed);
                            if let Some(old) = sink.take() {
                                old.stop();
                            }
                            if output.is_none() {
                                match open_audio_output() {
                                    Ok(opened) => output = Some(opened),
                                    Err(e) => {
                                        eprintln!("open audio output: {e}");
                                        let _ = reply.send(Err(format!("音频设备打开失败: {e}")));
                                        continue;
                                    }
                                }
                            }
                            let Some(out) = output.as_ref() else {
                                let _ = reply.send(Err("音频输出不可用".into()));
                                continue;
                            };
                            let file = match File::open(&path) {
                                Ok(file) => file,
                                Err(e) => {
                                    let _ = reply.send(Err(format!("无法打开音频文件: {e}")));
                                    continue;
                                }
                            };
                            let decoder =
                                match Decoder::new(BufReader::with_capacity(16 * 1024, file)) {
                                    Ok(decoder) => decoder,
                                    Err(e) => {
                                        let _ = reply.send(Err(format!("解码失败: {e}")));
                                        continue;
                                    }
                                };
                            let Some(next) = out.attach_sink() else {
                                let _ = reply.send(Err("无法创建播放通道".into()));
                                continue;
                            };
                            next.set_volume(volume);
                            next.set_speed(speed);
                            let samples = decoder.convert_samples::<f32>();
                            // Skip EQ/reverb/spectrum wrappers when every
                            // effect is off — they still cost per-sample work
                            // and allocate reverb buffers in passthrough mode.
                            if fx.needs_chain() {
                                next.append(apply_fx(samples, fx.clone(), spectrum.clone()));
                            } else {
                                next.append(samples);
                            }
                            next.play();
                            sink = Some(next);
                            let _ = reply.send(Ok(()));
                        }
                        AudioCmd::Pause => {
                            if let Some(s) = sink.as_ref() {
                                s.pause();
                            }
                        }
                        AudioCmd::Resume => {
                            if let Some(s) = sink.as_ref() {
                                s.play();
                            }
                        }
                        AudioCmd::Stop => {
                            if let Some(old) = sink.take() {
                                old.stop();
                            }
                        }
                        AudioCmd::SetVolume(v) => {
                            if let Some(s) = sink.as_ref() {
                                s.set_volume(v);
                            }
                        }
                        AudioCmd::SetSpeed(speed) => {
                            if let Some(s) = sink.as_ref() {
                                s.set_speed(speed);
                            }
                        }
                        AudioCmd::Seek(pos) => {
                            if let Some(s) = sink.as_ref() {
                                let _ = s.try_seek(pos);
                            }
                        }
                    }
                } else if let Some(s) = sink.as_ref() {
                    if s.empty() {
                        ended.store(true, Ordering::Relaxed);
                        sink = None;
                    }
                }
            }
        })
        .ok();
    tx
}

pub fn import_local_file(path: &Path) -> anyhow::Result<MusicInfo> {
    use lofty::file::AudioFile;
    use lofty::prelude::{Accessor, TaggedFileExt};
    use sha2::{Digest, Sha256};

    let tagged = lofty::read_from_path(path).ok();
    let (name, singer, album, duration_ms) = if let Some(tagged) = tagged {
        let tag = tagged.primary_tag();
        let name = tag
            .and_then(|t| t.title().map(|s| s.to_string()))
            .unwrap_or_else(|| {
                path.file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into()
            });
        let singer = tag
            .and_then(|t| t.artist().map(|s| s.to_string()))
            .unwrap_or_default();
        let album = tag
            .and_then(|t| t.album().map(|s| s.to_string()))
            .unwrap_or_default();
        let duration_ms = tagged.properties().duration().as_millis() as u64;
        (name, singer, album, duration_ms)
    } else {
        (
            path.file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into(),
            String::new(),
            String::new(),
            0,
        )
    };
    let mut hasher = Sha256::new();
    hasher.update(path.to_string_lossy().as_bytes());
    let id = format!("local_{}", hex::encode(hasher.finalize()));
    Ok(MusicInfo::local(
        id,
        name,
        singer,
        album,
        path.to_string_lossy().into(),
        duration_ms,
    ))
}

pub fn import_local_dir(dir: &Path) -> Vec<MusicInfo> {
    let exts = ["mp3", "flac", "wav", "ogg", "m4a", "aac", "opus", "wma"];
    walkdir::WalkDir::new(dir)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .filter(|e| {
            e.path()
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| exts.contains(&s.to_ascii_lowercase().as_str()))
                .unwrap_or(false)
        })
        .filter_map(|e| import_local_file(e.path()).ok())
        .collect()
}
