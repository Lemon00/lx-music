//! Live HTTP/ICY and HLS: bounded network queue, Symphonia decoder and PCM ring.

use crate::radio::models::{ResolvedStream, StreamKind};
use crate::radio::playlist::{self, is_hls_master, is_hls_media, select_hls_variant, HlsSegment};
use crossbeam_channel::{bounded, Receiver, RecvTimeoutError, SendTimeoutError, Sender};
use once_cell::sync::Lazy;
use parking_lot::{Condvar, Mutex};
use reqwest::Client;
mod http;
use http::{send_stream_request, StreamResponse};
use rodio::Source as RodioSource;
use std::collections::{HashSet, VecDeque};
use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use symphonia::core::audio::{SampleBuffer, SignalSpec};
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::{MediaSourceStream, ReadOnlySource};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

const STREAM_UA: &str = "LXMusicRadio/1.0 (compatible; VLC/3.0)";
const CHUNK_SIZE: usize = 16 * 1024;
const BYTE_QUEUE_LEN: usize = 12; // At most 192 KiB queued between network and decoder.
const START_TIMEOUT: Duration = Duration::from_secs(16);
const ROUTE_TIMEOUT: Duration = Duration::from_secs(5);
const STARTUP_BUDGET_SLOTS: usize = 4;
const MIN_STARTUP_ROUTE_BUDGET: Duration = Duration::from_secs(1);
const IDLE_TIMEOUT: Duration = Duration::from_secs(20);
const CANCEL_POLL: Duration = Duration::from_millis(80);
const PCM_RING_CAP: usize = 64 * 1024;
const MAX_RECONNECTS: usize = 3;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const STREAM_READ_TIMEOUT: Duration = Duration::from_secs(12);
const STREAM_KEEPALIVE: Duration = Duration::from_secs(30);
const LOCAL_SAMPLE_BATCH: usize = 1024;
const HLS_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const HLS_SEGMENT_LIMIT: u64 = 8 * 1024 * 1024;
const HLS_INIT_LIMIT: u64 = 1024 * 1024;
const MAX_NETWORK_WORKERS: usize = 8;

#[cfg(test)]
#[test]
fn failed_route_falls_back_and_announces_only_decoded_success() {
    crate::test_support::with_deadlock_timeout(|| {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let responder = std::thread::spawn(move || {
            let first = server
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
                .unwrap();
            assert_eq!(first.url(), "/bad");
            first.respond(tiny_http::Response::empty(404)).unwrap();
            let second = server
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
                .unwrap();
            assert_eq!(second.url(), "/good.wav");
            second
                .respond(tiny_http::Response::from_data(crate::test_support::wav()))
                .unwrap();
        });
        let events = Arc::new(Mutex::new(Vec::new()));
        let collected = events.clone();
        let generation = Arc::new(AtomicU64::new(1));
        let source = open_live_source(
            ["/bad", "/good.wav"]
                .into_iter()
                .map(|suffix| ResolvedStream {
                    url: format!("{base}{suffix}"),
                    kind: StreamKind::Progressive,
                })
                .collect(),
            None,
            1,
            generation.clone(),
            LiveCallbacks {
                on_route: Arc::new(move |route, attempt, phase| {
                    collected.lock().push((route, attempt, phase.to_string()))
                }),
                on_candidate: Arc::new(|index, _| index),
                on_meta: Arc::new(|_| {}),
                on_buffering: Arc::new(|_| {}),
                on_fatal: Arc::new(|_| {}),
            },
        )
        .unwrap();
        assert_eq!(source.take(2).count(), 2);
        generation.store(2, Ordering::Relaxed);
        responder.join().unwrap();
        assert!(events
            .lock()
            .iter()
            .any(|(route, _, phase)| *route == 1 && phase == "已连接"));
        assert!(!events
            .lock()
            .iter()
            .any(|(route, _, phase)| *route == 0 && phase == "已连接"));
    });
}

#[cfg(test)]
#[test]
fn cancellation_during_failed_request_does_not_report_interruption() {
    crate::test_support::with_deadlock_timeout(|| {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/cancel", server.server_addr());
        let stopped = Arc::new(AtomicBool::new(false));
        let responder_stopped = stopped.clone();
        let responder = std::thread::spawn(move || {
            let request = server
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
                .unwrap();
            responder_stopped.store(true, Ordering::Release);
            request.respond(tiny_http::Response::empty(500)).unwrap();
        });

        let events = Arc::new(Mutex::new(Vec::new()));
        let collected = events.clone();
        let callbacks = LiveCallbacks {
            on_route: Arc::new(move |_, _, phase| collected.lock().push(phase.to_string())),
            on_candidate: Arc::new(|index, _| index),
            on_meta: Arc::new(|_| {}),
            on_buffering: Arc::new(|_| {}),
            on_fatal: Arc::new(|_| {}),
        };
        let (init_tx, _init_rx) = mpsc::channel();
        run_live_pipeline(
            vec![ResolvedStream {
                url,
                kind: StreamKind::Progressive,
            }],
            None,
            1,
            Arc::new(AtomicU64::new(1)),
            stopped,
            PcmRing::new(),
            callbacks,
            init_tx,
            Instant::now() + START_TIMEOUT,
        );
        responder.join().unwrap();

        let events = events.lock();
        assert!(events.iter().any(|phase| phase == "连接中"));
        assert!(!events.iter().any(|phase| phase == "连接中断"));
    });
}

pub type RouteCallback = Arc<dyn Fn(usize, usize, &str) + Send + Sync>;

#[derive(Clone)]
pub struct LiveCallbacks {
    pub on_route: RouteCallback,
    pub on_candidate: Arc<dyn Fn(usize, ResolvedStream) -> usize + Send + Sync>,
    pub on_meta: Arc<dyn Fn(String) + Send + Sync>,
    pub on_buffering: Arc<dyn Fn(bool) + Send + Sync>,
    pub on_fatal: Arc<dyn Fn(String) + Send + Sync>,
}

// Only the source publishes transitions. A slow callback may coalesce short
// buffering cycles, but a pending wake always sees the latest state. The error
// stays in the PCM ring until the consumer has played the last local sample.
struct LiveEvents {
    state: Arc<AtomicU8>,
    wake: Sender<()>,
}

impl LiveEvents {
    const PLAYING: u8 = 0;
    const BUFFERING: u8 = 1;
    const FINISHED: u8 = 2;

    fn spawn(pcm: Arc<PcmRing>, callbacks: LiveCallbacks) -> Result<Self, String> {
        let (wake, pending) = bounded(1);
        let state = Arc::new(AtomicU8::new(Self::PLAYING));
        let latest = state.clone();
        std::thread::Builder::new()
            .name("lx-live-events".into())
            .stack_size(crate::core::mem::WORKER_STACK)
            .spawn(move || {
                let mut buffering = false;
                while pending.recv().is_ok() {
                    let current = latest.load(Ordering::Acquire);
                    if buffering != (current == Self::BUFFERING) {
                        buffering = current == Self::BUFFERING;
                        (callbacks.on_buffering)(buffering);
                    }
                    if current == Self::FINISHED {
                        if let Some(error) = pcm.take_error() {
                            (callbacks.on_fatal)(error);
                        }
                        break;
                    }
                }
            })
            .map_err(|e| format!("无法启动电台事件线程: {e}"))?;
        Ok(Self { state, wake })
    }

    fn publish(&self, state: u8) {
        self.state.store(state, Ordering::Release);
        let _ = self.wake.try_send(());
    }
}

type Cancelled = Arc<dyn Fn() -> bool + Send + Sync>;

struct NetworkSlots {
    active: AtomicUsize,
}

impl NetworkSlots {
    fn try_acquire(self: &Arc<Self>) -> Option<NetworkPermit> {
        let mut active = self.active.load(Ordering::Acquire);
        loop {
            if active >= MAX_NETWORK_WORKERS {
                return None;
            }
            match self.active.compare_exchange_weak(
                active,
                active + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Some(NetworkPermit {
                        slots: self.clone(),
                    })
                }
                Err(current) => active = current,
            }
        }
    }
}

struct NetworkPermit {
    slots: Arc<NetworkSlots>,
}

impl Drop for NetworkPermit {
    fn drop(&mut self) {
        self.slots.active.fetch_sub(1, Ordering::Release);
    }
}

static NETWORK_SLOTS: Lazy<Arc<NetworkSlots>> = Lazy::new(|| {
    Arc::new(NetworkSlots {
        active: AtomicUsize::new(0),
    })
});

fn send_feed(
    mut item: Feed,
    tx: &Sender<Feed>,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), String> {
    while !cancelled() {
        match tx.send_timeout(item, CANCEL_POLL) {
            Ok(()) => return Ok(()),
            Err(SendTimeoutError::Timeout(next)) => item = next,
            Err(SendTimeoutError::Disconnected(_)) => return Err("播放已取消".into()),
        }
    }
    Err("播放已取消".into())
}

// A bounded channel allows a blocked writer to exit as soon as a route is dropped.
// The decoder, not the writer, acknowledges playback and enforces progress deadlines.
enum Feed {
    Audio(Box<[u8]>, Option<&'static str>),
    // Deliver titles on the decoder in stream order. A retired network worker
    // must never publish a title independently of its abandoned audio queue.
    Metadata(String),
    Discontinuity,
    /// The producer reached a declared media end. This is distinct
    /// from a dropped channel so a finite source is not treated as a failure
    /// and reconnected as if it were a live stream.
    End,
    Playlist(Vec<String>),
    Error(String),
}

fn receive(
    rx: &Receiver<Feed>,
    deadline: Instant,
    cancelled: &Cancelled,
    on_meta: &dyn Fn(String),
) -> io::Result<Feed> {
    while !cancelled() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "等待电台音频超时"));
        }
        match rx.recv_timeout(CANCEL_POLL.min(remaining)) {
            Ok(Feed::Metadata(title)) => {
                if !cancelled() {
                    on_meta(title);
                }
            }
            Ok(Feed::Error(msg)) => return Err(io::Error::other(msg)),
            Ok(item) => return Ok(item),
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    Err(io::ErrorKind::UnexpectedEof.into())
}

struct StreamReader {
    on_meta: Arc<dyn Fn(String) + Send + Sync>,
    rx: Receiver<Feed>,
    chunk: io::Cursor<Box<[u8]>>,
    boundary: Arc<AtomicBool>,
    ended: Arc<AtomicBool>,
    deadline: Arc<Mutex<Instant>>,
    cancelled: Cancelled,
}

impl Read for StreamReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() || self.boundary.load(Ordering::Relaxed) {
            return Ok(0);
        }
        let n = self.chunk.read(out)?;
        if n > 0 {
            return Ok(n);
        }
        if self.ended.load(Ordering::Relaxed) {
            return Ok(0);
        }
        let deadline = *self.deadline.lock();
        match receive(&self.rx, deadline, &self.cancelled, &*self.on_meta) {
            Ok(Feed::Audio(bytes, _)) => {
                self.chunk = io::Cursor::new(bytes);
                self.chunk.read(out)
            }
            Ok(Feed::Discontinuity) => {
                // A demuxer may read ahead or retry EOF. Never let it consume
                // the first bytes of the next initialization section.
                self.boundary.store(true, Ordering::Relaxed);
                Ok(0)
            }
            Ok(Feed::End) => {
                self.ended.store(true, Ordering::Relaxed);
                Ok(0)
            }
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(0),
            Err(e) => Err(e),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }
}

struct PcmRingInner {
    buf: VecDeque<f32>,
    finished: bool,
    fatal_err: Option<String>,
}

struct PcmRing {
    inner: Mutex<PcmRingInner>,
    not_full: Condvar,
}

impl PcmRing {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(PcmRingInner {
                buf: VecDeque::with_capacity(PCM_RING_CAP.min(16 * 1024)),
                finished: false,
                fatal_err: None,
            }),
            not_full: Condvar::new(),
        })
    }

    fn push_samples(&self, mut samples: &[f32], cancelled: &dyn Fn() -> bool) -> bool {
        while !samples.is_empty() {
            if cancelled() {
                return false;
            }
            let mut guard = self.inner.lock();
            if guard.finished {
                return false;
            }
            let free = PCM_RING_CAP.saturating_sub(guard.buf.len());
            if free == 0 {
                self.not_full
                    .wait_for(&mut guard, Duration::from_millis(40));
                continue;
            }
            let take = free.min(samples.len());
            guard.buf.extend(&samples[..take]);
            samples = &samples[take..];
        }
        true
    }

    fn pop_samples(&self, minimum: usize, out: &mut Vec<f32>) -> bool {
        let mut guard = self.inner.lock();
        if !guard.finished && guard.buf.len() < minimum {
            return false;
        }
        out.clear();
        let count = guard.buf.len().min(LOCAL_SAMPLE_BATCH);
        out.extend(guard.buf.drain(..count));
        if !out.is_empty() && guard.buf.len() <= PCM_RING_CAP * 3 / 4 {
            self.not_full.notify_one();
        }
        !out.is_empty()
    }

    #[cfg(test)]
    fn pop_sample(&self, minimum: usize) -> Option<f32> {
        let mut out = Vec::new();
        self.pop_samples(minimum, &mut out).then(|| out[0])
    }

    fn finish(&self, fatal_err: Option<String>) {
        let mut guard = self.inner.lock();
        guard.finished = true;
        if fatal_err.is_some() {
            guard.fatal_err = fatal_err;
        }
        self.not_full.notify_all();
    }

    fn is_finished(&self) -> bool {
        let state = self.inner.lock();
        state.finished && state.buf.is_empty()
    }

    fn take_error(&self) -> Option<String> {
        self.inner.lock().fatal_err.take()
    }
}

// Keep the threshold reachable even for high-rate/multichannel stations.
fn prebuffer_samples(channels: u16, sample_rate: u32) -> usize {
    (sample_rate as usize / 4 * channels as usize).clamp(1, PCM_RING_CAP / 2)
}

pub struct LiveAudioSource {
    pcm: Arc<PcmRing>,
    /// Rodio pulls one sample at a time. Keep a small local batch so the
    /// realtime callback does not lock the shared ring for every sample.
    local_samples: Vec<f32>,
    local_pos: usize,
    channels: u16,
    sample_rate: u32,
    last_sample: f32,
    conceal_remaining: u16,
    buffering: bool,
    resume_samples: usize,
    generation: u64,
    load_gen: Arc<AtomicU64>,
    stopped: Arc<AtomicBool>,
    events: LiveEvents,
}

impl Drop for LiveAudioSource {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        self.pcm.finish(None);
    }
}

impl Iterator for LiveAudioSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.stopped.load(Ordering::Acquire)
            || self.load_gen.load(Ordering::Relaxed) != self.generation
        {
            return None;
        }
        if self.conceal_remaining > 0 {
            self.conceal_remaining -= 1;
            return Some(self.last_sample);
        }
        let minimum = if self.buffering {
            self.resume_samples
        } else {
            1
        };
        if self.local_pos == self.local_samples.len() {
            self.local_pos = 0;
            if !self.pcm.pop_samples(minimum, &mut self.local_samples) {
                self.local_samples.clear();
            }
        }
        if self.local_pos < self.local_samples.len() {
            let sample = self.local_samples[self.local_pos];
            self.local_pos += 1;
            if self.buffering {
                self.buffering = false;
                self.events.publish(LiveEvents::PLAYING);
            }
            self.last_sample = sample;
            return Some(sample);
        }
        if self.pcm.is_finished() {
            self.stopped.store(true, Ordering::Release);
            self.events.publish(LiveEvents::FINISHED);
            return None;
        }
        if !self.buffering {
            self.buffering = true;
            self.events.publish(LiveEvents::BUFFERING);
        }
        // Insert a whole interleaved frame, even if PCM arrives between pulls.
        self.conceal_remaining = self.channels - 1;
        self.last_sample *= 0.92;
        if self.last_sample.abs() < 1e-4 {
            self.last_sample = 0.0;
        }
        Some(self.last_sample)
    }
}

impl RodioSource for LiveAudioSource {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        self.channels
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

pub fn open_live_source(
    candidates: Vec<ResolvedStream>,
    proxy: Option<String>,
    generation: u64,
    load_gen: Arc<AtomicU64>,
    callbacks: LiveCallbacks,
) -> Result<LiveAudioSource, String> {
    if candidates.is_empty() {
        return Err("电台没有可用的播放地址".into());
    }
    let pcm = PcmRing::new();
    let stopped = Arc::new(AtomicBool::new(false));
    let (init_tx, init_rx) = mpsc::channel::<Result<(u16, u32), String>>();

    let pcm_w = pcm.clone();
    let stopped_w = stopped.clone();
    let load_gen_w = load_gen.clone();
    let callbacks_w = callbacks.clone();
    let startup_deadline = Instant::now() + START_TIMEOUT;

    std::thread::Builder::new()
        .name("lx-live-dec".into())
        .stack_size(crate::core::mem::WORKER_STACK)
        .spawn(move || {
            run_live_pipeline(
                candidates,
                proxy,
                generation,
                load_gen_w,
                stopped_w,
                pcm_w,
                callbacks_w,
                init_tx,
                startup_deadline,
            );
        })
        .map_err(|e| format!("无法启动电台流线程: {e}"))?;

    let deadline = startup_deadline;
    loop {
        if load_gen.load(Ordering::Relaxed) != generation || stopped.load(Ordering::Acquire) {
            stopped.store(true, Ordering::Release);
            return Err("播放已取消".into());
        }
        match init_rx.recv_timeout(CANCEL_POLL) {
            Ok(Ok((channels, sample_rate))) => {
                let events = LiveEvents::spawn(pcm.clone(), callbacks).inspect_err(|_| {
                    stopped.store(true, Ordering::Release);
                    pcm.finish(None);
                })?;
                return Ok(LiveAudioSource {
                    pcm,
                    local_samples: Vec::with_capacity(LOCAL_SAMPLE_BATCH),
                    local_pos: 0,
                    channels,
                    sample_rate,
                    last_sample: 0.0,
                    conceal_remaining: 0,
                    buffering: false,
                    resume_samples: prebuffer_samples(channels, sample_rate),
                    generation,
                    load_gen,
                    stopped,
                    events,
                });
            }
            Ok(Err(err)) => {
                stopped.store(true, Ordering::Release);
                return Err(err);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if Instant::now() >= deadline {
                    stopped.store(true, Ordering::Release);
                    return Err("连接电台流超时".into());
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                stopped.store(true, Ordering::Release);
                return Err("电台流初始化意外中止".into());
            }
        }
    }
}

fn build_stream_client(proxy: Option<&str>) -> Result<Client, String> {
    // Keep progressive streams open; the decoder bounds time without audio.
    let mut builder = Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .tcp_keepalive(STREAM_KEEPALIVE)
        // Count HTTP and ICY aliases against one shared redirect budget.
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(STREAM_UA)
        .no_proxy();
    if let Some(proxy_url) = proxy.filter(|p| !p.is_empty()) {
        let p = reqwest::Proxy::all(proxy_url).map_err(|e| format!("代理配置无效: {e}"))?;
        builder = builder.proxy(p);
    }
    builder
        .build()
        .map_err(|e| format!("构建流客户端失败: {e}"))
}

fn startup_route_budget(remaining: Duration, pending_routes: usize) -> Duration {
    // With no fallback, dividing or capping the final slot only wastes time.
    if pending_routes == 0 {
        return remaining;
    }
    // Do not let a long fallback list turn every connection attempt into a
    // sub-second probe.  Four route-sized slots preserve the global startup
    // deadline while giving the preferred routes enough time for DNS, TLS,
    // redirects and the first decoded frame.  The remaining routes are still
    // tried in order if earlier attempts finish quickly.
    let slots = pending_routes.saturating_add(1).min(STARTUP_BUDGET_SLOTS) as u32;
    (remaining / slots)
        .max(MIN_STARTUP_ROUTE_BUDGET)
        .min(ROUTE_TIMEOUT)
        .min(remaining)
}

fn startup_route_deadline(startup_deadline: Instant, pending_routes: usize) -> Option<Instant> {
    let now = Instant::now();
    let remaining = startup_deadline.saturating_duration_since(now);
    let budget = startup_route_budget(remaining, pending_routes);
    (!budget.is_zero()).then(|| now + budget)
}

enum StreamResult {
    Continue,
    NaturalEnd,
}

#[allow(clippy::too_many_arguments)]
fn run_live_pipeline(
    candidates: Vec<ResolvedStream>,
    proxy: Option<String>,
    generation: u64,
    load_gen: Arc<AtomicU64>,
    stopped: Arc<AtomicBool>,
    pcm: Arc<PcmRing>,
    callbacks: LiveCallbacks,
    init_tx: mpsc::Sender<Result<(u16, u32), String>>,
    startup_deadline: Instant,
) {
    let cancelled: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new({
        let stopped = stopped.clone();
        let load_gen = load_gen.clone();
        move || stopped.load(Ordering::Acquire) || load_gen.load(Ordering::Relaxed) != generation
    });

    let client = match build_stream_client(proxy.as_deref()) {
        Ok(c) => c,
        Err(e) => {
            let _ = init_tx.send(Err(e.clone()));
            pcm.finish(Some(e));
            return;
        }
    };

    let mut init_tx = Some(init_tx);
    let mut target_fmt: Option<(u16, u32)> = None;
    let mut last_err = String::from("无法连接或解码电台流");

    // A playlist belongs to its station route: preferences and manual selection
    // remain stable even when a server rotates the URLs inside the playlist.
    let mut routes: VecDeque<_> = candidates
        .into_iter()
        .take(playlist::MAX_CANDIDATES)
        .enumerate()
        .map(|(index, stream)| (index, stream, 0))
        .collect();
    let mut visited = HashSet::new();
    // Cap playlist expansion separately: a child must not consume the slot of
    // an explicit station URL. Both share the same deadline and deduplication.
    let mut child_slots = playlist::MAX_CANDIDATES;
    while let Some((index, candidate, depth)) = routes.pop_front() {
        if cancelled() {
            break;
        }
        if !visited.insert(candidate.url.clone()) {
            continue;
        }
        // A playlist may point back to an explicit route. A duplicate in the
        // queue is not a real fallback when computing the remaining budget.
        routes.retain(|(_, queued, _)| queued.url != candidate.url);
        let cursor = Arc::new(Mutex::new(HlsCursor::default()));
        let mut attempt = 0;
        let mut established = false;
        while attempt <= MAX_RECONNECTS {
            attempt += 1;
            if cancelled() {
                break;
            }
            (callbacks.on_route)(index, attempt, "连接中");
            let stop = Arc::new(AtomicBool::new(false));
            let retired: Cancelled = {
                let (stop, cancelled) = (stop.clone(), cancelled.clone());
                Arc::new(move || stop.load(Ordering::Acquire) || cancelled())
            };
            let startup = target_fmt.is_none();
            let deadline = if startup {
                match startup_route_deadline(startup_deadline, routes.len()) {
                    Some(deadline) => deadline,
                    None => break,
                }
            } else {
                Instant::now() + ROUTE_TIMEOUT
            };
            let feed = start_feed(
                client.clone(),
                candidate.clone(),
                cursor.clone(),
                retired.clone(),
                NETWORK_SLOTS.clone(),
            );
            let mut produced = false;
            let mut recovered = false;
            let result: Result<StreamResult, String> = feed.and_then(|rx| {
                match receive(&rx, deadline, &retired, &*callbacks.on_meta)
                    .map_err(|e| e.to_string())?
                {
                    Feed::Playlist(urls) if depth < 2 && !urls.is_empty() => {
                        let mut children = urls
                            .into_iter()
                            .filter(|url| !visited.contains(url))
                            .take(child_slots)
                            .map(|url| {
                                child_slots -= 1;
                                let child = playlist::route(url);
                                let child_index = (callbacks.on_candidate)(index, child.clone());
                                (child_index, child, depth + 1)
                            });
                        // Follow one path to an actual stream before rotating to
                        // other addresses. Siblings do not monopolize startup.
                        if let Some(first) = children.next() {
                            routes.push_front(first);
                            routes.extend(children);
                        }
                        Ok(StreamResult::Continue)
                    }
                    Feed::Audio(bytes, hint) => {
                        let ended = Arc::new(AtomicBool::new(false));
                        let reader = StreamReader {
                            on_meta: callbacks.on_meta.clone(),
                            rx,
                            chunk: io::Cursor::new(bytes),
                            boundary: Arc::default(),
                            ended: ended.clone(),
                            deadline: Arc::new(Mutex::new(deadline)),
                            cancelled: retired,
                        };
                        let result =
                            decode_stream_loop(reader, hint, &pcm, target_fmt, |fmt, milestone| {
                                if cancelled() {
                                    return;
                                }
                                match milestone {
                                    Milestone::Stable => {
                                        return (callbacks.on_route)(index, attempt, "播放稳定")
                                    }
                                    Milestone::Recovered => {
                                        recovered = true;
                                        return;
                                    }
                                    Milestone::Ready => (),
                                }
                                produced = true;
                                target_fmt = Some(fmt);
                                (callbacks.on_route)(index, attempt, "已连接");
                                if let Some(tx) = init_tx.take() {
                                    let _ = tx.send(Ok(fmt));
                                }
                            });
                        if ended.load(Ordering::Relaxed) && result.is_ok() {
                            return Ok(StreamResult::NaturalEnd);
                        }
                        result.map(|()| StreamResult::Continue)
                    }
                    // A reconnect can see only the already committed tail plus
                    // ENDLIST. Never treat an empty new candidate as success.
                    Feed::End if established && cursor.lock().last.is_some() => {
                        Ok(StreamResult::NaturalEnd)
                    }
                    _ => Err("播放列表没有可用的流地址".into()),
                }
            });
            // A socket may still be completing a blocking read; it owns neither
            // the PCM queue nor the acknowledgement for the next attempt.
            stop.store(true, Ordering::Release);
            if cancelled() {
                pcm.finish(None);
                return;
            }
            if matches!(result, Ok(StreamResult::NaturalEnd)) {
                pcm.finish(None);
                return;
            }
            if !produced && result.is_ok() {
                break; // Continue with the expanded playlist.
            }
            let partial = cursor.lock().pending.is_some();
            if target_fmt.is_none() {
                // An invalid or timed-out route may have filled only part of the
                // prebuffer. There is no consumer until the first acknowledgement.
                pcm.inner.lock().buf.clear();
            }
            last_err = result.err().unwrap_or_else(|| "电台流意外中断".into());
            (callbacks.on_route)(index, attempt, "连接中断");
            // Only recent failures count. A long run of delivered PCM earns
            // another full retry budget; merely waiting or decoding does not.
            if recovered {
                attempt = 1;
            }
            if !produced && partial && target_fmt.is_none() && attempt <= MAX_RECONNECTS {
                // No audio was acknowledged yet, so replay the whole segment
                // with a fresh decoder rather than starting in its middle.
                cursor.lock().pending = None;
                (callbacks.on_route)(index, attempt + 1, "等待重试");
                continue;
            }
            if partial {
                // The live decoder already owns the prefix. A new decoder must
                // not skip into the middle of a compressed frame and replaying
                // the prefix would duplicate audible samples, so let another
                // station route take over instead.
                break;
            }
            // A failed handshake (e.g. 503) during recovery spends one retry,
            // not the entire budget. Never delay a fresh candidate's fallback
            // just because a previous candidate reached the sink.
            established |= produced;
            if !established || attempt > MAX_RECONNECTS {
                break;
            }
            (callbacks.on_route)(index, attempt + 1, "等待重试");
            if !sleep_until(Duration::from_millis(attempt as u64 * 700), &*cancelled) {
                pcm.finish(None);
                return;
            }
        }
    }

    if let Some(tx) = init_tx.take() {
        let _ = tx.send(Err(last_err.clone()));
    }
    if cancelled() {
        pcm.finish(None);
    } else {
        pcm.finish(Some(last_err));
    }
}

fn start_feed(
    client: Client,
    candidate: ResolvedStream,
    cursor: Arc<Mutex<HlsCursor>>,
    cancelled: Cancelled,
    slots: Arc<NetworkSlots>,
) -> Result<Receiver<Feed>, String> {
    let permit = slots
        .try_acquire()
        .ok_or_else(|| "电台连接任务已达上限，请稍后重试".to_string())?;
    let (tx, rx) = bounded(BYTE_QUEUE_LEN);
    std::thread::Builder::new()
        .name("lx-live-net".into())
        .stack_size(crate::core::mem::WORKER_STACK)
        .spawn(move || {
            let _permit = permit;
            if let Err(err) = stream_route(&client, &candidate, &cursor, &tx, &*cancelled) {
                let _ = send_feed(Feed::Error(err), &tx, &*cancelled);
            }
        })
        .map_err(|e| format!("无法启动电台流线程: {e}"))?;
    Ok(rx)
}

/// Do not wait to fill a sniff buffer on a slow stream. Continue only while
/// the bytes can still form a supported signature; replay every byte.
fn sniff_playlist(
    reader: &mut impl Read,
    prefix: &mut Vec<u8>,
    known_list: bool,
    deadline: Instant,
    cancelled: &dyn Fn() -> bool,
) -> Result<bool, String> {
    let mut buf = [0; 512];
    let signatures = ["<asx", "[playlist]", "#extm3u", "#extinf"];
    while prefix.len() < buf.len() {
        if cancelled() || Instant::now() >= deadline {
            return Err("播放列表探测已取消或超时".into());
        }
        let room = buf.len() - prefix.len();
        let n = reader.read(&mut buf[..room]).map_err(|_| "流读取中断")?;
        if n == 0 {
            break;
        }
        prefix.extend_from_slice(&buf[..n]);
        if known_list {
            // Some stations serve a binary stream at a playlist URL. Stop as
            // soon as the prefix is decisive, even for split response headers.
            let magic: &[&[u8]] = &[b"OggS", b"fLaC", b"ID3"];
            if magic.iter().any(|sig| prefix.starts_with(sig))
                || (prefix.starts_with(b"RIFF") && prefix.get(8..12) == Some(b"WAVE"))
                || matches!(prefix.as_slice(), [0xff, b, ..] if b & 0xe0 == 0xe0)
                || prefix.get(4..8) == Some(b"ftyp")
            {
                return Ok(false);
            }
            if magic.iter().any(|sig| sig.starts_with(prefix))
                || b"RIFF".starts_with(prefix)
                || (prefix.starts_with(b"RIFF") && prefix.len() < 12)
                || prefix.as_slice() == [0xff]
                || (prefix[0] == 0 && prefix.len() < 8)
            {
                continue;
            }
            return Ok(true);
        }
        if b"\xef\xbb\xbf".starts_with(prefix) {
            continue;
        }
        let bytes = prefix.strip_prefix(b"\xef\xbb\xbf").unwrap_or(prefix);
        let text = String::from_utf8_lossy(bytes).to_ascii_lowercase();
        let mut text = text.trim_start();
        if text.starts_with("<?xml") {
            let Some((_, tail)) = text.split_once("?>") else {
                continue;
            };
            text = tail.trim_start();
        }
        if signatures.iter().any(|s| text.starts_with(s)) {
            return Ok(true);
        }
        if !"<?xml".starts_with(text) && !signatures.iter().any(|s| s.starts_with(text)) {
            break;
        }
    }
    Ok(known_list)
}

mod boundary;

fn stream_route(
    client: &Client,
    candidate: &ResolvedStream,
    cursor: &Mutex<HlsCursor>,
    tx: &Sender<Feed>,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<(), String> {
    if cancelled() {
        return Ok(());
    }
    let is_list =
        candidate.kind == StreamKind::Hls || playlist::looks_like_playlist_url(&candidate.url);
    let list_deadline = Instant::now() + HLS_REQUEST_TIMEOUT;
    let mut resp = send_stream_request(&candidate.url, cancelled, |url| {
        let mut request = client.get(url).header("Accept", "*/*");
        if !is_list {
            request = request.header("Icy-MetaData", "1");
        }
        request
    })?;
    if cancelled() {
        return Ok(());
    }
    let url = resp.url().to_string();
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let playlist_type = ["mpegurl", "scpls", "asx", "x-ms-asf"]
        .iter()
        .any(|part| content_type.contains(part));
    let known_list = playlist_type
        || playlist::looks_like_playlist_url(&url)
        || (is_list && !content_type.starts_with("audio/"));
    let icy = resp
        .headers()
        .keys()
        .any(|key| key.as_str().starts_with("icy-"));
    let declared_length = resp.content_length();
    let mut boundary = (!icy && declared_length.is_none()).then(boundary::FileBoundary::default);
    let mut prefix = Vec::new();
    if (known_list || !icy)
        && sniff_playlist(&mut resp, &mut prefix, known_list, list_deadline, cancelled)?
    {
        resp.require_whole()?;
        let text = playlist::read_playlist(
            io::Cursor::new(prefix).chain(resp),
            list_deadline,
            cancelled,
        )?;
        if is_hls_master(&text) || is_hls_media(&text) {
            return stream_hls(client, url, text, cursor, tx, cancelled);
        }
        let entries = playlist::parse_station_playlist(&text, &url, &content_type);
        send_feed(Feed::Playlist(entries), tx, cancelled)?;
        return Ok(());
    }
    let metaint = resp
        .headers()
        .get("icy-metaint")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let hint = infer_hint_ext(&url, if playlist_type { "" } else { &content_type });
    let resp = io::Cursor::new(prefix).chain(resp);
    let mut reader: Box<dyn Read + '_> = if metaint > 0 {
        Box::new(IcyDemuxReader::new(resp, metaint, move |title| {
            let _ = send_feed(Feed::Metadata(title), tx, cancelled);
        }))
    } else {
        Box::new(resp)
    };
    let mut buf = [0u8; CHUNK_SIZE];
    while !cancelled() {
        let n = reader
            .read(&mut buf)
            .map_err(|_| "流读取中断".to_string())?;
        if n == 0 {
            break;
        }
        if let Some(boundary) = &mut boundary {
            boundary.observe(&buf[..n]);
        }
        send_feed(Feed::Audio(buf[..n].into(), hint), tx, cancelled)?;
    }
    // ICY can wrap a complete container on every connection. Unknown or
    // incomplete responses drain on sender drop and retain live retries.
    if !cancelled() && !icy && (declared_length.is_some() || boundary.is_some_and(|b| b.complete()))
    {
        send_feed(Feed::End, tx, cancelled)?;
    }
    Ok(())
}

#[derive(Debug, Clone)]
struct PendingSegment {
    segment: HlsSegment,
    // HTTP bytes before decryption, ID3 removal or TS extraction.
    body_len: Option<u64>,
    audio_bytes: usize,
}

#[derive(Default)]
struct HlsCursor {
    window_start: u64,
    last: Option<HlsSegment>,
    pending: Option<PendingSegment>,
}

impl HlsCursor {
    fn first_new_playlist(&mut self, playlist: &playlist::HlsMediaPlaylist) -> usize {
        let segments = &playlist.segments;
        let Some(newest) = segments.last() else {
            return 0;
        };
        // Without a media sequence, relative indices change as the window
        // slides. Different ranges of the same URI are distinct segments.
        let position = |needle: &HlsSegment| {
            segments.iter().position(|segment| {
                if playlist.has_media_sequence {
                    segment.sequence == needle.sequence && segment.part == needle.part
                } else {
                    segment.url == needle.url
                        && segment.byte_range == needle.byte_range
                        && (!playlist.has_discontinuity_sequence
                            || segment.discontinuity_sequence == needle.discontinuity_sequence)
                }
            })
        };
        if let Some(pending) = self.pending.as_mut() {
            if let Some(index) = position(&pending.segment) {
                // Rebase the synthetic sequence of a sliding unnumbered window
                // so begin() retains the already queued prefix of this range.
                pending.segment.sequence = segments[index].sequence;
                // The tag itself may slide away while the absolute period and
                // resource remain unchanged. Keep the acknowledged prefix.
                pending.segment.discontinuity = segments[index].discontinuity;
                if !playlist.has_discontinuity_sequence {
                    pending.segment.discontinuity_sequence = segments[index].discontinuity_sequence;
                }
                return index;
            }
            self.last = self.pending.take().map(|p| p.segment);
        }
        if let Some(last) = self.last.as_ref() {
            if !playlist.has_media_sequence {
                if let Some(index) = position(last) {
                    return index + 1;
                }
            } else if newest.sequence >= self.window_start {
                return segments.partition_point(|s| {
                    s.sequence < last.sequence
                        || (s.sequence == last.sequence
                            && (last.part.is_none() || s.part <= last.part))
                });
            } else {
                self.last = None;
            }
        }
        // Join near the live edge on startup, after a restart, or if the
        // previous unnumbered segment aged out of the window.
        if playlist.end_list {
            return 0;
        }
        let edge = segments.len().saturating_sub(2);
        // Never start midway through dependent parts of a single parent.
        segments[..=edge]
            .iter()
            .rposition(|s| s.independent)
            .unwrap_or(0)
    }

    fn begin(&mut self, segment: &HlsSegment) -> &mut PendingSegment {
        if self.pending.as_ref().is_some_and(|p| p.segment != *segment) {
            self.pending = None;
        }
        self.pending.get_or_insert_with(|| PendingSegment {
            segment: segment.clone(),
            body_len: None,
            audio_bytes: 0,
        })
    }

    fn record_audio(&mut self, segment: &HlsSegment, bytes: usize) {
        if let Some(pending) = self.pending.as_mut().filter(|p| p.segment == *segment) {
            pending.audio_bytes = pending.audio_bytes.saturating_add(bytes);
        }
    }

    fn commit(&mut self, media_sequence: u64) {
        self.window_start = media_sequence;
        self.last = self.pending.take().map(|p| p.segment);
    }
}

fn matches_content_range(value: &str, range: &std::ops::Range<u64>) -> bool {
    let Some((unit, value)) = value.split_once(' ') else {
        return false;
    };
    let Some((bounds, total)) = value.split_once('/') else {
        return false;
    };
    let Some((start, end)) = bounds.split_once('-') else {
        return false;
    };
    unit.eq_ignore_ascii_case("bytes")
        && start.parse::<u64>() == Ok(range.start)
        && end.parse::<u64>() == Ok(range.end - 1)
        && (total == "*" || total.parse::<u64>().is_ok_and(|n| n >= range.end))
}

fn request_hls_resource<'a>(
    client: &Client,
    url: &str,
    range: Option<&std::ops::Range<u64>>,
    limit: u64,
    cancelled: &'a (dyn Fn() -> bool + Sync),
) -> Result<(StreamResponse<'a>, Option<u64>), String> {
    use reqwest::header::{ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_RANGE, RANGE};
    if range.is_some_and(|r| r.end - r.start > limit) {
        return Err("HLS 分片超过大小限制".into());
    }
    let response = send_stream_request(url, cancelled, |url| {
        let mut request = client.get(url).header(ACCEPT_ENCODING, "identity");
        if let Some(r) = range {
            request = request.header(RANGE, format!("bytes={}-{}", r.start, r.end - 1));
        }
        request
    })?;
    if let Some(range) = range {
        // A server may ignore Range and return the entire resource. Never send
        // that body (or an unrelated partial response) to the live decoder.
        let headers = response.headers();
        if response.status() != reqwest::StatusCode::PARTIAL_CONTENT
            || !headers
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| matches_content_range(v, range))
            || headers
                .get(CONTENT_ENCODING)
                .is_some_and(|v| !v.as_bytes().eq_ignore_ascii_case(b"identity"))
            || response
                .content_length()
                .is_some_and(|len| len != range.end - range.start)
        {
            return Err("HLS 分片响应与请求的字节范围不符".into());
        }
    } else {
        response.require_whole()?;
    }
    // A chunked response can omit Content-Length even when the playlist
    // specifies exactly how many bytes must arrive.
    let expected = range
        .map(|r| r.end - r.start)
        .or_else(|| response.content_length());
    if expected.is_some_and(|len| len > limit) {
        return Err("HLS 分片超过大小限制".into());
    }
    Ok((response, expected))
}

mod hls_body;

fn send_init_map(
    client: &Client,
    map: &playlist::HlsInitMap,
    keys: &mut hls_body::Keys,
    ts: &mut TsAudioExtractor,
    tx: &Sender<Feed>,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<(), String> {
    let decryptor = keys.for_resource(client, map.key.as_ref(), 0, cancelled)?;
    let (response, expected) = request_hls_resource(
        client,
        &map.url,
        map.byte_range.as_ref(),
        HLS_INIT_LIMIT,
        cancelled,
    )
    .map_err(|e| format!("HLS 初始化片段请求失败: {e}"))?;
    // Validate the bounded initialization section before exposing it to the
    // decoder. It must never count as a media segment or a retryable prefix.
    let mut data = Vec::with_capacity(expected.unwrap_or(0) as usize);
    hls_body::read_body(
        response,
        expected,
        HLS_INIT_LIMIT,
        decryptor,
        cancelled,
        |chunk| {
            data.extend_from_slice(chunk);
            Ok(())
        },
    )
    .map_err(|e| format!("读取 HLS 初始化片段失败: {e}"))?;
    if data.is_empty() {
        return Err("HLS 初始化片段长度无效".into());
    }
    if data.starts_with(&[0x47]) {
        // MPEG-TS maps contain PAT/PMT tables for the extractor, not audio
        // bytes for Symphonia. Keep the resulting PID selection for the media.
        if data.len() % 188 != 0 {
            return Err("HLS 初始化片段的 TS 包不完整".into());
        }
        *ts = TsAudioExtractor::default();
        ts.push(&data);
        if ts.audio_pid.is_none() {
            return Err("HLS 初始化片段缺少可用的 TS 音频轨道".into());
        }
    } else {
        for chunk in data.chunks(CHUNK_SIZE) {
            send_feed(Feed::Audio(chunk.into(), None), tx, cancelled)?;
        }
    }
    Ok(())
}

// Feed audio as it arrives; even the first segment can be much larger than
// the byte queue. TsAudioExtractor carries incomplete packets between reads.
fn send_segment(
    client: &Client,
    keys: &mut hls_body::Keys,
    ts: &mut TsAudioExtractor,
    segment: &HlsSegment,
    cursor: &Mutex<HlsCursor>,
    tx: &Sender<Feed>,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<(), String> {
    let decryptor = keys.for_resource(client, segment.key.as_ref(), segment.sequence, cancelled)?;
    let (response, expected) = request_hls_resource(
        client,
        &segment.url,
        segment.byte_range.as_ref(),
        HLS_SEGMENT_LIMIT,
        cancelled,
    )?;
    let mut is_ts = response.url().path().to_ascii_lowercase().ends_with(".ts");
    let mut sent_audio = false;
    let mut first = true;
    let (mut skip, expected) = {
        let mut cursor = cursor.lock();
        let pending = cursor.begin(segment);
        if let (Some(original), Some(retry)) = (pending.body_len, expected) {
            if original != retry {
                return Err("HLS 重试分片长度不一致".into());
            }
        }
        // A chunked retry must still satisfy the original Content-Length.
        pending.body_len = pending.body_len.or(expected);
        (pending.audio_bytes, pending.body_len)
    };
    if skip > 0 {
        // The previous attempt may have stopped between transport packets.
        // Replay the segment from a clean packet boundary, but suppress the
        // audio bytes that were already accepted by the decoder queue.
        ts.reset_partial_packet();
    }
    let mut tags = hls_body::LeadingId3::default();
    let mut emit = |bytes: &[u8]| {
        let skip_now = skip.min(bytes.len());
        skip -= skip_now;
        let audio = &bytes[skip_now..];
        if !audio.is_empty() {
            send_feed(
                Feed::Audio(audio.to_vec().into_boxed_slice(), None),
                tx,
                cancelled,
            )?;
            cursor.lock().record_audio(segment, audio.len());
            sent_audio = true;
        }
        Ok(())
    };
    hls_body::read_body(
        response,
        expected,
        HLS_SEGMENT_LIMIT,
        decryptor,
        cancelled,
        |buf| {
            if first {
                is_ts |= buf[0] == 0x47;
                first = false;
            }
            if is_ts {
                emit(&ts.push(buf))
            } else if segment.init_map.is_none() {
                tags.push(buf, &mut emit)
            } else {
                emit(buf)
            }
        },
    )?;
    tags.finish(&mut emit)?;
    if skip != 0 || !sent_audio || cancelled() {
        return Err("HLS 分片未完整送达".into());
    }
    Ok(())
}

fn stream_hls(
    client: &Client,
    mut url: String,
    mut text: String,
    cursor: &Mutex<HlsCursor>,
    tx: &Sender<Feed>,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<(), String> {
    let mut ts = TsAudioExtractor::default();
    // The map belongs to this decoder, not to the cursor shared by reconnects.
    let mut keys = hls_body::Keys::default();
    let mut active_map = None;
    let mut period = None;
    let mut after_gap = false;
    let mut master_hops = 0;
    while !cancelled() {
        let poll_start = Instant::now();
        if is_hls_master(&text) {
            master_hops += 1;
            if master_hops > 2 {
                return Err("HLS 主清单嵌套过多".into());
            }
            url = select_hls_variant(&text, &url).ok_or("HLS 主清单无可用线路")?;
        } else {
            let previous = {
                let cursor = cursor.lock();
                cursor
                    .pending
                    .as_ref()
                    .map(|p| &p.segment)
                    .or(cursor.last.as_ref())
                    .cloned()
            };
            let parsed = playlist::parse_hls_window(&text, &url, previous.as_ref())?;
            let start = cursor.lock().first_new_playlist(&parsed);
            for segment in &parsed.segments[start..] {
                if cancelled() {
                    return Ok(());
                }
                if segment.gap || (after_gap && !segment.independent) {
                    after_gap = true;
                    let mut cursor = cursor.lock();
                    cursor.begin(segment);
                    cursor.commit(parsed.media_sequence);
                    continue;
                }
                if period.is_some_and(|previous| {
                    after_gap
                        || segment.discontinuity
                        || (parsed.has_discontinuity_sequence
                            && previous != segment.discontinuity_sequence)
                }) {
                    send_feed(Feed::Discontinuity, tx, cancelled)?;
                    ts = TsAudioExtractor::default();
                    active_map = None;
                }
                after_gap = false;
                period = Some(segment.discontinuity_sequence);
                if segment.init_map != active_map {
                    if let Some(map) = &segment.init_map {
                        send_init_map(client, map, &mut keys, &mut ts, tx, cancelled)?;
                    }
                    active_map = segment.init_map.clone();
                }
                let mut partial_retries = 0;
                loop {
                    match send_segment(client, &mut keys, &mut ts, segment, cursor, tx, cancelled) {
                        Ok(()) => break,
                        Err(_error)
                            if cursor
                                .lock()
                                .pending
                                .as_ref()
                                .is_some_and(|pending| pending.audio_bytes > 0)
                                && partial_retries == 0
                                && !cancelled() =>
                        {
                            // Keep the decoder and feed alive. The retry skips
                            // bytes already accepted by the queue, so a broken
                            // body does not replay its prefix.
                            partial_retries += 1;
                            continue;
                        }
                        Err(error) => return Err(error),
                    }
                }
                cursor.lock().commit(parsed.media_sequence);
            }
            if parsed.end_list {
                send_feed(Feed::End, tx, cancelled)?;
                return Ok(());
            }
            let wait = if let Some(ms) = parsed.part_target_ms {
                Duration::from_millis((ms / 2).clamp(100, 1000))
            } else if start == parsed.segments.len() {
                Duration::from_millis(800)
            } else {
                Duration::from_secs((parsed.target_duration_secs / 2).clamp(1, 5))
            };
            if !sleep_until(wait.saturating_sub(poll_start.elapsed()), cancelled) {
                return Ok(());
            }
        }
        let list_deadline = Instant::now() + HLS_REQUEST_TIMEOUT;
        let response = send_stream_request(&url, cancelled, |url| client.get(url))?;
        response.require_whole()?;
        url = response.url().to_string();
        text = playlist::read_playlist(response, list_deadline, cancelled)?;
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Milestone {
    Ready,
    Stable,
    Recovered,
}

// Number of PCM samples effectively handed to the sink for this attempt. The
// ring can still contain the previous route's tail, so subtract *all* queued
// samples. Silence used to mask starvation never passes through the ring.
fn playback_milestone(current: Milestone, delivered: usize, fmt: (u16, u32)) -> Milestone {
    let second = fmt.0 as usize * fmt.1 as usize;
    match current {
        Milestone::Ready if delivered >= 5 * second => Milestone::Stable,
        Milestone::Stable if delivered >= 30 * second => Milestone::Recovered,
        _ => current,
    }
}

fn decode_stream_loop(
    mut reader: StreamReader,
    mut hint_ext: Option<&'static str>,
    pcm: &PcmRing,
    mut target_fmt: Option<(u16, u32)>,
    mut announce: impl FnMut((u16, u32), Milestone),
) -> Result<(), String> {
    let cancelled = reader.cancelled.clone();
    let deadline = reader.deadline.clone();
    let reconnect = target_fmt.is_some();
    let mut milestone = None;
    let mut queued = 0usize;
    let rx = reader.rx.clone();
    let on_meta = reader.on_meta.clone();
    let boundary = reader.boundary.clone();
    let ended = reader.ended.clone();
    let mut check_progress = |queued: usize, fmt: (u16, u32)| {
        if milestone.is_none() && (reconnect || queued >= prebuffer_samples(fmt.0, fmt.1)) {
            announce(fmt, Milestone::Ready);
            milestone = Some(Milestone::Ready);
        }
        if let Some(current) = milestone {
            if playback_milestone(current, queued, fmt) != current {
                let delivered = queued.saturating_sub(pcm.inner.lock().buf.len());
                let next = playback_milestone(current, delivered, fmt);
                if next != current {
                    announce(fmt, next);
                    milestone = Some(next);
                }
            }
            *deadline.lock() = Instant::now() + IDLE_TIMEOUT;
        }
    };
    let mut push = |samples: &[f32], fmt: (u16, u32)| {
        // A single decoded packet can exceed the ring capacity. Publish
        // readiness before any write can need a consumer to make space.
        for chunk in samples.chunks(PCM_RING_CAP / 2) {
            if !pcm.push_samples(chunk, &*cancelled) {
                return false;
            }
            queued = queued.saturating_add(chunk.len());
            check_progress(queued, fmt);
        }
        true
    };
    let result = loop {
        let mut converter = PcmConverter::default();
        if let Err(error) = decode_period(reader, hint_ext, |samples, ch, rate| {
            let fmt = *target_fmt.get_or_insert((ch, rate));
            if fmt == (ch, rate) {
                push(converter.finish(fmt), fmt) && push(samples, fmt)
            } else {
                push(converter.convert(samples, (ch, rate), fmt), fmt)
            }
        }) {
            break Err(error);
        }
        if let Some(fmt) = target_fmt {
            if !push(converter.finish(fmt), fmt) {
                return Ok(());
            }
        }
        if cancelled() {
            return Ok(());
        }
        // A format with an internal length (e.g. WAV) can finish before the
        // reader consumes the boundary. Either way the next period gets its
        // own probe and codec, but shares output format and prebuffer state.
        if ended.load(Ordering::Relaxed) {
            break Ok(());
        }
        if !boundary.swap(false, Ordering::Relaxed) {
            let until = *deadline.lock();
            match receive(&rx, until, &cancelled, &*on_meta) {
                Ok(Feed::Discontinuity) => (),
                Ok(Feed::End) => {
                    ended.store(true, Ordering::Relaxed);
                    break Ok(());
                }
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break Ok(()),
                Err(e) => break Err(e.to_string()),
                _ => break Err("电台音频结束后仍有未识别数据".into()),
            }
        }
        hint_ext = None;
        reader = StreamReader {
            on_meta: on_meta.clone(),
            rx: rx.clone(),
            boundary: boundary.clone(),
            ended: ended.clone(),
            chunk: io::Cursor::new(Box::new([])),
            deadline: deadline.clone(),
            cancelled: cancelled.clone(),
        };
    };
    // The sink may have drained the tail while the decoder was blocked on
    // its last read. Account for it even on an I/O error, before retrying.
    if let Some(fmt) = target_fmt.filter(|_| queued > 0 && !cancelled()) {
        check_progress(queued, fmt);
    }
    result?;
    if queued == 0 {
        return Err("流中未解码出有效音频帧".into());
    }
    // Finite, valid audio may be shorter than the prebuffer threshold.
    if let (None, Some(fmt)) = (milestone, target_fmt) {
        if ended.load(Ordering::Relaxed) {
            pcm.finish(None);
        }
        announce(fmt, Milestone::Ready);
    }
    Ok(())
}

#[cfg(target_os = "linux")]
mod opus;

fn decode_period(
    reader: StreamReader,
    hint_ext: Option<&'static str>,
    mut output: impl FnMut(&[f32], u16, u32) -> bool,
) -> Result<(), String> {
    let cancelled = reader.cancelled.clone();
    let mss = MediaSourceStream::new(Box::new(ReadOnlySource::new(reader)), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = hint_ext {
        hint.with_extension(ext);
    }
    let mut format = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| format!("不支持或无法识别的流格式: {e}"))?
        .format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or("流中不包含音频轨道")?;
    let track_id = track.id;
    #[cfg(target_os = "linux")]
    if track.codec_params.codec == symphonia::core::codecs::CODEC_TYPE_OPUS {
        let mut decoder =
            opus::Opus::new(track.codec_params.extra_data.as_deref().unwrap_or_default())?;
        while !cancelled() {
            match format.next_packet() {
                Ok(packet) if packet.track_id() == track_id => {
                    let channels = decoder.channels();
                    let samples = decoder.decode(packet.buf())?;
                    if !samples.is_empty() && !output(samples, channels, 48000) {
                        break;
                    }
                }
                Ok(_) => (),
                Err(SymphoniaError::IoError(e)) if e.kind() == io::ErrorKind::UnexpectedEof => {
                    break
                }
                Err(e) => return Err(format!("读取 Opus 音频失败: {e}")),
            }
        }
        return Ok(());
    }
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| format!("无法创建解码器: {e}"))?;
    let mut sample_buf: Option<(SignalSpec, SampleBuffer<f32>)> = None;
    let mut consecutive_decode_errors = 0usize;

    loop {
        if cancelled() {
            break;
        }
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(err)) if err.kind() == io::ErrorKind::UnexpectedEof => {
                break
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(e) => return Err(format!("读取电台音频失败: {e}")),
        };
        if packet.track_id() != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(decoded) => {
                consecutive_decode_errors = 0;
                let spec = *decoded.spec();
                let ch = spec.channels.count().max(1) as u16;
                let rate = spec.rate.max(8000);
                let need_realloc = sample_buf
                    .as_ref()
                    .is_none_or(|(s, b)| b.capacity() < decoded.capacity() || s != &spec);
                if need_realloc {
                    sample_buf = Some((
                        spec,
                        SampleBuffer::<f32>::new(decoded.capacity() as u64, spec),
                    ));
                }
                if let Some((_, buf)) = sample_buf.as_mut() {
                    buf.copy_interleaved_ref(decoded);
                    if buf.samples().is_empty() {
                        continue;
                    }
                    if !output(buf.samples(), ch, rate) {
                        return Ok(());
                    }
                }
            }
            Err(SymphoniaError::DecodeError(_)) => {
                consecutive_decode_errors += 1;
                if consecutive_decode_errors > 64 {
                    return Err("连续解码电台音频失败".into());
                }
            }
            Err(e) => return Err(format!("解码电台音频失败: {e}")),
        }
    }

    Ok(())
}

/// Rational source position relative to the previous frame, in units of
/// 1 / destination_rate. Carry one frame across packets, never across a
/// discontinuity. End-of-period holds the last frame for its remaining time.
#[derive(Default)]
struct PcmConverter {
    source: (u16, u32),
    previous: Vec<f32>,
    phase: u64,
    output: Vec<f32>,
}

impl PcmConverter {
    fn interval(&mut self, next: Option<&[f32]>, (channels, rate): (u16, u32)) {
        let step = u64::from(rate);
        while self.phase < step {
            let fraction = self.phase as f32 / rate as f32;
            for channel in 0..usize::from(channels) {
                let i = channel % self.previous.len();
                let a = self.previous[i];
                let b = next.map_or(a, |frame| frame[i]);
                self.output.push(a + (b - a) * fraction);
            }
            self.phase += u64::from(self.source.1);
        }
        self.phase -= step;
    }

    fn finish(&mut self, dest: (u16, u32)) -> &[f32] {
        self.output.clear();
        if !self.previous.is_empty() {
            self.interval(None, dest);
            self.previous.clear();
            self.phase = 0;
        }
        &self.output
    }

    fn convert(&mut self, input: &[f32], src: (u16, u32), dest: (u16, u32)) -> &[f32] {
        if src != self.source {
            self.finish(dest);
            self.source = src;
        } else {
            self.output.clear();
        }
        for frame in input.chunks_exact(usize::from(src.0)) {
            if self.previous.is_empty() {
                self.previous.extend_from_slice(frame);
            } else {
                self.interval(Some(frame), dest);
                self.previous.copy_from_slice(frame);
            }
        }
        &self.output
    }
}

fn infer_hint_ext(url: &str, content_type: &str) -> Option<&'static str> {
    if content_type.contains("aac") {
        return Some("aac");
    }
    if content_type.contains("mpeg") || content_type.contains("mp3") {
        return Some("mp3");
    }
    if content_type.contains("ogg") {
        return Some("ogg");
    }
    if content_type.contains("flac") {
        return Some("flac");
    }
    if content_type.contains("mp4") {
        return Some("m4a");
    }
    if content_type.contains("wav") {
        return Some("wav");
    }
    let lower = url.to_ascii_lowercase();
    if lower.contains(".aac") {
        Some("aac")
    } else if lower.contains(".mp3") {
        Some("mp3")
    } else if lower.contains(".ogg") {
        Some("ogg")
    } else if lower.contains(".flac") {
        Some("flac")
    } else if lower.contains(".m4a") {
        Some("m4a")
    } else if lower.contains(".wav") {
        Some("wav")
    } else {
        None
    }
}

fn sleep_until(duration: Duration, cancelled: &dyn Fn() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < duration {
        if cancelled() {
            return false;
        }
        std::thread::sleep(Duration::from_millis(60).min(duration.saturating_sub(start.elapsed())));
    }
    !cancelled()
}

/// Demuxes SHOUTcast/Icecast inline metadata blocks every `metaint` audio bytes.
pub struct IcyDemuxReader<R, F> {
    inner: R,
    metaint: usize,
    until_meta: usize,
    on_meta: F,
    last_title: String,
}

impl<R: Read, F: FnMut(String)> IcyDemuxReader<R, F> {
    pub fn new(inner: R, metaint: usize, on_meta: F) -> Self {
        Self {
            inner,
            metaint,
            until_meta: metaint,
            on_meta,
            last_title: String::new(),
        }
    }
}

impl<R: Read, F: FnMut(String)> Read for IcyDemuxReader<R, F> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.metaint == 0 {
            return self.inner.read(buf);
        }
        loop {
            if self.until_meta == 0 {
                let mut len_buf = [0u8; 1];
                match self.inner.read_exact(&mut len_buf) {
                    Ok(()) => {}
                    // EOF before the next metadata length is a clean stream end.
                    Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(0),
                    Err(error) => return Err(error),
                }
                let meta_len = (len_buf[0] as usize) * 16;
                if meta_len > 0 {
                    let mut meta_bytes = vec![0u8; meta_len];
                    self.inner.read_exact(&mut meta_bytes)?;
                    if let Some(title) = parse_icy_stream_title(&meta_bytes) {
                        if title != self.last_title {
                            self.last_title = title.clone();
                            (self.on_meta)(title);
                        }
                    }
                }
                self.until_meta = self.metaint;
                continue;
            }
            let max_read = buf.len().min(self.until_meta);
            let n = self.inner.read(&mut buf[..max_read])?;
            self.until_meta -= n;
            return Ok(n);
        }
    }
}

pub fn parse_icy_stream_title(raw: &[u8]) -> Option<String> {
    // Prefer valid UTF-8. A strict GB18030 attempt avoids replacing stray
    // western bytes with U+FFFD before the Windows-1252 fallback can run.
    let text = std::str::from_utf8(raw)
        .ok()
        .map(std::borrow::Cow::Borrowed)
        .or_else(|| encoding_rs::GB18030.decode_without_bom_handling_and_without_replacement(raw))
        .unwrap_or_else(|| encoding_rs::WINDOWS_1252.decode_without_bom_handling(raw).0);
    let marker = "StreamTitle='";
    let start = text.find(marker)? + marker.len();
    let rest = &text[start..];
    let end = rest.find("';").or_else(|| rest.find('\''))?;
    let title = rest[..end].trim().trim_end_matches('\0').trim();
    (!title.is_empty()).then(|| title.to_string())
}

mod transport;
pub use transport::TsAudioExtractor;

#[cfg(test)]
mod playback_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn icy_demux_extracts_metadata_without_corrupting_audio() {
        let mut raw = Vec::new();
        raw.extend_from_slice(b"AUDIO1");
        let meta = b"StreamTitle='Live Jazz - Night';";
        let blocks = meta.len().div_ceil(16);
        raw.push(blocks as u8);
        raw.extend_from_slice(meta);
        raw.resize(raw.len() + (blocks * 16 - meta.len()), 0);
        raw.extend_from_slice(b"AUDIO2");

        let mut titles = Vec::new();
        let mut reader = IcyDemuxReader::new(Cursor::new(raw), 6, |t| titles.push(t));
        let mut audio = Vec::new();
        reader.read_to_end(&mut audio).unwrap();
        assert_eq!(audio, b"AUDIO1AUDIO2");
        assert_eq!(titles, vec!["Live Jazz - Night"]);
    }

    #[test]
    fn icy_demux_rejects_a_truncated_metadata_block() {
        let mut raw = b"AUDIO1".to_vec();
        raw.push(1); // A full metadata block requires 16 bytes.
        raw.extend_from_slice(b"short");
        let mut reader = IcyDemuxReader::new(Cursor::new(raw), 6, |_| {});
        let mut audio = Vec::new();
        let error = reader.read_to_end(&mut audio).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        assert_eq!(audio, b"AUDIO1");
    }

    pub(super) fn ts_audio_packets() -> [[u8; 188]; 3] {
        let mut pat = [0xFFu8; 188];
        pat[0] = 0x47;
        pat[1] = 0x40;
        pat[2] = 0x00;
        pat[3] = 0x10;
        pat[4] = 0x00; // pointer_field
        pat[5] = 0x00; // table_id
        pat[6] = 0xB0;
        pat[7] = 0x0D; // section_length = 13 (5 + 4 + 4 crc)
        pat[13] = 0x00;
        pat[14] = 0x01; // prog 1
        pat[15] = 0xE1;
        pat[16] = 0x00; // pmt pid = 0x0100

        let mut pmt = [0xFFu8; 188];
        pmt[0] = 0x47;
        pmt[1] = 0x41;
        pmt[2] = 0x00;
        pmt[3] = 0x10;
        pmt[4] = 0x00;
        pmt[5] = 0x02; // table_id
        pmt[6] = 0xB0;
        pmt[7] = 0x12; // section_length = 18 (9 + 5 + 4 crc)
        pmt[15] = 0xF0;
        pmt[16] = 0x00; // prog_info_len = 0
        pmt[17] = 0x0F; // AAC ADTS
        pmt[18] = 0xE1;
        pmt[19] = 0x01; // audio pid = 0x0101
        pmt[20] = 0xF0;
        pmt[21] = 0x00;

        let mut pes = [0u8; 188];
        pes[0] = 0x47;
        pes[1] = 0x41;
        pes[2] = 0x01;
        pes[3] = 0x10;
        pes[4] = 0x00;
        pes[5] = 0x00;
        pes[6] = 0x01;
        pes[7] = 0xC0; // audio stream
        pes[12] = 0x00; // pes_hdr_len = 0
        pes[13..18].copy_from_slice(b"ADTS!");

        [pat, pmt, pes]
    }

    #[test]
    fn ts_extractor_parses_pat_pmt_and_pes_audio() {
        let stream = ts_audio_packets().concat();
        let mut extractor = TsAudioExtractor::default();
        let extracted = extractor.push(&stream);
        assert!(extracted.starts_with(b"ADTS!"));
    }

    #[test]
    fn live_source_plays_mock_icy_wav_stream() {
        use std::io::Write;
        let wav = crate::test_support::wav();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut req_buf = [0u8; 1024];
            let _ = conn.read(&mut req_buf);
            let half = wav.len() / 2;
            let meta = b"StreamTitle='Test Radio';";
            let blocks = meta.len().div_ceil(16);
            write!(
                conn,
                "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nicy-metaint: {half}\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            conn.write_all(&wav[..half]).unwrap();
            conn.write_all(&[blocks as u8]).unwrap();
            conn.write_all(meta).unwrap();
            let pad = vec![0u8; blocks * 16 - meta.len()];
            conn.write_all(&pad).unwrap();
            conn.write_all(&wav[half..]).unwrap();
        });

        let titles = Arc::new(Mutex::new(Vec::new()));
        let titles_cb = titles.clone();
        let load_gen = Arc::new(AtomicU64::new(1));
        let src = open_live_source(
            vec![ResolvedStream {
                url: format!("http://{addr}/live.wav"),
                kind: StreamKind::Progressive,
            }],
            None,
            1,
            load_gen.clone(),
            LiveCallbacks {
                on_route: Arc::new(|_, _, _| {}),
                on_candidate: Arc::new(|index, _| index),
                on_meta: Arc::new(move |t| titles_cb.lock().push(t)),
                on_buffering: Arc::new(|_| {}),
                on_fatal: Arc::new(|_| {}),
            },
        )
        .unwrap();

        let samples: Vec<f32> = src.take(2).collect();
        assert_eq!(samples.len(), 2);
        assert_eq!(titles.lock().as_slice(), &["Test Radio"]);
        server.join().unwrap();
    }
}
