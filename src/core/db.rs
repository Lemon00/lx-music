use crate::core::models::{
    DownloadStatus, DownloadTask, LyricInfo, MusicInfo, Playlist, Quality, Source, LIST_DEFAULT,
    LIST_DOWNLOAD, LIST_LOVE, LIST_TEMP,
};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

pub struct Db {
    /// Writer connection (schema + mutations).
    conn: Mutex<Connection>,
    /// Separate reader so list refreshes are not blocked by a long write under WAL.
    reader: Mutex<Connection>,
    /// Library / playlist mutations (favorites, lists, …).
    revision: AtomicU64,
    /// Download-queue mutations only — kept apart so a favorite cannot reload downloads.
    download_revision: AtomicU64,
    dislikes: Mutex<Option<Vec<String>>>,
}

impl Db {
    pub fn open(path: PathBuf) -> anyhow::Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let open_pragmas = "
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;
            PRAGMA cache_size = -1024;
            PRAGMA mmap_size = 0;
            PRAGMA temp_store = FILE;
            PRAGMA synchronous = NORMAL;
        ";
        let mut conn = Connection::open(&path)?;
        conn.execute_batch(open_pragmas)?;
        let reader = Connection::open(&path)?;
        reader.execute_batch(open_pragmas)?;
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS my_list (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                source TEXT,
                source_list_id TEXT,
                position INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS my_list_music_info (
                id TEXT NOT NULL,
                list_id TEXT NOT NULL,
                name TEXT NOT NULL,
                singer TEXT NOT NULL,
                album TEXT NOT NULL DEFAULT '',
                source TEXT NOT NULL,
                interval TEXT,
                duration_ms INTEGER NOT NULL DEFAULT 0,
                pic_url TEXT,
                file_path TEXT,
                song_id TEXT,
                qualitys TEXT NOT NULL DEFAULT '[]',
                UNIQUE(id, list_id)
            );
            CREATE TABLE IF NOT EXISTS my_list_music_info_order (
                list_id TEXT NOT NULL,
                music_info_id TEXT NOT NULL,
                ord INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS lyric (
                id TEXT PRIMARY KEY,
                lyric TEXT NOT NULL,
                tlyric TEXT,
                rlyric TEXT,
                lxlyric TEXT
            );
            CREATE TABLE IF NOT EXISTS music_url (
                id TEXT PRIMARY KEY,
                url TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS download_list (
                id TEXT PRIMARY KEY,
                status TEXT NOT NULL,
                status_text TEXT NOT NULL,
                downloaded INTEGER NOT NULL,
                total INTEGER NOT NULL,
                quality TEXT NOT NULL,
                save_path TEXT NOT NULL,
                music_json TEXT NOT NULL,
                music_id TEXT NOT NULL DEFAULT ''
            );
            CREATE TABLE IF NOT EXISTS kv (
                k TEXT PRIMARY KEY,
                v TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS search_history (
                keyword TEXT PRIMARY KEY,
                ts INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS dislike (
                rule TEXT PRIMARY KEY
            );
            ",
        )?;
        // Added after the first release; ignore the error when it already exists.
        let _ = conn.execute("ALTER TABLE my_list_music_info ADD COLUMN meta TEXT", []);
        let _ = conn.execute(
            "ALTER TABLE download_list ADD COLUMN music_id TEXT NOT NULL DEFAULT ''",
            [],
        );
        Self::backfill_download_music_ids(&conn);
        Self::migrate_music_order(&mut conn);
        let db = Self {
            conn: Mutex::new(conn),
            reader: Mutex::new(reader),
            revision: AtomicU64::new(1),
            download_revision: AtomicU64::new(1),
            dislikes: Mutex::new(None),
        };
        db.ensure_builtin_lists()?;
        Ok(db)
    }

    /// Older rows only carry the song inside `music_json`; backfill the indexed
    /// id so song rows can look up completion without deserializing every task.
    fn backfill_download_music_ids(conn: &Connection) {
        let rows: Vec<(String, String)> = conn
            .prepare("SELECT id, music_json FROM download_list WHERE music_id = ''")
            .and_then(|mut stmt| {
                stmt.query_map([], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .map(|rows| rows.filter_map(|r| r.ok()).collect())
            })
            .unwrap_or_default();
        for (id, raw) in rows {
            if let Ok(music) = serde_json::from_str::<MusicInfo>(&raw) {
                let _ = conn.execute(
                    "UPDATE download_list SET music_id = ?1 WHERE id = ?2",
                    params![music.id, id],
                );
            }
        }
    }

    /// One-time repair for legacy order rows.
    ///
    /// The old `add_musics` used `MIN(ord)` for both prepend and append, so a
    /// later batch collided with existing positions. The order table also had
    /// no uniqueness, so re-importing a song appended a second order row and
    /// `list_musics` returned that song twice. This keeps the earliest row,
    /// renumbers each list into a stable 1..N sequence, then adds the unique
    /// index that makes the existing `INSERT OR REPLACE` a real upsert.
    fn migrate_music_order(conn: &mut Connection) {
        const INDEX_SQL: &str = "CREATE UNIQUE INDEX IF NOT EXISTS idx_list_music_order \
                                 ON my_list_music_info_order (list_id, music_info_id);";
        let migrated = conn
            .query_row("SELECT 1 FROM kv WHERE k = 'order_migration_v2'", [], |_| Ok(()))
            .is_ok();
        if migrated {
            let _ = conn.execute_batch(INDEX_SQL);
            return;
        }
        let tx = match conn.transaction() {
            Ok(tx) => tx,
            Err(e) => {
                eprintln!("db: music order migration could not start: {e}");
                return;
            }
        };
        let result = tx.execute_batch(
            "
            DELETE FROM my_list_music_info_order
             WHERE rowid NOT IN (
                   SELECT MIN(rowid) FROM my_list_music_info_order
                    GROUP BY list_id, music_info_id);
            CREATE TEMP TABLE _lx_order_fix (rid INTEGER PRIMARY KEY, ord INTEGER NOT NULL);
            INSERT INTO _lx_order_fix (rid, ord)
                 SELECT a.rowid,
                        1 + (SELECT COUNT(*) FROM my_list_music_info_order b
                              WHERE b.list_id = a.list_id
                                AND (b.ord < a.ord
                                     OR (b.ord = a.ord AND b.music_info_id < a.music_info_id)))
                   FROM my_list_music_info_order a;
            UPDATE my_list_music_info_order
               SET ord = (SELECT f.ord FROM _lx_order_fix f
                           WHERE f.rid = my_list_music_info_order.rowid)
             WHERE EXISTS (SELECT 1 FROM _lx_order_fix f
                            WHERE f.rid = my_list_music_info_order.rowid);
            DROP TABLE _lx_order_fix;
            CREATE UNIQUE INDEX IF NOT EXISTS idx_list_music_order
                ON my_list_music_info_order (list_id, music_info_id);
            INSERT OR REPLACE INTO kv (k, v) VALUES ('order_migration_v2', '1');
            ",
        );
        match result {
            Ok(()) => {
                if let Err(e) = tx.commit() {
                    eprintln!("db: music order migration commit failed: {e}");
                }
            }
            Err(e) => eprintln!("db: music order migration failed: {e}"),
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    pub fn download_revision(&self) -> u64 {
        self.download_revision.load(Ordering::Relaxed)
    }

    /// Library / playlist mutations that the visible page must reload.
    fn bump(&self) {
        self.revision.fetch_add(1, Ordering::Relaxed);
        crate::ui::bus::emit(crate::ui::bus::UiWake::Data);
    }

    /// Download-list mutations — only the Download page / worker care.
    fn bump_download(&self) {
        self.download_revision.fetch_add(1, Ordering::Relaxed);
        crate::ui::bus::emit(crate::ui::bus::UiWake::Download);
    }

    fn ensure_builtin_lists(&self) -> anyhow::Result<()> {
        let conn = self.conn.lock().unwrap();
        let builtins = [
            (LIST_DEFAULT, "试听列表", 0),
            (LIST_LOVE, "我的收藏", 1),
            (LIST_TEMP, "临时列表", 2),
            (LIST_DOWNLOAD, "下载", 3),
        ];
        for (id, name, pos) in builtins {
            conn.execute(
                "INSERT OR IGNORE INTO my_list (id, name, position) VALUES (?1, ?2, ?3)",
                params![id, name, pos],
            )?;
        }
        Ok(())
    }

    pub fn lists(&self) -> anyhow::Result<Vec<Playlist>> {
        let conn = self.reader.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, name, source, source_list_id, position FROM my_list ORDER BY position, name",
        )?;
        let rows = stmt.query_map([], |row| {
            let source: Option<String> = row.get(2)?;
            Ok(Playlist {
                id: row.get(0)?,
                name: row.get(1)?,
                source: source.map(|s| Source::from_id(&s)),
                source_list_id: row.get(3)?,
                position: row.get(4)?,
            })
        })?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn add_list(&self, list: &Playlist) -> anyhow::Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO my_list (id, name, source, source_list_id, position) VALUES (?1,?2,?3,?4,?5)",
            params![
                list.id,
                list.name,
                list.source.map(|s| s.id().to_string()),
                list.source_list_id,
                list.position
            ],
        )?;
        self.bump();
        Ok(())
    }

    pub fn rename_list(&self, id: &str, name: &str) -> anyhow::Result<()> {
        self.conn.lock().unwrap().execute(
            "UPDATE my_list SET name = ?1 WHERE id = ?2",
            params![name, id],
        )?;
        self.bump();
        Ok(())
    }

    pub fn remove_list(&self, id: &str) -> anyhow::Result<()> {
        if matches!(id, LIST_DEFAULT | LIST_LOVE | LIST_TEMP | LIST_DOWNLOAD) {
            return Ok(());
        }
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM my_list_music_info WHERE list_id = ?1", params![id])?;
        conn.execute(
            "DELETE FROM my_list_music_info_order WHERE list_id = ?1",
            params![id],
        )?;
        conn.execute("DELETE FROM my_list WHERE id = ?1", params![id])?;
        self.bump();
        Ok(())
    }

    pub fn list_musics(&self, list_id: &str) -> anyhow::Result<Vec<MusicInfo>> {
        // UI / queue paths do not need SDK meta JSON; playback hydrates via enrich_meta.
        let conn = self.reader.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT m.id, m.name, m.singer, m.album, m.source, m.interval, m.duration_ms,
                    m.pic_url, m.file_path, m.song_id, m.qualitys
             FROM my_list_music_info m
             LEFT JOIN my_list_music_info_order o
               ON o.list_id = m.list_id AND o.music_info_id = m.id
             WHERE m.list_id = ?1
             ORDER BY COALESCE(o.ord, 0), m.name",
        )?;
        let rows = stmt.query_map(params![list_id], map_music_slim)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    /// Full-fidelity variant for backups: unlike `list_musics` it keeps the
    /// SDK `meta` payload that custom JS sources need to resolve a URL after
    /// an export -> clear -> import round trip.
    fn list_musics_full(&self, list_id: &str) -> anyhow::Result<Vec<MusicInfo>> {
        let conn = self.reader.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT m.id, m.name, m.singer, m.album, m.source, m.interval, m.duration_ms,
                    m.pic_url, m.file_path, m.song_id, m.qualitys, m.meta
             FROM my_list_music_info m
             LEFT JOIN my_list_music_info_order o
               ON o.list_id = m.list_id AND o.music_info_id = m.id
             WHERE m.list_id = ?1
             ORDER BY COALESCE(o.ord, 0), m.name",
        )?;
        let rows = stmt.query_map(params![list_id], map_music)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn add_musics(&self, list_id: &str, musics: &[MusicInfo], to_top: bool) -> anyhow::Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        // Append continues from the tail; only prepend needs the head. With a
        // unique (list_id, music_info_id) index the REPLACE below is an upsert,
        // so re-importing a song moves it instead of duplicating it.
        let base_sql = if to_top {
            "SELECT COALESCE(MIN(ord), 0) FROM my_list_music_info_order WHERE list_id = ?1"
        } else {
            "SELECT COALESCE(MAX(ord), 0) FROM my_list_music_info_order WHERE list_id = ?1"
        };
        let start: i64 = tx.query_row(base_sql, params![list_id], |r| r.get(0))?;
        let batch_len = musics.len() as i64;
        for (i, music) in musics.iter().enumerate() {
            tx.execute(
                "INSERT OR REPLACE INTO my_list_music_info
                 (id, list_id, name, singer, album, source, interval, duration_ms, pic_url, file_path, song_id, qualitys, meta)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
                params![
                    music.id,
                    list_id,
                    music.name,
                    music.singer,
                    music.album,
                    music.source.id(),
                    music.interval,
                    music.duration_ms as i64,
                    music.pic_url,
                    music.file_path,
                    music.song_id,
                    serde_json::to_string(&music.qualitys).unwrap_or_else(|_| "[]".into()),
                    music.meta.as_ref().map(|m| m.to_string()),
                ],
            )?;
            // A prepended batch must keep its input order: the first item gets
            // the smallest ordinal, not the largest.
            let ord = if to_top {
                start - batch_len + i as i64
            } else {
                start + 1 + i as i64
            };
            tx.execute(
                "INSERT OR REPLACE INTO my_list_music_info_order (list_id, music_info_id, ord) VALUES (?1,?2,?3)",
                params![list_id, music.id, ord],
            )?;
        }
        tx.commit()?;
        self.bump();
        Ok(())
    }

    pub fn remove_musics(&self, list_id: &str, ids: &[String]) -> anyhow::Result<()> {
        let conn = self.conn.lock().unwrap();
        for id in ids {
            conn.execute(
                "DELETE FROM my_list_music_info WHERE list_id = ?1 AND id = ?2",
                params![list_id, id],
            )?;
            conn.execute(
                "DELETE FROM my_list_music_info_order WHERE list_id = ?1 AND music_info_id = ?2",
                params![list_id, id],
            )?;
        }
        self.bump();
        Ok(())
    }

    /// Non-blocking `has_in_list` for per-frame / per-row UI checks.
    pub fn try_has_in_list(&self, list_id: &str, music_id: &str) -> Option<bool> {
        let conn = self.reader.try_lock().ok()?;
        let mut stmt = conn
            .prepare("SELECT 1 FROM my_list_music_info WHERE list_id = ?1 AND id = ?2 LIMIT 1")
            .ok()?;
        let hit = stmt
            .exists(params![list_id, music_id])
            .unwrap_or(false);
        Some(hit)
    }

    pub fn has_in_list(&self, list_id: &str, music_id: &str) -> bool {
        self.reader
            .lock()
            .unwrap()
            .query_row(
                "SELECT 1 FROM my_list_music_info WHERE list_id = ?1 AND id = ?2",
                params![list_id, music_id],
                |_| Ok(()),
            )
            .is_ok()
    }

    pub fn get_music_meta(&self, id: &str) -> Option<serde_json::Value> {
        self.reader
            .lock()
            .unwrap()
            .query_row(
                "SELECT meta FROM my_list_music_info WHERE id = ?1 AND meta IS NOT NULL AND meta != '' LIMIT 1",
                params![id],
                |row| {
                    let raw: Option<String> = row.get(0)?;
                    Ok(raw.and_then(|r| serde_json::from_str(&r).ok()))
                },
            )
            .ok()
            .flatten()
    }

    pub fn save_lyric(&self, id: &str, lyric: &LyricInfo) -> anyhow::Result<()> {
        self.conn.lock().unwrap().execute(
            "INSERT OR REPLACE INTO lyric (id, lyric, tlyric, rlyric, lxlyric) VALUES (?1,?2,?3,?4,?5)",
            params![id, lyric.lyric, lyric.tlyric, lyric.rlyric, lyric.lxlyric],
        )?;
        Ok(())
    }

    pub fn get_lyric(&self, id: &str) -> Option<LyricInfo> {
        self.reader
            .lock()
            .unwrap()
            .query_row(
                "SELECT lyric, tlyric, rlyric, lxlyric FROM lyric WHERE id = ?1",
                params![id],
                |row| {
                    Ok(LyricInfo {
                        lyric: row.get(0)?,
                        tlyric: row.get(1)?,
                        rlyric: row.get(2)?,
                        lxlyric: row.get(3)?,
                    })
                },
            )
            .optional()
            .ok()
            .flatten()
    }

    pub fn save_url(&self, id: &str, url: &str) -> anyhow::Result<()> {
        self.conn.lock().unwrap().execute(
            "INSERT OR REPLACE INTO music_url (id, url) VALUES (?1, ?2)",
            params![id, url],
        )?;
        Ok(())
    }

    /// Invalidate a stale signed URL so the next play resolves a fresh one.
    pub fn delete_url(&self, id: &str) {
        let _ = self
            .conn
            .lock()
            .unwrap()
            .execute("DELETE FROM music_url WHERE id = ?1", params![id]);
    }

    pub fn get_url(&self, id: &str) -> Option<String> {
        self.reader
            .lock()
            .unwrap()
            .query_row(
                "SELECT url FROM music_url WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()
    }

    pub fn set_kv(&self, k: &str, v: &str) {
        let _ = self.conn.lock().unwrap().execute(
            "INSERT OR REPLACE INTO kv (k, v) VALUES (?1, ?2)",
            params![k, v],
        );
    }

    pub fn get_kv(&self, k: &str) -> Option<String> {
        self.reader
            .lock()
            .unwrap()
            .query_row("SELECT v FROM kv WHERE k = ?1", params![k], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    pub fn add_history(&self, keyword: &str) {
        let ts = crate::core::models::now_ms() as i64;
        let _ = self.conn.lock().unwrap().execute(
            "INSERT OR REPLACE INTO search_history (keyword, ts) VALUES (?1, ?2)",
            params![keyword, ts],
        );
    }

    /// Most recent keywords first, used by the search box suggestion list.
    /// Non-blocking: returns `None` while another thread holds the connection
    /// instead of stalling the GTK main loop.
    pub fn try_history(&self, limit: usize) -> Option<Vec<String>> {
        let conn = self.reader.try_lock().ok()?;
        let mut stmt = conn
            .prepare("SELECT keyword FROM search_history ORDER BY ts DESC LIMIT ?1")
            .ok()?;
        let rows = stmt.query_map(params![limit as i64], |r| r.get(0)).ok()?;
        Some(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn clear_history(&self) {
        let _ = self.conn.lock().unwrap().execute("DELETE FROM search_history", []);
    }

    pub fn add_dislike(&self, rule: &str) {
        let _ = self.conn.lock().unwrap().execute(
            "INSERT OR IGNORE INTO dislike (rule) VALUES (?1)",
            params![rule],
        );
        *self.dislikes.lock().unwrap() = None;
        self.bump();
    }

    pub fn dislikes(&self) -> Vec<String> {
        if let Some(cached) = self.dislikes.lock().unwrap().as_ref() {
            return cached.clone();
        }
        let conn = self.reader.lock().unwrap();
        let mut stmt = match conn.prepare("SELECT rule FROM dislike ORDER BY rule") {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rules = stmt
            .query_map([], |r| r.get(0))
            .map(|rows| rows.filter_map(|r| r.ok()).collect::<Vec<String>>())
            .unwrap_or_default();
        drop(stmt);
        drop(conn);
        *self.dislikes.lock().unwrap() = Some(rules.clone());
        rules
    }

    pub fn remove_dislike(&self, rule: &str) {
        let _ = self
            .conn
            .lock()
            .unwrap()
            .execute("DELETE FROM dislike WHERE rule = ?1", params![rule]);
        *self.dislikes.lock().unwrap() = None;
        self.bump();
    }

    pub fn is_disliked(&self, music: &MusicInfo) -> bool {
        let rules = self.dislikes();
        if rules.is_empty() {
            return false;
        }
        let text = format!(
            "{}\n{}\n{}",
            music.name.to_lowercase(),
            music.singer.to_lowercase(),
            music.album.to_lowercase()
        );
        rules
            .iter()
            .map(|rule| rule.trim().to_lowercase())
            .any(|rule| !rule.is_empty() && text.contains(&rule))
    }

    pub fn clear_dislike(&self) {
        let _ = self.conn.lock().unwrap().execute("DELETE FROM dislike", []);
        *self.dislikes.lock().unwrap() = None;
        self.bump();
    }

    pub fn export_dislikes_json(&self) -> anyhow::Result<String> {
        Ok(serde_json::to_string_pretty(&self.dislikes())?)
    }

    pub fn import_dislikes_json(&self, raw: &str) -> anyhow::Result<usize> {
        let rules: Vec<String> = serde_json::from_str(raw)?;
        let count = rules.len();
        for rule in rules {
            self.add_dislike(&rule);
        }
        Ok(count)
    }

    pub fn save_download(&self, task: &DownloadTask) -> anyhow::Result<()> {
        self.conn.lock().unwrap().execute(
            "INSERT OR REPLACE INTO download_list
             (id, status, status_text, downloaded, total, quality, save_path, music_json, music_id)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                task.id,
                format!("{:?}", task.status),
                task.status_text,
                task.downloaded as i64,
                task.total as i64,
                task.quality.as_str(),
                task.save_path,
                serde_json::to_string(&task.music)?,
                task.music.id
            ],
        )?;
        self.bump_download();
        Ok(())
    }

    /// Cheap busy check for startup: no `music_json` deserialize.
    pub fn has_pending_downloads(&self) -> bool {
        self.pending_download_count() > 0
    }

    /// Sidebar badge / wake path — COUNT only, never touches `music_json`.
    pub fn pending_download_count(&self) -> usize {
        let conn = self.reader.lock().unwrap();
        conn.query_row(
            "SELECT COUNT(*) FROM download_list WHERE status IN ('Waiting', 'Run')",
            [],
            |row| row.get::<_, i64>(0),
        )
        .map(|n| n as usize)
        .unwrap_or(0)
    }

    /// Cheap enqueue dedupe: path match only, no `music_json` deserialize.
    pub fn has_download_path(&self, save_path: &str) -> bool {
        let conn = self.reader.lock().unwrap();
        conn.query_row(
            "SELECT 1 FROM download_list WHERE save_path = ?1 LIMIT 1",
            params![save_path],
            |_| Ok(()),
        )
        .is_ok()
    }

    /// Song rows know `music.id`, not the UUID of the download task.
    pub fn has_completed_download(&self, music_id: &str) -> bool {
        let conn = self.reader.lock().unwrap();
        conn.query_row(
            "SELECT 1 FROM download_list WHERE music_id = ?1 AND status = 'Completed' LIMIT 1",
            params![music_id],
            |_| Ok(()),
        )
        .is_ok()
    }

    pub fn download_status(&self, id: &str) -> Option<DownloadStatus> {
        let conn = self.reader.lock().unwrap();
        conn.query_row(
            "SELECT status FROM download_list WHERE id = ?1",
            params![id],
            |row| {
                let status: String = row.get(0)?;
                Ok(match status.as_str() {
                    "Run" => DownloadStatus::Run,
                    "Pause" => DownloadStatus::Pause,
                    "Error" => DownloadStatus::Error,
                    "Completed" => DownloadStatus::Completed,
                    _ => DownloadStatus::Waiting,
                })
            },
        )
        .ok()
    }

    pub fn downloads(&self) -> Vec<DownloadTask> {
        let conn = self.reader.lock().unwrap();
        let mut stmt = match conn.prepare(
            "SELECT id, status, status_text, downloaded, total, quality, save_path, music_json FROM download_list",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        stmt.query_map([], |row| {
            let status: String = row.get(1)?;
            let music_json: String = row.get(7)?;
            let music: MusicInfo = serde_json::from_str(&music_json).unwrap_or_default();
            Ok(DownloadTask {
                id: row.get(0)?,
                music,
                status: match status.as_str() {
                    "Run" => DownloadStatus::Run,
                    "Pause" => DownloadStatus::Pause,
                    "Error" => DownloadStatus::Error,
                    "Completed" => DownloadStatus::Completed,
                    _ => DownloadStatus::Waiting,
                },
                status_text: row.get(2)?,
                downloaded: row.get::<_, i64>(3)? as u64,
                total: row.get::<_, i64>(4)? as u64,
                quality: Quality::from_str(&row.get::<_, String>(5)?),
                save_path: row.get(6)?,
            })
        })
        .map(|rows| rows.filter_map(|r| r.ok()).collect())
        .unwrap_or_default()
    }

    pub fn remove_download(&self, id: &str) {
        let _ = self
            .conn
            .lock()
            .unwrap()
            .execute("DELETE FROM download_list WHERE id = ?1", params![id]);
        self.bump_download();
    }

    pub fn set_download_status(&self, id: &str, status: DownloadStatus, text: &str) {
        let _ = self.conn.lock().unwrap().execute(
            "UPDATE download_list SET status = ?1, status_text = ?2 WHERE id = ?3",
            params![format!("{:?}", status), text, id],
        );
        self.bump_download();
    }

    /// A process killed mid-transfer leaves `Run` rows behind forever; they
    /// also occupy the concurrency slots. Requeue them on worker startup.
    pub fn recover_downloads(&self) {
        let changed = self
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE download_list SET status = 'Waiting', status_text = '等待下载' WHERE status = 'Run'",
                [],
            )
            .unwrap_or(0);
        if changed > 0 {
            self.bump_download();
        }
    }

    /// Periodic progress write. The `status = 'Run'` guard keeps a pause or
    /// removal issued during the transfer from being overwritten.
    ///
    /// No UI wake: the download page shows status text, not byte progress, and
    /// emitting here rebuilt the whole list ~2.5×/s while a transfer ran.
    pub fn set_download_progress(&self, id: &str, downloaded: u64, total: u64) {
        let _ = self.conn.lock().unwrap().execute(
            "UPDATE download_list SET downloaded = ?1, total = ?2 WHERE id = ?3 AND status = 'Run'",
            params![downloaded as i64, total as i64, id],
        );
    }

    /// Late result write-back. Uses `UPDATE` rather than `INSERT OR REPLACE`
    /// so a task removed while its transfer was running can never come back.
    pub fn finish_download(&self, task: &DownloadTask) -> anyhow::Result<()> {
        let changed = self.conn.lock().unwrap().execute(
            "UPDATE download_list
             SET status = ?1, status_text = ?2, downloaded = ?3, total = ?4
             WHERE id = ?5 AND status = 'Run'",
            params![
                format!("{:?}", task.status),
                task.status_text,
                task.downloaded as i64,
                task.total as i64,
                task.id,
            ],
        )?;
        if changed > 0 {
            self.bump_download();
        }
        Ok(())
    }

    pub fn pause_download_if_running(&self, id: &str, text: &str) {
        let changed = self
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE download_list SET status = 'Pause', status_text = ?1 WHERE id = ?2 AND status = 'Run'",
                params![text, id],
            )
            .unwrap_or(0);
        if changed > 0 {
            self.bump_download();
        }
    }

    pub fn export_lists_json(&self) -> anyhow::Result<String> {
        let lists = self.lists()?;
        let mut dump = Vec::new();
        for list in lists {
            let musics = self.list_musics_full(&list.id)?;
            dump.push(serde_json::json!({
                "id": list.id,
                "name": list.name,
                "source": list.source.map(|s| s.id()),
                "sourceListId": list.source_list_id,
                "list": musics,
            }));
        }
        Ok(serde_json::to_string_pretty(&dump)?)
    }

    pub fn import_lists_json(&self, raw: &str) -> anyhow::Result<usize> {
        let lists: Vec<serde_json::Value> = serde_json::from_str(raw)?;
        let mut n = 0;
        for item in lists {
            let id = item
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if id.is_empty() {
                continue;
            }
            let name = item
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("导入列表")
                .to_string();
            if !matches!(id.as_str(), LIST_DEFAULT | LIST_LOVE | LIST_TEMP | LIST_DOWNLOAD) {
                self.add_list(&Playlist {
                    id: id.clone(),
                    name,
                    source: None,
                    source_list_id: None,
                    position: 100 + n as i64,
                })?;
            }
            if let Some(arr) = item.get("list").and_then(|v| v.as_array()) {
                let musics: Vec<MusicInfo> = arr
                    .iter()
                    .filter_map(|v| serde_json::from_value(v.clone()).ok())
                    .collect();
                n += musics.len();
                self.add_musics(&id, &musics, false)?;
            }
        }
        Ok(n)
    }
}

#[allow(dead_code)]
fn map_music(row: &rusqlite::Row) -> rusqlite::Result<MusicInfo> {
    let qualitys: String = row.get(10)?;
    let meta: Option<String> = row.get(11).unwrap_or(None);
    Ok(MusicInfo {
        id: row.get(0)?,
        name: row.get(1)?,
        singer: row.get(2)?,
        album: row.get(3)?,
        source: Source::from_id(&row.get::<_, String>(4)?),
        interval: row.get(5)?,
        duration_ms: row.get::<_, i64>(6)? as u64,
        pic_url: row.get(7)?,
        file_path: row.get(8)?,
        song_id: row.get(9)?,
        qualitys: serde_json::from_str(&qualitys).unwrap_or_default(),
        meta: meta.and_then(|raw| serde_json::from_str(&raw).ok()),
    })
}

fn map_music_slim(row: &rusqlite::Row) -> rusqlite::Result<MusicInfo> {
    let qualitys: String = row.get(10)?;
    Ok(MusicInfo {
        id: row.get(0)?,
        name: row.get(1)?,
        singer: row.get(2)?,
        album: row.get(3)?,
        source: Source::from_id(&row.get::<_, String>(4)?),
        interval: row.get(5)?,
        duration_ms: row.get::<_, i64>(6)? as u64,
        pic_url: row.get(7)?,
        file_path: row.get(8)?,
        song_id: row.get(9)?,
        qualitys: serde_json::from_str(&qualitys).unwrap_or_default(),
        meta: None,
    })
}


