//! Snapshot keys identify an occurrence, including repeated copies of one song.
//! Mutations reject stale snapshots instead of acting on shifted row indices.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueSection {
    Playlist,
    Later,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueKey {
    pub revision: u64,
    pub section: QueueSection,
    pub index: usize,
}

/// Snapshots share the song payloads. Only edited queues need a permutation;
/// a subsequent edit copies at most one usize per row held by a snapshot.
#[derive(Clone, Debug, Default)]
pub struct QueueSongs {
    base: Arc<[MusicInfo]>,
    order: Option<Arc<Vec<usize>>>,
}

impl From<Arc<[MusicInfo]>> for QueueSongs {
    fn from(base: Arc<[MusicInfo]>) -> Self {
        Self { base, order: None }
    }
}

impl From<Vec<MusicInfo>> for QueueSongs {
    fn from(songs: Vec<MusicInfo>) -> Self {
        Self::from(Arc::<[MusicInfo]>::from(songs))
    }
}

impl QueueSongs {
    pub fn len(&self) -> usize {
        self.order
            .as_ref()
            .map_or(self.base.len(), |order| order.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn get(&self, index: usize) -> Option<&MusicInfo> {
        match &self.order {
            Some(order) => self.base.get(*order.get(index)?),
            None => self.base.get(index),
        }
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = &MusicInfo> {
        (0..self.len()).map(|i| &self[i])
    }

    pub fn to_vec(&self) -> Vec<MusicInfo> {
        self.iter().cloned().collect()
    }

    pub(super) fn into_arc(self) -> Arc<[MusicInfo]> {
        if self.order.is_none() {
            self.base
        } else {
            self.to_vec().into()
        }
    }

    fn edit_order(&mut self) -> &mut Vec<usize> {
        Arc::make_mut(
            self.order
                .get_or_insert_with(|| Arc::new((0..self.base.len()).collect())),
        )
    }
}

impl std::ops::Index<usize> for QueueSongs {
    type Output = MusicInfo;
    fn index(&self, index: usize) -> &MusicInfo {
        self.get(index).expect("queue index out of range")
    }
}

#[derive(Clone, Debug)]
pub struct QueueSnapshot {
    pub revision: u64,
    pub songs: QueueSongs,
    pub later: Vec<MusicInfo>,
    pub index: usize,
    pub temporary: bool,
}

impl QueueSnapshot {
    pub fn key(&self, section: QueueSection, index: usize) -> QueueKey {
        QueueKey {
            revision: self.revision,
            section,
            index,
        }
    }
}

impl Player {
    /// Reserve a delayed external command before startup restoration can run.
    pub(crate) fn reserve_external_play(&self) -> u64 {
        let _control = self.control.lock();
        self.external_gen.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub(crate) fn cancel_external_play(&self) {
        let _control = self.control.lock();
        if self.external_gen.load(Ordering::Relaxed) != 0 {
            self.external_gen.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(crate) fn external_play_is_current(&self, generation: u64) -> bool {
        !self.closed.load(Ordering::Acquire)
            && self.external_gen.load(Ordering::Relaxed) == generation
    }

    pub(crate) fn play_external_if_current(
        self: &Arc<Self>,
        generation: u64,
        music: MusicInfo,
    ) -> bool {
        let _control = self.control.lock();
        if !self.external_play_is_current(generation) {
            return false;
        }
        self.play_music_locked(music);
        true
    }

    pub fn current_request(&self) -> Option<(MusicInfo, u64)> {
        let _control = self.control.lock();
        self.current()
            .map(|music| ((*music).clone(), self.load_gen.load(Ordering::Relaxed)))
    }

    pub fn is_current_request(&self, expected: &str, generation: u64) -> bool {
        !self.closed.load(Ordering::Acquire)
            && self.current_id_eq(expected)
            && self.load_gen.load(Ordering::Relaxed) == generation
    }

    pub fn retry_current(self: &Arc<Self>) -> anyhow::Result<()> {
        let _control = self.control.lock();
        if let Some(station) = self.current_radio() {
            self.consecutive_errors.store(0, Ordering::Relaxed);
            self.load_radio_locked((*station).clone());
            return Ok(());
        }
        let music = self
            .current()
            .ok_or_else(|| anyhow::anyhow!("请先选择歌曲"))?;
        self.consecutive_errors.store(0, Ordering::Relaxed);
        self.load_at_locked((*music).clone(), self.position_ms());
        Ok(())
    }

    pub fn replace_current_if(
        self: &Arc<Self>,
        expected: &str,
        generation: u64,
        music: MusicInfo,
    ) -> anyhow::Result<()> {
        let _control = self.control.lock();
        anyhow::ensure!(
            self.is_current_request(expected, generation),
            "歌曲已切换，请重新查找候选"
        );
        self.replace_current_locked(music);
        Ok(())
    }

    pub fn refresh_local_paths(&self, changes: &[(String, String, String)]) {
        use crate::core::db::folders::path_key;
        // Only normalize paths for affected IDs, even in a large queue.
        let mut paths = HashMap::<_, HashMap<_, _>>::new();
        for (id, old, new) in changes {
            paths
                .entry(id.as_str())
                .or_default()
                .insert(path_key(old), new);
        }
        let lookup = |song: &MusicInfo| {
            paths
                .get(song.id.as_str())?
                .get(&path_key(song.file_path.as_deref()?))
                .copied()
        };
        let update = |song: &mut MusicInfo| {
            if let Some(new) = lookup(song) {
                song.file_path = Some(new.clone());
            }
        };
        let _control = self.control.lock();
        {
            let mut queue = self.queue.lock();
            if queue.iter().any(|song| lookup(song).is_some()) {
                for song in Arc::make_mut(&mut queue.base) {
                    update(song);
                }
            }
        }
        for song in self.later.lock().iter_mut() {
            update(song);
        }
        if let Some(music) = self.current.lock().as_mut() {
            update(Arc::make_mut(music));
        }
        self.emit(PlayerEvent::QueueChange);
        self.save_session_locked();
    }

    pub fn queue_snapshot(&self) -> QueueSnapshot {
        let _control = self.control.lock();
        QueueSnapshot {
            revision: self.queue_revision.load(Ordering::Relaxed),
            songs: self.queue.lock().clone(),
            later: self.later_queue(),
            index: self.index(),
            temporary: self.temporary.load(Ordering::Relaxed),
        }
    }

    fn validate_queue_key(&self, key: QueueKey) -> anyhow::Result<()> {
        anyhow::ensure!(!self.closed.load(Ordering::Acquire), "播放器已关闭");
        anyhow::ensure!(
            key.revision == self.queue_revision.load(Ordering::Relaxed),
            "队列已变化，请重新选择"
        );
        let len = match key.section {
            QueueSection::Playlist => self.queue_len(),
            QueueSection::Later => self.later.lock().len(),
        };
        anyhow::ensure!(key.index < len, "队列项已不存在");
        Ok(())
    }

    pub fn move_queue_item(&self, key: QueueKey, destination: usize) -> anyhow::Result<()> {
        let _control = self.control.lock();
        self.validate_queue_key(key)?;
        if key.index == destination {
            return Ok(());
        }
        match key.section {
            QueueSection::Later => {
                let mut queue = self.later.lock();
                anyhow::ensure!(destination < queue.len(), "目标位置超出队列");
                let song = queue.remove(key.index).unwrap();
                queue.insert(destination, song);
            }
            QueueSection::Playlist => {
                let mut queue = self.queue.lock();
                anyhow::ensure!(destination < queue.len(), "目标位置超出队列");
                let order = queue.edit_order();
                let slot = order.remove(key.index);
                order.insert(destination, slot);
                let mut current = self.queue_index.lock();
                *current = moved_index(*current, key.index, destination);
                for index in self.played.lock().iter_mut() {
                    *index = moved_index(*index, key.index, destination);
                }
            }
        }
        self.emit(PlayerEvent::QueueChange);
        self.save_session_locked();
        Ok(())
    }

    pub fn queue_item_next(&self, key: QueueKey) -> anyhow::Result<()> {
        let _control = self.control.lock();
        self.validate_queue_key(key)?;
        let mut later = self.later.lock();
        let music = match key.section {
            QueueSection::Later => later.remove(key.index).unwrap(),
            QueueSection::Playlist => {
                anyhow::ensure!(later.len() < later::MAX_LATER, "稍后播放队列已满");
                let music = self.enrich_meta(self.queue.lock()[key.index].clone())?;
                anyhow::ensure!(
                    !music.id.is_empty() && serde_json::to_vec(&music)?.len() <= 64 * 1024,
                    "歌曲信息无效或过大，无法加入稍后播放"
                );
                music
            }
        };
        later.push_front(music);
        drop(later);
        self.emit(PlayerEvent::QueueChange);
        Ok(())
    }

    pub fn remove_queue_item(&self, key: QueueKey) -> anyhow::Result<()> {
        let _control = self.control.lock();
        self.validate_queue_key(key)?;
        match key.section {
            QueueSection::Later => {
                self.later.lock().remove(key.index);
            }
            QueueSection::Playlist => {
                let current = self.index();
                // Keep the current anchor while it is sounding or while an
                // inserted track is using it. Removing other rows never reloads audio.
                anyhow::ensure!(key.index != current, "当前播放位置请在切歌后移除");
                self.queue.lock().edit_order().remove(key.index);
                if key.index < current {
                    *self.queue_index.lock() -= 1;
                }
                let mut played = self.played.lock();
                played.retain(|index| *index != key.index);
                for index in played.iter_mut() {
                    if *index > key.index {
                        *index -= 1;
                    }
                }
            }
        }
        self.emit(PlayerEvent::QueueChange);
        self.save_session_locked();
        Ok(())
    }

    pub fn play_queue_item(self: &Arc<Self>, key: QueueKey) -> anyhow::Result<()> {
        let _control = self.control.lock();
        self.validate_queue_key(key)?;
        match key.section {
            QueueSection::Playlist => self.play_index_locked(key.index),
            QueueSection::Later => {
                let song = self.later.lock().remove(key.index).unwrap();
                self.temporary.store(true, Ordering::Relaxed);
                self.emit(PlayerEvent::QueueChange);
                self.load_locked(song);
            }
        }
        Ok(())
    }

    pub fn save_queue_as_playlist(
        &self,
        name: &str,
        section: QueueSection,
    ) -> anyhow::Result<(String, usize, usize)> {
        let queue = {
            let _control = self.control.lock();
            let queue = match section {
                QueueSection::Playlist => self.queue.lock().clone(),
                QueueSection::Later => self.later_queue().into(),
            };
            anyhow::ensure!(queue.len() <= 10_000, "一次最多保存 10000 首");
            queue
        };
        let songs = queue
            .iter()
            .cloned()
            .map(|song| self.enrich_meta(song))
            .collect::<anyhow::Result<Vec<_>>>()?;
        self.db.create_playlist_snapshot(name, &songs)
    }
}

fn moved_index(index: usize, from: usize, to: usize) -> usize {
    if index == from {
        to
    } else if from < index && index <= to {
        index - 1
    } else if to <= index && index < from {
        index + 1
    } else {
        index
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_updates_equivalent_queue_paths_only_for_the_matching_song() {
        let fixture = crate::test_support::TestDb::new();
        let player = super::super::tests::player(&fixture);
        let song = |id: &str, path: &str| MusicInfo {
            id: id.into(),
            file_path: Some(path.into()),
            ..Default::default()
        };
        let alias = song("one", r"\\?\D:\.\Music\\Song.wav");
        *player.current.lock() = Some(Arc::new(alias.clone()));
        player.later.lock().push_back(alias.clone());
        *player.queue.lock() = vec![
            alias,
            song("other", "D:/music/song.wav"),
            song("one", "D:/backup/song.wav"),
        ]
        .into();
        player.refresh_local_paths(&[(
            "one".into(),
            "D:/music/song.wav".into(),
            "E:/Song.wav".into(),
        )]);
        let queue = player.queue_snapshot();
        assert_eq!(queue.songs[0].file_path.as_deref(), Some("E:/Song.wav"));
        assert_eq!(queue.later[0].file_path.as_deref(), Some("E:/Song.wav"));
        assert_eq!(
            player.current().unwrap().file_path.as_deref(),
            Some("E:/Song.wav")
        );
        assert_eq!(
            queue.songs[1].file_path.as_deref(),
            Some("D:/music/song.wav")
        );
        assert_eq!(
            queue.songs[2].file_path.as_deref(),
            Some("D:/backup/song.wav")
        );
    }

    #[test]
    fn non_structural_events_keep_queue_keys_and_edits_share_payloads() {
        let fixture = crate::test_support::TestDb::new();
        let player = super::super::tests::player(&fixture);
        let song = |id: &str| MusicInfo {
            id: id.into(),
            ..Default::default()
        };
        *player.current.lock() = Some(Arc::new(song("first")));
        *player.queue.lock() = vec![song("first"), song("second"), song("third")].into();
        let before = player.queue_snapshot();
        let key = before.key(QueueSection::Playlist, 2);
        player.apply_lyric_if_current("first", Default::default());
        player.adjust_lyric_offset("first", Some(100)).unwrap();
        player.set_mode(PlayMode::Random);
        player.clear_later();
        player.move_queue_item(key, 1).unwrap();
        let moved = player.queue_snapshot();
        assert!(std::ptr::eq(&before.songs[2], &moved.songs[1]));
        assert!(player.remove_queue_item(key).is_err());
        player
            .remove_queue_item(moved.key(QueueSection::Playlist, 1))
            .unwrap();
        let after = player.queue_snapshot();
        assert!(std::ptr::eq(&before.songs[1], &after.songs[1]));
        assert_eq!(moved.songs[1].id, "third");
        assert_eq!(player.queue()[1].id, "second");
    }

    #[test]
    fn oversized_next_item_leaves_both_queues_unchanged() {
        let fixture = crate::test_support::TestDb::new();
        let player = super::super::tests::player(&fixture);
        *player.queue.lock() = vec![MusicInfo {
            id: "large".into(),
            name: "x".repeat(64 * 1024),
            ..Default::default()
        }]
        .into();
        let before = player.queue_snapshot();
        assert!(player
            .queue_item_next(before.key(QueueSection::Playlist, 0))
            .is_err());
        let after = player.queue_snapshot();
        assert!(after.later.is_empty());
        assert_eq!(after.songs[0].id, "large");
        assert_eq!(after.revision, before.revision);
    }

    #[test]
    fn source_candidate_cannot_replace_another_track() {
        let fixture = crate::test_support::TestDb::new();
        let player = super::super::tests::player(&fixture);
        let song = |id: &str| MusicInfo {
            id: id.into(),
            ..Default::default()
        };
        *player.current.lock() = Some(Arc::new(song("first")));
        let (first, generation) = player.current_request().unwrap();
        assert!(player.is_current_request(&first.id, generation));
        *player.current.lock() = Some(Arc::new(song("second")));
        assert!(!player.is_current_request(&first.id, generation));
        assert!(player
            .replace_current_if(&first.id, generation, song("other"))
            .is_err());
        assert!(player.current_id_eq("second"));
    }

    #[test]
    fn candidate_from_an_earlier_play_of_the_same_song_is_rejected() {
        let fixture = crate::test_support::TestDb::new();
        let player = super::super::tests::player(&fixture);
        *player.current.lock() = Some(Arc::new(MusicInfo {
            id: "same".into(),
            ..Default::default()
        }));
        let (_, generation) = player.current_request().unwrap();
        player.load_gen.fetch_add(1, Ordering::Relaxed);
        assert!(player
            .replace_current_if(
                "same",
                generation,
                MusicInfo {
                    id: "replacement".into(),
                    ..Default::default()
                },
            )
            .is_err());
        assert!(player.current_id_eq("same"));
    }

    #[test]
    fn reorder_keeps_the_playing_occurrence_and_rejects_stale_rows() {
        let fixture = crate::test_support::TestDb::new();
        let player = super::super::tests::player(&fixture);
        let song = |id: &str| MusicInfo {
            id: id.into(),
            name: id.into(),
            ..Default::default()
        };
        *player.queue.lock() = vec![song("same"), song("b"), song("same")].into();
        *player.queue_index.lock() = 2;
        let snapshot = player.queue_snapshot();
        player
            .move_queue_item(snapshot.key(QueueSection::Playlist, 0), 2)
            .unwrap();
        assert_eq!(player.index(), 1);
        assert_eq!(player.queue()[1].id, "same");
        assert!(player
            .remove_queue_item(snapshot.key(QueueSection::Playlist, 1))
            .is_err());
        let snapshot = player.queue_snapshot();
        player
            .remove_queue_item(snapshot.key(QueueSection::Playlist, 2))
            .unwrap();
        assert_eq!(player.queue_len(), 2);
        assert_eq!(player.index(), 1);
    }

    #[test]
    fn later_duplicates_are_independent_and_saved_playlist_reports_merging() {
        let fixture = crate::test_support::TestDb::new();
        let player = super::super::tests::player(&fixture);
        let song = MusicInfo {
            id: "same".into(),
            name: "same".into(),
            ..Default::default()
        };
        *player.queue.lock() = vec![song].into();
        for _ in 0..2 {
            let snapshot = player.queue_snapshot();
            player
                .queue_item_next(snapshot.key(QueueSection::Playlist, 0))
                .unwrap();
        }
        assert_eq!(player.later_queue().len(), 2);
        let (id, count, merged) = player
            .save_queue_as_playlist("队列", QueueSection::Later)
            .unwrap();
        assert_eq!((count, merged), (1, 1));
        assert_eq!(fixture.db().list_musics(&id).unwrap().len(), 1);
        let snapshot = player.queue_snapshot();
        player
            .remove_queue_item(snapshot.key(QueueSection::Later, 1))
            .unwrap();
        assert_eq!(player.later_queue().len(), 1);
    }
}
