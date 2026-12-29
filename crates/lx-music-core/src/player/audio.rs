//! Rodio/CPAL adapter and audio command loop.
use super::{
    audio_mixer::{mixer, MixerInput},
    sound_effect::{apply_fx, SharedFx, SpectrumSource},
    stream::LiveAudioSource,
    Player,
};
use parking_lot::Mutex;
use rodio::cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rodio::cpal::{BufferSize, SampleFormat, SampleRate, StreamConfig};
use rodio::{Decoder, OutputStream, Sink, Source};
use std::{
    fs::File,
    io::BufReader,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Sender as StdSender},
        Arc,
    },
    thread,
    time::Duration,
};

pub(super) enum AudioCmd {
    Play {
        generation: u64,
        path: String,
        volume: f32,
        speed: f32,
        gain: f32,
        start_ms: u64,
        /// One-shot result channel: the audio thread confirms that the device,
        /// file and decoder were really opened (or reports why they were not).
        reply: StdSender<std::result::Result<(Option<Duration>, u64), String>>,
    },
    PlayLive {
        generation: u64,
        source: LiveAudioSource,
        volume: f32,
        reply: StdSender<std::result::Result<(), String>>,
    },
    ResetOutput,
    ControlWake,
    Pause,
    Resume,
    Stop,
    SetVolume(f32),
    SetSpeed(f32),
    RefreshFx,
    Seek(Duration, u64, StdSender<bool>),
}

enum AudioOutput {
    Tuned {
        stream: rodio::cpal::Stream,
        suspended: bool,
        mixer: MixerInput,
    },
    Default {
        _stream: OutputStream,
        handle: rodio::OutputStreamHandle,
    },
}

impl AudioOutput {
    fn resume(&mut self) -> Result<(), String> {
        if let Self::Tuned {
            stream, suspended, ..
        } = self
        {
            if *suspended {
                stream.play().map_err(|error| error.to_string())?;
                *suspended = false;
            }
        }
        Ok(())
    }

    fn suspend(&mut self) {
        // Rodio's fallback hides the stream; leave it running on backends that
        // cannot expose/pause it. Retain the decoder so resume needs no reload.
        if let Self::Tuned {
            stream, suspended, ..
        } = self
        {
            if !*suspended && stream.pause().is_ok() {
                *suspended = true;
            }
        }
    }

    fn attach_sink(&self) -> Option<Sink> {
        match self {
            Self::Tuned { mixer, .. } => {
                let (sink, queue_rx) = Sink::new_idle();
                mixer.add(queue_rx).then_some(sink)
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
fn open_audio_output(
    selection: &str,
    failed: Arc<AtomicBool>,
) -> Result<(AudioOutput, String), String> {
    let host = rodio::cpal::default_host();
    let device = if selection.is_empty() {
        host.default_output_device()
            .ok_or_else(|| "no default output device".to_string())?
    } else {
        host.output_devices()
            .map_err(|e| e.to_string())?
            .find(|device| device.name().ok().as_deref() == Some(selection))
            .ok_or_else(|| "所选音频设备不可用，请重新选择输出".to_string())?
    };
    let name = device.name().map_err(|e| e.to_string())?;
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
                if let Ok(out) = try_build_tuned_output(
                    &device,
                    channels,
                    rate,
                    buffer_size,
                    sample_format,
                    failed.clone(),
                ) {
                    return Ok((out, name));
                }
            }
        }
    }

    let (stream, handle) = OutputStream::try_from_device(&device)
        .map_err(|e| format!("OutputStream::try_from_device: {e}"))?;
    Ok((
        AudioOutput::Default {
            _stream: stream,
            handle,
        },
        name,
    ))
}

fn try_build_tuned_output(
    device: &rodio::cpal::Device,
    channels: u16,
    sample_rate: u32,
    buffer_size: BufferSize,
    sample_format: SampleFormat,
    failed: Arc<AtomicBool>,
) -> Result<AudioOutput, String> {
    let (mixer_tx, mut mixer_rx) = mixer(channels, sample_rate);
    let config = StreamConfig {
        channels,
        sample_rate: SampleRate(sample_rate),
        buffer_size,
    };
    let err_cb = move |_err| {
        failed.store(true, Ordering::Release);
    };

    let stream = match sample_format {
        SampleFormat::F32 => device.build_output_stream(
            &config,
            move |data: &mut [f32], _| {
                mixer_rx.fill(data, |sample| sample);
            },
            err_cb,
            None,
        ),
        SampleFormat::I16 => device.build_output_stream(
            &config,
            move |data: &mut [i16], _| {
                mixer_rx.fill(data, |sample| {
                    (sample.clamp(-1.0, 1.0) * i16::MAX as f32) as i16
                });
            },
            err_cb,
            None,
        ),
        SampleFormat::I32 => device.build_output_stream(
            &config,
            move |data: &mut [i32], _| {
                mixer_rx.fill(data, |sample| {
                    (sample.clamp(-1.0, 1.0) * i32::MAX as f32) as i32
                });
            },
            err_cb,
            None,
        ),
        _ => return Err(format!("unsupported sample format {sample_format:?}")),
    }
    .map_err(|e| e.to_string())?;

    stream.play().map_err(|e| e.to_string())?;
    Ok(AudioOutput::Tuned {
        stream,
        suspended: false,
        mixer: mixer_tx,
    })
}

#[cfg(not(target_os = "linux"))]
fn poll_output_device_change(
    device_check: &mut std::time::Instant,
    output_name: &str,
    player: &std::sync::Weak<Player>,
    sink_generation: Option<u64>,
) -> bool {
    if device_check.elapsed() < Duration::from_secs(2) {
        return false;
    }
    *device_check = std::time::Instant::now();
    let disconnected =
        Player::output_devices().is_ok_and(|names| !names.iter().any(|name| name == output_name));
    if !disconnected {
        if let (Some(p), Some(generation)) = (player.upgrade(), sink_generation) {
            if p.output_config.lock().0.is_empty() {
                if let Some(default) = rodio::cpal::default_host()
                    .default_output_device()
                    .and_then(|device| device.name().ok())
                {
                    if default != output_name {
                        p.default_output_changed(generation);
                    }
                }
            }
        }
    }
    disconnected
}

#[cfg(target_os = "linux")]
fn poll_output_device_change(
    _device_check: &mut std::time::Instant,
    _output_name: &str,
    _player: &std::sync::Weak<Player>,
    _sink_generation: Option<u64>,
) -> bool {
    // CPAL's ALSA backend probes every PCM device on enumerate() and hardcodes
    // `"default"` for default_output_device(), which can report false disconnects
    // while playback is active. Rely on the stream error callback on Linux.
    false
}

pub(super) fn spawn_audio_thread(
    player: std::sync::Weak<Player>,
    fx: Arc<SharedFx>,
    spectrum: Arc<Mutex<[f32; 16]>>,
    load_gen: Arc<AtomicU64>,
    control: Arc<Mutex<()>>,
    desired_playing: Arc<AtomicBool>,
) -> anyhow::Result<(StdSender<AudioCmd>, std::thread::JoinHandle<()>)> {
    let (tx, rx) = mpsc::channel::<AudioCmd>();
    let thread = thread::Builder::new()
        .name("lx-audio".into())
        .stack_size(crate::core::mem::JS_THREAD_STACK)
        .spawn(move || {
            // Open the device on first Play so idle startup does not pull in
            // PipeWire/ALSA worker threads (~tens of MiB).
            let mut output: Option<AudioOutput> = None;
            let mut output_name = String::new();
            let failed = Arc::new(AtomicBool::new(false));
            let mut device_check = std::time::Instant::now();
            let mut gain = 1.0_f32;
            let mut sink: Option<Sink> = None;
            let mut loaded_path: Option<String> = None;
            let mut sink_generation: Option<u64> = None;
            loop {
                let sink_is_playing = sink.as_ref().is_some_and(|s| !s.is_paused());
                if sink_is_playing {
                    let mut disconnected = failed.swap(false, Ordering::AcqRel);
                    if !disconnected {
                        disconnected = poll_output_device_change(
                            &mut device_check,
                            &output_name,
                            &player,
                            sink_generation,
                        );
                    }
                    if disconnected {
                        if let Some(old) = sink.take() {
                            old.stop();
                        }
                        output = None;
                        if let (Some(p), Some(generation)) =
                            (player.upgrade(), sink_generation.take())
                        {
                            p.output_failed(generation);
                        }
                    }
                }
                let ended_generation = if sink.as_ref().is_some_and(Sink::empty) {
                    sink = None;
                    sink_generation.take()
                } else {
                    None
                };
                if sink.is_none() {
                    // Stop/end/failure must drop the output, not leave its
                    // callback rendering silence and retaining device buffers.
                    output = None;
                    loaded_path = None;
                } else if sink.as_ref().is_some_and(Sink::is_paused) {
                    if let Some(output) = output.as_mut() {
                        output.suspend();
                    }
                }
                if let Some(player) = player.upgrade() {
                    player.advance_playback(ended_generation);
                } else {
                    break;
                }
                // A sink may become empty between the check above and this
                // receive. It must still use a timeout to publish TrackEnded.
                let Some(active_player) = player.upgrade() else {
                    break;
                };
                let mut timeout = active_player.sleep_timer.lock().receive_timeout(
                    sink.as_ref().is_some_and(|s| !s.is_paused()),
                    std::time::Instant::now(),
                );
                if sink_is_playing {
                    timeout = Some(
                        timeout
                            .unwrap_or(Duration::from_millis(250))
                            .min(Duration::from_millis(250)),
                    );
                }
                // Never hold a strong Player reference across a blocking recv:
                // dropping the last owner must be able to shut this thread down.
                drop(active_player);
                let cmd = if let Some(timeout) = timeout {
                    match rx.recv_timeout(timeout) {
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
                    // Sink::try_seek is acknowledged by the device callback,
                    // including when the sink itself is paused. Wake the stream
                    // before seeks/rebuilds; the next loop suspends it again.
                    if matches!(
                        cmd,
                        AudioCmd::Play { .. }
                            | AudioCmd::PlayLive { .. }
                            | AudioCmd::Resume
                            | AudioCmd::Seek(..)
                            | AudioCmd::RefreshFx
                    ) {
                        if let Some(output) = output.as_mut() {
                            if let Err(error) = output.resume() {
                                match cmd {
                                    AudioCmd::Play { reply, .. } => {
                                        let _ =
                                            reply.send(Err(format!("恢复音频设备失败: {error}")));
                                    }
                                    AudioCmd::PlayLive { reply, .. } => {
                                        let _ =
                                            reply.send(Err(format!("恢复音频设备失败: {error}")));
                                    }
                                    AudioCmd::Seek(_, _, reply) => {
                                        let _ = reply.send(false);
                                    }
                                    _ => {
                                        if let Some(player) = player.upgrade() {
                                            player.pause();
                                            player.set_status(format!("恢复音频设备失败: {error}"));
                                        }
                                    }
                                }
                                continue;
                            }
                        }
                    }
                    match cmd {
                        AudioCmd::ResetOutput => {
                            if let Some(old) = sink.take() {
                                old.stop();
                            }
                            sink_generation = None;
                            loaded_path = None;
                            output = None;
                            failed.store(false, Ordering::Release);
                        }
                        AudioCmd::ControlWake => {}
                        AudioCmd::Play {
                            generation,
                            path,
                            volume,
                            speed,
                            gain: requested_gain,
                            start_ms,
                            reply,
                        } => {
                            if load_gen.load(Ordering::Relaxed) != generation {
                                let _ = reply.send(Err("播放已取消".into()));
                                continue;
                            }
                            sink_generation = None;
                            if let Some(old) = sink.take() {
                                old.stop();
                            }
                            loaded_path = None;
                            if output.is_none() {
                                let selection = player
                                    .upgrade()
                                    .map(|p| p.output_config.lock().0.clone())
                                    .unwrap_or_default();
                                failed.store(false, Ordering::Release);
                                match open_audio_output(&selection, failed.clone()) {
                                    Ok((opened, name)) => {
                                        output = Some(opened);
                                        output_name = name;
                                        device_check = std::time::Instant::now();
                                    }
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
                            let duration = decoder.total_duration();
                            gain = requested_gain;
                            next.set_volume(volume * gain);
                            next.set_speed(speed);
                            next.pause();
                            let samples = decoder.convert_samples::<f32>();
                            // Keep the lightweight spectrum tap attached for
                            // live toggles, while bypassing disabled EQ/reverb.
                            if fx.needs_chain() {
                                next.append(apply_fx(samples, fx.clone(), spectrum.clone()));
                            } else {
                                next.append(SpectrumSource::new(
                                    samples,
                                    fx.clone(),
                                    spectrum.clone(),
                                ));
                            }
                            let start_ms = if duration
                                .is_some_and(|d| u128::from(start_ms) >= d.as_millis())
                            {
                                0
                            } else {
                                start_ms
                            };
                            if start_ms > 0 {
                                if let Err(error) = next.try_seek(Duration::from_millis(start_ms)) {
                                    next.stop();
                                    let _ = reply.send(Err(format!("恢复播放进度失败: {error}")));
                                    continue;
                                }
                            }
                            let _control = control.lock();
                            if load_gen.load(Ordering::Relaxed) != generation {
                                next.stop();
                                let _ = reply.send(Err("播放已取消".into()));
                                continue;
                            }
                            if desired_playing.load(Ordering::Relaxed) {
                                next.play();
                            }
                            sink_generation = Some(generation);
                            sink = Some(next);
                            loaded_path = Some(path);
                            let _ = reply.send(Ok((duration, start_ms)));
                        }
                        AudioCmd::PlayLive {
                            generation,
                            source,
                            volume,
                            reply,
                        } => {
                            if load_gen.load(Ordering::Relaxed) != generation {
                                let _ = reply.send(Err("播放已取消".into()));
                                continue;
                            }
                            sink_generation = None;
                            if let Some(old) = sink.take() {
                                old.stop();
                            }
                            loaded_path = None;
                            if output.is_none() {
                                let selection = player
                                    .upgrade()
                                    .map(|p| p.output_config.lock().0.clone())
                                    .unwrap_or_default();
                                failed.store(false, Ordering::Release);
                                match open_audio_output(&selection, failed.clone()) {
                                    Ok((opened, name)) => {
                                        output = Some(opened);
                                        output_name = name;
                                        device_check = std::time::Instant::now();
                                    }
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
                            let Some(next) = out.attach_sink() else {
                                let _ = reply.send(Err("无法创建播放通道".into()));
                                continue;
                            };
                            gain = 1.0;
                            next.set_volume(volume);
                            next.set_speed(1.0);
                            next.pause();
                            // Live sources are not seekable, so keep the FX chain
                            // attached even when it starts bypassed. EqSource and
                            // ReverbSource read SharedFx while streaming, allowing
                            // the user to enable/disable effects without rebuilding
                            // or reconnecting the live sink.
                            next.append(wrap_live_source(source, fx.clone(), spectrum.clone()));
                            let _control = control.lock();
                            if load_gen.load(Ordering::Relaxed) != generation {
                                next.stop();
                                let _ = reply.send(Err("播放已取消".into()));
                                continue;
                            }
                            if desired_playing.load(Ordering::Relaxed) {
                                next.play();
                            }
                            sink_generation = Some(generation);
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
                            loaded_path = None;
                            sink_generation = None;
                            if let Some(old) = sink.take() {
                                old.stop();
                            }
                        }
                        AudioCmd::SetVolume(v) => {
                            if let Some(s) = sink.as_ref() {
                                s.set_volume(v * gain);
                            }
                        }
                        AudioCmd::SetSpeed(speed) => {
                            if let Some(s) = sink.as_ref() {
                                s.set_speed(speed);
                            }
                        }
                        AudioCmd::RefreshFx => {
                            let (Some(path), Some(previous), Some(output)) =
                                (loaded_path.as_ref(), sink.as_ref(), output.as_ref())
                            else {
                                continue;
                            };
                            let Ok(file) = File::open(path) else {
                                continue;
                            };
                            let Ok(decoder) = Decoder::new(BufReader::new(file)) else {
                                continue;
                            };
                            let Some(next) = output.attach_sink() else {
                                continue;
                            };
                            next.pause();
                            next.set_volume(previous.volume());
                            next.set_speed(previous.speed());
                            let samples = decoder.convert_samples::<f32>();
                            if fx.needs_chain() {
                                next.append(apply_fx(samples, fx.clone(), spectrum.clone()));
                            } else {
                                next.append(SpectrumSource::new(
                                    samples,
                                    fx.clone(),
                                    spectrum.clone(),
                                ));
                            }
                            if next.try_seek(previous.get_pos()).is_err() {
                                next.stop();
                                continue;
                            }
                            let _control = control.lock();
                            if sink_generation != Some(load_gen.load(Ordering::Relaxed)) {
                                next.stop();
                                continue;
                            }
                            if !previous.is_paused() {
                                next.play();
                            }
                            previous.stop();
                            sink = Some(next);
                        }
                        AudioCmd::Seek(pos, generation, reply) => {
                            // Rodio waits for the device callback here. Do not
                            // hold the player command lock across that wait.
                            let success = seek_sink(
                                sink.as_ref(),
                                sink_generation,
                                load_gen.load(Ordering::Relaxed),
                                generation,
                                pos,
                            );
                            let _control = control.lock();
                            let success = success && generation == load_gen.load(Ordering::Relaxed);
                            let _ = reply.send(success);
                        }
                    }
                }
            }
        })?;
    Ok((tx, thread))
}

fn wrap_live_source<S>(
    source: S,
    fx: Arc<SharedFx>,
    spectrum: Arc<Mutex<[f32; 16]>>,
) -> impl Source<Item = f32>
where
    S: Source<Item = f32>,
{
    apply_fx(source, fx, spectrum)
}

fn seek_sink(
    sink: Option<&Sink>,
    sink_generation: Option<u64>,
    current: u64,
    requested: u64,
    pos: Duration,
) -> bool {
    requested == current
        && sink_generation == Some(requested)
        && sink.is_some_and(|sink| !sink.empty() && sink.try_seek(pos).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_fx_chain_can_enable_eq_after_source_starts() {
        let fx = Arc::new(SharedFx::default());
        let raw: Vec<f32> = (0..4096)
            .map(|index| ((index as f32) * 0.07).sin() * 0.5)
            .collect();
        let mut source = wrap_live_source(
            rodio::buffer::SamplesBuffer::new(1, 8000, raw.clone()),
            fx.clone(),
            Arc::new(Mutex::new([0.0; 16])),
        );

        for expected in raw.iter().take(512) {
            assert!((source.next().unwrap() - expected).abs() < 1e-6);
        }

        // The source started with effects bypassed. Enabling EQ must affect the
        // already-running wrapper instead of requiring a new live sink.
        fx.eq_enable.store(true, Ordering::Relaxed);
        *fx.bands.lock() = [6.0; 10];
        fx.band_gen.fetch_add(1, Ordering::Release);
        let changed = raw
            .iter()
            .skip(512)
            .take(512)
            .any(|expected| (source.next().unwrap() - expected).abs() > 1e-4);
        assert!(changed, "enabling EQ must affect an existing live FX chain");
    }

    #[test]
    fn seek_rejects_previous_or_empty_sink_without_touching_audio() {
        let (sink, _queue) = Sink::new_idle();
        assert!(!seek_sink(Some(&sink), Some(4), 4, 4, Duration::ZERO));
        sink.append(rodio::buffer::SamplesBuffer::new(1, 8000, vec![0f32; 8000]));
        // No device consumes this queue: attempting a real seek would wait for
        // its callback. These stale commands must be rejected immediately.
        assert!(!seek_sink(Some(&sink), Some(3), 4, 4, Duration::ZERO));
        assert!(!seek_sink(Some(&sink), Some(4), 4, 3, Duration::ZERO));
    }
}
