use super::*;
use rodio::cpal::traits::{DeviceTrait, HostTrait};

impl Player {
    /// Names are CPAL's portable identifiers. An empty selection follows the system default.
    pub fn output_devices() -> anyhow::Result<Vec<String>> {
        let mut names: Vec<_> = rodio::cpal::default_host()
            .output_devices()?
            .filter_map(|device| device.name().ok())
            .collect();
        names.sort();
        names.dedup();
        Ok(names)
    }

    pub(super) fn apply_output_settings(
        self: &Arc<Self>,
        settings: &crate::core::settings::Settings,
    ) {
        let next = (settings.output_device.clone(), settings.replay_gain);
        let _control = self.control.lock();
        let device_changed = {
            let mut previous = self.output_config.lock();
            if *previous == next {
                return;
            }
            let changed = previous.0 != next.0;
            *previous = next;
            changed
        };
        if !device_changed
            && self
                .current()
                .is_none_or(|music| music.source != crate::core::models::Source::Local)
        {
            return;
        }
        self.reopen_output_locked();
    }

    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub(super) fn default_output_changed(self: &Arc<Self>, generation: u64) {
        let _control = self.control.lock();
        if self.load_gen.load(Ordering::Relaxed) != generation
            || !self.output_config.lock().0.is_empty()
        {
            return;
        }
        self.reopen_output_locked();
    }

    fn reopen_output_locked(self: &Arc<Self>) {
        let playing = self.desired_playing.load(Ordering::Relaxed);
        let active = self.is_loaded() || self.is_loading();
        let position = self.position_ms();
        self.send_audio(AudioCmd::ResetOutput);
        self.diagnose("音频输出", "输出设备或音量标准化设置已更新");
        if !active {
            return;
        }
        if let Some(station) = self.current_radio() {
            if playing {
                self.load_radio_locked((*station).clone());
            }
        } else if let Some(music) = self.current() {
            self.load_at_locked((*music).clone(), position);
            // The worker must acquire control before handing audio to the device.
            // Preserve user intent before releasing that lock.
            if self.is_loading() {
                self.desired_playing.store(playing, Ordering::Relaxed);
            }
            self.save_session_locked();
        }
    }

    pub(super) fn output_failed(&self, generation: u64) {
        let _control = self.control.lock();
        if self.load_gen.load(Ordering::Relaxed) != generation {
            return;
        }
        let position = self.position_ms();
        let duration = self.duration_ms.load(Ordering::Relaxed);
        self.halt_audio_locked();
        self.duration_ms.store(duration, Ordering::Relaxed);
        self.paused_at_ms.store(position, Ordering::Relaxed);
        self.diagnose_failure("音频输出设备已断开");
        self.set_status("音频设备已断开，请选择输出设备后按播放重试");
        self.emit(PlayerEvent::Pause);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disconnect_preserves_position_and_does_not_autoskip_or_accept_stale_errors() {
        let db = crate::test_support::TestDb::new();
        let player = super::super::tests::player(&db);
        player.paused_at_ms.store(42_000, Ordering::Relaxed);
        player.loaded.store(true, Ordering::Relaxed);
        player.desired_playing.store(true, Ordering::Relaxed);
        let generation = player.load_gen.load(Ordering::Relaxed);
        player.output_failed(generation + 1);
        assert!(player.is_loaded());
        player.output_failed(generation);
        assert!(!player.is_loaded());
        assert!(!player.desired_playing.load(Ordering::Relaxed));
        assert_eq!(player.position_ms(), 42_000);
        assert!(player.load_error.lock().is_none());
    }
}
