//! Live HTTP/ICY & HLS audio streaming pipeline backed by bounded ring buffers and Symphonia.

use crate::radio::models::{ResolvedStream, StreamKind};
use crate::radio::playlist::{is_hls_master, parse_hls_segments, select_hls_variant};
use parking_lot::{Condvar, Mutex};
use reqwest::blocking::Client;
use rodio::Source as RodioSource;
use std::collections::{HashSet, VecDeque};
use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
const BYTE_RING_CAP: usize = 192 * 1024;
const PCM_RING_CAP: usize = 64 * 1024;
const MAX_RECONNECTS: usize = 3;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const HLS_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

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
    pub on_meta: Arc<dyn Fn(String) + Send + Sync>,
    pub on_buffering: Arc<dyn Fn(bool) + Send + Sync>,
    pub on_fatal: Arc<dyn Fn(String) + Send + Sync>,
}

struct ByteRingInner {
    buf: VecDeque<u8>,
    eof: bool,
    err: Option<String>,
}

struct ByteRing {
    inner: Mutex<ByteRingInner>,
    not_empty: Condvar,
    not_full: Condvar,
}

impl ByteRing {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(ByteRingInner {
                buf: VecDeque::with_capacity(BYTE_RING_CAP.min(32 * 1024)),
                eof: false,
                err: None,
            }),
            not_empty: Condvar::new(),
            not_full: Condvar::new(),
        })
    }

    fn write_slice(&self, mut data: &[u8], cancelled: &dyn Fn() -> bool) -> bool {
        while !data.is_empty() {
            if cancelled() {
                self.finish();
                return false;
            }
            let mut guard = self.inner.lock();
            if guard.eof {
                return false;
            }
            let free = BYTE_RING_CAP.saturating_sub(guard.buf.len());
            if free == 0 {
                self.not_full
                    .wait_for(&mut guard, Duration::from_millis(80));
                continue;
            }
            let take = free.min(data.len());
            guard.buf.extend(&data[..take]);
            data = &data[take..];
            self.not_empty.notify_one();
        }
        true
    }

    fn finish(&self) {
        let mut guard = self.inner.lock();
        guard.eof = true;
        self.not_empty.notify_all();
        self.not_full.notify_all();
    }

    fn fail(&self, err: String) {
        let mut guard = self.inner.lock();
        if guard.err.is_none() {
            guard.err = Some(err);
        }
        guard.eof = true;
        self.not_empty.notify_all();
        self.not_full.notify_all();
    }
}

struct ByteRingReader {
    ring: Arc<ByteRing>,
    cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl Read for ByteRingReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            if (self.cancelled)() {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
            let mut guard = self.ring.inner.lock();
            if !guard.buf.is_empty() {
                let n = out.len().min(guard.buf.len());
                for slot in out.iter_mut().take(n) {
                    *slot = guard.buf.pop_front().unwrap();
                }
                self.ring.not_full.notify_one();
                return Ok(n);
            }
            if guard.eof {
                if let Some(err) = guard.err.clone() {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, err));
                }
                return Ok(0);
            }
            self.ring
                .not_empty
                .wait_for(&mut guard, Duration::from_millis(80));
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

    fn pop_sample(&self) -> Option<f32> {
        let mut guard = self.inner.lock();
        let val = guard.buf.pop_front();
        if val.is_some() && guard.buf.len() < PCM_RING_CAP * 3 / 4 {
            self.not_full.notify_one();
        }
        val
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
        self.inner.lock().finished
    }

    fn take_error(&self) -> Option<String> {
        self.inner.lock().fatal_err.take()
    }
}

pub struct LiveAudioSource {
    pcm: Arc<PcmRing>,
    channels: u16,
    sample_rate: u32,
    last_sample: f32,
    buffering: bool,
    generation: u64,
    load_gen: Arc<AtomicU64>,
    stopped: Arc<AtomicBool>,
    callbacks: LiveCallbacks,
    fatal_reported: bool,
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
        if let Some(sample) = self.pcm.pop_sample() {
            if self.buffering {
                self.buffering = false;
                (self.callbacks.on_buffering)(false);
            }
            self.last_sample = sample;
            return Some(sample);
        }
        if self.pcm.is_finished() {
            if !self.fatal_reported {
                self.fatal_reported = true;
                if let Some(err) = self.pcm.take_error() {
                    (self.callbacks.on_fatal)(err);
                }
            }
            return None;
        }
        if !self.buffering {
            self.buffering = true;
            (self.callbacks.on_buffering)(true);
        }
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

    std::thread::Builder::new()
        .name("lx-live-net".into())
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
            );
        })
        .map_err(|e| format!("无法启动电台流线程: {e}"))?;

    let deadline = Instant::now() + Duration::from_secs(16);
    loop {
        if load_gen.load(Ordering::Relaxed) != generation || stopped.load(Ordering::Acquire) {
            stopped.store(true, Ordering::Release);
            return Err("播放已取消".into());
        }
        match init_rx.recv_timeout(Duration::from_millis(80)) {
            Ok(Ok((channels, sample_rate))) => {
                return Ok(LiveAudioSource {
                    pcm,
                    channels,
                    sample_rate,
                    last_sample: 0.0,
                    buffering: false,
                    generation,
                    load_gen,
                    stopped,
                    callbacks,
                    fatal_reported: false,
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
    // Do NOT set a total `.timeout(...)` on the shared stream client: in
    // reqwest::blocking, `.timeout` caps the entire response body lifetime,
    // which would kill infinite progressive radio streams after N seconds.
    // Finite HLS playlist/segment requests set per-request timeouts instead.
    let mut builder = Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .user_agent(STREAM_UA)
        .no_proxy();
    if let Some(proxy_url) = proxy.filter(|p| !p.is_empty()) {
        let p = reqwest::Proxy::all(proxy_url).map_err(|e| format!("代理配置无效: {e}"))?;
        builder = builder.proxy(p);
    } else {
        builder = builder.local_address(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED));
    }
    builder
        .build()
        .map_err(|e| format!("构建流客户端失败: {e}"))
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

    for (index, candidate) in candidates.iter().enumerate() {
        if cancelled() {
            break;
        }
        let mut reconnects = 0usize;
        loop {
            if cancelled() {
                break;
            }
            (callbacks.on_route)(index, reconnects + 1, "连接中");
            let produced = std::cell::Cell::new(false);
            let connected = || {
                produced.set(true);
                (callbacks.on_route)(index, reconnects + 1, "已连接");
            };
            let result = match candidate.kind {
                StreamKind::Progressive => stream_progressive(
                    &client,
                    &candidate.url,
                    &pcm,
                    &mut target_fmt,
                    &mut init_tx,
                    &connected,
                    &callbacks,
                    cancelled.clone(),
                ),
                StreamKind::Hls => stream_hls(
                    &client,
                    &candidate.url,
                    &pcm,
                    &mut target_fmt,
                    &mut init_tx,
                    &connected,
                    cancelled.clone(),
                ),
            };
            // Requests and decoder setup can fail at the same time the user
            // cancels. Cancellation wins: don't publish an error transition
            // or schedule a retry for a route that is no longer active.
            if cancelled() {
                pcm.finish(None);
                return;
            }
            match result {
                Ok(StreamExit::Cancelled) => {
                    pcm.finish(None);
                    return;
                }
                Ok(StreamExit::EndedAfterAudio) => {
                    (callbacks.on_route)(index, reconnects + 1, "连接中断");
                    last_err = "电台流意外中断".into();
                    reconnects += 1;
                }
                Err(err) => {
                    (callbacks.on_route)(index, reconnects + 1, "连接中断");
                    last_err = err;
                    if !produced.get() {
                        // Never produced audio on this candidate: fall back to next candidate immediately.
                        break;
                    }
                    reconnects += 1;
                }
            }
            if reconnects > MAX_RECONNECTS || cancelled() {
                break;
            }
            (callbacks.on_route)(index, reconnects + 1, "等待重试");
            let backoff = Duration::from_millis((reconnects as u64) * 700);
            if !sleep_until(backoff, &*cancelled) {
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

enum StreamExit {
    Cancelled,
    EndedAfterAudio,
}

#[allow(clippy::too_many_arguments)]
fn stream_progressive(
    client: &Client,
    url: &str,
    pcm: &Arc<PcmRing>,
    target_fmt: &mut Option<(u16, u32)>,
    init_tx: &mut Option<mpsc::Sender<Result<(u16, u32), String>>>,
    connected: &dyn Fn(),
    callbacks: &LiveCallbacks,
    cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
) -> Result<StreamExit, String> {
    let resp = client
        .get(url)
        .header("Icy-MetaData", "1")
        .header("Accept", "*/*")
        .send()
        .map_err(|e| format!("连接电台失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("电台返回 HTTP {}", resp.status()));
    }
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_lowercase();
    if content_type.contains("mpegurl") || resp.url().path().to_ascii_lowercase().ends_with(".m3u8")
    {
        let hls_url = resp.url().to_string();
        drop(resp);
        return stream_hls(
            client, &hls_url, pcm, target_fmt, init_tx, connected, cancelled,
        );
    }
    let metaint = resp
        .headers()
        .get("icy-metaint")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let hint_ext = infer_hint_ext(url, &content_type);

    let ring = ByteRing::new();
    let (dec_tx, dec_rx) = mpsc::channel::<Result<(u16, u32), String>>();
    let ring_dec = ring.clone();
    let pcm_dec = pcm.clone();
    let cancelled_dec = cancelled.clone();
    let target_snapshot = *target_fmt;

    let dec_thread = std::thread::Builder::new()
        .name("lx-live-dec".into())
        .stack_size(crate::core::mem::WORKER_STACK)
        .spawn(move || {
            decode_stream_loop(
                ring_dec,
                hint_ext,
                pcm_dec,
                target_snapshot,
                dec_tx,
                cancelled_dec,
            );
        })
        .map_err(|e| format!("无法启动解码线程: {e}"))?;

    let mut reader: Box<dyn Read> = if metaint > 0 {
        let on_meta = callbacks.on_meta.clone();
        Box::new(IcyDemuxReader::new(resp, metaint, move |title| {
            on_meta(title);
        }))
    } else {
        Box::new(resp)
    };

    let mut produced_audio = false;
    let mut buf = [0u8; 16 * 1024];
    let mut read_err: Option<String> = None;

    loop {
        if cancelled() {
            ring.finish();
            let _ = dec_thread.join();
            return Ok(StreamExit::Cancelled);
        }
        if !produced_audio {
            if let Ok(init_res) = dec_rx.try_recv() {
                match init_res {
                    Ok(fmt) => {
                        *target_fmt = Some(fmt);
                        produced_audio = true;
                        connected();
                        if let Some(tx) = init_tx.take() {
                            let _ = tx.send(Ok(fmt));
                        }
                    }
                    Err(e) => {
                        ring.finish();
                        let _ = dec_thread.join();
                        return Err(e);
                    }
                }
            }
        }
        match reader.read(&mut buf) {
            Ok(0) => {
                ring.finish();
                break;
            }
            Ok(n) => {
                if !ring.write_slice(&buf[..n], &*cancelled) {
                    ring.finish();
                    break;
                }
            }
            Err(e) => {
                read_err = Some(format!("流读取中断: {e}"));
                ring.fail(read_err.clone().unwrap());
                break;
            }
        }
    }

    if !produced_audio {
        if let Ok(init_res) = dec_rx.recv_timeout(Duration::from_secs(3)) {
            match init_res {
                Ok(fmt) => {
                    *target_fmt = Some(fmt);
                    produced_audio = true;
                    connected();
                    if let Some(tx) = init_tx.take() {
                        let _ = tx.send(Ok(fmt));
                    }
                }
                Err(e) => {
                    let _ = dec_thread.join();
                    return Err(e);
                }
            }
        }
    }
    let _ = dec_thread.join();

    if cancelled() {
        Ok(StreamExit::Cancelled)
    } else if produced_audio {
        Ok(StreamExit::EndedAfterAudio)
    } else {
        Err(read_err.unwrap_or_else(|| "未能从该地址解码出音频".into()))
    }
}

fn stream_hls(
    client: &Client,
    initial_url: &str,
    pcm: &Arc<PcmRing>,
    target_fmt: &mut Option<(u16, u32)>,
    init_tx: &mut Option<mpsc::Sender<Result<(u16, u32), String>>>,
    connected: &dyn Fn(),
    cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
) -> Result<StreamExit, String> {
    let mut playlist_url = initial_url.to_string();
    let ring = ByteRing::new();
    let (dec_tx, dec_rx) = mpsc::channel::<Result<(u16, u32), String>>();
    let ring_dec = ring.clone();
    let pcm_dec = pcm.clone();
    let cancelled_dec = cancelled.clone();
    let target_snapshot = *target_fmt;

    // Let Symphonia auto-probe elementary audio (handles both ADTS AAC and MP3-in-TS).
    let dec_thread = std::thread::Builder::new()
        .name("lx-live-hls-dec".into())
        .stack_size(crate::core::mem::WORKER_STACK)
        .spawn(move || {
            decode_stream_loop(
                ring_dec,
                None,
                pcm_dec,
                target_snapshot,
                dec_tx,
                cancelled_dec,
            )
        })
        .map_err(|e| format!("无法启动 HLS 解码线程: {e}"))?;

    let mut ts_extractor = TsAudioExtractor::default();
    let mut seen_seqs: HashSet<u64> = HashSet::new();
    let mut last_seq: Option<u64> = None;
    let mut produced_audio = false;
    let mut empty_polls = 0usize;
    let mut fatal_err: Option<String> = None;

    loop {
        if cancelled() {
            ring.finish();
            let _ = dec_thread.join();
            return Ok(StreamExit::Cancelled);
        }
        let resp = match client
            .get(&playlist_url)
            .header("Accept", "*/*")
            .timeout(HLS_REQUEST_TIMEOUT)
            .send()
            .and_then(|r| r.error_for_status())
        {
            Ok(r) => r,
            Err(e) => {
                fatal_err = Some(format!("拉取 HLS 清单失败: {e}"));
                break;
            }
        };
        let final_url = resp.url().to_string();
        let mut text = String::new();
        if resp.take(512 * 1024).read_to_string(&mut text).is_err() {
            fatal_err = Some("读取 HLS 清单失败".into());
            break;
        }
        if is_hls_master(&text) {
            if let Some(variant) = select_hls_variant(&text, &final_url) {
                playlist_url = variant;
                continue;
            }
        }
        let parsed = parse_hls_segments(&text, &final_url);
        if parsed.segments.is_empty() {
            empty_polls += 1;
            if empty_polls >= 3 {
                fatal_err = Some("HLS 清单未包含有效分片".into());
                break;
            }
            if !sleep_until(Duration::from_secs(1), &*cancelled) {
                ring.finish();
                let _ = dec_thread.join();
                return Ok(StreamExit::Cancelled);
            }
            continue;
        }
        empty_polls = 0;

        let start_idx = if last_seq.is_none() && parsed.segments.len() > 2 {
            parsed.segments.len() - 2
        } else {
            0
        };
        let mut downloaded_any = false;
        for seg in &parsed.segments[start_idx..] {
            if cancelled() {
                ring.finish();
                let _ = dec_thread.join();
                return Ok(StreamExit::Cancelled);
            }
            if !seen_seqs.insert(seg.sequence) {
                continue;
            }
            last_seq = Some(seg.sequence);
            downloaded_any = true;
            let mut seg_resp = match client
                .get(&seg.url)
                .header("Accept", "*/*")
                .timeout(HLS_REQUEST_TIMEOUT)
                .send()
                .and_then(|r| r.error_for_status())
            {
                Ok(r) => r,
                Err(e) => {
                    fatal_err = Some(format!("拉取 HLS 分片失败: {e}"));
                    break;
                }
            };
            let mut seg_bytes = Vec::new();
            if seg_resp
                .by_ref()
                .take(8 * 1024 * 1024)
                .read_to_end(&mut seg_bytes)
                .is_err()
            {
                fatal_err = Some("读取 HLS 分片失败".into());
                break;
            }
            let is_ts = seg.url.to_ascii_lowercase().contains(".ts")
                || seg_bytes.first().copied() == Some(0x47);
            let audio_bytes = if is_ts {
                ts_extractor.push(&seg_bytes)
            } else {
                seg_bytes
            };
            if !audio_bytes.is_empty() && !ring.write_slice(&audio_bytes, &*cancelled) {
                break;
            }
            if !produced_audio {
                if let Ok(init_res) = dec_rx.try_recv() {
                    match init_res {
                        Ok(fmt) => {
                            *target_fmt = Some(fmt);
                            produced_audio = true;
                            connected();
                            if let Some(tx) = init_tx.take() {
                                let _ = tx.send(Ok(fmt));
                            }
                        }
                        Err(e) => {
                            fatal_err = Some(e);
                            break;
                        }
                    }
                }
            }
        }
        if fatal_err.is_some() {
            break;
        }
        // Keep seen_seqs bounded.
        if seen_seqs.len() > 256 {
            let min_keep = last_seq.unwrap_or(0).saturating_sub(64);
            seen_seqs.retain(|&s| s >= min_keep);
        }
        if !produced_audio {
            if let Ok(init_res) = dec_rx.try_recv() {
                match init_res {
                    Ok(fmt) => {
                        *target_fmt = Some(fmt);
                        produced_audio = true;
                        connected();
                        if let Some(tx) = init_tx.take() {
                            let _ = tx.send(Ok(fmt));
                        }
                    }
                    Err(e) => {
                        fatal_err = Some(e);
                        break;
                    }
                }
            }
        }
        let wait_secs = (parsed.target_duration_secs / 2).max(1);
        let wait = if downloaded_any {
            Duration::from_secs(wait_secs)
        } else {
            Duration::from_millis(800)
        };
        if !sleep_until(wait, &*cancelled) {
            ring.finish();
            let _ = dec_thread.join();
            return Ok(StreamExit::Cancelled);
        }
    }

    ring.finish();
    if !produced_audio {
        if let Ok(init_res) = dec_rx.recv_timeout(Duration::from_secs(3)) {
            match init_res {
                Ok(fmt) => {
                    *target_fmt = Some(fmt);
                    produced_audio = true;
                    connected();
                    if let Some(tx) = init_tx.take() {
                        let _ = tx.send(Ok(fmt));
                    }
                }
                Err(e) => {
                    let _ = dec_thread.join();
                    return Err(e);
                }
            }
        }
    }
    let _ = dec_thread.join();

    if cancelled() {
        Ok(StreamExit::Cancelled)
    } else if produced_audio {
        Ok(StreamExit::EndedAfterAudio)
    } else {
        Err(fatal_err.unwrap_or_else(|| "HLS 流无法解码".into()))
    }
}

fn decode_stream_loop(
    ring: Arc<ByteRing>,
    hint_ext: Option<&'static str>,
    pcm: Arc<PcmRing>,
    target_fmt: Option<(u16, u32)>,
    init_tx: mpsc::Sender<Result<(u16, u32), String>>,
    cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
) {
    struct RingFinishGuard(Arc<ByteRing>);
    impl Drop for RingFinishGuard {
        fn drop(&mut self) {
            self.0.finish();
        }
    }
    let _finish_guard = RingFinishGuard(ring.clone());

    let reader = ByteRingReader {
        ring,
        cancelled: cancelled.clone(),
    };
    let mss = MediaSourceStream::new(Box::new(ReadOnlySource::new(reader)), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = hint_ext {
        hint.with_extension(ext);
    }
    let probed = match symphonia::default::get_probe().format(
        &hint,
        mss,
        &FormatOptions::default(),
        &MetadataOptions::default(),
    ) {
        Ok(p) => p,
        Err(e) => {
            let _ = init_tx.send(Err(format!("不支持或无法识别的流格式: {e}")));
            return;
        }
    };

    let mut format = probed.format;
    let Some(track) = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
    else {
        let _ = init_tx.send(Err("流中不包含音频轨道".into()));
        return;
    };
    let track_id = track.id;
    let mut decoder = match symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
    {
        Ok(d) => d,
        Err(e) => {
            let _ = init_tx.send(Err(format!("无法创建解码器: {e}")));
            return;
        }
    };

    let mut init_tx = Some(init_tx);
    let mut src_fmt: Option<(u16, u32)> = None;
    let mut sample_buf: Option<(SignalSpec, SampleBuffer<f32>)> = None;
    let mut consecutive_decode_errors = 0usize;

    loop {
        if cancelled() {
            break;
        }
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(err)) if err.kind() == io::ErrorKind::Interrupted => break,
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(_) => break,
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
                if src_fmt.is_none() {
                    src_fmt = Some((ch, rate));
                    let announced = target_fmt.unwrap_or((ch, rate));
                    if let Some(tx) = init_tx.take() {
                        let _ = tx.send(Ok(announced));
                    }
                }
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
                    let raw_samples = buf.samples();
                    if let Some((dst_ch, dst_rate)) = target_fmt {
                        if (dst_ch, dst_rate) != (ch, rate) {
                            let converted =
                                convert_pcm_format(raw_samples, ch, rate, dst_ch, dst_rate);
                            if !pcm.push_samples(&converted, &*cancelled) {
                                break;
                            }
                            continue;
                        }
                    }
                    if !pcm.push_samples(raw_samples, &*cancelled) {
                        break;
                    }
                }
            }
            Err(SymphoniaError::DecodeError(_)) => {
                consecutive_decode_errors += 1;
                if consecutive_decode_errors > 64 {
                    break;
                }
            }
            Err(_) => break,
        }
    }

    if let Some(tx) = init_tx.take() {
        let _ = tx.send(Err("流中未解码出有效音频帧".into()));
    }
}

fn convert_pcm_format(
    input: &[f32],
    src_ch: u16,
    src_rate: u32,
    dst_ch: u16,
    dst_rate: u32,
) -> Vec<f32> {
    let sc = src_ch.max(1) as usize;
    let dc = dst_ch.max(1) as usize;
    let src_frames = input.len() / sc;
    if src_frames == 0 {
        return Vec::new();
    }
    let dst_frames =
        ((src_frames as u64 * dst_rate as u64) / src_rate.max(1) as u64).max(1) as usize;
    let mut out = Vec::with_capacity(dst_frames * dc);
    for f in 0..dst_frames {
        let pos = (f as f64) * (src_frames as f64) / (dst_frames as f64);
        let idx = (pos as usize).min(src_frames - 1);
        for c in 0..dc {
            let src_c = c % sc;
            out.push(input[idx * sc + src_c]);
        }
    }
    out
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
    let text = String::from_utf8_lossy(raw);
    let marker = "StreamTitle='";
    let start = text.find(marker)? + marker.len();
    let rest = &text[start..];
    let end = rest.find("';").or_else(|| rest.find('\''))?;
    let title = rest[..end].trim().trim_end_matches('\0').trim();
    (!title.is_empty()).then(|| title.to_string())
}

/// Lightweight MPEG-TS elementary audio extractor (PAT -> PMT -> audio PID -> PES payload).
#[derive(Default)]
pub struct TsAudioExtractor {
    buf: Vec<u8>,
    pmt_pid: Option<u16>,
    audio_pid: Option<u16>,
}

impl TsAudioExtractor {
    pub fn push(&mut self, chunk: &[u8]) -> Vec<u8> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        let mut pos = 0usize;

        while self.buf.len().saturating_sub(pos) >= 188 {
            if self.buf[pos] != 0x47 {
                if let Some(rel) = self.buf[pos..].iter().position(|&b| b == 0x47) {
                    pos += rel;
                    continue;
                }
                self.buf.clear();
                return out;
            }
            if self.buf.len() - pos < 188 {
                break;
            }
            let mut pkt = [0u8; 188];
            pkt.copy_from_slice(&self.buf[pos..pos + 188]);
            pos += 188;
            self.process_packet(&pkt, &mut out);
        }

        if pos > 0 {
            self.buf.drain(0..pos);
        }
        out
    }

    fn process_packet(&mut self, pkt: &[u8], out: &mut Vec<u8>) {
        let pusi = (pkt[1] & 0x40) != 0;
        let pid = (((pkt[1] & 0x1F) as u16) << 8) | (pkt[2] as u16);
        let afc = (pkt[3] >> 4) & 0x03;
        if afc == 0 || afc == 2 {
            return;
        }
        let mut offset = 4usize;
        if afc == 3 {
            let af_len = pkt[4] as usize;
            offset = 5 + af_len;
        }
        if offset >= 188 {
            return;
        }
        let payload = &pkt[offset..];

        if pid == 0x0000 {
            if let Some(pmt) = parse_pat(payload, pusi) {
                self.pmt_pid = Some(pmt);
            }
            return;
        }
        if Some(pid) == self.pmt_pid {
            if let Some(audio) = parse_pmt(payload, pusi) {
                self.audio_pid = Some(audio);
            }
            return;
        }
        if Some(pid) == self.audio_pid {
            let es = if pusi
                && payload.len() >= 9
                && payload[0] == 0x00
                && payload[1] == 0x00
                && payload[2] == 0x01
            {
                let pes_hdr_len = payload[8] as usize;
                let start = 9 + pes_hdr_len;
                if start < payload.len() {
                    &payload[start..]
                } else {
                    &[]
                }
            } else {
                payload
            };
            out.extend_from_slice(es);
        }
    }
}

fn parse_pat(payload: &[u8], pusi: bool) -> Option<u16> {
    let sec = section_slice(payload, pusi)?;
    if sec.len() < 12 || sec[0] != 0x00 {
        return None;
    }
    let sec_len = (((sec[1] & 0x0F) as usize) << 8) | (sec[2] as usize);
    let end = (3 + sec_len).min(sec.len()).saturating_sub(4);
    let mut i = 8usize;
    while i + 4 <= end {
        let prog_num = ((sec[i] as u16) << 8) | (sec[i + 1] as u16);
        let pmt_pid = (((sec[i + 2] & 0x1F) as u16) << 8) | (sec[i + 3] as u16);
        if prog_num != 0 {
            return Some(pmt_pid);
        }
        i += 4;
    }
    None
}

fn parse_pmt(payload: &[u8], pusi: bool) -> Option<u16> {
    let sec = section_slice(payload, pusi)?;
    if sec.len() < 16 || sec[0] != 0x02 {
        return None;
    }
    let sec_len = (((sec[1] & 0x0F) as usize) << 8) | (sec[2] as usize);
    let end = (3 + sec_len).min(sec.len()).saturating_sub(4);
    let prog_info_len = (((sec[10] & 0x0F) as usize) << 8) | (sec[11] as usize);
    let mut i = 12 + prog_info_len;
    while i + 5 <= end {
        let stream_type = sec[i];
        let elem_pid = (((sec[i + 1] & 0x1F) as u16) << 8) | (sec[i + 2] as u16);
        let es_info_len = (((sec[i + 3] & 0x0F) as usize) << 8) | (sec[i + 4] as usize);
        if matches!(stream_type, 0x03 | 0x04 | 0x0F | 0x11) {
            return Some(elem_pid);
        }
        i += 5 + es_info_len;
    }
    None
}

fn section_slice(payload: &[u8], pusi: bool) -> Option<&[u8]> {
    if !pusi || payload.is_empty() {
        return None;
    }
    let ptr = payload[0] as usize;
    let start = 1 + ptr;
    (start < payload.len()).then(|| &payload[start..])
}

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

    #[test]
    fn ts_extractor_parses_pat_pmt_and_pes_audio() {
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

        let mut stream = Vec::new();
        stream.extend_from_slice(&pat);
        stream.extend_from_slice(&pmt);
        stream.extend_from_slice(&pes);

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
