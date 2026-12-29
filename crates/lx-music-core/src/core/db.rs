use crate::core::models::{
    DownloadStatus, DownloadTask, LyricInfo, MusicInfo, Playlist, Quality, Source, LIST_DEFAULT,
    LIST_DOWNLOAD, LIST_LOCAL, LIST_LOVE, LIST_TEMP,
};
use rusqlite::{params, Connection, OptionalExtension};
pub mod backup;
pub mod folders;
mod migrations;
mod productivity;
pub mod smart;
mod sync_export;
pub use productivity::{HistoryOrder, ListeningRecord, ListeningRow};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveDirection {
    Up,
    Down,
    Top,
}

const DOWNLOAD_COLUMNS: &str =
    "id, status, status_text, downloaded, total, quality, save_path, music_json, music_id";

#[derive(Default)]
pub struct DownloadList {
    pub tasks: Vec<DownloadTask>,
    pub skipped: usize,
}

#[derive(Default)]
pub(crate) struct MusicWriteReport {
    pub resolved_ids: Vec<(usize, String)>,
    pub local: super::models::LocalImportStats,
}

struct DislikeRules {
    original: Vec<String>,
    normalized: Vec<String>,
}

impl DislikeRules {
    fn matches(&self, music: &MusicInfo) -> bool {
        self.matches_fields(&music.name, &music.singer, &music.album)
    }

    fn matches_fields(&self, name: &str, singer: &str, album: &str) -> bool {
        if self.normalized.is_empty() {
            return false;
        }
        let text = format!(
            "{}\n{}\n{}",
            name.to_lowercase(),
            singer.to_lowercase(),
            album.to_lowercase()
        );
        self.normalized.iter().any(|rule| text.contains(rule))
    }
}

pub struct Db {
    path: PathBuf,
    events: crate::core::events::EventBus<crate::core::events::DataEvent>,
    /// Writer connection (schema + mutations).
    conn: Mutex<Connection>,
    /// Separate reader so list refreshes are not blocked by a long write under WAL.
    reader: Mutex<Connection>,
    /// Library / playlist mutations (favorites, lists, …).
    revision: AtomicU64,
    /// Download-queue mutations only — kept apart so a favorite cannot reload downloads.
    download_revision: AtomicU64,
    external_version: AtomicU64,
    dislikes: Mutex<Option<Arc<DislikeRules>>>,
}

impl Db {
    pub fn open(path: PathBuf) -> anyhow::Result<Self> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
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
        migrations::migrate(&mut conn)?;
        let external_version = conn.pragma_query_value(None, "data_version", |row| row.get(0))?;
        let db = Self {
            path: path.canonicalize()?,
            events: Default::default(),
            conn: Mutex::new(conn),
            reader: Mutex::new(reader),
            revision: AtomicU64::new(1),
            download_revision: AtomicU64::new(1),
            external_version: AtomicU64::new(external_version),
            dislikes: Mutex::new(None),
        };
        db.ensure_builtin_lists()?;
        Ok(db)
    }

    /// Older rows only carry the song inside `music_json`; backfill the indexed
    /// id so song rows can look up completion without deserializing every task.
    fn backfill_download_music_ids(conn: &Connection) -> anyhow::Result<()> {
        let rows: Vec<(String, String)> = conn
            .prepare("SELECT id, music_json FROM download_list WHERE music_id = ''")
            .and_then(|mut stmt| {
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                    .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            })?;
        for (id, raw) in rows {
            if let Ok(music) = serde_json::from_str::<MusicInfo>(&raw) {
                conn.execute(
                    "UPDATE download_list SET music_id = ?1 WHERE id = ?2",
                    params![music.id, id],
                )?;
            }
        }
        Ok(())
    }

    /// One-time repair for legacy order rows.
    ///
    /// The old `add_musics` used `MIN(ord)` for both prepend and append, so a
    /// later batch collided with existing positions. The order table also had
    /// no uniqueness, so re-importing a song appended a second order row and
    /// `list_musics` returned that song twice. This keeps the earliest row,
    /// renumbers each list into a stable 1..N sequence, then adds the unique
    /// index that makes the existing `INSERT OR REPLACE` a real upsert.
    fn migrate_music_order(conn: &Connection) -> anyhow::Result<()> {
        const INDEX_SQL: &str = "CREATE UNIQUE INDEX IF NOT EXISTS idx_list_music_order \
                                 ON my_list_music_info_order (list_id, music_info_id);";
        let migrated = conn
            .query_row(
                "SELECT 1 FROM kv WHERE k = 'order_migration_v2'",
                [],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if migrated {
            conn.execute_batch(INDEX_SQL)?;
            return Ok(());
        }
        conn.execute_batch(
            "
            DELETE FROM my_list_music_info_order
             WHERE rowid NOT IN (
                   SELECT MIN(rowid) FROM my_list_music_info_order
                    GROUP BY list_id, music_info_id);
            CREATE TEMP TABLE _lx_order_fix (rid INTEGER PRIMARY KEY, ord INTEGER NOT NULL);
            INSERT INTO _lx_order_fix (rid, ord)
                 SELECT a.rowid,
                        ROW_NUMBER() OVER (PARTITION BY a.list_id ORDER BY a.ord, a.music_info_id)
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
        )?;
        Ok(())
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    pub fn subscribe(
        &self,
        listener: impl Fn(crate::core::events::DataEvent) + Send + Sync + 'static,
    ) -> crate::core::events::Subscription<crate::core::events::DataEvent> {
        self.events.subscribe(listener)
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    pub fn download_revision(&self) -> u64 {
        self.download_revision.load(Ordering::Relaxed)
    }

    // Compare on the writer connection: our own commits (including progress
    // updates) do not change its data_version. Never hold it while notifying.
    pub fn poll_external_downloads(&self) -> anyhow::Result<bool> {
        let conn = self.conn.lock().unwrap();
        let version = conn.pragma_query_value(None, "data_version", |row| row.get(0))?;
        let changed = self.external_version.swap(version, Ordering::Relaxed) != version;
        drop(conn);
        if changed {
            self.bump_download();
        }
        Ok(changed)
    }

    /// Library / playlist mutations that the visible page must reload.
    pub(crate) fn bump(&self) {
        self.revision.fetch_add(1, Ordering::Relaxed);
        self.events
            .emit(crate::core::events::DataEvent::LibraryChanged);
    }

    /// Download-list mutations — only the Download page / worker care.
    fn bump_download(&self) {
        self.download_revision.fetch_add(1, Ordering::Relaxed);
        self.events
            .emit(crate::core::events::DataEvent::DownloadsChanged);
    }

    fn ensure_builtin_lists(&self) -> anyhow::Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let conn = conn.transaction()?;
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
        Self::ensure_local_list(&conn)?;
        conn.commit()?;
        Ok(())
    }

    // The presence of the local list marks a modern library. Never reclassify
    // tracks the user later puts in the default list, even after a restore.
    fn ensure_local_list(tx: &rusqlite::Transaction<'_>) -> anyhow::Result<()> {
        if tx.execute(
            "INSERT OR IGNORE INTO my_list(id,name,position) VALUES(?1,'本地歌曲',4)",
            [LIST_LOCAL],
        )? == 0
        {
            return Ok(());
        }
        // Move membership in place, preserving IDs, metadata and sparse ordinals.
        let moved = tx.execute(
            "UPDATE my_list_music_info SET list_id=?1
             WHERE list_id=?2 AND source='local' AND length(trim(file_path, char(9,10,11,12,13,32)))>0
               AND instr(file_path, '://')=0 AND instr(file_path, char(0))=0",
            params![LIST_LOCAL, LIST_DEFAULT],
        )?;
        if moved == 0 {
            return Ok(());
        }
        tx.execute(
            "UPDATE my_list_music_info_order SET list_id=?1 WHERE list_id=?2
             AND music_info_id IN (SELECT id FROM my_list_music_info WHERE list_id=?1)",
            params![LIST_LOCAL, LIST_DEFAULT],
        )?;
        // A temporary track resumes from its queue anchor, not its own ID.
        tx.execute(
            "UPDATE kv SET v=json_set(v,'$.list_id',?1) WHERE k=?3 AND CASE WHEN json_valid(v) THEN
                json_extract(v,'$.list_id')=?2 AND
                (CASE WHEN json_extract(v,'$.temporary') THEN json_extract(v,'$.anchor_id')
                      ELSE json_extract(v,'$.music.id') END)
                IN (SELECT id FROM my_list_music_info WHERE list_id=?1) END",
            params![LIST_LOCAL, LIST_DEFAULT, backup::PLAYBACK_SESSION_KEY],
        )?;
        Ok(())
    }

    pub fn lists(&self) -> anyhow::Result<Vec<Playlist>> {
        let conn = self.reader.lock().unwrap();
        Self::lists_on(&conn)
    }

    /// Sidebar counts do not need to deserialize every song's SDK metadata.
    pub fn lists_with_counts(&self) -> anyhow::Result<Vec<(Playlist, usize)>> {
        let mut conn = self.reader.lock().unwrap();
        let tx = conn.transaction()?;
        let lists = Self::lists_on(&tx)?;
        let counts = {
            let mut stmt =
                tx.prepare("SELECT list_id, COUNT(*) FROM my_list_music_info GROUP BY list_id")?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, usize>(1)?))
            })?;
            rows.collect::<rusqlite::Result<std::collections::HashMap<_, _>>>()?
        };
        tx.commit()?;
        Ok(lists
            .into_iter()
            .map(|list| {
                let count = counts.get(&list.id).copied().unwrap_or(0);
                (list, count)
            })
            .collect())
    }

    fn lists_on(conn: &Connection) -> anyhow::Result<Vec<Playlist>> {
        let mut stmt = conn.prepare(
            "SELECT id, name, source, source_list_id, position FROM my_list ORDER BY position, name",
        )?;
        let rows = stmt.query_map([], |row| {
            let source: Option<String> = row.get(2)?;
            let id: String = row.get(0)?;
            if id.trim().is_empty() {
                return Err(invalid_column(0, "列表 ID 为空"));
            }
            Ok(Playlist {
                id,
                name: row.get(1)?,
                source: source
                    .map(|s| Source::try_from_id(&s).ok_or_else(|| invalid_column(2, "未知音源")))
                    .transpose()?,
                source_list_id: row.get(3)?,
                position: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn add_list(&self, list: &Playlist) -> anyhow::Result<()> {
        anyhow::ensure!(!list.id.trim().is_empty(), "列表 ID 为空");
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
        drop(conn);
        self.bump();
        Ok(())
    }

    pub fn rename_list(&self, id: &str, name: &str) -> anyhow::Result<()> {
        let name = name.trim();
        anyhow::ensure!(!name.is_empty(), "歌单名称不能为空");
        anyhow::ensure!(!super::models::is_builtin_list(id), "内置列表不能重命名");
        let changed = self.conn.lock().unwrap().execute(
            "UPDATE my_list SET name = ?1 WHERE id = ?2",
            params![name, id],
        )?;
        anyhow::ensure!(changed > 0, "歌单已不存在");
        self.bump();
        Ok(())
    }

    pub fn remove_list(&self, id: &str) -> anyhow::Result<()> {
        anyhow::ensure!(!super::models::is_builtin_list(id), "内置歌单不可删除");
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM my_list_music_info WHERE list_id = ?1",
            params![id],
        )?;
        tx.execute(
            "DELETE FROM my_list_music_info_order WHERE list_id = ?1",
            params![id],
        )?;
        let changed = tx.execute("DELETE FROM my_list WHERE id = ?1", params![id])?;
        anyhow::ensure!(changed == 1, "歌单已不存在");
        tx.commit()?;
        drop(conn);
        self.bump();
        Ok(())
    }

    pub fn list_musics(&self, list_id: &str) -> anyhow::Result<Vec<MusicInfo>> {
        self.list_musics_full(list_id)
    }

    // Select and hydrate in one read transaction: a concurrent playlist edit
    // must not make a rowid refer to a different song between the two steps.
    fn music_rows(conn: &Connection, ids: &[i64]) -> anyhow::Result<Vec<MusicInfo>> {
        let mut stmt = conn.prepare_cached(
            "SELECT id, name, singer, album, source, interval, duration_ms, pic_url,
                    file_path, song_id, qualitys, meta FROM my_list_music_info WHERE rowid=?1",
        )?;
        Ok(ids
            .iter()
            .map(|id| stmt.query_row([id], map_music))
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn search_local(
        &self,
        query: &str,
        page: u32,
    ) -> anyhow::Result<(Vec<MusicInfo>, u32)> {
        let rules = self.dislike_rules()?;
        let query = query.to_lowercase();
        let offset = u64::from(page.saturating_sub(1)) * 30;
        let mut seen = std::collections::HashSet::new();
        let mut ids = Vec::with_capacity(30);
        let mut total = 0u32;
        let mut reader = self.reader.lock().unwrap();
        let tx = reader.transaction()?;
        let mut stmt = tx.prepare(
            "SELECT m.rowid, m.id, m.name, m.singer, m.album
             FROM my_list_music_info m LEFT JOIN my_list_music_info_order o
               ON o.list_id=m.list_id AND o.music_info_id=m.id
             WHERE m.list_id=?1 ORDER BY COALESCE(o.ord,0), m.name, m.id",
        )?;
        // SQLite lower() is ASCII-only. Keep Rust's Unicode matching and
        // local-list precedence, including deduplication before dislikes.
        for list in [LIST_LOCAL, LIST_DEFAULT, LIST_LOVE] {
            let mut rows = stmt.query([list])?;
            while let Some(row) = rows.next()? {
                let name = row.get_ref(2)?.as_str()?;
                let singer = row.get_ref(3)?.as_str()?;
                let album = row.get_ref(4)?.as_str()?;
                if ![name, singer, album]
                    .iter()
                    .any(|s| s.to_lowercase().contains(&query))
                    || !seen.insert(row.get::<_, String>(1)?)
                    || rules.matches_fields(name, singer, album)
                {
                    continue;
                }
                if u64::from(total) >= offset && ids.len() < 30 {
                    ids.push(row.get(0)?);
                }
                total += 1;
            }
        }
        Ok((Self::music_rows(&tx, &ids)?, total))
    }

    /// Literal substring search in one playlist. Query work is explicit; only one
    /// page of complete playback records leaves SQLite (including SDK metadata).
    pub fn search_list_musics(
        &self,
        list_id: &str,
        query: &str,
        page: u32,
    ) -> anyhow::Result<crate::core::models::MusicPage> {
        anyhow::ensure!(query.chars().count() <= 256, "搜索关键词过长");
        let query = query.trim().to_lowercase();
        let mut reader = self.reader.lock().unwrap();
        let tx = reader.transaction()?;
        let mut stmt = tx.prepare(
            "SELECT m.rowid, m.name, m.singer, m.album
             FROM my_list_music_info m
             LEFT JOIN my_list_music_info_order o
               ON o.list_id = m.list_id AND o.music_info_id = m.id
             WHERE m.list_id = ?1
             ORDER BY COALESCE(o.ord, 0), m.name, m.id
             ",
        )?;
        let mut rows = stmt.query([list_id])?;
        let offset = u64::from(page.max(1) - 1) * 100;
        let mut matched = 0u64;
        let mut ids = Vec::with_capacity(101);
        while let Some(row) = rows.next()? {
            let matches = [
                row.get_ref(1)?.as_str()?,
                row.get_ref(2)?.as_str()?,
                row.get_ref(3)?.as_str()?,
            ]
            .iter()
            .any(|field| field.to_lowercase().contains(&query));
            if !matches {
                continue;
            }
            if matched >= offset {
                ids.push(row.get(0)?);
                if ids.len() == 101 {
                    break;
                }
            }
            matched += 1;
        }
        let has_more = ids.len() > 100;
        ids.truncate(100);
        let songs = Self::music_rows(&tx, &ids)?;
        Ok(crate::core::models::MusicPage { songs, has_more })
    }

    pub fn lyric_offset(&self, id: &str) -> anyhow::Result<i64> {
        Ok(self
            .reader
            .lock()
            .unwrap()
            .query_row(
                "SELECT offset_ms FROM lyric_offset WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or(0))
    }

    pub fn set_lyric_offset(&self, id: &str, offset_ms: i64) -> anyhow::Result<()> {
        anyhow::ensure!(
            (-600_000..=600_000).contains(&offset_ms),
            "歌词微调范围为前后 10 分钟"
        );
        let conn = self.conn.lock().unwrap();
        if offset_ms == 0 {
            conn.execute("DELETE FROM lyric_offset WHERE id = ?1", params![id])?;
        } else {
            conn.execute(
                "INSERT OR REPLACE INTO lyric_offset (id, offset_ms) VALUES (?1, ?2)",
                params![id, offset_ms],
            )?;
        }
        Ok(())
    }

    /// Preserve SDK metadata for both playback and backup round trips.
    fn list_musics_full(&self, list_id: &str) -> anyhow::Result<Vec<MusicInfo>> {
        let conn = self.reader.lock().unwrap();
        Self::list_musics_on(&conn, list_id)
    }

    fn list_musics_on(conn: &Connection, list_id: &str) -> anyhow::Result<Vec<MusicInfo>> {
        let mut stmt = conn.prepare(
            "SELECT m.id, m.name, m.singer, m.album, m.source, m.interval, m.duration_ms,
                    m.pic_url, m.file_path, m.song_id, m.qualitys, m.meta, COALESCE(o.ord, 0)
             FROM my_list_music_info m
             LEFT JOIN my_list_music_info_order o
               ON o.list_id = m.list_id AND o.music_info_id = m.id
             WHERE m.list_id = ?1",
        )?;
        // SQLite's file-backed sorter would copy every SDK payload to temp
        // storage. Sort the already decoded records without moving JSON bytes.
        let rows = stmt.query_map([list_id], |row| {
            Ok((row.get::<_, i64>(12)?, map_music(row)?))
        })?;
        let mut songs = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        songs.sort_by(|(a, left), (b, right)| a.cmp(b).then_with(|| left.name.cmp(&right.name)));
        Ok(songs.into_iter().map(|(_, song)| song).collect())
    }

    pub fn add_musics(
        &self,
        list_id: &str,
        musics: &[MusicInfo],
        to_top: bool,
    ) -> anyhow::Result<()> {
        self.add_musics_resolving_ids(list_id, musics, to_top)
            .map(drop)
    }

    pub(crate) fn add_musics_resolving_ids(
        &self,
        list_id: &str,
        musics: &[MusicInfo],
        to_top: bool,
    ) -> anyhow::Result<MusicWriteReport> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let mut paths = folders::ImportPaths::default();
        let report = Self::write_musics(&tx, list_id, musics, to_top, Some(&mut paths))?;
        tx.commit()?;
        drop(conn);
        self.bump();
        Ok(report)
    }

    fn add_musics_transaction(
        tx: &rusqlite::Transaction<'_>,
        list_id: &str,
        musics: &[MusicInfo],
        to_top: bool,
    ) -> anyhow::Result<()> {
        Self::write_musics(tx, list_id, musics, to_top, None).map(drop)
    }

    fn validate_list_tracks(list_id: &str, tracks: &[MusicInfo]) -> anyhow::Result<()> {
        // A file can be on a disconnected drive. Do not probe the filesystem
        // during snapshot validation or under the database writer lock.
        anyhow::ensure!(
            list_id != LIST_LOCAL || tracks.iter().all(MusicInfo::has_local_file_path),
            "本地歌曲只接受带有本地文件路径的歌曲"
        );
        Ok(())
    }

    fn stored_duration(music: &MusicInfo) -> anyhow::Result<i64> {
        i64::try_from(music.duration_ms)
            .map_err(|_| anyhow::anyhow!("歌曲时长超出数据库范围: {}", music.id))
    }

    fn write_musics(
        tx: &rusqlite::Transaction<'_>,
        list_id: &str,
        musics: &[MusicInfo],
        to_top: bool,
        mut paths: Option<&mut folders::ImportPaths>,
    ) -> anyhow::Result<MusicWriteReport> {
        let mut report = MusicWriteReport::default();
        // Append continues from the tail; only prepend needs the head. With a
        // unique (list_id, music_info_id) index the REPLACE below is an upsert,
        // so re-importing a song moves it instead of duplicating it.
        if musics.is_empty() {
            return Ok(report);
        }
        anyhow::ensure!(
            tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM my_list WHERE id = ?1)",
                params![list_id],
                |r| r.get::<_, bool>(0)
            )?,
            "目标列表不存在: {list_id}"
        );
        Self::validate_list_tracks(list_id, musics)?;
        let base_sql = if to_top {
            "SELECT COALESCE(MIN(ord), 0) FROM my_list_music_info_order WHERE list_id = ?1"
        } else {
            "SELECT COALESCE(MAX(ord), 0) FROM my_list_music_info_order WHERE list_id = ?1"
        };
        let start: i64 = tx.query_row(base_sql, params![list_id], |r| r.get(0))?;
        let batch_len = i64::try_from(musics.len())?;
        let first_ord = if to_top {
            start.checked_sub(batch_len)
        } else {
            start.checked_add(1)
        }
        .ok_or_else(|| anyhow::anyhow!("歌单排序值超出范围"))?;
        let mut upsert = tx.prepare_cached(
                "INSERT OR REPLACE INTO my_list_music_info
                 (id, list_id, name, singer, album, source, interval, duration_ms, pic_url, file_path, song_id, qualitys, meta)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,
                    COALESCE(?13, (SELECT meta FROM my_list_music_info WHERE id=?1 AND list_id=?2)))",
        )?;
        let mut order = tx.prepare_cached(
                "INSERT OR REPLACE INTO my_list_music_info_order (list_id, music_info_id, ord) VALUES (?1,?2,?3)",
        )?;
        for (i, music) in musics.iter().enumerate() {
            anyhow::ensure!(!music.id.trim().is_empty(), "歌曲 ID 为空");
            let resolved = if let Some(paths) = paths.as_deref_mut() {
                Self::resolve_local_import(tx, list_id, music, &mut report.local, paths)?
            } else {
                None
            };
            let stored_id = resolved.as_deref().unwrap_or(&music.id);
            let duration_ms = Self::stored_duration(music)?;
            let ord = first_ord
                .checked_add(i64::try_from(i)?)
                .ok_or_else(|| anyhow::anyhow!("歌单排序值超出范围"))?;
            upsert.execute(params![
                stored_id,
                list_id,
                music.name,
                music.singer,
                music.album,
                music.source.id(),
                music.interval,
                duration_ms,
                music.pic_url,
                music.file_path,
                music.song_id,
                serde_json::to_string(&music.qualitys)?,
                music.meta.as_ref().map(|m| m.to_string()),
            ])?;
            // A prepended batch must keep its input order: the first item gets
            // the smallest ordinal, not the largest.
            order.execute(params![list_id, stored_id, ord])?;
            if let Some(id) = resolved {
                report.resolved_ids.push((i, id));
            }
        }
        Ok(report)
    }

    fn resolve_local_import(
        tx: &rusqlite::Transaction<'_>,
        list_id: &str,
        music: &MusicInfo,
        stats: &mut super::models::LocalImportStats,
        paths: &mut folders::ImportPaths,
    ) -> anyhow::Result<Option<String>> {
        let (Some(path), Some(fingerprint)) =
            (music.file_path.as_deref(), music.local_fingerprint())
        else {
            return Ok(None);
        };
        if music.id != MusicInfo::local_import_id(path, fingerprint) {
            return Ok(None);
        }
        let mut spellings = paths.spellings(tx, path)?;
        let arguments;
        let (predicate, value) = if spellings.is_empty() {
            ("file_path=?1", path)
        } else {
            spellings.push(path.to_owned());
            arguments = serde_json::to_string(&spellings)?;
            (
                "file_path IN (SELECT value FROM json_each(?1))",
                arguments.as_str(),
            )
        };
        let mut query = tx.prepare_cached(&format!(
            "SELECT id, list_id=?2 AS in_target, {}
             FROM my_list_music_info WHERE source='local' AND {predicate}
             ORDER BY in_target DESC, id",
            folders::LOCAL_FINGERPRINT
        ))?;
        let mut rows = query.query(params![value, list_id])?;
        let mut matched = None;
        let mut replaced = Vec::new();
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let previous: Option<String> = row.get(2)?;
            let in_target: bool = row.get(1)?;
            if previous.as_deref() == Some(fingerprint) {
                matched.get_or_insert((id, in_target));
            } else if in_target {
                replaced.push(id);
            }
        }
        drop(rows);
        // Target matches sort first. Count once per input, using the same
        // transaction as the write so earlier entries in this batch count too.
        if matches!(matched, Some((_, true))) {
            stats.existing += 1;
        } else if !replaced.is_empty() {
            stats.replaced += 1;
        } else {
            stats.added += 1;
        }
        Self::remove_musics_on(tx, list_id, &replaced)?;
        if let Some((id, _)) = matched {
            return Ok((id != music.id).then_some(id));
        }
        if tx
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM my_list_music_info WHERE id=?1 AND file_path<>?2)",
            )?
            .query_row(params![music.id, path], |row| row.get::<_, bool>(0))?
        {
            return Ok(Some(format!("local_{}", uuid::Uuid::new_v4())));
        }
        Ok(None)
    }

    pub fn move_music(
        &self,
        list_id: &str,
        music_id: &str,
        direction: MoveDirection,
    ) -> anyhow::Result<bool> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let ids: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT m.id
                 FROM my_list_music_info m
                 LEFT JOIN my_list_music_info_order o
                   ON o.list_id = m.list_id AND o.music_info_id = m.id
                 WHERE m.list_id = ?1
                 ORDER BY COALESCE(o.ord, 0) ASC, m.name ASC, m.id ASC",
            )?;
            let rows = stmt.query_map(params![list_id], |r| r.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let Some(idx) = ids.iter().position(|id| id == music_id) else {
            return Ok(false);
        };
        let mut reordered = ids;
        match direction {
            MoveDirection::Up => {
                if idx == 0 {
                    return Ok(false);
                }
                reordered.swap(idx, idx - 1);
            }
            MoveDirection::Down => {
                if idx + 1 >= reordered.len() {
                    return Ok(false);
                }
                reordered.swap(idx, idx + 1);
            }
            MoveDirection::Top => {
                if idx == 0 {
                    return Ok(false);
                }
                let item = reordered.remove(idx);
                reordered.insert(0, item);
            }
        }
        for (pos, id) in reordered.iter().enumerate() {
            let ord = i64::try_from(pos + 1)?;
            tx.execute(
                "INSERT OR REPLACE INTO my_list_music_info_order (list_id, music_info_id, ord)
                 VALUES (?1, ?2, ?3)",
                params![list_id, id, ord],
            )?;
        }
        tx.commit()?;
        drop(conn);
        self.bump();
        Ok(true)
    }

    pub fn remove_musics(&self, list_id: &str, ids: &[String]) -> anyhow::Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        Self::remove_musics_on(&tx, list_id, ids)?;
        tx.commit()?;
        drop(conn);
        self.bump();
        Ok(())
    }

    fn remove_musics_on(conn: &Connection, list_id: &str, ids: &[String]) -> anyhow::Result<()> {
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
        Ok(())
    }

    /// Read/modify/write shares one SQLite transaction across every application
    /// entry point and connection. The reader connection is only for display.
    pub fn toggle_favorite(&self, music: &MusicInfo, to_top: bool) -> anyhow::Result<bool> {
        anyhow::ensure!(!music.id.trim().is_empty(), "歌曲 ID 为空");
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let loved: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM my_list_music_info WHERE list_id = ?1 AND id = ?2)",
            params![LIST_LOVE, music.id],
            |row| row.get(0),
        )?;
        if loved {
            Self::remove_musics_on(&tx, LIST_LOVE, std::slice::from_ref(&music.id))?;
        } else {
            Self::add_musics_transaction(&tx, LIST_LOVE, std::slice::from_ref(music), to_top)?;
        }
        tx.commit()?;
        drop(conn);
        self.bump();
        Ok(!loved)
    }

    /// Non-blocking `has_in_list` for per-frame / per-row UI checks.
    pub fn try_has_in_list(&self, list_id: &str, music_id: &str) -> anyhow::Result<Option<bool>> {
        let conn = match self.reader.try_lock() {
            Ok(conn) => conn,
            Err(std::sync::TryLockError::WouldBlock) => return Ok(None),
            Err(error) => anyhow::bail!("数据库读取锁不可用: {error}"),
        };
        let mut stmt =
            conn.prepare("SELECT 1 FROM my_list_music_info WHERE list_id=?1 AND id=?2 LIMIT 1")?;
        Ok(Some(stmt.exists(params![list_id, music_id])?))
    }

    #[cfg(test)]
    pub fn has_in_list(&self, list_id: &str, music_id: &str) -> bool {
        self.contains_music(list_id, music_id).unwrap()
    }

    pub fn contains_music(&self, list_id: &str, music_id: &str) -> anyhow::Result<bool> {
        Ok(self
            .reader
            .lock()
            .unwrap()
            .query_row(
                "SELECT 1 FROM my_list_music_info WHERE list_id = ?1 AND id = ?2",
                params![list_id, music_id],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    /// Resolve a viewport in one query, without blocking drawing on a library load.
    pub fn try_favorites(
        &self,
        songs: &[MusicInfo],
    ) -> anyhow::Result<Option<std::collections::HashSet<String>>> {
        let conn = match self.reader.try_lock() {
            Ok(conn) => conn,
            Err(std::sync::TryLockError::WouldBlock) => return Ok(None),
            Err(error) => anyhow::bail!("数据库读取锁不可用: {error}"),
        };
        let ids = songs
            .iter()
            .map(|song| song.id.as_str())
            .collect::<Vec<_>>();
        let mut stmt = conn.prepare_cached("SELECT id FROM my_list_music_info WHERE list_id=?1 AND id IN (SELECT value FROM json_each(?2))")?;
        let rows = stmt.query_map(params![LIST_LOVE, serde_json::to_string(&ids)?], |row| {
            row.get(0)
        })?;
        Ok(Some(rows.collect::<rusqlite::Result<_>>()?))
    }

    pub fn read_music_meta(&self, id: &str) -> anyhow::Result<Option<serde_json::Value>> {
        let raw: Option<String> = self.reader.lock().unwrap().query_row(
            "SELECT meta FROM my_list_music_info WHERE id=?1 AND meta IS NOT NULL AND meta!='' LIMIT 1",
            params![id], |row| row.get(0),
        ).optional()?;
        raw.map(|raw| serde_json::from_str(&raw).map_err(Into::into))
            .transpose()
    }

    pub fn save_lyric(&self, id: &str, lyric: &LyricInfo) -> anyhow::Result<()> {
        self.conn.lock().unwrap().execute(
            "INSERT OR REPLACE INTO lyric (id, lyric, tlyric, rlyric, lxlyric) VALUES (?1,?2,?3,?4,?5)",
            params![id, lyric.lyric, lyric.tlyric, lyric.rlyric, lyric.lxlyric],
        )?;
        Ok(())
    }

    #[cfg(test)]
    pub fn get_lyric(&self, id: &str) -> Option<LyricInfo> {
        self.read_lyric(id).unwrap_or_else(|error| {
            eprintln!("读取歌词缓存失败: {error}");
            None
        })
    }

    pub fn read_lyric(&self, id: &str) -> anyhow::Result<Option<LyricInfo>> {
        Ok(self
            .reader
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
            .optional()?)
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
        if let Err(error) = self.invalidate_url(id) {
            eprintln!("删除过期地址失败: {error}");
        }
    }

    pub fn invalidate_url(&self, id: &str) -> anyhow::Result<()> {
        self.conn
            .lock()
            .unwrap()
            .execute("DELETE FROM music_url WHERE id = ?1", params![id])?;
        Ok(())
    }

    #[cfg(test)]
    pub fn get_url(&self, id: &str) -> Option<String> {
        self.read_url(id).unwrap_or_else(|error| {
            eprintln!("读取播放地址失败: {error}");
            None
        })
    }

    pub fn read_url(&self, id: &str) -> anyhow::Result<Option<String>> {
        Ok(self
            .reader
            .lock()
            .unwrap()
            .query_row(
                "SELECT url FROM music_url WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?)
    }

    #[cfg(test)]
    pub fn set_kv(&self, k: &str, v: &str) {
        if let Err(error) = self.try_set_kv(k, v) {
            eprintln!("保存数据库设置 {k} 失败: {error}");
        }
    }

    pub fn try_set_kv(&self, k: &str, v: &str) -> anyhow::Result<()> {
        self.conn.lock().unwrap().execute(
            "INSERT OR REPLACE INTO kv (k, v) VALUES (?1, ?2)",
            params![k, v],
        )?;
        Ok(())
    }

    #[cfg(test)]
    pub fn get_kv(&self, k: &str) -> Option<String> {
        self.read_kv(k).unwrap_or_else(|error| {
            eprintln!("读取数据库设置 {k} 失败: {error}");
            None
        })
    }

    pub fn read_kv(&self, k: &str) -> anyhow::Result<Option<String>> {
        Ok(self
            .reader
            .lock()
            .unwrap()
            .query_row("SELECT v FROM kv WHERE k = ?1", params![k], |r| r.get(0))
            .optional()?)
    }

    pub fn delete_kv(&self, k: &str) -> anyhow::Result<()> {
        self.conn
            .lock()
            .unwrap()
            .execute("DELETE FROM kv WHERE k = ?1", params![k])?;
        Ok(())
    }

    #[cfg(test)]
    pub fn add_history(&self, keyword: &str) {
        if let Err(error) = self.save_search_history(keyword) {
            eprintln!("保存搜索历史失败: {error}");
        }
    }

    pub fn save_search_history(&self, keyword: &str) -> anyhow::Result<()> {
        let ts = crate::core::models::now_ms() as i64;
        self.conn.lock().unwrap().execute(
            "INSERT OR REPLACE INTO search_history (keyword, ts) VALUES (?1, ?2)",
            params![keyword, ts],
        )?;
        Ok(())
    }

    /// Most recent keywords first, used by the search box suggestion list.
    /// Non-blocking: returns `None` while another thread holds the connection
    /// instead of stalling the GTK main loop.
    pub fn try_history(&self, limit: usize) -> anyhow::Result<Option<Vec<String>>> {
        let conn = match self.reader.try_lock() {
            Ok(conn) => conn,
            Err(std::sync::TryLockError::WouldBlock) => return Ok(None),
            Err(error) => anyhow::bail!("数据库读取锁不可用: {error}"),
        };
        let mut stmt =
            conn.prepare("SELECT keyword FROM search_history ORDER BY ts DESC LIMIT ?1")?;
        let rows = stmt.query_map(params![i64::try_from(limit)?], |row| row.get(0))?;
        Ok(Some(rows.collect::<rusqlite::Result<Vec<_>>>()?))
    }

    pub fn clear_history(&self) -> anyhow::Result<()> {
        self.conn
            .lock()
            .unwrap()
            .execute("DELETE FROM search_history", [])?;
        Ok(())
    }

    #[cfg(test)]
    pub fn add_dislike(&self, rule: &str) {
        if let Err(error) = self.try_add_dislike(rule) {
            eprintln!("添加不喜欢规则失败: {error}");
        }
    }

    pub fn try_add_dislike(&self, rule: &str) -> anyhow::Result<()> {
        self.mutate_dislikes(
            "INSERT OR IGNORE INTO dislike (rule) VALUES (?1)",
            params![rule.trim()],
        )
    }

    fn mutate_dislikes(&self, sql: &str, params: impl rusqlite::Params) -> anyhow::Result<()> {
        let changed = self.conn.lock().unwrap().execute(sql, params)?;
        if changed > 0 {
            *self.dislikes.lock().unwrap() = None;
            self.bump();
        }
        Ok(())
    }

    pub fn read_dislikes(&self) -> anyhow::Result<Vec<String>> {
        Ok(self.dislike_rules()?.original.clone())
    }

    fn dislike_rules(&self) -> anyhow::Result<Arc<DislikeRules>> {
        let mut cache = self.dislikes.lock().unwrap();
        if let Some(cached) = cache.as_ref() {
            return Ok(cached.clone());
        }
        let rules = Self::dislikes_on(&self.reader.lock().unwrap())?;
        let normalized = rules
            .iter()
            .map(|rule| rule.trim().to_lowercase())
            .filter(|rule| !rule.is_empty())
            .collect();
        let rules = Arc::new(DislikeRules {
            original: rules,
            normalized,
        });
        *cache = Some(rules.clone());
        Ok(rules)
    }

    pub fn remove_dislike(&self, rule: &str) -> anyhow::Result<()> {
        self.mutate_dislikes("DELETE FROM dislike WHERE rule=?1", params![rule])
    }

    pub fn check_disliked(&self, music: &MusicInfo) -> anyhow::Result<bool> {
        Ok(self.dislike_rules()?.matches(music))
    }

    pub fn filter_disliked(
        &self,
        songs: impl IntoIterator<Item = MusicInfo>,
    ) -> anyhow::Result<Vec<MusicInfo>> {
        let rules = self.dislike_rules()?;
        Ok(songs
            .into_iter()
            .filter(|music| !rules.matches(music))
            .collect())
    }

    #[cfg(test)]
    pub fn is_disliked(&self, music: &MusicInfo) -> bool {
        self.check_disliked(music).unwrap()
    }
    #[cfg(test)]
    pub fn dislikes(&self) -> Vec<String> {
        self.read_dislikes().unwrap()
    }

    pub fn clear_dislike(&self) -> anyhow::Result<()> {
        self.mutate_dislikes("DELETE FROM dislike", [])
    }

    pub fn export_dislikes_json(&self) -> anyhow::Result<String> {
        // Backups must fail on a read error instead of exporting a cached or
        // partially decoded empty list as a successful snapshot.
        let conn = self.reader.lock().unwrap();
        Ok(serde_json::to_string_pretty(&Self::dislikes_on(&conn)?)?)
    }

    fn dislikes_on(conn: &Connection) -> anyhow::Result<Vec<String>> {
        let mut stmt = conn.prepare("SELECT rule FROM dislike ORDER BY rule")?;
        let rules = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rules)
    }

    pub fn import_dislikes_json(&self, raw: &str) -> anyhow::Result<usize> {
        self.import_snapshot_json("[]", raw).map(|counts| counts.1)
    }

    pub fn save_download(&self, task: &DownloadTask) -> anyhow::Result<()> {
        Self::write_download(&self.conn.lock().unwrap(), task)?;
        self.bump_download();
        Ok(())
    }

    /// Check and insert under the same write transaction, including across processes.
    pub fn enqueue_download(&self, task: &DownloadTask) -> anyhow::Result<bool> {
        anyhow::ensure!(
            task.status == DownloadStatus::Waiting,
            "新任务必须处于等待状态"
        );
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM download_list WHERE save_path = ?1 AND status IN ('Waiting','Run','Pause'))",
            params![task.save_path], |row| row.get(0),
        )?;
        if exists {
            return Ok(false);
        }
        anyhow::ensure!(
            !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM download_list WHERE id = ?1)",
                params![task.id],
                |row| row.get::<_, bool>(0),
            )?,
            "下载任务 ID 已存在: {}",
            task.id
        );
        Self::write_download(&tx, task)?;
        tx.commit()?;
        drop(conn);
        self.bump_download();
        Ok(true)
    }

    fn write_download(conn: &Connection, task: &DownloadTask) -> anyhow::Result<()> {
        anyhow::ensure!(
            !task.id.trim().is_empty() && !task.music.id.trim().is_empty(),
            "下载任务或歌曲 ID 为空"
        );
        anyhow::ensure!(!task.save_path.trim().is_empty(), "下载路径为空");
        let downloaded = i64::try_from(task.downloaded)?;
        let total = i64::try_from(task.total)?;
        conn.execute(
            "INSERT OR REPLACE INTO download_list
             (id, status, status_text, downloaded, total, quality, save_path, music_json, music_id)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                task.id,
                task.status.as_str(),
                task.status_text,
                downloaded,
                total,
                task.quality.as_str(),
                task.save_path,
                serde_json::to_string(&task.music)?,
                task.music.id
            ],
        )?;
        Ok(())
    }

    pub fn claim_download(&self, id: &str) -> anyhow::Result<bool> {
        let changed = self.conn.lock().unwrap().execute(
            "UPDATE download_list SET status='Run', status_text='下载中' WHERE id=?1 AND status='Waiting'",
            params![id],
        )?;
        if changed > 0 {
            self.bump_download();
        }
        Ok(changed == 1)
    }

    /// Cheap busy check for startup: no `music_json` deserialize.
    pub fn has_pending_downloads(&self) -> anyhow::Result<bool> {
        Ok(self.try_pending_download_count()? > 0)
    }

    /// Sidebar badge / wake path — COUNT only, never touches `music_json`.
    #[cfg(test)]
    pub fn pending_download_count(&self) -> usize {
        self.try_pending_download_count().unwrap_or_else(|error| {
            eprintln!("读取下载任务数量失败: {error}");
            0
        })
    }

    pub fn try_pending_download_count(&self) -> anyhow::Result<usize> {
        let conn = self.reader.lock().unwrap();
        Ok(conn.query_row(
            "SELECT COUNT(*) FROM download_list WHERE status IN ('Waiting', 'Run')",
            [],
            |row| row.get(0),
        )?)
    }

    /// Song rows know `music.id`, not the UUID of the download task.
    #[cfg(test)]
    pub fn has_completed_download(&self, music_id: &str) -> bool {
        let conn = self.reader.lock().unwrap();
        conn.query_row(
            "SELECT 1 FROM download_list WHERE music_id = ?1 AND status = 'Completed' LIMIT 1",
            params![music_id],
            |_| Ok(()),
        )
        .is_ok()
    }

    pub fn read_download_status(&self, id: &str) -> anyhow::Result<Option<DownloadStatus>> {
        let conn = self.reader.lock().unwrap();
        Ok(conn
            .query_row(
                "SELECT status FROM download_list WHERE id = ?1",
                params![id],
                |row| {
                    let status: String = row.get(0)?;
                    DownloadStatus::parse(&status).ok_or_else(|| invalid_column(0, "未知下载状态"))
                },
            )
            .optional()?)
    }

    #[cfg(test)]
    pub fn download_status(&self, id: &str) -> Option<DownloadStatus> {
        self.read_download_status(id).unwrap()
    }

    pub fn finish_sidecar_retry(&self, id: &str, path: &str, text: &str) -> anyhow::Result<bool> {
        let changed = self.conn.lock().unwrap().execute(
            "UPDATE download_list SET status_text=?3 WHERE id=?1 AND save_path=?2 AND status='Completed'",
            params![id, path, text],
        )?;
        if changed > 0 {
            self.bump_download();
        }
        Ok(changed == 1)
    }

    #[cfg(test)]
    pub fn downloads(&self) -> Vec<DownloadTask> {
        self.try_downloads().unwrap_or_else(|error| {
            eprintln!("读取下载列表失败: {error}");
            Vec::new()
        })
    }

    pub fn try_downloads(&self) -> anyhow::Result<Vec<DownloadTask>> {
        let conn = self.reader.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {DOWNLOAD_COLUMNS} FROM download_list ORDER BY rowid"
        ))?;
        let rows = stmt.query_map([], Self::map_download)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Only row decoding errors are recoverable; SQLite read failures still propagate.
    pub fn download_list(&self) -> anyhow::Result<DownloadList> {
        let conn = self.reader.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {DOWNLOAD_COLUMNS} FROM download_list ORDER BY rowid"
        ))?;
        let mut rows = stmt.query([])?;
        let mut list = DownloadList::default();
        while let Some(row) = rows.next()? {
            match Self::map_download(row) {
                Ok(task) => list.tasks.push(task),
                Err(_) => list.skipped += 1,
            }
        }
        Ok(list)
    }

    pub(crate) fn download_by_id(&self, id: &str) -> anyhow::Result<Option<DownloadTask>> {
        let conn = self.reader.lock().unwrap();
        Ok(conn
            .query_row(
                &format!("SELECT {DOWNLOAD_COLUMNS} FROM download_list WHERE id=?1"),
                [id],
                Self::map_download,
            )
            .optional()?)
    }

    /// Restrict work to a small FIFO batch. Quarantine malformed rows in the
    /// same transaction so they cannot permanently occupy the front of it.
    pub(crate) fn waiting_downloads(
        &self,
        limit: usize,
        local_only: bool,
    ) -> anyhow::Result<Vec<DownloadTask>> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let mut tasks = Vec::new();
        let mut invalid = Vec::new();
        {
            // Filter before LIMIT so a waiting online batch cannot starve local
            // copies. The ordinary queue does not need to parse JSON in SQLite.
            let filter = if local_only {
                "AND CASE WHEN json_valid(music_json) THEN
                    json_extract(music_json,'$.source')='local' OR json_type(music_json,'$.file_path')='text'
                 ELSE 1 END"
            } else {
                ""
            };
            let mut stmt = tx.prepare_cached(&format!("SELECT {DOWNLOAD_COLUMNS}, rowid FROM download_list WHERE status='Waiting' {filter} ORDER BY rowid LIMIT ?1"))?;
            let mut rows = stmt.query([limit])?;
            while let Some(row) = rows.next()? {
                match Self::map_download(row) {
                    Ok(task) => tasks.push(task),
                    Err(_) => invalid.push(row.get::<_, i64>(9)?),
                }
            }
        }
        for rowid in &invalid {
            tx.execute("UPDATE download_list SET status='Error', status_text='下载任务数据损坏' WHERE rowid=?1 AND status='Waiting'", [rowid])?;
        }
        tx.commit()?;
        drop(conn);
        if !invalid.is_empty() {
            self.bump_download();
        }
        Ok(tasks)
    }

    fn map_download(row: &rusqlite::Row<'_>) -> rusqlite::Result<DownloadTask> {
        let status: String = row.get(1)?;
        let music_json: String = row.get(7)?;
        let music: MusicInfo = serde_json::from_str(&music_json).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                7,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?;
        if music.id.trim().is_empty() {
            return Err(invalid_column(7, "歌曲 ID 为空"));
        }
        let id: String = row.get(0)?;
        if id.trim().is_empty() {
            return Err(invalid_column(0, "下载任务 ID 为空"));
        }
        let save_path: String = row.get(6)?;
        if save_path.trim().is_empty() {
            return Err(invalid_column(6, "下载路径为空"));
        }
        if row.get::<_, String>(8)? != music.id {
            return Err(invalid_column(8, "下载歌曲索引与任务内容不一致"));
        }
        Ok(DownloadTask {
            id,
            music,
            status: DownloadStatus::parse(&status)
                .ok_or_else(|| invalid_column(1, "未知下载状态"))?,
            status_text: row.get(2)?,
            downloaded: row.get(3)?,
            total: row.get(4)?,
            quality: Quality::try_from_str(&row.get::<_, String>(5)?)
                .ok_or_else(|| invalid_column(5, "未知下载音质"))?,
            save_path,
        })
    }

    pub fn remove_download(&self, id: &str) -> anyhow::Result<bool> {
        let changed = self
            .conn
            .lock()
            .unwrap()
            .execute("DELETE FROM download_list WHERE id = ?1", params![id])?;
        if changed > 0 {
            self.bump_download();
        }
        Ok(changed > 0)
    }

    /// Apply only valid user transitions. Late worker completions remain guarded
    /// by `finish_download` and cannot overwrite a pause or resurrect removal.
    pub fn set_download_status(
        &self,
        id: &str,
        status: DownloadStatus,
        text: &str,
    ) -> anyhow::Result<bool> {
        let allowed = match status {
            DownloadStatus::Pause => "status IN ('Waiting', 'Run')",
            DownloadStatus::Waiting => {
                "status IN ('Pause', 'Error') AND NOT EXISTS (
                SELECT 1 FROM download_list AS other
                WHERE other.save_path = download_list.save_path AND other.id <> download_list.id
                  AND other.status IN ('Waiting', 'Run', 'Pause'))"
            }
            _ => anyhow::bail!("不允许的下载状态转换"),
        };
        let sql = format!(
            "UPDATE download_list SET status = ?1, status_text = ?2 WHERE id = ?3 AND {allowed}"
        );
        let changed = self
            .conn
            .lock()
            .unwrap()
            .execute(&sql, params![status.as_str(), text, id])?;
        if changed > 0 {
            self.bump_download();
        }
        Ok(changed > 0)
    }

    fn mutate_downloads(&self, sql: &str, params: impl rusqlite::Params) -> anyhow::Result<()> {
        let changed = self.conn.lock().unwrap().execute(sql, params)?;
        if changed > 0 {
            self.bump_download();
        }
        Ok(())
    }

    /// One scheduler owns recovery and file writers for this database. Hold
    /// this lock until every owned transfer has finished, including on unwind.
    pub(crate) fn lock_download_worker(&self) -> anyhow::Result<std::fs::File> {
        self.try_lock_download_worker()?
            .ok_or_else(|| anyhow::anyhow!("已有下载调度器使用此数据库"))
    }

    pub(crate) fn try_lock_download_worker(&self) -> anyhow::Result<Option<std::fs::File>> {
        let mut lock_path = self.path.as_os_str().to_os_string();
        lock_path.push(".downloads.lock");
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(PathBuf::from(lock_path))?;
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(error)) => Err(error.into()),
        }
    }

    /// Caller must own the download-worker lock before recovering abandoned jobs.
    pub(crate) fn try_recover_downloads(&self) -> anyhow::Result<()> {
        self.mutate_downloads(
            "UPDATE download_list SET status = 'Waiting', status_text = '等待下载' WHERE status = 'Run'",
            [],
        )
    }

    pub(crate) fn defer_download_for_source(&self, id: &str) -> anyhow::Result<()> {
        self.mutate_downloads(
            "UPDATE download_list SET status='Waiting', status_text='等待下载' WHERE id=?1 AND status='Run'",
            [id],
        )
    }

    pub fn recover_downloads(&self) {
        if let Err(error) = self
            .lock_download_worker()
            .and_then(|_lock| self.try_recover_downloads())
        {
            eprintln!("恢复下载任务失败: {error}");
        }
    }

    /// Periodic progress write. The `status = 'Run'` guard keeps a pause or
    /// removal issued during the transfer from being overwritten.
    ///
    /// Byte updates do not invalidate the list or its structural revision.
    pub fn set_download_progress(&self, id: &str, downloaded: u64, total: u64) {
        if let Err(error) = self.try_set_download_progress(id, downloaded, total) {
            eprintln!("保存下载进度失败: {error}");
        }
    }

    pub fn try_set_download_progress(
        &self,
        id: &str,
        downloaded: u64,
        total: u64,
    ) -> anyhow::Result<()> {
        let changed = self.conn.lock().unwrap().execute(
            "UPDATE download_list SET downloaded = ?1, total = ?2 WHERE id = ?3 AND status = 'Run'
             AND (downloaded <> ?1 OR total <> ?2)",
            params![i64::try_from(downloaded)?, i64::try_from(total)?, id],
        )?;
        if changed != 0 {
            self.events
                .emit(crate::core::events::DataEvent::DownloadProgress {
                    id: id.to_owned(),
                    downloaded,
                    total,
                });
        }
        Ok(())
    }

    /// Late result write-back. Uses `UPDATE` rather than `INSERT OR REPLACE`
    /// so a task removed while its transfer was running can never come back.
    pub fn finish_download(&self, task: &DownloadTask) -> anyhow::Result<()> {
        anyhow::ensure!(
            matches!(
                task.status,
                DownloadStatus::Completed | DownloadStatus::Error
            ),
            "下载结果必须为已完成或出错状态"
        );
        let changed = self.conn.lock().unwrap().execute(
            "UPDATE download_list
             SET status = ?1, status_text = ?2, downloaded = ?3, total = ?4
             WHERE id = ?5 AND status = 'Run'",
            params![
                task.status.as_str(),
                task.status_text,
                i64::try_from(task.downloaded)?,
                i64::try_from(task.total)?,
                task.id,
            ],
        )?;
        if changed > 0 {
            self.bump_download();
        }
        Ok(())
    }

    pub fn pause_download_if_running(&self, id: &str, text: &str) {
        if let Err(error) = self.try_pause_download_if_running(id, text) {
            eprintln!("暂停下载任务失败: {error}");
        }
    }

    pub(crate) fn try_pause_download_if_running(&self, id: &str, text: &str) -> anyhow::Result<()> {
        self.mutate_downloads(
            "UPDATE download_list SET status = 'Pause', status_text = ?1 WHERE id = ?2 AND status = 'Run'",
            params![text, id],
        )
    }

    pub fn export_lists_json(&self) -> anyhow::Result<String> {
        let mut conn = self.reader.lock().unwrap();
        let tx = conn.transaction()?;
        let dump = Self::export_lists_on(&tx)?;
        tx.commit()?;
        Ok(serde_json::to_string_pretty(&dump)?)
    }

    /// Both domains belong to the same SQLite read snapshot, even when another
    /// connection commits an import while this export is in progress.
    pub fn export_library_snapshot(&self) -> anyhow::Result<(serde_json::Value, Vec<String>)> {
        let mut conn = self.reader.lock().unwrap();
        let tx = conn.transaction()?;
        let lists = Self::export_lists_on(&tx)?;
        let dislikes = Self::dislikes_on(&tx)?;
        tx.commit()?;
        Ok((lists, dislikes))
    }

    fn export_lists_on(conn: &Connection) -> anyhow::Result<serde_json::Value> {
        let lists = Self::lists_on(conn)?;
        let mut dump = Vec::new();
        for list in lists {
            let musics = Self::list_musics_on(conn, &list.id)?;
            dump.push(serde_json::json!({
                "id": list.id,
                "name": list.name,
                "source": list.source.map(|s| s.id()),
                "sourceListId": list.source_list_id,
                "list": musics,
            }));
        }
        Ok(serde_json::Value::Array(dump))
    }

    pub fn import_lists_json(&self, raw: &str) -> anyhow::Result<usize> {
        self.import_snapshot_json(raw, "[]").map(|counts| counts.0)
    }

    pub fn import_snapshot_json(
        &self,
        raw: &str,
        dislikes: &str,
    ) -> anyhow::Result<(usize, usize)> {
        #[derive(serde::Deserialize)]
        struct ImportedList {
            id: String,
            name: String,
            #[serde(default)]
            source: Option<String>,
            #[serde(default, rename = "sourceListId")]
            source_list_id: Option<String>,
            list: Vec<MusicInfo>,
        }
        let mut lists: Vec<ImportedList> = serde_json::from_str(raw)?;
        // Only split incoming legacy data. Existing memberships and modern
        // snapshots (including an explicitly empty local list) are intentional.
        let legacy = !lists.iter().any(|list| list.id == LIST_LOCAL);
        let rules: Vec<String> = serde_json::from_str(dislikes)?;
        for list in &lists {
            anyhow::ensure!(!list.id.trim().is_empty(), "列表 ID 为空");
            anyhow::ensure!(
                list.source
                    .as_deref()
                    .is_none_or(|s| Source::try_from_id(s).is_some()),
                "未知列表音源"
            );
            anyhow::ensure!(
                list.list.iter().all(|music| !music.id.trim().is_empty()),
                "歌曲 ID 为空"
            );
        }
        let mut connection = self.conn.lock().unwrap();
        let transaction = connection.transaction()?;
        let mut count = 0;
        for (position, list) in lists.iter_mut().enumerate() {
            if !super::models::is_builtin_list(&list.id) {
                transaction.execute(
                    "INSERT INTO my_list(id,name,source,source_list_id,position) VALUES(?1,?2,?3,?4,?5)
                     ON CONFLICT(id) DO UPDATE SET name=excluded.name,source=excluded.source,source_list_id=excluded.source_list_id",
                    params![list.id, list.name, list.source, list.source_list_id, 100 + position as i64],
                )?;
            }
            count += list.list.len();
            if legacy && list.id == LIST_DEFAULT {
                let local: Vec<_> = list
                    .list
                    .extract_if(.., |track| {
                        track.source == Source::Local && track.has_local_file_path()
                    })
                    .collect();
                Self::add_musics_transaction(&transaction, LIST_LOCAL, &local, false)?;
            }
            Self::add_musics_transaction(&transaction, &list.id, &list.list, false)?;
        }
        for rule in &rules {
            transaction.execute(
                "INSERT OR IGNORE INTO dislike(rule) VALUES(?1)",
                params![rule.trim()],
            )?;
        }
        transaction.commit()?;
        drop(connection);
        *self.dislikes.lock().unwrap() = None;
        self.bump();
        Ok((count, rules.len()))
    }
}

fn invalid_column(index: usize, message: &'static str) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        index,
        rusqlite::types::Type::Text,
        Box::new(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            message,
        )),
    )
}

fn map_music(row: &rusqlite::Row) -> rusqlite::Result<MusicInfo> {
    let id: String = row.get(0)?;
    if id.trim().is_empty() {
        return Err(invalid_column(0, "歌曲 ID 为空"));
    }
    let qualitys: String = row.get(10)?;
    let meta: Option<String> = row.get(11)?;
    Ok(MusicInfo {
        id,
        name: row.get(1)?,
        singer: row.get(2)?,
        album: row.get(3)?,
        source: Source::try_from_id(&row.get::<_, String>(4)?)
            .ok_or_else(|| invalid_column(4, "未知音源"))?,
        interval: row.get(5)?,
        duration_ms: row.get(6)?,
        pic_url: row.get(7)?,
        file_path: row.get(8)?,
        song_id: row.get(9)?,
        qualitys: serde_json::from_str(&qualitys).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                10,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?,
        meta: meta
            .map(|raw| serde_json::from_str(&raw))
            .transpose()
            .map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    11,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local_song(id: &str) -> MusicInfo {
        MusicInfo::local(
            id.into(),
            id.into(),
            "artist".into(),
            "album".into(),
            format!("/home/music/artist/album/disc01/{id}.flac"),
            247000,
        )
    }

    fn list_ids(db: &Db, list: &str) -> Vec<String> {
        db.list_musics(list)
            .unwrap()
            .into_iter()
            .map(|song| song.id)
            .collect()
    }

    #[test]
    fn legacy_database_moves_tracks_once_and_stays_within_sync_budget() {
        let fixture = Fixture::new();
        let db = fixture.db();
        db.conn
            .lock()
            .unwrap()
            .execute("DELETE FROM my_list WHERE id=?1", [LIST_LOCAL])
            .unwrap();
        let tracks: Vec<_> = (0..4500)
            .map(|i| local_song(&format!("local-{i}")))
            .collect();
        db.add_musics(LIST_DEFAULT, &tracks, false).unwrap();
        let limit = 2 * 1024 * 1024;
        let before = db.export_sync_snapshot(limit).unwrap().len();
        db.set_lyric_offset("local-12", 300).unwrap();
        db.try_set_kv(backup::PLAYBACK_SESSION_KEY, &serde_json::json!({
            "music": tracks[12], "list_id": LIST_DEFAULT, "temporary": false, "position_ms": 3000
        }).to_string()).unwrap();
        let upgraded = Db::open(fixture.path.clone()).unwrap();
        let after = upgraded.export_sync_snapshot(limit).unwrap().len();
        assert!(after < before + 256, "sync grew from {before} to {after}");
        assert!(list_ids(&upgraded, LIST_DEFAULT).is_empty());
        let ids = list_ids(&upgraded, LIST_LOCAL);
        assert!(ids.iter().eq(tracks.iter().map(|song| &song.id)));
        assert_eq!(upgraded.lyric_offset("local-12").unwrap(), 300);
        let session: serde_json::Value =
            serde_json::from_str(&upgraded.get_kv(backup::PLAYBACK_SESSION_KEY).unwrap()).unwrap();
        assert_eq!(session["list_id"], LIST_LOCAL);
        assert_eq!(session["position_ms"], 3000);
        assert_eq!(session["music"]["id"], "local-12");
    }

    #[test]
    fn failed_local_migration_rolls_back_membership_and_retries() {
        let fixture = Fixture::new();
        let db = fixture.db();
        db.add_musics(LIST_DEFAULT, &[local_song("old")], false)
            .unwrap();
        db.conn
            .lock()
            .unwrap()
            .execute_batch(
                "DELETE FROM my_list WHERE id='local_music';
             CREATE TRIGGER fail_move BEFORE UPDATE ON my_list_music_info_order
             BEGIN SELECT RAISE(ABORT,'fail'); END;",
            )
            .unwrap();
        assert!(Db::open(fixture.path.clone()).is_err());
        assert_eq!(list_ids(db, LIST_DEFAULT), ["old"]);
        assert!(!db.lists().unwrap().iter().any(|l| l.id == LIST_LOCAL));
        db.conn
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER fail_move")
            .unwrap();
        let upgraded = Db::open(fixture.path.clone()).unwrap();
        assert_eq!(list_ids(&upgraded, LIST_LOCAL), ["old"]);
        assert!(list_ids(&upgraded, LIST_DEFAULT).is_empty());
    }

    #[test]
    fn legacy_and_modern_imports_preserve_explicit_playlist_memberships() {
        let fixture = Fixture::new();
        let db = fixture.db();
        let remote = MusicInfo {
            source: Source::Kw,
            ..song("online")
        };
        let songs = [
            local_song("z"),
            remote,
            local_song("a"),
            song("missing-path"),
        ];
        db.add_musics(LIST_DEFAULT, &songs, false).unwrap();
        db.add_musics(LIST_LOVE, &songs[..1], false).unwrap();
        let mut old = db.export_data_backup().unwrap();
        old.lists.retain(|list| list.id != LIST_LOCAL);
        let json = serde_json::to_string(&old.lists).unwrap();
        let check = || {
            assert_eq!(list_ids(db, LIST_LOCAL), ["z", "a"]);
            assert_eq!(list_ids(db, LIST_DEFAULT), ["online", "missing-path"]);
            assert_eq!(list_ids(db, LIST_LOVE), ["z"]);
            assert_eq!(db.search_local("z", 1).unwrap().1, 1);
        };
        db.restore_data_backup_with(&old, || Ok(())).unwrap();
        check();
        db.remove_musics(LIST_LOCAL, &["z".into(), "a".into()])
            .unwrap();
        assert_eq!(db.import_lists_json(&json).unwrap(), 5);
        check();
        assert_eq!(db.import_snapshot_json(&json, "[]").unwrap(), (5, 0));
        check();
        assert!(db.remove_list(LIST_LOCAL).is_err());
        assert!(db.rename_list(LIST_LOCAL, "other").is_err());
        db.remove_musics(LIST_LOCAL, &["z".into(), "a".into()])
            .unwrap();
        db.add_musics(LIST_DEFAULT, &[local_song("intentional")], false)
            .unwrap();
        db.import_lists_json(&db.export_lists_json().unwrap())
            .unwrap();
        let modern = db.export_data_backup().unwrap();
        db.restore_data_backup_with(&modern, || Ok(())).unwrap();
        db.ensure_builtin_lists().unwrap();
        assert!(list_ids(db, LIST_LOCAL).is_empty());
        assert_eq!(
            list_ids(db, LIST_DEFAULT),
            ["online", "missing-path", "intentional"]
        );
    }

    #[test]
    fn every_local_list_write_requires_a_file_path_and_rolls_back_invalid_batches() {
        let fixture = Fixture::new();
        let db = fixture.db();
        let downloaded = MusicInfo {
            source: Source::Kw,
            ..local_song("downloaded")
        };
        db.add_musics(LIST_LOCAL, &[downloaded], false).unwrap();
        let revision = db.revision();
        for path in [
            None,
            Some(""),
            Some("  "),
            Some("https://example.invalid/song"),
        ] {
            let bad = MusicInfo {
                source: Source::Kw,
                file_path: path.map(str::to_owned),
                ..song("online")
            };
            assert!(db
                .add_musics(LIST_LOCAL, &[local_song("ok"), bad.clone()], false)
                .is_err());
            let raw = serde_json::json!([
                {"id":LIST_DEFAULT,"name":"default","list":[song("other")]},
                {"id":LIST_LOCAL,"name":"local","list":[bad]}
            ])
            .to_string();
            assert!(db.import_snapshot_json(&raw, "[]").is_err());
            assert!(db.import_lists_json(&raw).is_err());
            let mut backup = db.export_data_backup().unwrap();
            backup
                .lists
                .iter_mut()
                .find(|l| l.id == LIST_LOCAL)
                .unwrap()
                .list
                .push(bad);
            assert!(backup.validate().is_err());
            assert!(db
                .restore_data_backup_with(&backup, || panic!("invalid backup"))
                .is_err());
        }
        assert_eq!(list_ids(db, LIST_LOCAL), ["downloaded"]);
        assert!(list_ids(db, LIST_DEFAULT).is_empty());
        assert_eq!(db.revision(), revision);
    }

    #[test]
    fn local_search_deduplicates_filters_and_decodes_only_the_page() {
        let fixture = crate::test_support::TestDb::new();
        let db = fixture.db();
        let songs: Vec<_> = (0..102)
            .map(|i| MusicInfo {
                id: format!("id-{i}"),
                name: format!("Été {i}"),
                meta: Some(serde_json::json!({"i":i})),
                ..Default::default()
            })
            .collect();
        db.add_musics(LIST_DEFAULT, &songs, false).unwrap();
        db.add_musics(
            LIST_LOVE,
            &[
                songs[0].clone(),
                MusicInfo {
                    id: "favorite".into(),
                    singer: "ÉTÉ".into(),
                    ..Default::default()
                },
            ],
            false,
        )
        .unwrap();
        db.try_add_dislike("Été 0").unwrap();
        db.conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE my_list_music_info SET meta='broken' WHERE id='id-101'",
                [],
            )
            .unwrap();
        let (first, total) = db.search_local("été", 1).unwrap();
        assert_eq!((first.len(), total), (30, 102));
        assert_eq!(first[0].meta, Some(serde_json::json!({"i":1})));
        assert!(db.search_local("été", 4).is_err());
        assert!(db.search_local("été", u32::MAX).unwrap().0.is_empty());
        assert!(db.search_list_musics(LIST_DEFAULT, "", 1).unwrap().has_more);
        assert!(db.search_list_musics(LIST_DEFAULT, "", 2).is_err());
    }

    #[test]
    fn strict_queries_distinguish_missing_busy_corrupt_and_sql_failure() {
        let fixture = crate::test_support::TestDb::new();
        let db = fixture.db();
        assert!(db.read_kv("missing").unwrap().is_none());
        assert!(db.read_music_meta("missing").unwrap().is_none());
        assert_eq!(
            db.try_has_in_list(LIST_LOVE, "missing").unwrap(),
            Some(false)
        );
        {
            let _reader = db.reader.lock().unwrap();
            assert_eq!(db.try_has_in_list(LIST_LOVE, "missing").unwrap(), None);
            assert_eq!(db.try_history(5).unwrap(), None);
        }
        db.add_musics(
            LIST_DEFAULT,
            &[MusicInfo {
                id: "bad".into(),
                ..Default::default()
            }],
            false,
        )
        .unwrap();
        db.conn
            .lock()
            .unwrap()
            .execute_batch("UPDATE my_list_music_info SET meta='bad json'")
            .unwrap();
        assert!(db.read_music_meta("bad").is_err());
        db.conn.lock().unwrap().execute_batch("DROP TABLE kv; DROP TABLE lyric; DROP TABLE music_url; DROP TABLE dislike; DROP TABLE search_history; DROP TABLE my_list_music_info; DROP TABLE download_list").unwrap();
        assert!(db.read_kv("missing").is_err());
        assert!(db.read_lyric("missing").is_err());
        assert!(db.read_url("missing").is_err());
        assert!(db.try_has_in_list(LIST_LOVE, "missing").is_err());
        assert!(db.read_music_meta("missing").is_err());
        assert!(db.read_dislikes().is_err());
        assert!(db.check_disliked(&MusicInfo::default()).is_err());
        assert!(db.try_history(5).is_err());
        assert!(db.clear_history().is_err());
        assert!(db.clear_dislike().is_err());
        assert!(db.read_download_status("missing").is_err());
        assert!(db.try_downloads().is_err());
        assert!(db.download_list().is_err());
        assert!(db.waiting_downloads(5, false).is_err());
    }

    #[test]
    fn progress_events_only_follow_changed_running_rows_and_never_invalidate_the_list() {
        use crate::core::events::DataEvent;
        let fixture = Fixture::new();
        let db = fixture.db();
        db.save_download(&task("job")).unwrap();
        db.claim_download("job").unwrap();
        let revision = db.download_revision();
        let (tx, rx) = std::sync::mpsc::channel();
        let _sub = db.subscribe(move |event| tx.send(event).unwrap());
        for _ in 0..2 {
            db.try_set_download_progress("job", 75, 100).unwrap();
        }
        assert_eq!(db.download_revision(), revision);
        assert_eq!(
            rx.try_recv().unwrap(),
            DataEvent::DownloadProgress {
                id: "job".into(),
                downloaded: 75,
                total: 100
            }
        );
        db.set_download_status("job", DownloadStatus::Pause, "暂停")
            .unwrap();
        db.try_set_download_progress("job", 90, 100).unwrap();
        assert_eq!(db.download_by_id("job").unwrap().unwrap().downloaded, 75);
        db.remove_download("job").unwrap();
        db.try_set_download_progress("job", 100, 100).unwrap();
        assert_eq!(
            rx.try_iter().collect::<Vec<_>>(),
            [DataEvent::DownloadsChanged, DataEvent::DownloadsChanged]
        );
    }

    #[test]
    fn favorite_batch_is_literal_and_does_not_wait_for_busy_reader() {
        let fixture = Fixture::new();
        let db = fixture.db();
        let songs = [song("abc\"[]"), song("other"), song("abc\"[]")];
        db.toggle_favorite(&songs[0], false).unwrap();
        let ids = db.try_favorites(&songs).unwrap().unwrap();
        assert_eq!(ids.len(), 1);
        assert!(ids.contains(&songs[0].id));
        let _lock = db.reader.lock().unwrap();
        assert!(db.try_favorites(&songs).unwrap().is_none());
    }

    #[test]
    fn feature_search_scopes_playlist_escapes_literal_wildcards_and_pages_stably() {
        let fixture = crate::test_support::TestDb::new();
        let db = fixture.db();
        let songs: Vec<_> = (0..205)
            .map(|i| MusicInfo {
                id: format!("song-{i}"),
                name: format!("音乐 %_ {i}"),
                singer: "ARTIST".into(),
                meta: Some(serde_json::json!({"id": i})),
                ..Default::default()
            })
            .collect();
        db.add_musics(LIST_DEFAULT, &songs, false).unwrap();
        db.add_musics(
            LIST_LOVE,
            &[MusicInfo {
                id: "other".into(),
                name: "音乐".into(),
                ..Default::default()
            }],
            false,
        )
        .unwrap();
        db.add_musics(
            LIST_DEFAULT,
            &[MusicInfo {
                id: "unicode-case".into(),
                name: "Été Noir".into(),
                singer: "Björk".into(),
                ..Default::default()
            }],
            false,
        )
        .unwrap();
        let page1 = db.search_list_musics(LIST_DEFAULT, "音乐 %_", 1).unwrap();
        let page2 = db.search_list_musics(LIST_DEFAULT, "音乐 %_", 2).unwrap();
        let page3 = db.search_list_musics(LIST_DEFAULT, "音乐 %_", 3).unwrap();
        assert_eq!(page1.songs.len(), 100);
        assert_eq!(page2.songs[0].id, "song-100");
        assert_eq!(page3.songs.len(), 5);
        assert!(page1.has_more && page2.has_more && !page3.has_more);
        assert!(page2.songs[0].meta.is_some());
        assert!(db
            .search_list_musics(LIST_DEFAULT, "' OR 1=1 --", 1)
            .unwrap()
            .songs
            .is_empty());
        assert_eq!(
            db.search_list_musics(LIST_LOVE, "音乐", 1)
                .unwrap()
                .songs
                .len(),
            1
        );
        assert_eq!(
            db.search_list_musics(LIST_DEFAULT, "artist", 1)
                .unwrap()
                .songs
                .len(),
            100
        );
        assert_eq!(
            db.search_list_musics(LIST_DEFAULT, "été", 1)
                .unwrap()
                .songs
                .iter()
                .map(|song| song.id.as_str())
                .collect::<Vec<_>>(),
            ["unicode-case"]
        );
        assert_eq!(
            db.search_list_musics(LIST_DEFAULT, "BJÖRK", 1)
                .unwrap()
                .songs[0]
                .id,
            "unicode-case"
        );
        assert!(db
            .search_list_musics(LIST_DEFAULT, &"x".repeat(257), 1)
            .is_err());
    }

    struct Fixture {
        db: Option<Db>,
        path: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("lx-audit-{}.sqlite", uuid::Uuid::new_v4()));
            Self {
                db: Some(Db::open(path.clone()).unwrap()),
                path,
            }
        }

        fn db(&self) -> &Db {
            self.db.as_ref().unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            self.db.take();
            let _ = std::fs::remove_file(&self.path);
            for suffix in ["-wal", "-shm"] {
                let mut path = self.path.as_os_str().to_os_string();
                path.push(suffix);
                let _ = std::fs::remove_file(PathBuf::from(path));
            }
        }
    }

    fn song(id: &str) -> MusicInfo {
        MusicInfo {
            id: id.into(),
            name: id.into(),
            duration_ms: 1000,
            ..MusicInfo::default()
        }
    }

    #[test]
    fn rename_rejects_empty_missing_and_builtin_lists_without_revision() {
        let fixture = Fixture::new();
        let db = fixture.db();
        db.add_list(&Playlist {
            id: "custom".into(),
            name: "original".into(),
            source: None,
            source_list_id: None,
            position: 50,
        })
        .unwrap();
        let revision = db.revision();
        for (id, name) in [("custom", " \n "), ("missing", "new"), (LIST_LOVE, "new")] {
            assert!(db.rename_list(id, name).is_err());
            assert_eq!(db.revision(), revision);
        }
        db.rename_list("custom", "  新歌单  ").unwrap();
        assert_eq!(
            db.lists()
                .unwrap()
                .iter()
                .find(|list| list.id == "custom")
                .unwrap()
                .name,
            "新歌单"
        );
    }

    #[test]
    fn sidebar_counts_include_empty_lists_and_do_not_decode_song_metadata() {
        let fixture = Fixture::new();
        let db = fixture.db();
        db.add_musics(LIST_DEFAULT, &[song("one"), song("two")], false)
            .unwrap();
        db.conn
            .lock()
            .unwrap()
            .execute("UPDATE my_list_music_info SET meta='broken'", [])
            .unwrap();
        let counts = db.lists_with_counts().unwrap();
        assert_eq!(
            counts
                .iter()
                .find(|(list, _)| list.id == LIST_DEFAULT)
                .unwrap()
                .1,
            2
        );
        assert_eq!(
            counts
                .iter()
                .find(|(list, _)| list.id == LIST_LOVE)
                .unwrap()
                .1,
            0
        );
        assert!(db.export_library_snapshot().is_err());
    }

    #[test]
    fn library_snapshot_does_not_mix_concurrent_commits() {
        let fixture = Fixture::new();
        let db = fixture.db();
        db.add_musics(LIST_DEFAULT, &[song("one")], false).unwrap();
        let writer = Connection::open(&fixture.path).unwrap();
        writer
            .execute_batch(
                "UPDATE my_list_music_info SET name='0'; INSERT INTO dislike(rule) VALUES('0');",
            )
            .unwrap();
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut writer = writer;
                start.wait();
                for version in 1..150 {
                    let tx = writer.transaction().unwrap();
                    let version = version.to_string();
                    tx.execute("UPDATE my_list_music_info SET name=?1", [&version])
                        .unwrap();
                    tx.execute("DELETE FROM dislike", []).unwrap();
                    tx.execute("INSERT INTO dislike(rule) VALUES(?1)", [&version])
                        .unwrap();
                    tx.commit().unwrap();
                    std::thread::yield_now();
                }
            });
            start.wait();
            for _ in 0..150 {
                let (lists, rules) = db.export_library_snapshot().unwrap();
                let list = lists
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|list| list["id"] == LIST_DEFAULT)
                    .unwrap();
                assert_eq!(list["list"][0]["name"].as_str(), Some(rules[0].as_str()));
            }
        });
    }

    #[test]
    fn failed_delete_rolls_back_song_and_order_without_revision() {
        let fixture = Fixture::new();
        let db = fixture.db();
        db.add_musics(LIST_DEFAULT, &[song("one")], false).unwrap();
        let revision = db.revision();
        db.conn
            .lock()
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER fail_order_delete BEFORE DELETE ON my_list_music_info_order
             BEGIN SELECT RAISE(ABORT, 'fixture failure'); END;",
            )
            .unwrap();
        assert!(db.remove_musics(LIST_DEFAULT, &["one".into()]).is_err());
        assert_eq!(db.list_musics(LIST_DEFAULT).unwrap().len(), 1);
        assert_eq!(db.revision(), revision);
    }

    #[test]
    fn corrupt_metadata_makes_export_fail_instead_of_dropping_tracks() {
        let fixture = Fixture::new();
        let db = fixture.db();
        db.add_musics(LIST_DEFAULT, &[song("one")], false).unwrap();
        db.conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE my_list_music_info SET meta = 'invalid json' WHERE id = 'one'",
                [],
            )
            .unwrap();
        assert!(db.export_lists_json().is_err());
    }

    #[test]
    fn overflowing_duration_rolls_back_the_whole_batch() {
        let fixture = Fixture::new();
        let db = fixture.db();
        let revision = db.revision();
        let mut invalid = song("invalid");
        invalid.duration_ms = u64::MAX;
        assert!(db
            .add_musics(LIST_DEFAULT, &[song("valid"), invalid], false)
            .is_err());
        assert!(db.list_musics(LIST_DEFAULT).unwrap().is_empty());
        assert_eq!(db.revision(), revision);
    }

    fn task(id: &str) -> DownloadTask {
        DownloadTask {
            id: id.into(),
            music: song("track"),
            status: DownloadStatus::Waiting,
            status_text: String::new(),
            downloaded: 0,
            total: 0,
            quality: Quality::Q128k,
            save_path: "downloads/track.mp3".into(),
        }
    }

    #[test]
    fn invalid_target_or_song_id_does_not_create_orphans() {
        let fixture = Fixture::new();
        let db = fixture.db();
        let revision = db.revision();
        assert!(db.add_musics("missing", &[song("track")], false).is_err());
        assert!(db
            .add_musics(LIST_DEFAULT, &[song("valid"), song("")], false)
            .is_err());
        assert!(db.list_musics("missing").unwrap().is_empty());
        assert!(db.list_musics(LIST_DEFAULT).unwrap().is_empty());
        assert_eq!(db.revision(), revision);
    }

    #[test]
    fn unknown_source_cannot_be_exported_as_local() {
        let fixture = Fixture::new();
        let db = fixture.db();
        db.add_musics(LIST_DEFAULT, &[song("track")], false)
            .unwrap();
        db.conn
            .lock()
            .unwrap()
            .execute("UPDATE my_list_music_info SET source='future-source'", [])
            .unwrap();
        assert!(db.export_lists_json().is_err());
        assert!(db
            .import_lists_json(r#"[{"id":"test","name":"Test","source":"typo","list":[]}]"#)
            .is_err());
    }

    #[test]
    fn download_counters_reject_overflow_without_changing_existing_rows() {
        let fixture = Fixture::new();
        let db = fixture.db();
        let mut task = task("one");
        db.save_download(&task).unwrap();
        assert!(db.claim_download(&task.id).unwrap());
        let revision = db.download_revision();
        task.total = u64::MAX;
        assert!(db.save_download(&task).is_err());
        task.status = DownloadStatus::Completed;
        assert!(db.finish_download(&task).is_err());
        assert!(db.try_set_download_progress(&task.id, u64::MAX, 0).is_err());
        let tasks = db.try_downloads().unwrap();
        assert_eq!(tasks[0].status, DownloadStatus::Run);
        assert_eq!(tasks[0].total, 0);
        assert_eq!(db.download_revision(), revision);
    }

    #[test]
    fn malformed_downloads_are_errors_not_runnable_defaults() {
        let fixture = Fixture::new();
        let db = fixture.db();
        for sql in [
            "UPDATE download_list SET music_json='invalid'",
            "UPDATE download_list SET status='Unknown'",
            "UPDATE download_list SET quality='Unknown'",
            "UPDATE download_list SET downloaded=-1",
            "UPDATE download_list SET total=-1",
        ] {
            db.save_download(&task("one")).unwrap();
            db.conn.lock().unwrap().execute(sql, []).unwrap();
            assert!(db.try_downloads().is_err(), "{sql}");
        }
        db.conn
            .lock()
            .unwrap()
            .execute("UPDATE download_list SET status='Unknown'", [])
            .unwrap();
        assert!(db.read_download_status("one").is_err());
    }

    #[test]
    fn simultaneous_enqueues_on_two_connections_create_one_task() {
        let fixture = Fixture::new();
        let other = Db::open(fixture.path.clone()).unwrap();
        let barrier = std::sync::Barrier::new(2);
        let inserted = std::thread::scope(|scope| {
            let first = scope.spawn(|| {
                barrier.wait();
                fixture.db().enqueue_download(&task("first")).unwrap()
            });
            let second = scope.spawn(|| {
                barrier.wait();
                other.enqueue_download(&task("second")).unwrap()
            });
            usize::from(first.join().unwrap()) + usize::from(second.join().unwrap())
        });
        assert_eq!(inserted, 1);
        assert_eq!(fixture.db().try_downloads().unwrap().len(), 1);
    }

    #[test]
    fn full_playlist_keeps_legacy_orphans_ties_and_metadata_in_order() {
        let fixture = Fixture::new();
        let db = fixture.db();
        let mut songs = [song("z"), song("a"), song("missing"), song("top")];
        for music in &mut songs {
            music.name = music.id.clone();
            music.meta = Some(serde_json::json!({"track":music.id}));
        }
        db.add_musics(LIST_DEFAULT, &songs, false).unwrap();
        db.conn.lock().unwrap().execute_batch("DELETE FROM my_list_music_info_order WHERE music_info_id='missing';
            UPDATE my_list_music_info_order SET ord=CASE WHEN music_info_id='top' THEN -1 ELSE 7 END;").unwrap();
        let loaded = db.list_musics(LIST_DEFAULT).unwrap();
        assert_eq!(
            loaded.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["top", "missing", "a", "z"]
        );
        for music in loaded {
            assert_eq!(music.meta.unwrap()["track"], music.id);
        }
    }

    #[test]
    fn append_prepend_and_duplicate_keep_unique_stable_order() {
        let fixture = Fixture::new();
        let db = fixture.db();
        db.add_musics(LIST_DEFAULT, &[song("c"), song("d")], false)
            .unwrap();
        db.add_musics(LIST_DEFAULT, &[song("a"), song("b")], true)
            .unwrap();
        db.add_musics(LIST_DEFAULT, &[song("c"), song("e")], false)
            .unwrap();
        let ids: Vec<_> = db
            .list_musics(LIST_DEFAULT)
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(ids, ["a", "b", "d", "c", "e"]);
    }

    #[test]
    fn failed_mutations_do_not_advance_revisions_or_invalidate_valid_data() {
        let fixture = Fixture::new();
        let db = fixture.db();
        db.try_add_dislike("keep").unwrap();
        assert_eq!(db.dislikes(), ["keep"]);
        db.save_download(&task("one")).unwrap();
        let revision = db.revision();
        let download_revision = db.download_revision();
        db.conn.lock().unwrap().execute_batch(
            "CREATE TRIGGER fail_dislike_insert BEFORE INSERT ON dislike BEGIN SELECT RAISE(ABORT, 'fixture'); END;
             CREATE TRIGGER fail_dislike_delete BEFORE DELETE ON dislike BEGIN SELECT RAISE(ABORT, 'fixture'); END;
             CREATE TRIGGER fail_download_update BEFORE UPDATE ON download_list BEGIN SELECT RAISE(ABORT, 'fixture'); END;
             CREATE TRIGGER fail_download_delete BEFORE DELETE ON download_list BEGIN SELECT RAISE(ABORT, 'fixture'); END;"
        ).unwrap();
        assert!(db.try_add_dislike("new").is_err());
        assert!(db.remove_dislike("keep").is_err());
        assert!(db.clear_dislike().is_err());
        assert!(db.remove_download("one").is_err());
        assert!(db
            .set_download_status("one", DownloadStatus::Pause, "test")
            .is_err());
        assert_eq!(db.revision(), revision);
        assert_eq!(db.download_revision(), download_revision);
        assert_eq!(db.dislikes(), ["keep"]);
        assert_eq!(db.download_status("one"), Some(DownloadStatus::Waiting));
    }

    #[test]
    fn retry_cannot_duplicate_a_new_active_download_at_the_same_path() {
        let fixture = Fixture::new();
        let db = fixture.db();
        let mut old = task("old");
        old.status = DownloadStatus::Error;
        db.save_download(&old).unwrap();
        assert!(db.enqueue_download(&task("new")).unwrap());
        let revision = db.download_revision();
        assert!(!db
            .set_download_status("old", DownloadStatus::Waiting, "retry")
            .unwrap());
        assert_eq!(db.download_revision(), revision);
        assert_eq!(db.download_status("old"), Some(DownloadStatus::Error));
        db.remove_download("new").unwrap();
        assert!(db
            .set_download_status("old", DownloadStatus::Waiting, "retry")
            .unwrap());
    }

    #[test]
    fn user_pause_and_removal_win_over_late_worker_completion() {
        let fixture = Fixture::new();
        let db = fixture.db();
        let mut job = task("late");
        db.save_download(&job).unwrap();
        assert!(db.claim_download(&job.id).unwrap());
        assert!(db
            .set_download_status(&job.id, DownloadStatus::Pause, "pause")
            .unwrap());
        let revision = db.download_revision();
        job.status = DownloadStatus::Completed;
        db.finish_download(&job).unwrap();
        assert_eq!(db.download_status(&job.id), Some(DownloadStatus::Pause));
        assert_eq!(db.download_revision(), revision);
        assert!(db
            .set_download_status(&job.id, DownloadStatus::Waiting, "resume")
            .unwrap());
        assert!(db.claim_download(&job.id).unwrap());
        assert!(db.remove_download(&job.id).unwrap());
        let revision = db.download_revision();
        db.finish_download(&job).unwrap();
        assert_eq!(db.download_status(&job.id), None);
        assert_eq!(db.download_revision(), revision);
        assert!(db
            .set_download_status(&job.id, DownloadStatus::Completed, "illegal")
            .is_err());
    }

    #[test]
    fn data_subscribers_can_read_and_write_after_commit() {
        let fixture = Fixture::new();
        let db = std::sync::Arc::new(Db::open(fixture.path.clone()).unwrap());
        let weak = std::sync::Arc::downgrade(&db);
        let _subscription = db.subscribe(move |_| {
            let db = weak.upgrade().unwrap();
            assert_eq!(db.list_musics(LIST_DEFAULT).unwrap().len(), 1);
            db.set_kv("callback", "committed");
        });
        db.add_musics(LIST_DEFAULT, &[song("one")], false).unwrap();
        assert_eq!(db.get_kv("callback").as_deref(), Some("committed"));
        db.add_list(&Playlist {
            id: "custom".into(),
            name: "custom".into(),
            source: None,
            source_list_id: None,
            position: 4,
        })
        .unwrap();
        db.rename_list("custom", "renamed").unwrap();
        db.remove_list("custom").unwrap();
        db.save_download(&task("events")).unwrap();
        db.claim_download("events").unwrap();
        db.set_download_status("events", DownloadStatus::Pause, "pause")
            .unwrap();
        db.remove_download("events").unwrap();
    }

    #[test]
    fn enqueue_does_not_replace_an_existing_task_id_at_a_different_path() {
        let fixture = Fixture::new();
        let db = fixture.db();
        let original = task("same-id");
        db.enqueue_download(&original).unwrap();
        let revision = db.download_revision();
        let mut replacement = original.clone();
        replacement.save_path = "downloads/other.mp3".into();
        assert!(db.enqueue_download(&replacement).is_err());
        let tasks = db.try_downloads().unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].save_path, original.save_path);
        assert_eq!(db.download_revision(), revision);
    }

    #[test]
    fn dislike_matching_preserves_unicode_and_refreshes_after_mutations() {
        let fixture = Fixture::new();
        let db = fixture.db();
        let mut music = song("one");
        music.singer = "Björk".into();
        assert!(!db.is_disliked(&music));
        db.try_add_dislike("  BJÖRK  ").unwrap();
        assert!(db.is_disliked(&music));
        assert_eq!(db.dislikes(), ["BJÖRK"]);
        db.remove_dislike("BJÖRK").unwrap();
        assert!(!db.is_disliked(&music));
        music.album = "专辑".into();
        db.import_dislikes_json(r#"["  专辑  ", " "]"#).unwrap();
        assert!(db.is_disliked(&music));
        db.clear_dislike().unwrap();
        assert!(!db.is_disliked(&music));
    }

    #[test]
    fn finish_only_accepts_worker_terminal_states() {
        let fixture = Fixture::new();
        let db = fixture.db();
        let mut job = task("one");
        db.enqueue_download(&job).unwrap();
        db.claim_download(&job.id).unwrap();
        let revision = db.download_revision();
        for status in [
            DownloadStatus::Waiting,
            DownloadStatus::Run,
            DownloadStatus::Pause,
        ] {
            job.status = status;
            assert!(db.finish_download(&job).is_err());
            assert_eq!(db.download_status(&job.id), Some(DownloadStatus::Run));
            assert_eq!(db.download_revision(), revision);
        }
        job.status = DownloadStatus::Error;
        db.finish_download(&job).unwrap();
        assert_eq!(db.download_status(&job.id), Some(DownloadStatus::Error));
    }

    #[test]
    fn persisted_download_identity_and_path_must_be_valid() {
        for sql in [
            "UPDATE download_list SET id=' '",
            "UPDATE download_list SET save_path=' '",
            "UPDATE download_list SET music_id='different-track'",
        ] {
            let fixture = Fixture::new();
            let db = fixture.db();
            db.save_download(&task("one")).unwrap();
            db.conn.lock().unwrap().execute(sql, []).unwrap();
            assert!(db.try_downloads().is_err(), "{sql}");
        }
    }

    #[test]
    fn exported_list_and_song_ids_must_be_importable() {
        for sql in [
            "UPDATE my_list_music_info SET id=' '",
            "UPDATE my_list SET id=' ' WHERE id='default'",
        ] {
            let fixture = Fixture::new();
            let db = fixture.db();
            db.add_musics(LIST_DEFAULT, &[song("one")], false).unwrap();
            db.conn.lock().unwrap().execute(sql, []).unwrap();
            assert!(db.export_lists_json().is_err(), "{sql}");
        }
    }

    #[test]
    fn move_music_reorders_atomically_normalizes_ties_and_handles_boundaries() {
        let fixture = Fixture::new();
        let db = fixture.db();
        db.add_musics(LIST_DEFAULT, &[song("a"), song("b"), song("c")], false)
            .unwrap();
        // Inject duplicate ordinals to ensure move_music normalizes them cleanly.
        db.conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE my_list_music_info_order SET ord = 0 WHERE list_id = ?1",
                params![LIST_DEFAULT],
            )
            .unwrap();

        assert!(!db.move_music(LIST_DEFAULT, "a", MoveDirection::Up).unwrap());
        assert!(!db
            .move_music(LIST_DEFAULT, "c", MoveDirection::Down)
            .unwrap());
        assert!(!db
            .move_music(LIST_DEFAULT, "missing", MoveDirection::Top)
            .unwrap());

        assert!(db
            .move_music(LIST_DEFAULT, "c", MoveDirection::Top)
            .unwrap());
        let ids = |db: &Db| -> Vec<String> {
            db.list_musics(LIST_DEFAULT)
                .unwrap()
                .into_iter()
                .map(|m| m.id)
                .collect()
        };
        assert_eq!(ids(db), ["c", "a", "b"]);

        assert!(db
            .move_music(LIST_DEFAULT, "c", MoveDirection::Down)
            .unwrap());
        assert_eq!(ids(db), ["a", "c", "b"]);

        assert!(db.move_music(LIST_DEFAULT, "b", MoveDirection::Up).unwrap());
        assert_eq!(ids(db), ["a", "b", "c"]);

        // Repeated move-to-top remains bounded (normalized 1..=N ordinals).
        for _ in 0..5 {
            db.move_music(LIST_DEFAULT, "c", MoveDirection::Top)
                .unwrap();
            db.move_music(LIST_DEFAULT, "a", MoveDirection::Top)
                .unwrap();
        }
        assert_eq!(ids(db), ["a", "c", "b"]);
    }
}
