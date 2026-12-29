//! Portable data snapshots; restoration replaces these domains in one transaction.
use super::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

pub(crate) const PLAYBACK_SESSION_KEY: &str = "playback_session_v1";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackupList {
    pub id: String,
    pub name: String,
    pub source: Option<Source>,
    #[serde(rename = "sourceListId")]
    pub source_list_id: Option<String>,
    pub list: Vec<MusicInfo>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_and_replace_exclude_other_writers_even_on_another_connection() {
        let fixture = crate::test_support::TestDb::new();
        let db = fixture.db();
        let other = Db::open(db.path().to_owned()).unwrap();
        other
            .conn
            .lock()
            .unwrap()
            .busy_timeout(std::time::Duration::ZERO)
            .unwrap();
        let empty = db.export_data_backup().unwrap();
        let song = |id: &str| MusicInfo {
            id: id.into(),
            ..Default::default()
        };
        other
            .add_musics(LIST_DEFAULT, &[song("before")], false)
            .unwrap();
        db.restore_data_backup_marked(
            &empty,
            Some("restore"),
            |previous| {
                assert_eq!(previous.lists[0].list[0].id, "before");
                let error = other
                    .add_musics(LIST_DEFAULT, &[song("during")], false)
                    .unwrap_err();
                assert_eq!(
                    error
                        .downcast_ref::<rusqlite::Error>()
                        .unwrap()
                        .sqlite_error_code(),
                    Some(rusqlite::ErrorCode::DatabaseBusy)
                );
                Ok(())
            },
            || Ok(()),
        )
        .unwrap();
        other
            .add_musics(LIST_DEFAULT, &[song("after")], false)
            .unwrap();
        assert_eq!(db.list_musics(LIST_DEFAULT).unwrap()[0].id, "after");
        assert!(db
            .restore_data_backup_marked(
                &empty,
                Some("failed"),
                |_| anyhow::bail!("snapshot failed"),
                || panic!("external write")
            )
            .is_err());
        assert!(db.contains_music(LIST_DEFAULT, "after").unwrap());
        assert_eq!(
            db.read_kv("restore_committed").unwrap().as_deref(),
            Some("restore")
        );
    }
    #[test]
    fn restore_is_atomic_and_invalidates_late_history_checkpoints() {
        let fixture = crate::test_support::TestDb::new();
        let db = fixture.db();
        let music = MusicInfo {
            id: "original".into(),
            ..Default::default()
        };
        db.create_playlist_snapshot("original", std::slice::from_ref(&music))
            .unwrap();
        db.set_lyric_offset(&music.id, 1200).unwrap();
        db.try_set_kv(
            "manual_lyric:original",
            &serde_json::to_string(&LyricInfo {
                lyric: "[00:01]test".into(),
                ..Default::default()
            })
            .unwrap(),
        )
        .unwrap();
        let pending = ListeningRecord {
            session: "old-session".into(),
            epoch: db.history_epoch(),
            music: music.clone(),
            heard_ms: 30000,
            played_at: 100,
        };
        db.record_listening(&pending).unwrap();
        let before = db.export_data_backup().unwrap();
        let mut changed = before.clone();
        changed.history.clear();
        changed.lists.retain(|l| l.name != "original");
        changed.offsets.clear();
        changed.lyrics_and_rules.clear();
        assert!(db
            .restore_data_backup_with(&changed, || anyhow::bail!("disk failure"))
            .is_err());
        assert_eq!(
            serde_json::to_value(&before).unwrap(),
            serde_json::to_value(db.export_data_backup().unwrap()).unwrap()
        );
        db.restore_data_backup_with(&changed, || Ok(())).unwrap();
        db.record_listening(&pending).unwrap();
        assert!(db.export_data_backup().unwrap().history.is_empty());
        assert_eq!(db.lyric_offset(&music.id).unwrap(), 0);
        db.restore_data_backup_with(&before, || Ok(())).unwrap();
        assert_eq!(
            serde_json::to_value(&before).unwrap(),
            serde_json::to_value(db.export_data_backup().unwrap()).unwrap()
        );
        let mut invalid = before.clone();
        invalid.offsets.insert("bad".into(), i64::MAX);
        assert!(db
            .restore_data_backup_with(&invalid, || panic!("must not touch external stores"))
            .is_err());
        assert_eq!(db.lyric_offset(&music.id).unwrap(), 1200);
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackupListening {
    pub session: String,
    pub music: MusicInfo,
    pub heard_ms: u64,
    pub played_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DatabaseBackup {
    pub lists: Vec<BackupList>,
    pub dislikes: Vec<String>,
    pub lyrics_and_rules: BTreeMap<String, String>,
    pub offsets: BTreeMap<String, i64>,
    pub history: Vec<BackupListening>,
}

fn allowed_key(key: &str) -> bool {
    key.starts_with("manual_lyric:")
        || key.starts_with("radio_route:")
        || key == "smart_playlist_rules"
}

impl DatabaseBackup {
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.lists.len() <= 10_000 && self.history.len() <= productivity::MAX_HISTORY,
            "备份条目过多"
        );
        let mut lists = HashSet::new();
        for list in &self.lists {
            anyhow::ensure!(
                !list.id.trim().is_empty() && lists.insert(&list.id),
                "歌单 ID 为空或重复"
            );
            Db::validate_list_tracks(&list.id, &list.list)?;
            let mut songs = HashSet::new();
            for music in &list.list {
                Db::stored_duration(music)?;
                anyhow::ensure!(
                    !music.id.trim().is_empty() && songs.insert(&music.id),
                    "歌曲 ID 为空或重复"
                );
            }
        }
        for builtin in [LIST_DEFAULT, LIST_LOVE, LIST_TEMP, LIST_DOWNLOAD] {
            anyhow::ensure!(
                self.lists.iter().any(|list| list.id == builtin),
                "备份缺少内置歌单"
            );
        }
        for (key, value) in &self.lyrics_and_rules {
            anyhow::ensure!(allowed_key(key), "备份包含不支持的配置项");
            if key.starts_with("manual_lyric:") {
                let _: LyricInfo = serde_json::from_str(value)?;
            }
            if key == "smart_playlist_rules" {
                let rules: Vec<smart::SmartRule> = serde_json::from_str(value)?;
                anyhow::ensure!(rules.len() <= 100, "智能歌单过多");
                for rule in rules {
                    rule.validate()?;
                }
            }
        }
        anyhow::ensure!(
            self.offsets
                .iter()
                .all(|(id, offset)| !id.is_empty() && (-600000..=600000).contains(offset)),
            "歌词偏移无效"
        );
        let mut sessions = HashSet::new();
        for record in &self.history {
            anyhow::ensure!(
                !record.session.is_empty()
                    && sessions.insert(&record.session)
                    && !record.music.id.is_empty()
                    && record.heard_ms <= i64::MAX as u64
                    && record.played_at >= 0,
                "播放历史无效"
            );
        }
        Ok(())
    }
}

impl Db {
    // The restore operation ID and session live in the same SQLite database.
    // Compare and publish in one statement, including for a late shutdown flush.
    pub(crate) fn save_playback_session(
        &self,
        operation: Option<&str>,
        raw: &str,
    ) -> anyhow::Result<bool> {
        Ok(self.conn.lock().unwrap().execute(
            "INSERT OR REPLACE INTO kv(k,v) SELECT ?1,?2
             WHERE (SELECT v FROM kv WHERE k='restore_committed') IS ?3",
            params![PLAYBACK_SESSION_KEY, raw, operation],
        )? != 0)
    }

    pub fn export_data_backup(&self) -> anyhow::Result<DatabaseBackup> {
        let mut conn = self.reader.lock().unwrap();
        let tx = conn.transaction()?;
        let backup = Self::export_data_on(&tx)?;
        tx.commit()?;
        Ok(backup)
    }

    fn export_data_on(tx: &Connection) -> anyhow::Result<DatabaseBackup> {
        let mut lists = Vec::new();
        for playlist in Self::lists_on(tx)? {
            lists.push(BackupList {
                list: Self::list_musics_on(tx, &playlist.id)?,
                id: playlist.id,
                name: playlist.name,
                source: playlist.source,
                source_list_id: playlist.source_list_id,
            });
        }
        let dislikes = Self::dislikes_on(tx)?;
        let mut kv = tx.prepare("SELECT k,v FROM kv WHERE k GLOB 'manual_lyric:*' OR k GLOB 'radio_route:*' OR k='smart_playlist_rules'")?;
        let lyrics_and_rules = kv
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut offsets_stmt = tx.prepare("SELECT id,offset_ms FROM lyric_offset")?;
        let offsets = offsets_stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut history_stmt = tx.prepare("SELECT session,music_json,heard_ms,played_at FROM listening_history ORDER BY played_at DESC,session")?;
        let history = history_stmt
            .query_map([], |r| {
                let raw: String = r.get(1)?;
                Ok(BackupListening {
                    session: r.get(0)?,
                    music: serde_json::from_str(&raw)
                        .map_err(|_| invalid_column(1, "播放历史损坏"))?,
                    heard_ms: r.get(2)?,
                    played_at: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(DatabaseBackup {
            lists,
            dislikes,
            lyrics_and_rules,
            offsets,
            history,
        })
    }

    /// The caller coordinates other stores before this transaction commits.
    /// An error from either domain leaves all SQLite tables unchanged.
    #[cfg(test)]
    pub(crate) fn restore_data_backup_with(
        &self,
        backup: &DatabaseBackup,
        other_stores: impl FnOnce() -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        self.restore_data_backup_marked(backup, None, |_| Ok(()), other_stores)?;
        self.bump();
        Ok(())
    }

    pub(crate) fn restore_data_backup_marked(
        &self,
        backup: &DatabaseBackup,
        operation: Option<&str>,
        snapshot: impl FnOnce(DatabaseBackup) -> anyhow::Result<()>,
        other_stores: impl FnOnce() -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        backup.validate()?;
        let mut conn = self.conn.lock().unwrap();
        // Reserve the writer before reading: a second process cannot commit a
        // song between the recovery snapshot and the destructive replacement.
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        snapshot(Self::export_data_on(&tx)?)?;
        tx.execute("DELETE FROM kv WHERE k=?1", [PLAYBACK_SESSION_KEY])?;
        tx.execute_batch("DELETE FROM local_file_index; UPDATE folder_epoch SET revision=revision+1;
            DELETE FROM my_list_music_info_order; DELETE FROM my_list_music_info; DELETE FROM my_list;
            DELETE FROM dislike; DELETE FROM lyric_offset; DELETE FROM listening_history;
            DELETE FROM kv WHERE k GLOB 'manual_lyric:*' OR k GLOB 'radio_route:*' OR k='smart_playlist_rules';
            UPDATE kv SET v=CAST(v AS INTEGER)+1 WHERE k='listening_history_epoch';")?;
        for (position, list) in backup.lists.iter().enumerate() {
            tx.execute("INSERT INTO my_list(id,name,source,source_list_id,position) VALUES(?1,?2,?3,?4,?5)",
                params![list.id,list.name,list.source.map(Source::id),list.source_list_id,position as i64])?;
            Self::add_musics_transaction(&tx, &list.id, &list.list, false)?;
        }
        Self::ensure_local_list(&tx)?;
        for rule in &backup.dislikes {
            tx.execute("INSERT OR IGNORE INTO dislike(rule) VALUES(?1)", [rule])?;
        }
        for (key, value) in &backup.lyrics_and_rules {
            tx.execute("INSERT INTO kv(k,v) VALUES(?1,?2)", params![key, value])?;
        }
        for (id, offset) in &backup.offsets {
            tx.execute(
                "INSERT INTO lyric_offset(id,offset_ms) VALUES(?1,?2)",
                params![id, offset],
            )?;
        }
        for record in &backup.history {
            tx.execute("INSERT INTO listening_history(session,music_id,music_json,heard_ms,played_at) VALUES(?1,?2,?3,?4,?5)",
                params![record.session, record.music.id, serde_json::to_string(&record.music)?,record.heard_ms as i64, record.played_at])?;
        }
        other_stores()?;
        if let Some(operation) = operation {
            tx.execute(
                "INSERT OR REPLACE INTO kv(k,v) VALUES('restore_committed',?1)",
                [operation],
            )?;
        }
        tx.commit()?;
        drop(conn);
        *self.dislikes.lock().unwrap() = None;
        Ok(())
    }
}
