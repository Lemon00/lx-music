//! Sound effects: 10-band peaking EQ, Schroeder/Freeverb-style reverb, pitch helpers.
//!
//! Filters implement [`rodio::Source`] so they sit between the decoder and the
//! sink. Live parameter updates go through [`SharedFx`] without rebuilding the
//! graph (coefficients / wet are re-read each block).

use crate::core::settings::Settings;
use parking_lot::Mutex;
use rodio::Source as RodioSource;
use std::f32::consts::PI;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub const BAND_FREQS_HZ: [u32; 10] = [31, 62, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];

pub const PRESETS: &[(&str, [f32; 10])] = &[
    ("Flat", [0.0; 10]),
    ("Pop", [2.0, 1.5, 0.0, -1.0, -1.5, -1.0, 0.5, 2.0, 3.0, 2.5]),
    ("Rock", [4.0, 3.0, 1.5, 0.0, -1.0, 0.5, 2.0, 3.5, 4.0, 3.0]),
    ("Jazz", [3.0, 2.0, 1.0, 1.5, -1.0, -1.5, 0.0, 1.5, 2.5, 2.0]),
    (
        "Classical",
        [3.5, 2.5, 1.0, 0.0, -1.5, -1.5, 0.0, 1.5, 2.5, 3.0],
    ),
    (
        "Bass",
        [6.0, 5.0, 3.5, 1.5, 0.0, -1.0, -1.5, -2.0, -2.5, -3.0],
    ),
    ("Boost", [3.0, 3.0, 3.0, 3.0, 3.0, 3.0, 3.0, 3.0, 3.0, 3.0]),
];

/// Shared live FX state read by the audio thread.
#[derive(Debug)]
pub struct SharedFx {
    pub eq_enable: AtomicBool,
    pub bands: Mutex<[f32; 10]>,
    pub band_gen: AtomicU64,
    pub reverb_enable: AtomicBool,
    wet_bits: AtomicU32,
    pub ir: Mutex<Vec<f32>>,
    /// Persisted desktop visualization preference.
    pub viz_enable: AtomicBool,
    /// Runtime demand from a frontend, independent of the desktop preference.
    pub(crate) frontend_viz_enable: AtomicBool,
    /// Policy gate (false in lightweight mode to forcibly suspend spectrum sampling).
    pub(crate) policy_viz_allowed: AtomicBool,
}

impl Default for SharedFx {
    fn default() -> Self {
        Self {
            eq_enable: AtomicBool::new(false),
            bands: Mutex::new([0.0; 10]),
            band_gen: AtomicU64::new(0),
            reverb_enable: AtomicBool::new(false),
            wet_bits: AtomicU32::new(0.35f32.to_bits()),
            ir: Mutex::new(Vec::new()),
            viz_enable: AtomicBool::new(false),
            frontend_viz_enable: AtomicBool::new(false),
            policy_viz_allowed: AtomicBool::new(true),
        }
    }
}

impl SharedFx {
    pub fn apply_settings(&self, s: &Settings) {
        self.eq_enable
            .store(s.sound_effect_eq_enable, Ordering::Relaxed);
        {
            let mut bands = self.bands.lock();
            *bands = s
                .sound_effect_eq_bands
                .map(|v| finite_clamp(v, -12.0, 12.0, 0.0));
            self.band_gen.fetch_add(1, Ordering::Release);
        }
        self.reverb_enable
            .store(s.sound_effect_reverb_enable, Ordering::Relaxed);
        self.wet_bits.store(
            finite_clamp(s.sound_effect_reverb_wet, 0.0, 1.0, 0.35).to_bits(),
            Ordering::Relaxed,
        );
        // Schroeder reverb is algorithmic; custom IR files are ignored (kept in
        // settings for UI compatibility only).
        let _ = &s.sound_effect_reverb_ir_path;
        self.ir.lock().clear();
        self.viz_enable
            .store(s.audio_visualization, Ordering::Relaxed);
    }

    /// True when the decoder needs the EQ/reverb wrapper.
    /// Spectrum sampling is attached separately so toggling it never seeks.
    pub fn needs_chain(&self) -> bool {
        self.eq_enable.load(Ordering::Relaxed) || self.reverb_enable.load(Ordering::Relaxed)
    }

    fn visualization_enabled(&self) -> bool {
        self.policy_viz_allowed.load(Ordering::Relaxed)
            && (self.viz_enable.load(Ordering::Relaxed)
                || self.frontend_viz_enable.load(Ordering::Relaxed))
    }
}

pub fn pitch_to_rate(semitones: f32) -> f32 {
    let semitones = finite_clamp(semitones, -24.0, 24.0, 0.0);
    2f32.powf(semitones / 12.0).clamp(0.25, 4.0)
}

fn finite_clamp(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    }
}

pub fn apply_pitch_to_player(player: &crate::player::Player, settings: &Settings) {
    let multiplier = if settings.sound_effect_pitch_enable {
        pitch_to_rate(settings.sound_effect_pitch_semitones)
    } else {
        1.0
    };
    // Pitch is an output multiplier; the user's saved base speed stays intact.
    player.set_pitch_rate(multiplier);
}

pub fn bands_for_preset(name: &str) -> Option<[f32; 10]> {
    PRESETS.iter().find(|(n, _)| *n == name).map(|(_, b)| *b)
}

/// A pass-through audio tap that can be enabled without rebuilding the decoder.
/// Keep it attached even when disabled, including for non-seekable sources.
pub struct SpectrumSource<S> {
    input: S,
    fx: Arc<SharedFx>,
    spectrum: Arc<Mutex<[f32; 16]>>,
    spec_acc: [f32; 16],
    spec_n: u32,
}

impl<S> SpectrumSource<S> {
    pub fn new(input: S, fx: Arc<SharedFx>, spectrum: Arc<Mutex<[f32; 16]>>) -> Self {
        Self {
            input,
            fx,
            spectrum,
            spec_acc: [0.0; 16],
            spec_n: 0,
        }
    }
}

impl<S: Iterator<Item = f32>> Iterator for SpectrumSource<S> {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        let sample = self.input.next()?;
        if self.fx.visualization_enabled() {
            // Fold absolute samples into 16 rotating bins.
            let bin = (self.spec_n as usize) % 16;
            self.spec_acc[bin] = self.spec_acc[bin] * 0.92 + sample.abs() * 0.08;
            self.spec_n = self.spec_n.wrapping_add(1);
            if self.spec_n.is_multiple_of(512) {
                let mut bars = [0.0f32; 16];
                for (i, v) in self.spec_acc.iter().enumerate() {
                    bars[i] = (*v * 4.0).clamp(0.0, 1.0);
                }
                *self.spectrum.lock() = bars;
            }
        } else if self.spec_n != 0 {
            self.spec_acc = [0.0; 16];
            self.spec_n = 0;
        }
        Some(sample)
    }
}

impl<S: RodioSource<Item = f32>> RodioSource for SpectrumSource<S> {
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
        self.input.try_seek(pos)?;
        self.spec_acc = [0.0; 16];
        self.spec_n = 0;
        *self.spectrum.lock() = [0.0; 16];
        Ok(())
    }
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
        let sample_rate = sample_rate.max(1);
        let freq = freq.clamp(0.0, sample_rate as f32 * 0.45);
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
    filters: Vec<[Biquad; 10]>,
    channel: usize,
    sample_rate: u32,
    last_gen: u64,
}

impl<S> EqSource<S>
where
    S: RodioSource<Item = f32>,
{
    pub fn new(input: S, fx: Arc<SharedFx>) -> Self {
        let sample_rate = input.sample_rate();
        let bands_guard = fx.bands.lock();
        let bands = *bands_guard;
        let last_gen = fx.band_gen.load(Ordering::Acquire);
        drop(bands_guard);
        let filters = vec![build_filters(sample_rate, &bands); input.channels().max(1) as usize];
        Self {
            input,
            last_gen,
            fx,
            filters,
            channel: 0,
            sample_rate,
        }
    }

    fn refresh_coeffs(&mut self) {
        let gen = self.fx.band_gen.load(Ordering::Acquire);
        let sample_rate = self.input.sample_rate();
        let channels = self.input.channels().max(1) as usize;
        if sample_rate != self.sample_rate || channels != self.filters.len() {
            self.sample_rate = sample_rate;
            self.filters = vec![build_filters(sample_rate, &self.fx.bands.lock()); channels];
            self.channel = 0;
            self.last_gen = gen;
        } else if gen != self.last_gen {
            let bands = *self.fx.bands.lock();
            self.filters.fill(build_filters(self.sample_rate, &bands));
            self.last_gen = gen;
        }
    }
}

fn build_filters(sample_rate: u32, bands: &[f32; 10]) -> [Biquad; 10] {
    let mut out = [Biquad::default(); 10];
    for (i, f) in out.iter_mut().enumerate() {
        *f = Biquad::peaking(
            sample_rate,
            BAND_FREQS_HZ[i] as f32,
            finite_clamp(bands[i], -12.0, 12.0, 0.0),
            1.0,
        );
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
            for f in &mut self.filters[self.channel] {
                s = f.process(s);
            }
            s
        } else {
            x
        };
        self.channel = (self.channel + 1) % self.filters.len();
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
        self.input.try_seek(pos)?;
        self.filters
            .fill(build_filters(self.sample_rate, &self.fx.bands.lock()));
        self.channel = 0;
        Ok(())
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
    combs: Vec<[Comb; 8]>,
    allpasses: Vec<[Allpass; 4]>,
    channel: usize,
    ready_sr: u32,
}

impl<S> ReverbSource<S>
where
    S: RodioSource<Item = f32>,
{
    pub fn new(input: S, fx: Arc<SharedFx>) -> Self {
        let mut source = Self {
            input,
            fx,
            combs: Vec::new(),
            allpasses: Vec::new(),
            channel: 0,
            ready_sr: 0,
        };
        if source.fx.reverb_enable.load(Ordering::Relaxed) {
            source.ensure_rate();
        }
        source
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
        let channels = self.input.channels().max(1) as usize;
        if sr != self.ready_sr || channels != self.combs.len() {
            self.combs = (0..channels).map(|_| Self::make_combs(sr)).collect();
            self.allpasses = (0..channels).map(|_| Self::make_allpasses(sr)).collect();
            self.channel %= channels;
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
            self.channel = (self.channel + 1) % self.input.channels().max(1) as usize;
            return Some(dry);
        }
        self.ensure_rate();
        let mut wet = 0.0f32;
        for comb in &mut self.combs[self.channel] {
            wet += comb.process(dry);
        }
        wet /= self.combs[self.channel].len() as f32;
        for ap in &mut self.allpasses[self.channel] {
            wet = ap.process(wet);
        }
        let mix = f32::from_bits(self.fx.wet_bits.load(Ordering::Relaxed));
        self.channel = (self.channel + 1) % self.combs.len();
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
        self.input.try_seek(pos)?;
        self.ready_sr = 0;
        self.combs.clear();
        self.allpasses.clear();
        self.channel = 0;
        Ok(())
    }
}

/// Wrap a decoded source with EQ → reverb → (optional) spectrum tap.
pub fn apply_fx<S>(
    input: S,
    fx: Arc<SharedFx>,
    spectrum: Arc<Mutex<[f32; 16]>>,
) -> ReverbSource<SpectrumSource<EqSource<S>>>
where
    S: RodioSource<Item = f32>,
{
    let eq = EqSource::new(input, fx.clone());
    let tap = SpectrumSource::new(eq, fx.clone(), spectrum);
    ReverbSource::new(tap, fx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rodio::buffer::SamplesBuffer;

    #[test]
    fn spectrum_can_be_enabled_on_an_existing_non_seekable_source() {
        struct NonSeekable;
        impl Iterator for NonSeekable {
            type Item = f32;
            fn next(&mut self) -> Option<f32> {
                Some(0.125)
            }
        }
        impl RodioSource for NonSeekable {
            fn current_frame_len(&self) -> Option<usize> {
                None
            }
            fn channels(&self) -> u16 {
                2
            }
            fn sample_rate(&self) -> u32 {
                8000
            }
            fn total_duration(&self) -> Option<Duration> {
                None
            }
            // Use Source's default unsupported seek, as the FLAC decoder does.
        }
        let fx = Arc::new(SharedFx::default());
        let spectrum = Arc::new(Mutex::new([0.0; 16]));
        let mut source = SpectrumSource::new(NonSeekable, fx.clone(), spectrum.clone());
        assert!(source.try_seek(Duration::ZERO).is_err());
        for _ in 0..2048 {
            source.next().unwrap();
        }
        assert_eq!(*spectrum.lock(), [0.0; 16]);
        fx.frontend_viz_enable.store(true, Ordering::Relaxed);
        for _ in 0..2048 {
            source.next().unwrap();
        }
        assert!(spectrum.lock().iter().all(|bar| *bar > 0.0));
        fx.frontend_viz_enable.store(false, Ordering::Relaxed);
        *spectrum.lock() = [0.0; 16];
        for _ in 0..2048 {
            source.next().unwrap();
        }
        assert_eq!(*spectrum.lock(), [0.0; 16]);
    }

    #[test]
    fn spectrum_tap_resets_on_seek_and_samples_with_eq_enabled() {
        let fx = Arc::new(SharedFx::default());
        fx.apply_settings(&Settings {
            audio_visualization: true,
            sound_effect_eq_enable: true,
            ..Settings::default()
        });
        let spectrum = Arc::new(Mutex::new([0.0; 16]));
        let make = || {
            apply_fx(
                SamplesBuffer::new(2, 8000, vec![0.125f32; 8000]),
                fx.clone(),
                spectrum.clone(),
            )
        };
        let mut source = make();
        for _ in 0..2048 {
            assert!((source.next().unwrap() - 0.125).abs() < 1e-6);
        }
        assert!(spectrum.lock().iter().all(|bar| *bar > 0.0));
        source.try_seek(Duration::ZERO).unwrap();
        assert_eq!(*spectrum.lock(), [0.0; 16]);
        assert_eq!(source.total_duration(), Some(Duration::from_millis(500)));
        source.by_ref().take(512).for_each(drop);
        let after_seek = *spectrum.lock();
        make().take(512).for_each(drop);
        assert_eq!(*spectrum.lock(), after_seek);
    }

    #[test]
    fn invalid_effect_parameters_never_produce_nonfinite_samples() {
        for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let fx = Arc::new(SharedFx::default());
            fx.apply_settings(&Settings {
                sound_effect_eq_enable: true,
                sound_effect_eq_bands: [invalid; 10],
                sound_effect_reverb_enable: true,
                sound_effect_reverb_wet: invalid,
                ..Settings::default()
            });
            let input = SamplesBuffer::new(2, 8000, vec![0.25f32; 8000]);
            let output = apply_fx(input, fx, Arc::new(Mutex::new([0.0; 16])));
            assert!(output.into_iter().all(f32::is_finite));
            assert_eq!(pitch_to_rate(invalid), 1.0);
        }
    }

    #[test]
    fn disabled_reverb_allocates_no_delay_buffers_and_can_be_enabled_live() {
        let fx = Arc::new(SharedFx::default());
        let input = SamplesBuffer::new(2, 8000, vec![0.25f32; 8000]);
        let mut source = ReverbSource::new(input, fx.clone());
        assert_eq!(source.next(), Some(0.25));
        assert!(source.combs.is_empty());
        assert!(source.allpasses.is_empty());
        fx.apply_settings(&Settings {
            sound_effect_reverb_enable: true,
            ..Settings::default()
        });
        assert!(source.next().unwrap().is_finite());
        assert_eq!(source.combs.len(), 2);
    }

    #[test]
    fn seeking_clears_effect_history_and_preserves_duration() {
        let fx = Arc::new(SharedFx::default());
        fx.apply_settings(&Settings {
            sound_effect_eq_enable: true,
            sound_effect_eq_bands: [6.0; 10],
            sound_effect_reverb_enable: true,
            ..Settings::default()
        });
        let make = || {
            apply_fx(
                SamplesBuffer::new(2, 8000, vec![0.1f32; 16000]),
                fx.clone(),
                Arc::new(Mutex::new([0.0; 16])),
            )
        };
        let mut used = make();
        for _ in 0..4000 {
            used.next();
        }
        assert_eq!(used.total_duration(), Some(Duration::from_secs(1)));
        used.try_seek(Duration::ZERO).unwrap();
        assert_eq!(
            used.take(2000).collect::<Vec<_>>(),
            make().take(2000).collect::<Vec<_>>()
        );
    }
}
