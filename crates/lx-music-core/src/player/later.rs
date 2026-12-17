//! An explicit, bounded next-up queue. The original playlist and index stay intact.
use super::*;

pub const MAX_LATER: usize = 128;

impl Player {
    pub fn enqueue_later(&self, music: MusicInfo, next: bool) -> anyhow::Result<()> {
        let _control = self.control.lock();
        anyhow::ensure!(!self.closed.load(Ordering::Acquire), "播放器已关闭");
        anyhow::ensure!(!music.id.is_empty(), "歌曲标识为空");
        anyhow::ensure!(
            serde_json::to_vec(&music)?.len() <= 64 * 1024,
            "歌曲信息过大，无法加入稍后播放"
        );
        let mut queue = self.later.lock();
        let existing = queue.iter().position(|m| m.id == music.id);
        anyhow::ensure!(
            existing.is_some() || queue.len() < MAX_LATER,
            "稍后播放最多容纳 {MAX_LATER} 首，请先播放或移除部分歌曲"
        );
        if let Some(index) = existing {
            queue.remove(index);
        }
        if next {
            queue.push_front(music);
        } else {
            queue.push_back(music);
        }
        drop(queue);
        self.emit(PlayerEvent::QueueChange);
        Ok(())
    }

    /// Called only when opening the queue UI, never by the playback timer.
    pub fn later_queue(&self) -> Vec<MusicInfo> {
        self.later.lock().iter().cloned().collect()
    }

    pub fn remove_later(&self, id: &str) {
        let _control = self.control.lock();
        let mut later = self.later.lock();
        let len = later.len();
        later.retain(|music| music.id != id);
        if later.len() == len {
            return;
        }
        drop(later);
        self.emit(PlayerEvent::QueueChange);
    }

    pub fn clear_later(&self) {
        let _control = self.control.lock();
        let mut later = self.later.lock();
        if later.is_empty() {
            return;
        }
        later.clear();
        drop(later);
        self.emit(PlayerEvent::QueueChange);
    }

    pub(super) fn play_later_locked(self: &Arc<Self>) -> bool {
        loop {
            let music = self.later.lock().pop_front();
            let Some(music) = music else {
                return false;
            };
            match self.db.check_disliked(&music) {
                Ok(true) => {
                    self.emit(PlayerEvent::QueueChange);
                    continue;
                }
                Ok(false) => {}
                Err(error) => {
                    self.later.lock().push_front(music);
                    self.set_status(&format!("读取不喜欢规则失败: {error}"));
                    return true;
                }
            }
            self.temporary.store(true, Ordering::Relaxed);
            self.emit(PlayerEvent::QueueChange);
            self.load_locked(music);
            return true;
        }
    }
}
