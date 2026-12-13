//! Listening time follows decoder readiness and playback transitions, never seeks.
//! Checkpoints use the existing audio loop and a bounded, coalescing worker.
use super::*;
use crate::core::db::ListeningRecord;

#[derive(Default)]
pub(super) struct ListeningSession {
    record: Option<ListeningRecord>,
    since: Option<Instant>,
    qualified: bool,
}

impl ListeningSession {
    pub fn begin(&mut self, music: &MusicInfo, epoch: u64, playing: bool, now: Instant) {
        self.record = Some(ListeningRecord {
            session: uuid::Uuid::new_v4().to_string(),
            epoch,
            music: music.slim_for_queue(),
            played_at: crate::core::models::now_ms() as i64,
            heard_ms: 0,
        });
        self.since = playing.then_some(now);
        self.qualified = false;
    }
    pub fn resume(&mut self, now: Instant) {
        if self.record.is_some() && self.since.is_none() {
            self.since = Some(now);
        }
    }
    pub fn checkpoint(
        &mut self,
        now: Instant,
        pause: bool,
        force: bool,
    ) -> Option<ListeningRecord> {
        let record = self.record.as_mut()?;
        if let Some(since) = self.since {
            record.heard_ms = record.heard_ms.saturating_add(
                now.saturating_duration_since(since)
                    .as_millis()
                    .min(u64::MAX as u128) as u64,
            );
            self.since = (!pause).then_some(now);
        }
        let threshold = if record.music.duration_ms > 0 {
            (record.music.duration_ms / 2).clamp(1, 30_000)
        } else {
            30_000
        };
        let eligible = record.heard_ms >= threshold;
        let publish = eligible && (!self.qualified || force);
        self.qualified |= eligible;
        publish.then(|| record.clone())
    }
    pub fn finish(&mut self, now: Instant) -> Option<ListeningRecord> {
        let record = self.checkpoint(now, true, true);
        self.record = None;
        self.since = None;
        record
    }
}

#[derive(Default)]
struct Pending {
    records: VecDeque<ListeningRecord>,
    scheduled: bool,
}

pub(super) struct HistoryWriter {
    db: Arc<Db>,
    pending: Mutex<Pending>,
    writing: Mutex<()>,
}
impl HistoryWriter {
    pub fn new(db: Arc<Db>) -> Arc<Self> {
        Arc::new(Self {
            db,
            pending: Mutex::new(Pending::default()),
            writing: Mutex::new(()),
        })
    }
    pub fn save(self: &Arc<Self>, record: Option<ListeningRecord>) {
        let Some(record) = record else {
            return;
        };
        let mut pending = self.pending.lock();
        if let Some(old) = pending
            .records
            .iter_mut()
            .find(|old| old.session == record.session)
        {
            *old = record;
        } else {
            if pending.records.len() >= 64 {
                pending.records.pop_front();
                eprintln!("播放记录写入拥堵：丢弃最早待写记录");
            }
            pending.records.push_back(record);
        }
        if pending.scheduled {
            return;
        }
        pending.scheduled = true;
        drop(pending);
        let writer = self.clone();
        if !crate::core::worker::spawn_work(move || writer.flush()) {
            self.pending.lock().scheduled = false;
        }
    }
    pub fn flush(&self) {
        let _writing = self.writing.lock();
        loop {
            let record = {
                let mut pending = self.pending.lock();
                match pending.records.pop_front() {
                    Some(record) => record,
                    None => {
                        pending.scheduled = false;
                        return;
                    }
                }
            };
            if let Err(error) = self.db.record_listening(&record) {
                eprintln!("保存播放统计失败: {error}");
            }
        }
    }
}

impl Player {
    pub fn flush_listening_history(&self) {
        {
            let _control = self.control.lock();
            self.history_writer.save(
                self.listening
                    .lock()
                    .checkpoint(Instant::now(), false, true),
            );
        }
        self.history_writer.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pause_and_seek_do_not_inflate_listening_or_count_a_session_twice() {
        let now = Instant::now();
        let mut session = ListeningSession::default();
        let song = MusicInfo {
            id: "one".into(),
            duration_ms: 120_000,
            ..Default::default()
        };
        session.begin(&song, 1, false, now); // Loading/paused time does not count.
        assert!(session
            .checkpoint(now + Duration::from_secs(100), true, true)
            .is_none());
        session.resume(now + Duration::from_secs(100));
        assert!(session
            .checkpoint(now + Duration::from_secs(110), true, true)
            .is_none());
        session.resume(now + Duration::from_secs(200));
        let first = session
            .checkpoint(now + Duration::from_secs(220), false, false)
            .unwrap();
        assert_eq!(first.heard_ms, 30_000);
        assert!(session
            .checkpoint(now + Duration::from_secs(221), false, false)
            .is_none());
        let final_record = session.finish(now + Duration::from_secs(225)).unwrap();
        assert_eq!(first.session, final_record.session);
        assert_eq!(final_record.heard_ms, 35_000);
    }
}
