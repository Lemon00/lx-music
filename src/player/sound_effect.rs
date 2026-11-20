//! Sound effects: 10-band peaking EQ, Schroeder/Freeverb-style reverb, pitch helpers.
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
    /// Desktop-lyric spectrum bars; when false the EQ tap skips per-sample work.
    pub viz_enable: AtomicBool,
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
            viz_enable: AtomicBool::new(false),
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
        // Schroeder reverb is algorithmic; custom IR files are ignored (kept in
        // settings for UI compatibility only).
        let _ = &s.sound_effect_reverb_ir_path;
        self.ir.lock().clear();
        self.viz_enable
            .store(s.audio_visualization, Ordering::Relaxed);
    }

    /// True when the decoder needs the EQ/reverb/spectrum wrapper.
    pub fn needs_chain(&self) -> bool {
        self.eq_enable.load(Ordering::Relaxed)
            || self.reverb_enable.load(Ordering::Relaxed)
            || self.viz_enable.load(Ordering::Relaxed)
    }
}

pub fn pitch_to_rate(semitones: f32) -> f32 {
    2f32.powf(semitones / 12.0).clamp(0.25, 4.0)
}

pub fn apply_pitch_to_player(player: &crate::player::Player, settings: &Settings) {
    let target = if settings.sound_effect_pitch_enable {
        pitch_to_rate(settings.sound_effect_pitch_semitones)
    } else {
        // Restoring the saved rate (not a hard-coded 1.0) keeps startup and a
        // plain "apply EQ" from clobbering the persisted playback speed.
        settings.playback_rate
    };
    // Avoid an unnecessary audio command + event when nothing changed.
    if (player.playback_rate() - target).abs() > f32::EPSILON {
        player.set_playback_rate(target);
    }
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
        if self.fx.viz_enable.load(Ordering::Relaxed) {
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

// --- Schroeder / Freeverb-style reverb (fixed CPU, no IR convolution) ------

/// Comb delay lengths (samples @ 44.1 kHz), from Freeverb.
const COMB_LENS_441: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
const ALLPASS_LENS_441: [usize; 4] = [556, 441, 341, 225];

struct Comb {
    buf: Vec<f32>,
    idx: usize,
    feedback: f32,
    damp: f32,
    filter: f32,
}

impl Comb {
    fn new(len: usize, feedback: f32, damp: f32) -> Self {
        Self {
            buf: vec![0.0; len.max(1)],
            idx: 0,
            feedback,
            damp: damp.clamp(0.0, 1.0),
            filter: 0.0,
        }
    }

    fn process(&mut self, input: f32) -> f32 {
        let output = self.buf[self.idx];
        self.filter = output * (1.0 - self.damp) + self.filter * self.damp;
        self.buf[self.idx] = input + self.filter * self.feedback;
        self.idx += 1;
        if self.idx >= self.buf.len() {
            self.idx = 0;
        }
        output
    }
}

struct Allpass {
    buf: Vec<f32>,
    idx: usize,
    feedback: f32,
}

impl Allpass {
    fn new(len: usize, feedback: f32) -> Self {
        Self {
            buf: vec![0.0; len.max(1)],
            idx: 0,
            feedback,
        }
    }

    fn process(&mut self, input: f32) -> f32 {
        let buffered = self.buf[self.idx];
        let output = -input + buffered;
        self.buf[self.idx] = input + buffered * self.feedback;
        self.idx += 1;
        if self.idx >= self.buf.len() {
            self.idx = 0;
        }
        output
    }
}

pub struct ReverbSource<S> {
    input: S,
    fx: Arc<SharedFx>,
    combs: [Comb; 8],
    allpasses: [Allpass; 4],
    ready_sr: u32,
}

impl<S> ReverbSource<S>
where
    S: RodioSource<Item = f32>,
{
    pub fn new(input: S, fx: Arc<SharedFx>) -> Self {
        let sr = input.sample_rate().max(1);
        Self {
            input,
            fx,
            combs: Self::make_combs(sr),
            allpasses: Self::make_allpasses(sr),
            ready_sr: sr,
        }
    }

    fn scale(len: usize, sr: u32) -> usize {
        ((len as u64 * sr as u64) / 44_100).max(2) as usize
    }

    fn make_combs(sr: u32) -> [Comb; 8] {
        // Feedback ~0.84, damp ~0.2 — roomy but stable.
        std::array::from_fn(|i| Comb::new(Self::scale(COMB_LENS_441[i], sr), 0.84, 0.2))
    }

    fn make_allpasses(sr: u32) -> [Allpass; 4] {
        std::array::from_fn(|i| Allpass::new(Self::scale(ALLPASS_LENS_441[i], sr), 0.5))
    }

    fn ensure_rate(&mut self) {
        let sr = self.input.sample_rate().max(1);
        if sr != self.ready_sr {
            self.combs = Self::make_combs(sr);
            self.allpasses = Self::make_allpasses(sr);
            self.ready_sr = sr;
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
        self.ensure_rate();
        let mut wet = 0.0f32;
        for comb in &mut self.combs {
            wet += comb.process(dry);
        }
        wet /= self.combs.len() as f32;
        for ap in &mut self.allpasses {
            wet = ap.process(wet);
        }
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
