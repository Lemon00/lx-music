//! One resumable track, saved on commands. No timer, resident worker or queue history.
use super::*;
use crate::core::db::backup::PLAYBACK_SESSION_KEY as KEY;
use serde::{Deserialize, Serialize};

const MAX_BYTES: usize = 256 * 1024;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Session {
    music: MusicInfo,
    list_id: String,
    anchor_id: Option<String>,
    temporary: bool,
    position_ms: u64,
    playing: bool,
}

#[derive(Default)]
struct Pending {
    value: Option<Option<Session>>,
    scheduled: bool,
}

pub(super) struct SessionWriter {
    db: Arc<Db>,
    pending: Mutex<Pending>,
    // None is the initial database, before its first successful restore.
    write_lock: Mutex<anyhow::Result<Option<String>>>,
}

impl SessionWriter {
    pub fn clear(self: &Arc<Self>) {
        self.save(None);
    }
    pub fn new(db: Arc<Db>) -> Arc<Self> {
        let operation = db.read_kv("restore_committed");
        Arc::new(Self {
            db,
            pending: Mutex::new(Pending::default()),
            write_lock: Mutex::new(operation),
        })
    }

    fn save(self: &Arc<Self>, session: Option<Session>) {
        let mut pending = self.pending.lock();
        pending.value = Some(session);
        if pending.scheduled {
            return;
        }
        pending.scheduled = true;
        drop(pending);
        let writer = self.clone();
        if !crate::core::worker::spawn_urgent(move || {
            if let Err(error) = writer.flush() {
                eprintln!("保存播放进度失败: {error}");
            }
        }) {
            self.pending.lock().scheduled = false;
        }
    }

    /// Serializes async writes with the final synchronous shutdown flush.
    pub fn flush(&self) -> anyhow::Result<()> {
        let write = self.write_lock.lock();
        let mut error = None;
        loop {
            let value = {
                let mut pending = self.pending.lock();
                match pending.value.take() {
                    Some(value) => value,
                    None => {
                        pending.scheduled = false;
                        break;
                    }
                }
            };
            let result = (|| {
                let raw = serde_json::to_string(&value)?;
                anyhow::ensure!(raw.len() <= MAX_BYTES, "播放记录过大，无法保存");
                let operation = write
                    .as_ref()
                    .map_err(|e| anyhow::anyhow!("读取恢复标记失败: {e}"))?;
                // A stale instance must not clear or replace the new library's session.
                self.db
                    .save_playback_session(operation.as_deref(), &raw)
                    .map(drop)
            })();
            if let Err(problem) = result {
                error = Some(problem);
            }
        }
        match error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

impl Player {
    pub(crate) fn restore_library(
        &self,
        operation: &str,
        restore: impl FnOnce() -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        let _control = self.control.lock();
        anyhow::ensure!(!self.closed.load(Ordering::Acquire), "播放器已关闭");
        self.stop_locked();
        self.history_writer.flush();
        let mut write = self.session_writer.write_lock.lock();
        restore()?;
        *write = Ok(Some(operation.to_owned()));
        self.session_writer.pending.lock().value = None;
        *self.current.lock() = None;
        *self.queue.lock() = Default::default();
        *self.queue_index.lock() = 0;
        *self.queue_list_id.lock() = LIST_DEFAULT.into();
        self.later.lock().clear();
        self.temporary.store(false, Ordering::Relaxed);
        self.played.lock().clear();
        self.meta_cache.lock().clear();
        self.consecutive_errors.store(0, Ordering::Relaxed);
        *self.active_radio.lock() = None;
        *self.radio_context.lock() = Arc::from([]);
        *self.radio_index.lock() = 0;
        *self.radio_live_title.lock() = None;
        *self.radio_routes.lock() = Default::default();
        self.lyric_request.fetch_add(1, Ordering::Relaxed);
        self.lyric_offset.store(0, Ordering::Relaxed);
        self.store_lyric(LyricInfo::default());
        self.emit_track_change();
        self.emit(PlayerEvent::QueueChange);
        Ok(())
    }

    /// Caller holds `control`; snapshot and command ordering are consistent.
    pub(super) fn save_session_locked(&self) {
        if !self.settings.read().is_save_play_time {
            return;
        }
        let session = self.current().map(|music| Session {
            music: MusicInfo {
                duration_ms: self.duration_ms(),
                ..(*music).clone()
            },
            list_id: self.queue_list_id(),
            anchor_id: self.queue.lock().get(self.index()).map(|m| m.id.clone()),
            temporary: self.temporary.load(Ordering::Relaxed),
            position_ms: self.position_ms(),
            playing: self.desired_playing.load(Ordering::Relaxed),
        });
        self.session_writer.save(session);
    }

    /// Restores identity before loading. A paused session performs no resource IO
    /// until Play, and startup never overrides an intervening manual command.
    pub fn restore_session(self: &Arc<Self>, auto_play: bool) -> anyhow::Result<bool> {
        if !self.settings.read().is_save_play_time {
            return Ok(false);
        }
        let Some(raw) = self.db.read_kv(KEY)? else {
            return Ok(false);
        };
        anyhow::ensure!(raw.len() <= MAX_BYTES, "播放记录过大");
        let Some(session) = serde_json::from_str::<Option<Session>>(&raw)? else {
            return Ok(false);
        };
        anyhow::ensure!(!session.music.id.is_empty(), "播放记录缺少歌曲标识");
        let mut songs = self.db.list_musics(&session.list_id)?;
        let wanted = if session.temporary {
            session.anchor_id.as_deref()
        } else {
            Some(session.music.id.as_str())
        };
        let index = wanted.and_then(|id| songs.iter().position(|m| m.id == id));
        // The saved song can be a search result, downloaded file, or a song removed
        // from its playlist. Never silently resume a different song at an old index.
        let (list_id, index, temporary) = match index {
            Some(index) => {
                if !session.temporary {
                    songs[index] = session.music.clone();
                }
                (session.list_id, index, session.temporary)
            }
            None => {
                songs = vec![session.music.clone()];
                (LIST_TEMP.into(), 0, false)
            }
        };
        let _control = self.control.lock();
        if self.closed.load(Ordering::Acquire)
            || self.load_gen.load(Ordering::Relaxed) != 0
            || self.external_gen.load(Ordering::Relaxed) != 0
            || self.current().is_some()
        {
            return Ok(false);
        }
        let position =
            if session.music.duration_ms > 0 && session.position_ms >= session.music.duration_ms {
                0
            } else {
                session.position_ms.min(7 * 24 * 60 * 60 * 1000)
            };
        *self.queue.lock() = songs.into();
        *self.queue_index.lock() = index;
        *self.queue_list_id.lock() = list_id;
        self.temporary.store(temporary, Ordering::Relaxed);
        *self.current.lock() = Some(Arc::new(session.music.clone()));
        self.duration_ms
            .store(session.music.duration_ms, Ordering::Relaxed);
        self.paused_at_ms.store(position, Ordering::Relaxed);
        self.load_gen.fetch_add(1, Ordering::Relaxed);
        self.set_status("已恢复播放进度，点击播放继续");
        self.emit_track_change();
        self.emit(PlayerEvent::QueueChange);
        if auto_play && session.playing {
            self.load_at_locked(session.music, position);
        }
        Ok(true)
    }
}
