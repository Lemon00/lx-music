use super::*;

pub const MAX_HISTORY: usize = 10_000;
pub const HISTORY_PAGE_SIZE: usize = 50;

#[derive(Clone, Debug)]
pub struct ListeningRecord {
    pub session: String,
    pub epoch: u64,
    pub music: MusicInfo,
    pub heard_ms: u64,
    pub played_at: i64,
}

#[derive(Clone, Debug)]
pub struct ListeningRow {
    pub music: MusicInfo,
    pub plays: u64,
    pub heard_ms: u64,
    pub last_played: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryOrder {
    Recent,
    MostPlayed,
}

impl Db {
    pub(super) fn init_listening_history(conn: &Connection) -> anyhow::Result<()> {
        conn.execute_batch("CREATE TABLE IF NOT EXISTS listening_history (
            session TEXT PRIMARY KEY, music_id TEXT NOT NULL, music_json TEXT NOT NULL,
            heard_ms INTEGER NOT NULL CHECK(heard_ms >= 0), played_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_listening_time ON listening_history(played_at DESC, session);
        CREATE INDEX IF NOT EXISTS idx_listening_music ON listening_history(music_id, played_at DESC);
        INSERT OR IGNORE INTO kv(k,v) VALUES ('listening_history_epoch','1');")?;
        Ok(())
    }

    pub fn history_epoch(&self) -> u64 {
        self.reader
            .lock()
            .unwrap()
            .query_row(
                "SELECT CAST(v AS INTEGER) FROM kv WHERE k='listening_history_epoch'",
                [],
                |row| row.get(0),
            )
            .unwrap_or(0)
    }

    pub fn record_listening(&self, record: &ListeningRecord) -> anyhow::Result<()> {
        let mut music = record.music.slim_for_queue();
        music.pic_url = None;
        let mut raw = serde_json::to_string(&music)?;
        anyhow::ensure!(
            !music.id.is_empty() && raw.len() <= 16 * 1024,
            "播放记录信息无效或过大"
        );
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let epoch: u64 = tx.query_row(
            "SELECT CAST(v AS INTEGER) FROM kv WHERE k='listening_history_epoch'",
            [],
            |row| row.get(0),
        )?;
        if record.epoch != epoch {
            return Ok(());
        }
        // A checkpoint queued before relinking must not restore the obsolete
        // path in history. Resolve against the library in the same transaction.
        if music.source == Source::Local {
            if let Some(path) = tx
                .query_row(
                    "SELECT file_path FROM my_list_music_info
                     WHERE id=?1 AND source='local' AND file_path IS NOT NULL
                     ORDER BY (file_path=?2) DESC, list_id LIMIT 1",
                    params![music.id, music.file_path],
                    |row| row.get::<_, String>(0),
                )
                .optional()?
            {
                music.file_path = Some(path);
                raw = serde_json::to_string(&music)?;
            }
        }
        anyhow::ensure!(raw.len() <= 16 * 1024, "播放记录信息过大");
        tx.execute("INSERT INTO listening_history(session, music_id, music_json, heard_ms, played_at)
            VALUES (?1,?2,?3,?4,?5) ON CONFLICT(session) DO UPDATE SET
            heard_ms = MAX(listening_history.heard_ms, excluded.heard_ms), music_json = excluded.music_json",
            params![record.session, music.id, raw, record.heard_ms.min(i64::MAX as u64) as i64, record.played_at])?;
        tx.execute("DELETE FROM listening_history WHERE session IN (
            SELECT session FROM listening_history ORDER BY played_at DESC, session LIMIT -1 OFFSET ?1)", [MAX_HISTORY as i64])?;
        tx.commit()?;
        Ok(())
    }

    /// Clearing invalidates pending writes and the current session's future checkpoints.
    pub fn clear_listening_history(&self) -> anyhow::Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM listening_history", [])?;
        tx.execute(
            "UPDATE kv SET v=CAST(v AS INTEGER)+1 WHERE k='listening_history_epoch'",
            [],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Counts and durations describe the retained, bounded history, not lifetime totals.
    pub fn listening_history(
        &self,
        order: HistoryOrder,
        page: u32,
    ) -> anyhow::Result<(Vec<ListeningRow>, bool)> {
        let conn = self.reader.lock().unwrap();
        let order = match order {
            HistoryOrder::Recent => "last_played DESC, music_id",
            HistoryOrder::MostPlayed => "plays DESC, last_played DESC, music_id",
        };
        let sql = format!("WITH ranked AS (
            SELECT *, ROW_NUMBER() OVER (PARTITION BY music_id ORDER BY played_at DESC, session DESC) AS n
            FROM listening_history
        ), totals AS (
            SELECT music_id, COUNT(*) AS plays, SUM(heard_ms) AS heard, MAX(played_at) AS last_played
            FROM listening_history GROUP BY music_id
        ) SELECT r.music_json, t.plays, t.heard, t.last_played FROM totals t
            JOIN ranked r ON r.music_id = t.music_id AND r.n = 1
            ORDER BY {} LIMIT 51 OFFSET ?1", order.replace("music_id", "t.music_id"));
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(
            [i64::from(page.max(1) - 1) * HISTORY_PAGE_SIZE as i64],
            |row| {
                let raw: String = row.get(0)?;
                let music =
                    serde_json::from_str(&raw).map_err(|_| invalid_column(0, "播放记录损坏"))?;
                Ok(ListeningRow {
                    music,
                    plays: row.get(1)?,
                    heard_ms: row.get(2)?,
                    last_played: row.get(3)?,
                })
            },
        )?;
        let mut rows = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        let more = rows.len() > HISTORY_PAGE_SIZE;
        rows.truncate(HISTORY_PAGE_SIZE);
        Ok((rows, more))
    }

    pub fn create_playlist_snapshot(
        &self,
        name: &str,
        songs: &[MusicInfo],
    ) -> anyhow::Result<(String, usize, usize)> {
        let name = name.trim();
        anyhow::ensure!(
            !name.is_empty() && name.chars().count() <= 128,
            "歌单名称须为 1–128 个字符"
        );
        anyhow::ensure!(
            !songs.is_empty() && songs.len() <= 10_000,
            "歌单须包含 1–10000 首歌曲"
        );
        let mut seen = std::collections::HashSet::new();
        let unique = songs
            .iter()
            .filter(|song| seen.insert(song.id.as_str()))
            .cloned()
            .collect::<Vec<_>>();
        anyhow::ensure!(
            serde_json::to_vec(&unique)?.len() <= crate::core::storage::MAX_JSON_BYTES,
            "歌单信息过大"
        );
        let id = format!("user_{}", uuid::Uuid::new_v4());
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        tx.execute("INSERT INTO my_list(id, name, position) SELECT ?1, ?2, COALESCE(MAX(position),0)+1 FROM my_list", params![id, name])?;
        Self::add_musics_transaction(&tx, &id, &unique, false)?;
        tx.commit()?;
        drop(conn);
        self.bump();
        Ok((id, unique.len(), songs.len() - unique.len()))
    }

    pub fn search_library(
        &self,
        query: &str,
        local_only: bool,
        page: u32,
    ) -> anyhow::Result<crate::core::models::MusicPage> {
        anyhow::ensure!(query.chars().count() <= 256, "关键词过长");
        self.library_page(
            query.trim(),
            local_only,
            i64::from(page.max(1) - 1) * 100,
            None,
        )
    }

    pub(crate) fn local_songs_after(
        &self,
        after: Option<(&str, &str)>,
    ) -> anyhow::Result<crate::core::models::MusicPage> {
        self.library_page("", true, 0, after)
    }

    fn library_page(
        &self,
        query: &str,
        local_only: bool,
        offset: i64,
        after: Option<(&str, &str)>,
    ) -> anyhow::Result<crate::core::models::MusicPage> {
        // Keep the partial-index predicate visible to SQLite. The cursor includes
        // the path because different copies of the same ID can span two pages.
        let scope = if local_only {
            "m.source='local' AND m.file_path IS NOT NULL"
        } else {
            "1"
        };
        let cursor = if after.is_some() {
            "AND (m.id, m.file_path) > (?1, ?2)"
        } else {
            ""
        };
        let (id, path) = after.unwrap_or_default();
        let conn = self.reader.lock().unwrap();
        let mut stmt = conn.prepare_cached(&format!("SELECT m.id, m.name, m.singer, m.album, m.source, m.interval, m.duration_ms,
            m.pic_url, m.file_path, m.song_id, m.qualitys, m.meta
            FROM my_list_music_info m WHERE {scope} {cursor}
            AND (?3='' OR instr(lower(m.name),lower(?3)) > 0 OR instr(lower(m.singer),lower(?3)) > 0 OR instr(lower(m.album),lower(?3)) > 0)
            GROUP BY m.id, m.file_path ORDER BY m.id, m.file_path LIMIT 101 OFFSET ?4"))?;
        let rows = stmt.query_map(params![id, path, query, offset], map_music)?;
        let mut songs = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        let has_more = songs.len() > 100;
        songs.truncate(100);
        Ok(crate::core::models::MusicPage { songs, has_more })
    }

    pub fn search_playlists(&self, query: &str) -> anyhow::Result<Vec<Playlist>> {
        anyhow::ensure!(query.chars().count() <= 256, "关键词过长");
        let conn = self.reader.lock().unwrap();
        let mut stmt = conn.prepare("SELECT id, name, position FROM my_list WHERE instr(lower(name),lower(?1)) > 0 ORDER BY position, id LIMIT 20")?;
        let rows = stmt.query_map([query], |r| {
            Ok(Playlist {
                id: r.get(0)?,
                name: r.get(1)?,
                position: r.get(2)?,
                source: None,
                source_list_id: None,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn relink_local_paths(
        &self,
        changes: &[(String, String, String)],
    ) -> anyhow::Result<usize> {
        self.relink_verified(changes, None, None, None)
            .map(|_| changes.len())
    }
    pub(crate) fn relink_verified(
        &self,
        changes: &[(String, String, String)],
        fingerprints: Option<&[&str]>,
        mapping: Option<(i64, &[Vec<String>])>,
        moved_root: Option<(&str, &str)>,
    ) -> anyhow::Result<i64> {
        anyhow::ensure!(changes.len() <= 500, "一次最多重新定位 500 首");
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if let Some((expected, aliases)) = mapping {
            anyhow::ensure!(
                folders::revision(&tx)? == expected && aliases.len() == changes.len(),
                "目录或曲库已更新，请重新预览"
            );
        }
        for (index, (id, old, new)) in changes.iter().enumerate() {
            // Root previews check normalized destination ownership at this epoch.
            // Manual selections must check the live transaction, including
            // destinations just claimed earlier in this batch.
            anyhow::ensure!(
                !Self::occupied(&tx, new, id, mapping.is_none())?,
                "候选文件已关联其他歌曲，请重新预览"
            );
            let aliases = mapping.map_or(&[][..], |(_, paths)| paths[index].as_slice());
            for old in std::iter::once(old).chain(aliases) {
                if let Some(fps) = fingerprints {
                    let mismatch = tx
                        .prepare_cached(
                            "SELECT 1 FROM my_list_music_info WHERE id=? AND file_path=?
                         AND source='local' AND json_extract(meta,'$.lxLocalFingerprint') IS NOT ?",
                        )?
                        .exists(params![id, old, fps[index]])?;
                    anyhow::ensure!(!mismatch, "曲库指纹已变化，请重新预览");
                }
                let changed = tx
                    .prepare_cached(
                        "UPDATE my_list_music_info SET file_path=?1
                     WHERE id=?2 AND file_path=?3 AND source='local'",
                    )?
                    .execute(params![new, id, old])?;
                anyhow::ensure!(changed > 0, "曲库已变化，请重新预览");
                tx.prepare_cached(
                    "UPDATE listening_history SET music_json=json_set(music_json,'$.file_path',?1)
                     WHERE music_id=?2 AND json_extract(music_json,'$.file_path')=?3",
                )?
                .execute(params![new, id, old])?;
                tx.prepare_cached(
                    "UPDATE kv SET v=json_set(v,'$.music.file_path',?1) WHERE k=?2 AND CASE WHEN json_valid(v)
                     THEN json_extract(v,'$.music.id')=?3 AND json_extract(v,'$.music.file_path')=?4 END"
                )?.execute(params![new, backup::PLAYBACK_SESSION_KEY, id, old])?;
            }
        }
        if let Some((old, new)) = moved_root {
            // Only switch a remembered root after a clean final batch. Do not
            // register paths from an old backup without the user's opt-in.
            if tx.execute(
                "DELETE FROM music_folders WHERE key=?",
                [super::folders::path_key(old)],
            )? > 0
            {
                tx.execute(
                    "INSERT OR IGNORE INTO music_folders(key,path) VALUES(?,?)",
                    params![super::folders::path_key(new), new],
                )?;
                tx.execute("UPDATE folder_epoch SET revision=revision+1", [])?;
            }
        }
        // Read our own epoch before releasing the writer: a peer can commit
        // immediately afterwards and must invalidate the next batch.
        let revision = folders::revision(&tx)?;
        tx.commit()?;
        drop(conn);
        if !changes.is_empty() {
            self.bump();
        }
        Ok(revision)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_cursor_deduplicates_across_lists_and_keeps_distinct_paths_at_page_boundary() {
        let fixture = crate::test_support::TestDb::new();
        let db = fixture.db();
        let songs: Vec<_> = (0..100)
            .map(|i| MusicInfo {
                id: format!("id-{i:03}"),
                name: format!("Song {i}"),
                source: Source::Local,
                file_path: Some(format!("{i}.wav")),
                ..Default::default()
            })
            .collect();
        db.add_musics(LIST_DEFAULT, &songs, false).unwrap();
        db.add_musics(LIST_LOVE, &songs[..99], false).unwrap();
        // Legacy lists may assign one ID to two paths.
        db.conn.lock().unwrap().execute("INSERT INTO my_list_music_info(id,list_id,name,singer,source,file_path) VALUES ('id-099','love','copy','','local','z.wav')", []).unwrap();
        let first = db.local_songs_after(None).unwrap();
        assert!(first.has_more);
        assert_eq!(first.songs.len(), 100);
        let last = first.songs.last().unwrap();
        assert_eq!(last.id, "id-099");
        db.remove_musics(LIST_DEFAULT, std::slice::from_ref(&last.id))
            .unwrap();
        let second = db
            .local_songs_after(Some((&last.id, last.file_path.as_deref().unwrap())))
            .unwrap();
        assert!(!second.has_more);
        assert_eq!(second.songs.len(), 1);
        assert_eq!(second.songs[0].file_path.as_deref(), Some("z.wav"));
        assert_eq!(db.search_library("COPY", true, 1).unwrap().songs.len(), 1);
    }

    #[test]
    fn pending_history_checkpoint_preserves_a_relinked_path() {
        let fixture = crate::test_support::TestDb::new();
        let db = fixture.db();
        let song = MusicInfo {
            id: "local".into(),
            source: Source::Local,
            file_path: Some("old".into()),
            ..Default::default()
        };
        db.add_musics(LIST_DEFAULT, std::slice::from_ref(&song), false)
            .unwrap();
        let mut record = ListeningRecord {
            session: "session".into(),
            epoch: db.history_epoch(),
            music: song,
            heard_ms: 30_000,
            played_at: 1,
        };
        db.record_listening(&record).unwrap();
        db.relink_local_paths(&[("local".into(), "old".into(), "new".into())])
            .unwrap();
        record.heard_ms = 40_000;
        db.record_listening(&record).unwrap();
        let rows = db.listening_history(HistoryOrder::Recent, 1).unwrap().0;
        assert_eq!(rows[0].music.file_path.as_deref(), Some("new"));
        assert_eq!((rows[0].plays, rows[0].heard_ms), (1, 40_000));
    }

    #[test]
    fn history_is_bounded_paged_and_clear_applies_across_connections() {
        let fixture = crate::test_support::TestDb::new();
        let db = fixture.db();
        let mut record = ListeningRecord {
            session: "before-clear".into(),
            epoch: db.history_epoch(),
            music: MusicInfo {
                id: "song".into(),
                ..Default::default()
            },
            heard_ms: 30_000,
            played_at: 10001,
        };
        let other = Db::open(fixture.dir.join("test.sqlite")).unwrap();
        other.clear_listening_history().unwrap();
        db.record_listening(&record).unwrap();
        assert!(db
            .listening_history(HistoryOrder::Recent, 1)
            .unwrap()
            .0
            .is_empty());
        record.epoch = db.history_epoch();
        {
            let conn = db.conn.lock().unwrap();
            conn.execute("WITH RECURSIVE numbers(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM numbers WHERE n<10000)
                INSERT INTO listening_history(session,music_id,music_json,heard_ms,played_at)
                SELECT CAST(n AS TEXT),CAST(n AS TEXT),?1,30000,n FROM numbers",[serde_json::to_string(&record.music).unwrap()]).unwrap();
        }
        db.record_listening(&record).unwrap();
        assert_eq!(
            db.reader
                .lock()
                .unwrap()
                .query_row("SELECT COUNT(*) FROM listening_history", [], |row| row
                    .get::<_, usize>(0))
                .unwrap(),
            MAX_HISTORY
        );
        assert_eq!(
            db.reader
                .lock()
                .unwrap()
                .query_row("SELECT MIN(played_at) FROM listening_history", [], |row| {
                    row.get::<_, i64>(0)
                })
                .unwrap(),
            2
        );
        let (rows, more) = db.listening_history(HistoryOrder::Recent, 1).unwrap();
        assert_eq!(rows.len(), 50);
        assert!(more);
        assert!(!db.listening_history(HistoryOrder::Recent, 200).unwrap().1);
    }
    #[test]
    fn history_upserts_sessions_and_clear_rejects_pending_writes() {
        let fixture = crate::test_support::TestDb::new();
        let db = fixture.db();
        let mut record = ListeningRecord {
            session: "a".into(),
            epoch: db.history_epoch(),
            music: MusicInfo {
                id: "song".into(),
                ..Default::default()
            },
            heard_ms: 30_000,
            played_at: 100,
        };
        db.record_listening(&record).unwrap();
        record.heard_ms = 50_000;
        db.record_listening(&record).unwrap();
        let rows = db.listening_history(HistoryOrder::Recent, 1).unwrap().0;
        assert_eq!((rows[0].plays, rows[0].heard_ms), (1, 50_000));
        record.session = "b".into();
        db.record_listening(&record).unwrap();
        assert_eq!(
            db.listening_history(HistoryOrder::MostPlayed, 1).unwrap().0[0].plays,
            2
        );
        db.clear_listening_history().unwrap();
        db.record_listening(&record).unwrap();
        assert!(db
            .listening_history(HistoryOrder::Recent, 1)
            .unwrap()
            .0
            .is_empty());
    }
    #[test]
    fn changed_fingerprint_in_one_copy_rolls_back_earlier_updates() {
        let fixture = crate::test_support::TestDb::new();
        let db = fixture.db();
        let songs = ["one", "two"].map(|id| MusicInfo {
            id: id.into(),
            source: Source::Local,
            file_path: Some(format!("old/{id}")),
            meta: Some(serde_json::json!({"lxLocalFingerprint": "original"})),
            ..Default::default()
        });
        db.add_musics(LIST_LOCAL, &songs, false).unwrap();
        let mut changed = songs[1].clone();
        changed.meta = None;
        db.add_musics(LIST_LOVE, &[changed], false).unwrap();
        let changes =
            ["one", "two"].map(|id| (id.to_owned(), format!("old/{id}"), format!("new/{id}")));
        let error = db
            .relink_verified(&changes, Some(&["original"; 2]), None, None)
            .unwrap_err();
        assert!(error.to_string().contains("指纹已变化"));
        for (before, after) in songs.iter().zip(db.list_musics(LIST_LOCAL).unwrap()) {
            assert_eq!(before.file_path, after.file_path);
        }
    }

    #[test]
    fn failed_snapshot_and_stale_relink_roll_back_whole_transaction() {
        let fixture = crate::test_support::TestDb::new();
        let db = fixture.db();
        let count = db.lists().unwrap().len();
        assert!(db
            .create_playlist_snapshot("invalid", &[MusicInfo::default()])
            .is_err());
        assert_eq!(db.lists().unwrap().len(), count);
        let song = MusicInfo {
            id: "local".into(),
            source: Source::Local,
            file_path: Some("old".into()),
            ..Default::default()
        };
        db.add_musics(LIST_DEFAULT, &[song], false).unwrap();
        assert!(db
            .relink_local_paths(&[
                ("local".into(), "old".into(), "new".into()),
                ("missing".into(), "old".into(), "new".into())
            ])
            .is_err());
        assert_eq!(
            db.list_musics(LIST_DEFAULT).unwrap()[0]
                .file_path
                .as_deref(),
            Some("old")
        );
    }
}
