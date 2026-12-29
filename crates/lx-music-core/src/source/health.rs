//! Passive observations from actual URL resolutions; no probes or timers.
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct SourceHealth {
    pub key: String,
    pub attempts: u64,
    pub failures: u64,
    pub consecutive_failures: u32,
    pub latency_ms: u64,
    pub error: Option<String>,
    pub retry_after_secs: u64,
}
struct Entry {
    status: SourceHealth,
    blocked_until: Option<Instant>,
}
#[derive(Default)]
pub(super) struct HealthMonitor {
    entries: Mutex<VecDeque<Entry>>,
}
impl HealthMonitor {
    pub fn check(&self, key: &str, now: Instant) -> anyhow::Result<()> {
        if let Some(entry) = self
            .entries
            .lock()
            .iter()
            .find(|entry| entry.status.key == key)
        {
            if entry.blocked_until.is_some_and(|deadline| now < deadline) {
                anyhow::bail!("音源连续失败，暂缓 30 秒；可在音源状态中手动重试");
            }
        }
        Ok(())
    }
    pub fn record(&self, key: &str, started: Instant, error: Option<&anyhow::Error>, now: Instant) {
        let mut entries = self.entries.lock();
        let mut entry = if let Some(index) = entries.iter().position(|e| e.status.key == key) {
            entries.remove(index).unwrap()
        } else {
            Entry {
                status: SourceHealth {
                    key: key.into(),
                    attempts: 0,
                    failures: 0,
                    consecutive_failures: 0,
                    latency_ms: 0,
                    error: None,
                    retry_after_secs: 0,
                },
                blocked_until: None,
            }
        };
        entry.status.attempts = entry.status.attempts.saturating_add(1);
        entry.status.latency_ms = now
            .saturating_duration_since(started)
            .as_millis()
            .min(u64::MAX as u128) as u64;
        match error {
            Some(error) => {
                entry.status.failures = entry.status.failures.saturating_add(1);
                entry.status.consecutive_failures =
                    entry.status.consecutive_failures.saturating_add(1);
                entry.status.error = Some(
                    if error
                        .chain()
                        .any(|cause| cause.is::<std::io::Error>() || cause.is::<reqwest::Error>())
                    {
                        "网络或文件读取失败"
                    } else {
                        "播放地址解析失败"
                    }
                    .into(),
                );
                if entry.status.consecutive_failures >= 3 {
                    entry.blocked_until = now.checked_add(Duration::from_secs(30));
                }
            }
            None => {
                entry.status.consecutive_failures = 0;
                entry.status.error = None;
                entry.blocked_until = None;
            }
        }
        entries.push_front(entry);
        entries.truncate(64);
    }
    pub fn cooldown_until(&self, api: &str) -> Option<Instant> {
        let now = Instant::now();
        self.entries
            .lock()
            .iter()
            .filter(|entry| {
                entry
                    .status
                    .key
                    .rsplit_once(" / ")
                    .is_some_and(|(id, _)| id == api)
            })
            .filter_map(|entry| entry.blocked_until.filter(|until| *until > now))
            .max()
    }
    pub fn reset(&self) {
        for entry in self.entries.lock().iter_mut() {
            entry.blocked_until = None;
            entry.status.consecutive_failures = 0;
        }
    }
    pub fn snapshot(&self) -> Vec<SourceHealth> {
        let now = Instant::now();
        self.entries
            .lock()
            .iter()
            .map(|entry| {
                let mut status = entry.status.clone();
                status.retry_after_secs = entry
                    .blocked_until
                    .map(|until| until.saturating_duration_since(now).as_secs())
                    .unwrap_or(0);
                status
            })
            .collect()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cooldown_is_passive_bounded_and_retryable() {
        let monitor = HealthMonitor::default();
        let now = Instant::now();
        let error = anyhow::anyhow!("超时 https://host/audio?token=secret");
        for _ in 0..3 {
            monitor.record("source", now, Some(&error), now);
        }
        assert!(monitor.check("source", now).is_err());
        assert!(monitor
            .check("source", now + Duration::from_secs(31))
            .is_ok());
        assert!(!monitor.snapshot()[0]
            .error
            .as_ref()
            .unwrap()
            .contains("secret"));
        monitor.reset();
        assert!(monitor.check("source", now).is_ok());
        for i in 0..100 {
            monitor.record(&i.to_string(), now, None, now);
        }
        assert_eq!(monitor.snapshot().len(), 64);
    }
}
