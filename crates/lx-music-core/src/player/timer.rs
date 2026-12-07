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

    /// A paused sink needs only the sleep deadline; commands still wake recv.
    /// Keep polling active sinks to observe natural track completion. Once an
    /// expired timer is waiting for a loading track to end, retain the old poll
    /// interval instead of repeatedly receiving with a zero timeout.
    pub fn receive_timeout(&self, active_sink: bool, now: Instant) -> Option<Duration> {
        const PLAYBACK_POLL: Duration = Duration::from_millis(200);
        if active_sink {
            Some(PLAYBACK_POLL)
        } else {
            self.deadline.map(|deadline| {
                let remaining = deadline.saturating_duration_since(now);
                if remaining.is_zero() {
                    PLAYBACK_POLL
                } else {
                    remaining
                }
            })
        }
    }

    pub fn arm_now(&mut self, minutes: u32, active: bool, now: Instant) {
        self.minutes = minutes;
        self.deadline = (minutes > 0 && active)
            .then(|| now.checked_add(Duration::from_secs(u64::from(minutes) * 60)))
            .flatten();
    }

    pub fn remaining(&self, now: Instant) -> Option<Duration> {
        self.deadline
            .map(|deadline| deadline.saturating_duration_since(now))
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
        assert_eq!(timer.receive_timeout(false, start), None);
        timer.update(1, true, start);
        timer.update(1, false, start + Duration::from_secs(20));
        timer.update(1, true, start + Duration::from_secs(50));
        assert!(!timer.expired(start + Duration::from_secs(59)));
        assert!(timer.expired(start + Duration::from_secs(60)));
        timer.reset();
        timer.update(1, true, start + Duration::from_secs(70));
        assert!(!timer.expired(start + Duration::from_secs(80)));
        timer.update(0, true, start + Duration::from_secs(80));
        assert_eq!(timer.receive_timeout(false, start), None);
    }

    #[test]
    fn paused_timer_waits_for_deadline_without_changing_active_playback_polling() {
        let start = Instant::now();
        let mut timer = PlaybackTimer::default();
        assert_eq!(timer.receive_timeout(false, start), None);
        assert_eq!(
            timer.receive_timeout(true, start),
            Some(Duration::from_millis(200))
        );
        timer.update(30, true, start);
        let paused_at = start + Duration::from_secs(10);
        assert_eq!(
            timer.receive_timeout(false, paused_at),
            Some(Duration::from_secs(1790))
        );
        assert_eq!(
            timer.receive_timeout(true, paused_at),
            Some(Duration::from_millis(200))
        );
        assert_eq!(
            timer.receive_timeout(false, start + Duration::from_secs(1800)),
            Some(Duration::from_millis(200))
        );
        timer.update(15, false, paused_at);
        assert_eq!(timer.receive_timeout(false, paused_at), None);
        timer.update(15, true, paused_at);
        assert_eq!(
            timer.receive_timeout(false, paused_at),
            Some(Duration::from_secs(900))
        );
        timer.reset();
        assert_eq!(timer.receive_timeout(false, paused_at), None);
    }

    #[test]
    fn arm_now_resets_same_minutes_and_reports_remaining() {
        let start = Instant::now();
        let mut timer = PlaybackTimer::default();
        timer.arm_now(15, true, start);
        assert_eq!(timer.remaining(start), Some(Duration::from_secs(900)));
        let later = start + Duration::from_secs(120);
        assert_eq!(timer.remaining(later), Some(Duration::from_secs(780)));
        // Re-arming the same 15-minute preset restarts the countdown from `later`.
        timer.arm_now(15, true, later);
        assert_eq!(timer.remaining(later), Some(Duration::from_secs(900)));
        timer.arm_now(0, true, later);
        assert_eq!(timer.remaining(later), None);
    }
}
