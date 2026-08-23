//! Sound effects: 10-band peaking EQ, short-IR convolution reverb, pitch helpers.
//!
//! Filters implement [`rodio::Source`] so they sit between the decoder and the
//! sink. Live parameter updates go through [`SharedFx`] without rebuilding the
//! graph (coefficients / wet are re-read each block).

use crate::core::settings::Settings;
use parking_lot::Mutex;
use rodio::Source as RodioSource;
use std::f32::consts::PI;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub const BAND_FREQS_HZ: [u32; 10] = [31, 62, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];

pub const PRESETS: &[(&str, [f32; 10])] = &[
    ("Flat", [0.0; 10]),
    ("Pop", [2.0, 1.5, 0.0, -1.0, -1.5, -1.0, 0.5, 2.0, 3.0, 2.5]),
    ("Rock", [4.0, 3.0, 1.5, 0.0, -1.0, 0.5, 2.0, 3.5, 4.0, 3.0]),
    ("Jazz", [3.0, 2.0, 1.0, 1.5, -1.0, -1.5, 0.0, 1.5, 2.5, 2.0]),
    ("Classical", [3.5, 2.5, 1.0, 0.0, -1.5, -1.5, 0.0, 1.5, 2.5, 3.0]),
    ("Bass", [6.0, 5.0, 3.5, 1.5, 0.0, -1.0, -1.5, -2.0, -2.5, -3.0]),
    ("Boost", [3.0, 3.0, 3.0, 3.0, 3.0, 3.0, 3.0, 3.0, 3.0, 3.0]),
];

/// Shared live FX state read by the audio thread.
#[derive(Debug)]
pub struct SharedFx {
    pub eq_enable: AtomicBool,
    pub bands: Mutex<[f32; 10]>,
    pub band_gen: AtomicU64,
    pub reverb_enable: AtomicBool,
    pub wet: Mutex<f32>,
    pub ir: Mutex<Vec<f32>>,
}

impl Default for SharedFx {
    fn default() -> Self {
        Self {
            eq_enable: AtomicBool::new(false),
            bands: Mutex::new([0.0; 10]),
            band_gen: AtomicU64::new(0),
            reverb_enable: AtomicBool::new(false),
            wet: Mutex::new(0.35),
            ir: Mutex::new(Vec::new()),
        }
    }
}

impl SharedFx {
    pub fn apply_settings(&self, s: &Settings) {
        self.eq_enable
            .store(s.sound_effect_eq_enable, Ordering::Relaxed);
        *self.bands.lock() = s.sound_effect_eq_bands;
        self.band_gen.fetch_add(1, Ordering::Relaxed);
        self.reverb_enable
            .store(s.sound_effect_reverb_enable, Ordering::Relaxed);
        *self.wet.lock() = s.sound_effect_reverb_wet.clamp(0.0, 1.0);
        if !s.sound_effect_reverb_ir_path.is_empty() {
            if let Some(ir) = load_ir_file(&s.sound_effect_reverb_ir_path) {
                *self.ir.lock() = ir;
            }
        } else if s.sound_effect_reverb_enable && self.ir.lock().is_empty() {
            *self.ir.lock() = default_ir();
        }
    }
}

/// Tiny synthetic IR (~20 ms) used when no file is configured.
fn default_ir() -> Vec<f32> {
    let n = 512usize;
    (0..n)
        .map(|i| {
            let t = i as f32 / n as f32;
            (-4.0 * t).exp() * (1.0 - t) * 0.35
        })
        .collect()
}

pub fn load_ir_file(path: &str) -> Option<Vec<f32>> {
    use rodio::Decoder;
    use std::fs::File;
    use std::io::BufReader;
    let file = File::open(path).ok()?;
    let decoder = Decoder::new(BufReader::new(file)).ok()?;
    let sample_rate = decoder.sample_rate();
    let channels = decoder.channels().max(1) as usize;
    // Stop after ~0.5 s instead of decoding the whole file first.
    let max = (sample_rate as usize / 2).max(1024);
    let mut mono: Vec<f32> = Vec::with_capacity(max.min(8192));
    let mut ch = 0usize;
    let mut acc = 0.0f32;
    for s in decoder.convert_samples::<f32>() {
        acc += s;
        ch += 1;
        if ch == channels {
            mono.push(acc / channels as f32);
            acc = 0.0;
            ch = 0;
            if mono.len() >= max {
                break;
            }
        }
    }
    if mono.is_empty() {
        None
    } else {
        Some(mono)
    }
}

pub fn pitch_to_rate(semitones: f32) -> f32 {
    2f32.powf(semitones / 12.0).clamp(0.25, 4.0)
}

pub fn apply_pitch_to_player(player: &crate::player::Player, settings: &Settings) {
    if !settings.sound_effect_pitch_enable {
        player.set_playback_rate(1.0);
        return;
    }
    player.set_playback_rate(pitch_to_rate(settings.sound_effect_pitch_semitones));
}

pub fn bands_for_preset(name: &str) -> Option<[f32; 10]> {
    PRESETS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, b)| *b)
}

// --- Peaking biquad (Audio EQ Cookbook) ------------------------------------

#[derive(Clone, Copy, Default)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

impl Biquad {
    fn peaking(sample_rate: u32, freq: f32, gain_db: f32, q: f32) -> Self {
        let freq = freq.clamp(20.0, sample_rate as f32 * 0.45);
        let a = 10f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq / sample_rate as f32;
        let alpha = w0.sin() / (2.0 * q.max(0.1));
        let cos_w0 = w0.cos();
        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * cos_w0;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha / a;
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }

    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1
            - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

pub struct EqSource<S> {
    input: S,
    fx: Arc<SharedFx>,
    filters: [Biquad; 10],
    sample_rate: u32,
    last_gen: u64,
    spectrum: Arc<Mutex<[f32; 16]>>,
    spec_acc: [f32; 16],
    spec_n: u32,
}

impl<S> EqSource<S>
where
    S: RodioSource<Item = f32>,
{
    pub fn new(input: S, fx: Arc<SharedFx>, spectrum: Arc<Mutex<[f32; 16]>>) -> Self {
        let sample_rate = input.sample_rate();
        let bands = *fx.bands.lock();
        let filters = build_filters(sample_rate, &bands);
        Self {
            input,
            last_gen: fx.band_gen.load(Ordering::Relaxed),
            fx,
            filters,
            sample_rate,
            spectrum,
            spec_acc: [0.0; 16],
            spec_n: 0,
        }
    }

    fn refresh_coeffs(&mut self) {
        let gen = self.fx.band_gen.load(Ordering::Relaxed);
        if gen != self.last_gen {
            let bands = *self.fx.bands.lock();
            self.filters = build_filters(self.sample_rate, &bands);
            self.last_gen = gen;
        }
    }
}

fn build_filters(sample_rate: u32, bands: &[f32; 10]) -> [Biquad; 10] {
    let mut out = [Biquad::default(); 10];
    for (i, f) in out.iter_mut().enumerate() {
        *f = Biquad::peaking(sample_rate, BAND_FREQS_HZ[i] as f32, bands[i].clamp(-12.0, 12.0), 1.0);
    }
    out
}

impl<S> Iterator for EqSource<S>
where
    S: RodioSource<Item = f32>,
{
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        let x = self.input.next()?;
        let y = if self.fx.eq_enable.load(Ordering::Relaxed) {
            self.refresh_coeffs();
            let mut s = x;
            for f in &mut self.filters {
                s = f.process(s);
            }
            s
        } else {
            x
        };
        // Spectrum: fold absolute sample into 16 rotating bins.
        let bin = (self.spec_n as usize) % 16;
        self.spec_acc[bin] = self.spec_acc[bin] * 0.92 + y.abs() * 0.08;
        self.spec_n = self.spec_n.wrapping_add(1);
        if self.spec_n % 512 == 0 {
            let mut bars = [0.0f32; 16];
            for (i, v) in self.spec_acc.iter().enumerate() {
                bars[i] = (*v * 4.0).clamp(0.0, 1.0);
            }
            *self.spectrum.lock() = bars;
        }
        Some(y)
    }
}

impl<S> RodioSource for EqSource<S>
where
    S: RodioSource<Item = f32>,
{
    fn current_frame_len(&self) -> Option<usize> {
        self.input.current_frame_len()
    }
    fn channels(&self) -> u16 {
        self.input.channels()
    }
    fn sample_rate(&self) -> u32 {
        self.input.sample_rate()
    }
    fn total_duration(&self) -> Option<Duration> {
        self.input.total_duration()
    }
    fn try_seek(&mut self, pos: Duration) -> Result<(), rodio::source::SeekError> {
        self.input.try_seek(pos)
    }
}

// --- Short FIR convolution reverb ------------------------------------------

pub struct ReverbSource<S> {
    input: S,
    fx: Arc<SharedFx>,
    delay: Vec<f32>,
    pos: usize,
    ir: Vec<f32>,
}

impl<S> ReverbSource<S>
where
    S: RodioSource<Item = f32>,
{
    pub fn new(input: S, fx: Arc<SharedFx>) -> Self {
        Self {
            input,
            fx,
            delay: Vec::new(),
            pos: 0,
            ir: Vec::new(),
        }
    }
}

impl<S> Iterator for ReverbSource<S>
where
    S: RodioSource<Item = f32>,
{
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        let dry = self.input.next()?;
        if !self.fx.reverb_enable.load(Ordering::Relaxed) {
            return Some(dry);
        }
        {
            let guard = self.fx.ir.lock();
            if guard.is_empty() {
                return Some(dry);
            }
            if self.ir.is_empty() || guard.len() != self.ir.len() {
                self.ir = guard.clone();
                self.delay = vec![0.0; self.ir.len()];
                self.pos = 0;
            }
        }
        if self.delay.is_empty() {
            return Some(dry);
        }
        self.delay[self.pos] = dry;
        let mut wet = 0.0f32;
        let n = self.ir.len().min(self.delay.len());
        for i in 0..n {
            let idx = (self.pos + n - i) % n;
            wet += self.delay[idx] * self.ir[i];
        }
        self.pos = (self.pos + 1) % self.delay.len().max(1);
        let mix = (*self.fx.wet.lock()).clamp(0.0, 1.0);
        Some(dry * (1.0 - mix) + wet * mix)
    }
}

impl<S> RodioSource for ReverbSource<S>
where
    S: RodioSource<Item = f32>,
{
    fn current_frame_len(&self) -> Option<usize> {
        self.input.current_frame_len()
    }
    fn channels(&self) -> u16 {
        self.input.channels()
    }
    fn sample_rate(&self) -> u32 {
        self.input.sample_rate()
    }
    fn total_duration(&self) -> Option<Duration> {
        self.input.total_duration()
    }
    fn try_seek(&mut self, pos: Duration) -> Result<(), rodio::source::SeekError> {
        self.input.try_seek(pos)
    }
}

/// Wrap a decoded source with EQ → reverb → (optional) spectrum tap.
pub fn apply_fx<S>(
    input: S,
    fx: Arc<SharedFx>,
    spectrum: Arc<Mutex<[f32; 16]>>,
) -> ReverbSource<EqSource<S>>
where
    S: RodioSource<Item = f32>,
{
    let eq = EqSource::new(input, fx.clone(), spectrum);
    ReverbSource::new(eq, fx)
}
