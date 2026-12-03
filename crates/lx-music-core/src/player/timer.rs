//! One playback session's sleep timer, independent of track position and speed.
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct PlaybackTimer {
    minutes: u32,
    deadline: Option<Instant>,
}

impl PlaybackTimer {
    pub fn update(&mut self, minutes: u32, active: bool, now: Instant) {
        if self.minutes != minutes {
            self.minutes = minutes;
            self.deadline = None;
        }
        if minutes > 0 && active && self.deadline.is_none() {
            self.deadline = now.checked_add(Duration::from_secs(u64::from(minutes) * 60));
        }
    }

    pub fn armed(&self) -> bool {
        self.deadline.is_some()
    }

    pub fn expired(&self, now: Instant) -> bool {
        self.deadline.is_some_and(|deadline| now >= deadline)
    }

    pub fn reset(&mut self) {
        self.deadline = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn countdown_survives_pause_and_repeated_settings_but_rearms_after_stop() {
        let start = Instant::now();
        let mut timer = PlaybackTimer::default();
        timer.update(1, false, start);
        assert!(!timer.armed());
        timer.update(1, true, start);
        timer.update(1, false, start + Duration::from_secs(20));
        timer.update(1, true, start + Duration::from_secs(50));
        assert!(!timer.expired(start + Duration::from_secs(59)));
        assert!(timer.expired(start + Duration::from_secs(60)));
        timer.reset();
        timer.update(1, true, start + Duration::from_secs(70));
        assert!(!timer.expired(start + Duration::from_secs(80)));
        timer.update(0, true, start + Duration::from_secs(80));
        assert!(!timer.armed());
    }
}
