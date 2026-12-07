//! One runtime configuration shared by consumers. Loading and persistence belong
//! to the application boundary; readers never consult a configuration file.
use super::settings::{LightweightMode, Settings};
use parking_lot::{RwLock, RwLockReadGuard};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeHints {
    pub window_visible: bool,
    pub in_tray: bool,
    pub force_lightweight: bool,
}

impl Default for RuntimeHints {
    fn default() -> Self {
        Self {
            window_visible: true,
            in_tray: false,
            force_lightweight: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectivePolicy {
    pub lightweight: bool,
    pub animations: bool,
    pub visualization: bool,
    pub transparent_window: bool,
    pub desktop_lyric: bool,
    pub taskbar_progress: bool,
    pub list_covers: bool,
    pub audio_dsp: bool,
    pub ui_tick_ms: u64,
    pub ui_tick_enabled: bool,
    pub idle_page_evict_secs: Option<u64>,
}

impl EffectivePolicy {
    pub fn compute(s: &Settings, h: RuntimeHints) -> Self {
        let lightweight = h.force_lightweight
            || match s.lightweight_mode {
                LightweightMode::Off => false,
                LightweightMode::On => true,
                LightweightMode::AutoTray => h.in_tray,
            };
        let ui_tick_enabled = h.window_visible;
        if !lightweight {
            return Self {
                lightweight: false,
                animations: s.is_show_animation,
                visualization: s.audio_visualization,
                transparent_window: s.transparent_window,
                desktop_lyric: s.desktop_lyric_enable,
                taskbar_progress: s.show_task_progress,
                list_covers: true,
                audio_dsp: true,
                ui_tick_ms: 500,
                ui_tick_enabled,
                idle_page_evict_secs: None,
            };
        }
        Self {
            lightweight: true,
            animations: false,
            visualization: false,
            transparent_window: false,
            desktop_lyric: s.desktop_lyric_enable && s.lightweight_keep_desktop_lyric,
            taskbar_progress: false,
            list_covers: false,
            audio_dsp: !s.lightweight_bypass_dsp,
            ui_tick_ms: 1000,
            ui_tick_enabled,
            idle_page_evict_secs: s.lightweight_evict_idle_pages.then_some(30),
        }
    }
}

/// Produce an effective settings copy for `Player::apply_fx_settings` without
/// modifying the user's persisted `Settings`.
pub fn fx_settings_for(s: &Settings, p: &EffectivePolicy) -> Settings {
    let mut out = s.clone();
    if !p.audio_dsp {
        out.sound_effect_eq_enable = false;
        out.sound_effect_reverb_enable = false;
        out.sound_effect_pitch_enable = false;
    }
    out.audio_visualization &= p.visualization;
    out
}

pub struct RuntimeSettings {
    value: RwLock<Settings>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_edit_does_not_publish_partial_or_invalid_settings() {
        let settings = RuntimeSettings::new(Settings::default());
        let before = settings.snapshot().export_json().unwrap();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            settings.update(|value| {
                value.volume = f32::NAN;
                value.proxy_enable = true;
                panic!("fixture edit failure");
            });
        }));
        assert!(result.is_err());
        assert!(settings.read().volume.is_finite());
        assert_eq!(settings.snapshot().export_json().unwrap(), before);
        settings.update(|value| value.volume = 2.0);
        assert_eq!(settings.read().volume, 1.0);
    }

    #[test]
    fn effective_policy_matrix_and_fx_settings_preserve_original() {
        let base = Settings {
            is_show_animation: true,
            audio_visualization: true,
            transparent_window: true,
            desktop_lyric_enable: true,
            show_task_progress: true,
            sound_effect_eq_enable: true,
            sound_effect_reverb_enable: true,
            sound_effect_pitch_enable: true,
            lightweight_mode: LightweightMode::Off,
            lightweight_bypass_dsp: false,
            ..Settings::default()
        };

        // Standard mode, visible
        let p_std = EffectivePolicy::compute(&base, RuntimeHints::default());
        assert!(!p_std.lightweight);
        assert!(p_std.animations);
        assert!(p_std.visualization);
        assert!(p_std.transparent_window);
        assert!(p_std.desktop_lyric);
        assert!(p_std.taskbar_progress);
        assert!(p_std.list_covers);
        assert!(p_std.audio_dsp);
        assert_eq!(p_std.ui_tick_ms, 500);
        assert!(p_std.ui_tick_enabled);

        // Standard mode, hidden window disables ui tick
        let p_hidden = EffectivePolicy::compute(
            &base,
            RuntimeHints {
                window_visible: false,
                in_tray: true,
                force_lightweight: false,
            },
        );
        assert!(!p_hidden.lightweight);
        assert!(!p_hidden.ui_tick_enabled);

        // Lightweight via settings, DSP preserved when bypass_dsp = false
        let lw_keep_dsp = Settings {
            lightweight_mode: LightweightMode::On,
            lightweight_bypass_dsp: false,
            ..base.clone()
        };
        let p_lw = EffectivePolicy::compute(&lw_keep_dsp, RuntimeHints::default());
        assert!(p_lw.lightweight);
        assert!(!p_lw.animations);
        assert!(!p_lw.visualization);
        assert!(!p_lw.transparent_window);
        assert!(!p_lw.desktop_lyric);
        assert!(!p_lw.taskbar_progress);
        assert!(!p_lw.list_covers);
        assert!(p_lw.audio_dsp);
        assert_eq!(p_lw.ui_tick_ms, 1000);
        assert!(p_lw.ui_tick_enabled);

        let fx_kept = fx_settings_for(&lw_keep_dsp, &p_lw);
        assert!(fx_kept.sound_effect_eq_enable);
        assert!(fx_kept.sound_effect_reverb_enable);
        assert!(fx_kept.sound_effect_pitch_enable);
        assert!(!fx_kept.audio_visualization);
        // Original user preference stays untouched.
        assert!(lw_keep_dsp.audio_visualization);

        // Lightweight via force_lightweight + bypass_dsp = true
        let lw_bypass = Settings {
            lightweight_mode: LightweightMode::Off,
            lightweight_bypass_dsp: true,
            ..base.clone()
        };
        let p_forced = EffectivePolicy::compute(
            &lw_bypass,
            RuntimeHints {
                window_visible: false,
                in_tray: false,
                force_lightweight: true,
            },
        );
        assert!(p_forced.lightweight);
        assert!(!p_forced.audio_dsp);
        assert!(!p_forced.ui_tick_enabled);
        let fx_bypassed = fx_settings_for(&lw_bypass, &p_forced);
        assert!(!fx_bypassed.sound_effect_eq_enable);
        assert!(!fx_bypassed.sound_effect_reverb_enable);
        assert!(!fx_bypassed.sound_effect_pitch_enable);
        assert!(!fx_bypassed.audio_visualization);
        assert!(lw_bypass.sound_effect_eq_enable);
        assert_eq!(lw_bypass.lightweight_mode, LightweightMode::Off);

        // AutoTray stays standard while visible and becomes lightweight in tray
        let auto_tray = Settings {
            lightweight_mode: LightweightMode::AutoTray,
            lightweight_keep_desktop_lyric: true,
            lightweight_evict_idle_pages: true,
            ..base.clone()
        };
        let p_visible = EffectivePolicy::compute(&auto_tray, RuntimeHints::default());
        assert!(!p_visible.lightweight);
        assert_eq!(p_visible.idle_page_evict_secs, None);
        let p_tray = EffectivePolicy::compute(
            &auto_tray,
            RuntimeHints {
                window_visible: false,
                in_tray: true,
                force_lightweight: false,
            },
        );
        assert!(p_tray.lightweight);
        assert!(p_tray.desktop_lyric);
        assert_eq!(p_tray.idle_page_evict_secs, Some(30));
    }
}

impl RuntimeSettings {
    pub fn new(mut value: Settings) -> Self {
        value.normalize();
        Self {
            value: RwLock::new(value),
        }
    }

    pub fn read(&self) -> RwLockReadGuard<'_, Settings> {
        self.value.read()
    }

    pub fn snapshot(&self) -> Settings {
        self.read().clone()
    }

    pub(crate) fn update<R>(&self, change: impl FnOnce(&mut Settings) -> R) -> R {
        let mut value = self.value.write();
        // The worker pool can recover an unwinding edit. Publish only a fully
        // completed, normalized draft so readers never see a partial edit.
        let mut draft = value.clone();
        let result = change(&mut draft);
        draft.normalize();
        *value = draft;
        result
    }

    pub(crate) fn replace(&self, mut value: Settings) {
        value.normalize();
        *self.value.write() = value;
    }
}
