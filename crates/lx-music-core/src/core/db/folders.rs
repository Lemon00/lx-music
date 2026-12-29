//! On-demand local library updates. The preview is a private, automatically
//! deleted SQLite file, not a second in-memory copy of the music library.
use super::*;
use crate::{application::relink::Cancellation, player::local};
use anyhow::{ensure, Context, Result};
use std::collections::{HashMap, HashSet};
use std::path::Path;

// Keep the index usable by v2 writers: no connection-specific SQLite functions.
// Windows canonical paths may have verbatim drive/UNC prefixes and either slash.
const WINDOWS_PATH: &str =
    r"replace(replace(replace(path,'\','/'),'//?/UNC/','//'),'//?/','') COLLATE NOCASE";

// Restored Windows paths can occur on any OS. Keep the expression index
// partial so a native Unix library does not store a second copy of every path.
const WINDOWS_ROWS: &str = r"(file_path GLOB '?:*' OR substr(file_path,1,2) IN ('//','\\'))";

// Only exceptional spellings need a second lookup. The first separator of a
// UNC/verbatim prefix is not a repeated separator inside the path.
const ALIAS_ROWS: &str =
    r"(path GLOB '.[/\]*' OR path GLOB '*[/\].[/\]*' OR path GLOB '?*[/\][/\]*')";

pub(super) const LOCAL_FINGERPRINT: &str = "CASE WHEN json_valid(meta) THEN
    CASE WHEN json_type(meta,'$.lxLocalFingerprint')='text'
         THEN NULLIF(json_extract(meta,'$.lxLocalFingerprint'),'') END END";

#[derive(Clone, Copy)]
enum ReferenceQuery {
    Recordings,
    DirectoryOwners,
    FileOwners,
}

// Playback, manual relinking and root migration must agree about ownership,
// including songs that exist only in favorites or a custom playlist.
fn reference_query(windows: bool, query: ReferenceQuery) -> String {
    let (column, index, filter) = if windows {
        (
            WINDOWS_PATH.replace("path", "file_path"),
            "idx_local_windows_path",
            WINDOWS_ROWS,
        )
    } else {
        ("file_path".to_owned(), "idx_local_path", "1")
    };
    let owners = !matches!(query, ReferenceQuery::Recordings);
    let fields = if owners {
        "id,file_path".to_owned()
    } else {
        format!("id,file_path,{LOCAL_FINGERPRINT}")
    };
    let predicate = |column: &str| match query {
        ReferenceQuery::FileOwners => format!("{column} IN (?1,?2)"),
        _ => format!("{column}>=?1 AND {column}<?2"),
    };
    // An alias before the root can fall outside the indexed range. Include
    // only outliers and let the caller compare normalized path components.
    let aliases = ALIAS_ROWS.replace("path", "file_path");
    let range = predicate(&column);
    let mut sql = format!(
        "SELECT {fields} FROM my_list_music_info INDEXED BY {index}
        WHERE source='local' AND {filter} AND {range}
        UNION ALL SELECT {fields} FROM my_list_music_info INDEXED BY idx_local_path_aliases
        WHERE source='local' AND {aliases} AND NOT ({filter} AND {range})"
    );
    if owners {
        // The local list may also contain downloads with a platform identity.
        let range = predicate(if windows { WINDOWS_PATH } else { "path" });
        sql.push_str(&format!(
            " UNION ALL SELECT id,path FROM local_file_index WHERE {range}
              UNION ALL SELECT id,path FROM local_file_index INDEXED BY idx_folder_aliases
              WHERE {ALIAS_ROWS} AND NOT ({range})"
        ));
    }
    sql
}

fn snapshot_query(windows: bool) -> String {
    let path = if windows { WINDOWS_PATH } else { "path" };
    // Start with the path range, not the entire playlist. '/' and '0' are
    // adjacent in SQLite's byte order; the range excludes sibling prefixes.
    let fields = "SELECT i.path,i.id,CASE WHEN m.source='local' AND json_valid(m.meta)
            THEN m.meta END,i.bytes,i.modified,m.source<>'local',i.missing";
    let join =
        "CROSS JOIN my_list_music_info m ON m.id=i.id AND m.list_id=?1 AND i.path=m.file_path";
    // A dot *before* the selected root can put a restored path outside the
    // normal range. Only visit those outliers via the small partial index.
    let range = format!("{path}>=?2 AND {path}<?3");
    format!(
        "{fields} FROM local_file_index i {join} WHERE {range}
         UNION ALL {fields} FROM local_file_index i INDEXED BY idx_folder_aliases {join}
         WHERE {ALIAS_ROWS} AND NOT ({range})"
    )
}

fn needs_unicode_case(c: char) -> bool {
    !c.is_ascii() && (c.is_lowercase() || c.is_uppercase())
}

fn parent_bounds(key: &str) -> (String, String) {
    path_bounds(key.rsplit_once('/').map_or(key, |(parent, _)| parent))
}

fn path_bounds(root: &str) -> (String, String) {
    let mut key = path_key(root);
    // SQLite NOCASE only folds ASCII. If Unicode case matters, use a broader
    // indexed range and let relative() make the exact component comparison.
    if is_windows_path(root) {
        if let Some((i, _)) = key.char_indices().find(|&(_, c)| needs_unicode_case(c)) {
            key.truncate(key[..i].rfind('/').unwrap_or(0));
        }
    }
    (format!("{key}/"), format!("{key}0"))
}

/// Collect unusual spellings once per batch. Look up the actual rows in the
/// write transaction so that we also see earlier imports from the same batch.
#[derive(Default)]
pub(super) struct ImportPaths {
    aliases: HashMap<String, Vec<String>>,
    loaded_aliases: bool,
    unicode_ranges: HashSet<String>,
}

impl ImportPaths {
    pub(super) fn spellings(&mut self, db: &Connection, path: &str) -> Result<Vec<String>> {
        if !self.loaded_aliases {
            let mut stmt = db.prepare_cached(&format!(
                "SELECT DISTINCT file_path FROM my_list_music_info INDEXED BY idx_local_path_aliases
                 WHERE source='local' AND {}", ALIAS_ROWS.replace("path", "file_path")
            ))?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let raw: String = row.get(0)?;
                self.aliases.entry(path_key(&raw)).or_default().push(raw);
            }
            self.loaded_aliases = true;
        }
        let (plain, windows) = portable(path);
        let key = if windows {
            plain.to_lowercase()
        } else {
            plain.clone()
        };
        let mut paths = Vec::new();
        if windows {
            let column = WINDOWS_PATH.replace("path", "file_path");
            let select = format!(
                "SELECT DISTINCT file_path FROM my_list_music_info INDEXED BY idx_local_windows_path
                 WHERE source='local' AND {WINDOWS_ROWS} AND {column}"
            );
            if key.chars().any(needs_unicode_case) {
                let (start, end) = parent_bounds(&key);
                if self.unicode_ranges.insert(start.clone()) {
                    let mut stmt = db.prepare_cached(&format!("{select}>=?1 AND {column}<?2"))?;
                    let mut rows = stmt.query([start, end])?;
                    while let Some(row) = rows.next()? {
                        let raw: String = row.get(0)?;
                        if raw.chars().any(needs_unicode_case) {
                            self.aliases.entry(path_key(&raw)).or_default().push(raw);
                        }
                    }
                }
                // The next input may use another case variant in this batch.
                let spellings = self.aliases.entry(key.clone()).or_default();
                if !spellings.iter().any(|stored| stored == path) {
                    spellings.push(path.to_owned());
                }
            } else {
                let mut stmt = db.prepare_cached(&format!("{select}=?1 AND file_path<>?2"))?;
                let mut rows = stmt.query(params![plain, path])?;
                while let Some(row) = rows.next()? {
                    paths.push(row.get(0)?);
                }
            }
        }
        if let Some(aliases) = self.aliases.get(&key) {
            paths.extend(aliases.iter().filter(|raw| *raw != path).cloned());
        }
        Ok(paths)
    }
}

pub(super) fn install(tx: &Connection) -> Result<()> {
    let create_index: bool = tx.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='local_file_index')
         OR NOT EXISTS(SELECT 1 FROM sqlite_master WHERE type='trigger' AND name='folder_paths_INSERT')",
        [], |row| row.get(0),
    )?;
    tx.execute_batch("CREATE TABLE IF NOT EXISTS music_folders(key TEXT PRIMARY KEY,path TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS folder_epoch(revision INTEGER NOT NULL);
        INSERT INTO folder_epoch SELECT 0 WHERE NOT EXISTS(SELECT 1 FROM folder_epoch);
        CREATE TABLE IF NOT EXISTS local_file_index(
            id TEXT PRIMARY KEY, path TEXT NOT NULL, bytes INTEGER, modified INTEGER,
            missing INTEGER NOT NULL DEFAULT 0, album_artist TEXT,disc_number INTEGER,track_number INTEGER);
        CREATE INDEX IF NOT EXISTS idx_local_album ON local_file_index(album_artist,disc_number,track_number);
        CREATE INDEX IF NOT EXISTS idx_folder_file_path ON local_file_index(path);")?;
    tx.execute_batch(&format!(
        "CREATE INDEX IF NOT EXISTS idx_folder_aliases ON local_file_index(path,id) WHERE {ALIAS_ROWS};
         CREATE INDEX IF NOT EXISTS idx_local_path ON my_list_music_info(file_path) WHERE source='local';
         CREATE INDEX IF NOT EXISTS idx_local_path_aliases ON my_list_music_info(file_path,id)
             WHERE source='local' AND {};
         CREATE INDEX IF NOT EXISTS idx_local_windows_path ON my_list_music_info({})
             WHERE source='local' AND {WINDOWS_ROWS};",
        ALIAS_ROWS.replace("path", "file_path"), WINDOWS_PATH.replace("path", "file_path")
    ))?;
    if cfg!(windows) {
        tx.execute_batch(&format!(
            "CREATE INDEX IF NOT EXISTS idx_folder_windows ON local_file_index({WINDOWS_PATH});"
        ))?;
    }
    if create_index {
        // Replace the old source='local' triggers once. Backfill without file
        // IO or disturbing previously verified stamps on existing local rows.
        tx.execute_batch(
            "DROP TRIGGER IF EXISTS folder_INSERT;
            DROP TRIGGER IF EXISTS folder_UPDATE; DROP TRIGGER IF EXISTS folder_DELETE;
            UPDATE folder_epoch SET revision=revision+1;",
        )?;
        tx.execute("INSERT OR IGNORE INTO local_file_index(id,path,album_artist,disc_number,track_number)
            SELECT id,file_path,CASE WHEN json_valid(meta) THEN json_extract(meta,'$.album_artist') END,
                CASE WHEN json_valid(meta) THEN json_extract(meta,'$.disc_number') END,
                CASE WHEN json_valid(meta) THEN json_extract(meta,'$.track_number') END
            FROM my_list_music_info WHERE list_id=? AND length(trim(file_path, char(9,10,11,12,13,32)))>0
                AND instr(file_path,'://')=0 AND instr(file_path,char(0))=0",[LIST_LOCAL])?;
    }
    // Triggers also cover ordinary imports, relinking, legacy writers and backup
    // restore. A change anywhere in the local list invalidates old previews.
    for (event, row) in [("INSERT", "NEW"), ("UPDATE", "NEW"), ("DELETE", "OLD")] {
        // A root mapping also includes local files held only by favorites or
        // custom playlists. Ordinary online playlist edits need not invalidate it.
        let referenced = match event {
            "INSERT" => "NEW.source='local'",
            "DELETE" => "OLD.source='local'",
            _ => "OLD.source='local' OR NEW.source='local'",
        };
        let refresh = if event == "DELETE" {
            ""
        } else {
            "INSERT OR REPLACE INTO local_file_index(id,path,album_artist,disc_number,track_number)
             SELECT NEW.id,NEW.file_path,json_extract(NEW.meta,'$.album_artist'),
             json_extract(NEW.meta,'$.disc_number'),json_extract(NEW.meta,'$.track_number')
             WHERE length(trim(NEW.file_path, char(9,10,11,12,13,32)))>0
                AND instr(NEW.file_path,'://')=0 AND instr(NEW.file_path,char(0))=0;"
        };
        tx.execute_batch(&format!(
            "CREATE TRIGGER IF NOT EXISTS folder_paths_{event} AFTER {event} ON my_list_music_info
            WHEN {row}.list_id='{LIST_LOCAL}' BEGIN
            UPDATE folder_epoch SET revision=revision+1;
            DELETE FROM local_file_index WHERE id={row}.id; {refresh} END;
            CREATE TRIGGER IF NOT EXISTS folder_reference_{event} AFTER {event} ON my_list_music_info
            WHEN {row}.list_id<>'{LIST_LOCAL}' AND ({referenced}) BEGIN
            UPDATE folder_epoch SET revision=revision+1; END;"
        ))?;
    }
    Ok(())
}

// Normalize legacy Windows paths even when restoring on Linux. Keep the original
// spelling for filesystem access, especially when migrating onto case-sensitive disks.
pub(crate) fn is_windows_path(path: &str) -> bool {
    path.as_bytes().get(1) == Some(&b':') || path.starts_with(r"\\") || path.starts_with("//")
}
fn portable(path: &str) -> (String, bool) {
    let windows = is_windows_path(path);
    let mut text = if windows {
        path.replace('\\', "/")
    } else {
        path.to_owned()
    };
    if let Some(rest) = text.strip_prefix("//?/UNC/") {
        text = format!("//{rest}");
    } else if let Some(rest) = text.strip_prefix("//?/") {
        text = rest.into();
    }
    // Remove only components that never change the destination. Resolving
    // `..` lexically would be wrong across a symlink; relative() rejects it.
    let prefix = if text.starts_with("//") {
        2
    } else {
        usize::from(text.starts_with('/'))
    };
    let body = &text[prefix..];
    if body.starts_with("./") || body.contains("/./") || body.ends_with("/.") || body.contains("//")
    {
        let mut clean = String::with_capacity(text.len());
        clean.push_str(&text[..prefix]);
        for part in body.split('/').filter(|p| !p.is_empty() && *p != ".") {
            if clean.len() > prefix {
                clean.push('/');
            }
            clean.push_str(part);
        }
        text = clean;
    }
    text.truncate(text.trim_end_matches('/').len());
    (text, windows)
}

pub(crate) fn path_key(path: &str) -> String {
    comparison_key(portable(path))
}

fn comparison_key((text, windows): (String, bool)) -> String {
    if windows {
        text.to_lowercase()
    } else {
        text
    }
}

pub(crate) fn relative(path: &str, root: &str) -> Option<PathBuf> {
    let (text, windows) = portable(path);
    let (base, _) = portable(root);
    let mut parts = text.split('/');
    for expected in base.split('/') {
        let part = parts.next()?;
        if part != expected && (!windows || part.to_lowercase() != expected.to_lowercase()) {
            return None;
        }
    }
    let mut result = PathBuf::new();
    for part in parts {
        if matches!(part, "" | "." | "..") || (windows && part.contains(':')) {
            return None;
        }
        result.push(part);
    }
    (!result.as_os_str().is_empty()).then_some(result)
}

fn text(path: &Path) -> Result<&str> {
    path.to_str().context("目录或文件名不是有效 Unicode")
}
fn is_missing(path: &Path) -> bool {
    matches!(path.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
}
fn stamp(path: &Path) -> Result<(i64, i64)> {
    let meta = path.symlink_metadata()?;
    ensure!(meta.is_file(), "文件类型已改变");
    Ok((
        meta.len().try_into()?,
        meta.modified()?
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
            .try_into()?,
    ))
}
pub(super) fn revision(db: &Connection) -> Result<i64> {
    Ok(db.query_row("SELECT revision FROM folder_epoch", [], |r| r.get(0))?)
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub added: usize,
    pub changed: usize,
    pub missing: usize,
    pub failed: usize,
    pub unchanged: usize,
    pub reads: usize,
}
#[derive(Debug)]
pub struct Preview {
    db_path: PathBuf,
    root: PathBuf,
    revision: i64,
    stage: parking_lot::Mutex<Stage>,
    pub counts: Counts,
}
#[derive(Debug)]
struct Stage {
    db: Connection,
    selected: (usize, usize),
}

// Only the private preview stores these discriminants, never a library or backup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i64)]
pub enum ChangeKind {
    Changed,
    Added,
    Missing,
    Failed,
    Unchanged,
    Refresh,
}
use ChangeKind::*;

impl ChangeKind {
    pub fn selectable(self) -> bool {
        matches!(self, Added | Changed)
    }
}
impl rusqlite::ToSql for ChangeKind {
    fn to_sql(&self) -> rusqlite::Result<rusqlite::types::ToSqlOutput<'_>> {
        Ok((*self as i64).into())
    }
}
impl rusqlite::types::FromSql for ChangeKind {
    fn column_result(value: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
        let n = value.as_i64()?;
        [Changed, Added, Missing, Failed, Unchanged, Refresh]
            .into_iter()
            .find(|kind| *kind as i64 == n)
            .ok_or(rusqlite::types::FromSqlError::OutOfRange(n))
    }
}

#[derive(Debug)]
pub struct Difference {
    pub path: String,
    pub kind: ChangeKind,
    pub selected: bool,
}
pub const PAGE_SIZE: usize = 40;

struct IndexedFile {
    meta: Option<String>,
    stamp: Option<(i64, i64)>,
    platform: bool,
}

impl IndexedFile {
    // Diff the imported scalar tags before taking the library write lock. The
    // epoch check protects this snapshot. Null and absent tags are equivalent.
    fn compare(&self, song: &MusicInfo) -> Result<(ChangeKind, Option<String>)> {
        let old: serde_json::Value = serde_json::from_str(self.meta.as_deref().unwrap_or("null"))?;
        if old["lxLocalFingerprint"].as_str() != song.local_fingerprint() {
            return Ok((Changed, None));
        }
        let tags = song
            .meta
            .as_ref()
            .and_then(|m| m.as_object())
            .context("缺少本地文件标签")?;
        let patch = tags
            .iter()
            .any(|(k, v)| old[k] != *v)
            .then(|| serde_json::to_string(tags))
            .transpose()?;
        Ok((Refresh, patch))
    }
}

// Compare both sides using the same keys as the folder preview. Never open
// files or rewrite stored paths under the database lock.
fn indexed_owner(db: &Connection, path: &str, canonical: &str, id: &str) -> Result<bool> {
    let windows = is_windows_path(canonical);
    // Keep the actual spelling on the fast path: SQLite cannot case-fold É.
    let paths = [portable(path), portable(canonical)];
    let keys = paths.clone().map(comparison_key);
    let occupied = |query, first: &str, second: &str| -> Result<bool> {
        let mut stmt = db.prepare_cached(&reference_query(windows, query))?;
        let mut rows = stmt.query([first, second])?;
        while let Some(row) = rows.next()? {
            if row.get_ref(0)?.as_str()? != id
                && keys.contains(&path_key(row.get_ref(1)?.as_str()?))
            {
                return Ok(true);
            }
        }
        Ok(false)
    };
    if occupied(ReferenceQuery::FileOwners, &paths[0].0, &paths[1].0)? {
        return Ok(true);
    }
    // NOCASE misses Windows names differing in non-ASCII case.
    if windows {
        for (i, key) in keys.iter().enumerate() {
            if (i == 1 && key == &keys[0]) || !key.chars().any(needs_unicode_case) {
                continue;
            }
            let (start, end) = parent_bounds(key);
            if occupied(ReferenceQuery::DirectoryOwners, &start, &end)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

impl Db {
    /// Snapshot only the two directory ranges. Group on the private disk-backed
    /// stage, not on the shared reader, so even a large scan is interruptible
    /// before its first group and releases the WAL snapshot before filesystem IO.
    pub(crate) fn stage_mapping(
        &self,
        stage: &Connection,
        old: &str,
        new: &str,
        cancel: &Cancellation,
    ) -> Result<i64> {
        let mut reader =
            Connection::open_with_flags(&self.path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let snapshot = reader.transaction()?;
        let epoch = revision(&snapshot)?;
        stage.execute_batch(
            "CREATE TABLE refs(id TEXT, key TEXT, path TEXT, fp TEXT);
            CREATE INDEX refs_by_song ON refs(id,key);
            CREATE TABLE owners(key TEXT,id TEXT,PRIMARY KEY(key,id)) WITHOUT ROWID;",
        )?;
        let mut any = false;
        for (root, owners) in [(old, false), (new, true)] {
            cancel.check()?;
            if owners && !any {
                break;
            }
            let (start, end) = path_bounds(root);
            let query = if owners {
                ReferenceQuery::DirectoryOwners
            } else {
                ReferenceQuery::Recordings
            };
            let mut stmt = snapshot.prepare(&reference_query(is_windows_path(root), query))?;
            let mut rows = stmt.query(params![start, end])?;
            let mut insert = stage.prepare(if owners {
                "INSERT OR IGNORE INTO owners VALUES(?,?)"
            } else {
                "INSERT INTO refs VALUES(?,?,?,?)"
            })?;
            while let Some(row) = rows.next()? {
                cancel.check()?;
                let path = row.get_ref(1)?.as_str()?;
                if relative(path, root).is_none() {
                    continue;
                }
                let id = row.get_ref(0)?.as_str()?;
                if owners {
                    insert.execute(params![path_key(path), id])?;
                } else {
                    insert.execute(params![
                        id,
                        path_key(path),
                        path,
                        row.get_ref(2)?.as_str_or_null()?
                    ])?;
                    any = true;
                }
            }
        }
        Ok(epoch)
    }

    pub(super) fn occupied(
        conn: &Connection,
        new: &str,
        id: &str,
        check_aliases: bool,
    ) -> Result<bool> {
        if check_aliases {
            return indexed_owner(conn, new, new, id);
        }
        Ok(conn.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM my_list_music_info WHERE source='local' AND file_path=?1 AND id<>?2)
             OR EXISTS(SELECT 1 FROM local_file_index WHERE path=?1 AND id<>?2)",
        )?.query_row(params![new, id], |r| r.get(0))?)
    }

    pub(crate) fn legacy_recording_matches(&self, path: &str, id: &str) -> Result<bool> {
        // Legacy playlists can contain relative paths, dot components or links.
        // Resolve the actual file before taking the reader lock, then probe both
        // spellings: imported owners are canonical, restored owners may not be.
        let canonical = Path::new(path).canonicalize()?;
        let canonical = text(&canonical)?;
        let mut expected = None;
        {
            let db = self.reader.lock().unwrap();
            if indexed_owner(&db, path, canonical, id)? {
                return Ok(false);
            }
            // A favorite or queued snapshot may predate the fingerprint stored
            // in another playlist. Only trust copies of this ID at this path.
            let keys = [path_key(path), path_key(canonical)];
            let mut stmt = db.prepare_cached(&format!(
                "SELECT file_path,{LOCAL_FINGERPRINT} FROM my_list_music_info
                 WHERE source='local' AND id=? AND file_path IS NOT NULL"
            ))?;
            let mut rows = stmt.query([id])?;
            while let Some(row) = rows.next()? {
                let Some(fp) = row.get::<_, Option<String>>(1)? else {
                    continue;
                };
                if keys.contains(&path_key(row.get_ref(0)?.as_str()?)) {
                    if expected.as_ref().is_some_and(|other| other != &fp) {
                        return Ok(false);
                    }
                    expected = Some(fp);
                }
            }
        }
        match expected {
            Some(fp) => Ok(local::local_content_fingerprint(Path::new(canonical))? == fp),
            None => Ok(true),
        }
    }

    pub(crate) fn folder_revision(&self) -> Result<i64> {
        revision(&self.reader.lock().unwrap())
    }

    pub fn music_folders(&self) -> Result<Vec<PathBuf>> {
        let db = self.reader.lock().unwrap();
        let mut stmt = db.prepare("SELECT path FROM music_folders ORDER BY key")?;
        let rows = stmt.query_map([], |r| Ok(PathBuf::from(r.get::<_, String>(0)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn forget_folder(&self, root: &Path) -> Result<()> {
        let mut db = self.conn.lock().unwrap();
        let tx = db.transaction()?;
        tx.execute(
            "DELETE FROM music_folders WHERE key=?1",
            [path_key(text(root)?)],
        )?;
        tx.execute("UPDATE folder_epoch SET revision=revision+1", [])?;
        tx.commit()?;
        Ok(())
    }

    pub fn scan_folder(&self, root: &Path, full: bool, cancel: &Cancellation) -> Result<Preview> {
        cancel.check()?;
        let root = root
            .canonicalize()
            .context("音乐目录不可用，请检查磁盘或权限")?;
        ensure!(root.is_dir(), "音乐目录不可用");
        let mut stage = Connection::open("")?;
        stage.execute_batch("PRAGMA cache_size=-1024;
            CREATE TABLE files(key TEXT PRIMARY KEY,path TEXT NOT NULL,old_id TEXT,meta TEXT,fp TEXT,platform INTEGER DEFAULT 0,was_missing INTEGER DEFAULT 0,
            bytes INTEGER,modified INTEGER,kind INTEGER NOT NULL,song TEXT,selected INTEGER DEFAULT 0,dirty INTEGER DEFAULT 1);
            CREATE INDEX by_change ON files(kind,key);")?;
        // One short snapshot, released before any directory walk or tag parsing.
        let epoch = {
            let mut reader = Connection::open_with_flags(
                &self.path,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?;
            let snapshot = reader.transaction()?;
            let epoch = revision(&snapshot)?;
            let root = text(&root)?;
            let (start, end) = path_bounds(root);
            let mut stmt = snapshot.prepare(&snapshot_query(is_windows_path(root)))?;
            let mut rows = stmt.query(params![LIST_LOCAL, start, end])?;
            let tx = stage.transaction()?;
            let mut insert = tx.prepare(
                "INSERT OR IGNORE INTO files
                (key,path,old_id,meta,bytes,modified,platform,was_missing,kind,dirty)
                VALUES(?,?,?,?,?,?,?,?,?,?)",
            )?;
            while let Some(row) = rows.next()? {
                cancel.check()?;
                let path: String = row.get(0)?;
                if relative(&path, root).is_none() {
                    continue;
                }
                let bytes: Option<i64> = row.get(3)?;
                let modified: Option<i64> = row.get(4)?;
                let missing: bool = row.get(6)?;
                insert.execute(params![
                    path_key(&path),
                    path,
                    row.get_ref(1)?.as_str()?,
                    row.get_ref(2)?.as_str_or_null()?,
                    bytes,
                    modified,
                    row.get::<_, bool>(5)?,
                    missing,
                    Missing,
                    !missing || bytes.is_some() || modified.is_some()
                ])?;
            }
            drop(insert);
            tx.commit()?;
            epoch
        };
        let mut reads = 0;
        let mut batch = stage.transaction()?;
        for entry in walkdir::WalkDir::new(&root).follow_links(false).max_open(8) {
            cancel.check()?;
            let entry = entry.context("无法完整读取音乐目录，已取消本次扫描")?;
            let path = entry.path();
            if !entry.file_type().is_file() || !local::audio_path(path) {
                continue;
            }
            let path = text(path)?;
            let key = path_key(path);
            let prior = batch
                .prepare_cached("SELECT meta,bytes,modified,platform FROM files WHERE key=?")?
                .query_row([&key], |r| {
                    Ok(IndexedFile {
                        meta: r.get(0)?,
                        stamp: r.get::<_, Option<i64>>(1)?.zip(r.get(2)?),
                        platform: r.get(3)?,
                    })
                })
                .optional()?;
            let info = stamp(Path::new(path));
            let same_stamp = info
                .as_ref()
                .is_ok_and(|&stamp| prior.as_ref().and_then(|p| p.stamp) == Some(stamp));
            // Never replace a downloaded platform ID, even during a full rescan.
            if prior.as_ref().is_some_and(|p| p.platform) || (!full && same_stamp) {
                batch
                    .prepare_cached("UPDATE files SET kind=?,dirty=was_missing WHERE key=?")?
                    .execute(params![Unchanged, key])?;
                continue;
            }
            reads += 1;
            let parsed = info.and_then(|before| {
                let song = local::import_local_file(Path::new(path))?;
                ensure!(
                    stamp(Path::new(path))? == before && song.file_path.as_deref() == Some(path),
                    "扫描期间文件已变化"
                );
                Ok((song, before))
            });
            let (kind, patch, song, bytes, modified) = match parsed {
                Ok((song, (bytes, modified))) => {
                    let (kind, patch) = match prior {
                        Some(old) => old.compare(&song)?,
                        None => (Added, None),
                    };
                    (kind, patch, Some(song), bytes, modified)
                }
                Err(_) => (Failed, None, None, 0, 0),
            };
            // Clean refreshes still require fingerprint verification at apply,
            // but neither a serialized track nor a library write.
            let fp = song.as_ref().and_then(MusicInfo::local_fingerprint);
            let dirty = kind != Refresh || patch.is_some() || !same_stamp;
            let raw = kind
                .selectable()
                .then(|| serde_json::to_string(&song))
                .transpose()?;
            batch.prepare_cached("INSERT INTO files(key,path,bytes,modified,kind,song,selected,fp,meta,dirty) VALUES(?,?,?,?,?,?,?,?,?,?)
                ON CONFLICT(key) DO UPDATE SET path=excluded.path,bytes=excluded.bytes,modified=excluded.modified,
                kind=excluded.kind,song=excluded.song,selected=excluded.selected,fp=excluded.fp,meta=excluded.meta,dirty=excluded.dirty")?
                .execute(params![key, path, bytes, modified, kind, raw, kind == Added, fp, patch, dirty])?;
            if reads % 128 == 0 {
                batch.commit()?;
                batch = stage.transaction()?;
            }
        }
        // An unvisited entry is not necessarily absent: e.g. a file became a
        // symlink, directory or unsupported format. Never follow it for import.
        {
            let mut skipped = batch.prepare("SELECT key,path FROM files WHERE kind=?")?;
            let mut rows = skipped.query([Missing])?;
            while let Some(row) = rows.next()? {
                cancel.check()?;
                let path = row.get::<_, String>(1)?;
                if !is_missing(Path::new(&path)) {
                    batch
                        .prepare_cached("UPDATE files SET kind=?,dirty=1 WHERE key=?")?
                        .execute(params![Failed, row.get_ref(0)?.as_str()?])?;
                }
            }
        }
        batch.commit()?;
        cancel.check()?;
        ensure!(root.is_dir(), "扫描期间目录已离线");
        stage.execute_batch("CREATE INDEX pending_writes ON files(key) WHERE dirty")?;
        let count = |kind: ChangeKind| {
            stage.query_row("SELECT count(*) FROM files WHERE kind=?", [kind], |r| {
                r.get::<_, usize>(0)
            })
        };
        let counts = Counts {
            added: count(Added)?,
            changed: count(Changed)?,
            missing: count(Missing)?,
            failed: count(Failed)?,
            unchanged: count(Unchanged)? + count(Refresh)?,
            reads,
        };
        Ok(Preview {
            db_path: self.path.clone(),
            root,
            revision: epoch,
            stage: parking_lot::Mutex::new(Stage {
                db: stage,
                selected: (counts.added, 0),
            }),
            counts,
        })
    }
}

impl Preview {
    pub fn page(&self, page: usize) -> Result<Vec<Difference>> {
        let stage = self.stage.lock();
        let mut stmt = stage.db.prepare(
            "SELECT path,kind,selected FROM files WHERE kind NOT IN (?,?)
             ORDER BY kind,key LIMIT ? OFFSET ?",
        )?;
        let rows = stmt.query_map(
            params![
                Unchanged,
                Refresh,
                PAGE_SIZE,
                page.checked_mul(PAGE_SIZE).context("页码无效")?
            ],
            |r| {
                Ok(Difference {
                    path: r.get(0)?,
                    kind: r.get(1)?,
                    selected: r.get(2)?,
                })
            },
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    pub fn select(&self, path: &str, selected: bool) -> Result<()> {
        let mut stage = self.stage.lock();
        let key = path_key(path);
        let (kind, previous): (ChangeKind, bool) =
            stage
                .db
                .query_row("SELECT kind,selected FROM files WHERE key=?", [&key], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?;
        ensure!(kind.selectable(), "只能选择新增或变更文件");
        if previous != selected {
            stage.db.execute(
                "UPDATE files SET selected=? WHERE key=?",
                params![selected, key],
            )?;
            let count = if kind == Added {
                &mut stage.selected.0
            } else {
                &mut stage.selected.1
            };
            if selected {
                *count += 1;
            } else {
                *count -= 1;
            }
        }
        Ok(())
    }
    pub fn selected(&self) -> (usize, usize) {
        self.stage.lock().selected
    }
    pub fn apply(&self, db: &Db, cancel: &Cancellation) -> Result<usize> {
        ensure!(db.path == self.db_path, "预览不属于当前曲库");
        cancel.check()?;
        let stage = self.stage.lock();
        std::fs::read_dir(&self.root).context("音乐目录已离线或不可读")?;
        let mut check = stage
            .db
            .prepare("SELECT path,bytes,modified,fp FROM files WHERE selected OR kind IN (?,?)")?;
        let mut rows = check.query([Refresh, Missing])?;
        while let Some(row) = rows.next()? {
            cancel.check()?;
            let path = PathBuf::from(row.get::<_, String>(0)?);
            let Some(fingerprint) = row.get_ref(3)?.as_str_or_null()? else {
                ensure!(is_missing(&path), "缺失文件状态已变化，请重新预览");
                continue;
            };
            ensure!(
                path.canonicalize()? == path
                    && stamp(&path)? == (row.get(1)?, row.get(2)?)
                    && fingerprint == local::local_content_fingerprint(&path)?,
                "文件已变化，请重新预览"
            );
        }
        drop(rows);
        drop(check);
        let mut stmt = stage.db.prepare(
            "SELECT old_id,kind,song,bytes,modified,selected,meta FROM files WHERE dirty ORDER BY key",
        )?;
        let mut rows = stmt.query([])?;
        cancel.check()?;
        let mut writer = db.conn.lock().unwrap();
        cancel.check()?;
        let tx = writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        ensure!(
            revision(&tx)? == self.revision,
            "目录或曲库已更新，请重新预览"
        );
        let root = text(&self.root)?;
        tx.execute(
            "INSERT INTO music_folders(key,path) VALUES(?,?) ON CONFLICT(key) DO UPDATE
             SET path=excluded.path WHERE path IS NOT excluded.path",
            params![path_key(root), root],
        )?;
        tx.execute("UPDATE folder_epoch SET revision=revision+1", [])?;
        let mut count = 0;
        let mut metadata_changed = false;
        let mut tracks = Vec::new();
        let mut stamps = Vec::new();
        let mut paths = ImportPaths::default();
        while let Some(row) = rows.next()? {
            cancel.check()?;
            let old: Option<String> = row.get(0)?;
            let kind: ChangeKind = row.get(1)?;
            if !row.get::<_, bool>(5)? && kind != Refresh {
                if old.is_none() {
                    continue;
                }
                tx.prepare_cached(
                    "UPDATE local_file_index SET missing=?1,bytes=NULL,modified=NULL
                     WHERE id=?2 AND (missing<>?1 OR bytes IS NOT NULL OR modified IS NOT NULL)",
                )?
                .execute(params![kind == Missing, old])?;
                continue;
            }
            let size: i64 = row.get(3)?;
            let modified: i64 = row.get(4)?;
            if kind == Refresh {
                if let Some(patch) = row.get_ref(6)?.as_str_or_null()? {
                    metadata_changed |= tx
                        .prepare_cached(
                            "UPDATE my_list_music_info SET meta=json_patch(COALESCE(meta,'{}'),?)
                         WHERE list_id=? AND id=?",
                        )?
                        .execute(params![patch, LIST_LOCAL, old])?
                        > 0;
                }
                tx.prepare_cached(
                    "UPDATE local_file_index SET bytes=?1,modified=?2,missing=0
                     WHERE id=?3 AND (bytes IS NOT ?1 OR modified IS NOT ?2 OR missing<>0)",
                )?
                .execute(params![size, modified, old])?;
            } else {
                if let Some(id) = old {
                    Db::remove_musics_on(&tx, LIST_LOCAL, &[id])?;
                }
                tracks.push(serde_json::from_str(row.get_ref(2)?.as_str()?)?);
                stamps.push((size, modified));
                count += 1;
                if tracks.len() == 128 {
                    write_batch(&tx, &mut tracks, &mut stamps, &mut paths)?;
                }
            }
        }
        write_batch(&tx, &mut tracks, &mut stamps, &mut paths)?;
        cancel.check()?;
        tx.commit()?;
        drop(writer);
        drop(rows);
        drop(stmt);
        drop(stage);
        if count > 0 || metadata_changed {
            db.bump();
        }
        Ok(count)
    }
}

fn write_batch(
    tx: &rusqlite::Transaction<'_>,
    tracks: &mut Vec<MusicInfo>,
    stamps: &mut Vec<(i64, i64)>,
    paths: &mut ImportPaths,
) -> Result<()> {
    if tracks.is_empty() {
        return Ok(());
    }
    let report = Db::write_musics(tx, LIST_LOCAL, tracks, false, Some(paths))?;
    for (i, id) in report.resolved_ids {
        tracks[i].id = id;
    }
    let mut update =
        tx.prepare_cached("UPDATE local_file_index SET bytes=?,modified=? WHERE id=?")?;
    for (song, (size, modified)) in tracks.drain(..).zip(stamps.drain(..)) {
        update.execute(params![size, modified, song.id])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{wav, TestDb};
    use std::fs;

    #[test]
    fn downloaded_platform_files_reserve_paths_after_upgrade_restore_and_rescan() {
        let fixture = TestDb::new();
        let db = fixture.db();
        let root = fixture.dir.join("downloads");
        fs::create_dir(&root).unwrap();
        let path = root.join("track.wav");
        fs::write(&path, wav()).unwrap();
        let song = MusicInfo {
            id: "kw_download".into(),
            source: Source::Kw,
            name: "download".into(),
            file_path: Some(path.canonicalize().unwrap().to_str().unwrap().into()),
            meta: Some(serde_json::json!({"platform": "kw"})),
            ..Default::default()
        };
        db.add_musics(LIST_LOCAL, std::slice::from_ref(&song), false)
            .unwrap();
        let cancel = Cancellation::default();
        let check = || {
            for full in [false, true] {
                let draft = db.scan_folder(&root, full, &cancel).unwrap();
                assert_eq!(draft.selected(), (0, 0));
                assert_eq!(draft.counts.unchanged, 1);
                assert_eq!(draft.apply(&db, &cancel).unwrap(), 0);
                let tracks = db.list_musics(LIST_LOCAL).unwrap();
                assert_eq!(tracks.len(), 1);
                assert_eq!(tracks[0].id, song.id);
                assert_eq!(tracks[0].source, song.source);
                assert_eq!(tracks[0].meta, song.meta);
            }
        };
        check();
        {
            let mut conn = db.conn.lock().unwrap();
            conn.execute_batch("DELETE FROM local_file_index; DROP TRIGGER folder_paths_INSERT;
                CREATE TRIGGER folder_INSERT AFTER INSERT ON my_list_music_info
                WHEN NEW.list_id='local_music' AND NEW.source='local' BEGIN
                INSERT OR REPLACE INTO local_file_index(id,path) VALUES(NEW.id,NEW.file_path); END;").unwrap();
            super::super::migrations::migrate(&mut conn).unwrap();
        }
        check();
        let backup = db.export_data_backup().unwrap();
        db.restore_data_backup_with(&backup, || Ok(())).unwrap();
        check();
        // Recovering an offline download clears the index flag without replacing its metadata.
        fs::remove_file(&path).unwrap();
        let missing = db.scan_folder(&root, false, &cancel).unwrap();
        assert_eq!(missing.counts.missing, 1);
        missing.apply(&db, &cancel).unwrap();
        fs::write(&path, wav()).unwrap();
        check();
        let missing: bool = db
            .reader
            .lock()
            .unwrap()
            .query_row(
                "SELECT missing FROM local_file_index WHERE id=?",
                [&song.id],
                |r| r.get(0),
            )
            .unwrap();
        assert!(!missing);
        fs::copy(path, root.join("copy.wav")).unwrap();
        let draft = db.scan_folder(&root, false, &cancel).unwrap();
        assert_eq!(draft.selected(), (1, 0));
        draft.apply(&db, &cancel).unwrap();
        assert_eq!(db.list_musics(LIST_LOCAL).unwrap().len(), 2);
    }

    #[test]
    fn upgrading_v2_backfills_tags_without_io_and_can_rebuild_the_index() {
        let mut db = Connection::open_in_memory().unwrap();
        super::super::migrations::migrate(&mut db).unwrap();
        db.execute_batch("DROP TABLE local_file_index; DROP TRIGGER folder_paths_INSERT;")
            .unwrap();
        db.execute("INSERT INTO my_list_music_info(id,list_id,name,singer,source,file_path,meta) VALUES('id',?,'n','','local','offline.wav',?)",params![LIST_LOCAL,r#"{"album_artist":"a","disc_number":2,"track_number":8}"#]).unwrap();
        for _ in 0..2 {
            super::super::migrations::migrate(&mut db).unwrap();
            let n: usize = db.query_row("SELECT count(*) FROM local_file_index INDEXED BY idx_folder_file_path WHERE path='offline.wav' AND album_artist='a' AND disc_number=2 AND track_number=8 AND bytes IS NULL", [], |r| r.get(0)).unwrap();
            assert_eq!(n, 1);
        }
    }

    #[test]
    fn path_keys_are_component_aware_and_keep_the_relative_spelling() {
        assert_eq!(
            path_key(r"\\?\D:\Songs\Rock\Song.wav"),
            path_key("d:/songs/rock/song.wav")
        );
        assert_eq!(
            relative(r"\\?\UNC\Nas\Songs\Rock\Song.wav", r"\\nas\songs").unwrap(),
            Path::new("Rock/Song.wav")
        );
        assert_eq!(
            relative("D:/Library/One.WAV", r"\\?\d:\library\").unwrap(),
            Path::new("One.WAV")
        );
        assert_eq!(path_key("/./music//disc/./a.wav"), "/music/disc/a.wav");
        assert_eq!(path_key("/music/."), path_key("/music/"));
        assert_eq!(path_key(r"D:\Music\."), path_key("d:/music"));
        assert_eq!(
            path_key(r"\\?\UNC\Nas\.\ÉTÉ\\Disc\One.WAV"),
            path_key("//nas/été/disc/one.wav")
        );
        assert_ne!(path_key("/music/link/../a.wav"), path_key("/music/a.wav"));
        for path in [
            "/music-old/a.wav",
            "/music/../a.wav",
            "/music/./link//../a.wav",
            "/Music/song",
        ] {
            assert!(relative(path, "/music").is_none());
        }
        assert_eq!(
            relative("/album/song.wav", "/").unwrap(),
            Path::new("album/song.wav")
        );
    }

    #[test]
    fn indexed_owner_matches_restored_path_spellings_on_any_host() {
        let fixture = TestDb::new();
        let db = fixture.db();
        let conn = db.conn.lock().unwrap();
        for (stored, requested) in [
            ("./track.wav", "track.wav"),
            (r"\\?\F:\ÉTÉ\Chanson.wav", "F:/ÉTÉ/Chanson.wav"),
            (r"\\?\F:\ÉTÉ\Chanson.wav", "f:/été/chanson.wav"),
            (r"D:\Musik\Ärger.wav", "d:/musik/ärger.wav"),
            (r"\\?\UNC\Nas\.\ÉTÉ\\Disc\One.WAV", "//nas/été/disc/one.wav"),
        ] {
            conn.execute(
                "INSERT OR REPLACE INTO local_file_index(id,path) VALUES('owner',?)",
                [stored],
            )
            .unwrap();
            assert!(
                indexed_owner(&conn, requested, requested, "legacy").unwrap(),
                "{requested}"
            );
            assert!(!indexed_owner(&conn, requested, requested, "owner").unwrap());
            let sibling = format!("{requested}.copy");
            assert!(!indexed_owner(&conn, &sibling, &sibling, "legacy").unwrap());
        }
    }

    #[test]
    fn import_matches_windows_paths_and_keeps_distinct_copies_on_any_host() {
        let fixture = TestDb::new();
        let db = fixture.db();
        for (stored, requested) in [
            (r"\\?\D:\Albums\Song.WAV", "d:/albums/song.wav"),
            (r"\\?\F:\ÉTÉ\Chanson.wav", "f:/été/chanson.wav"),
            (r"\\?\UNC\Nas\.\ÉTÉ\\Disc\One.WAV", "//nas/été/disc/one.wav"),
        ] {
            let mut song = MusicInfo::local(
                stored.into(),
                "Song".into(),
                String::new(),
                String::new(),
                stored.into(),
                0,
            );
            song.meta = Some(serde_json::json!({"lxLocalFingerprint": "sample"}));
            db.add_musics(LIST_LOCAL, std::slice::from_ref(&song), false)
                .unwrap();
            let imported = |path: &str| MusicInfo {
                id: MusicInfo::local_import_id(path, "sample"),
                file_path: Some(path.into()),
                ..song.clone()
            };
            let batch = [imported(requested), imported(&format!("{requested}.copy"))];
            let report = db
                .add_musics_resolving_ids(LIST_LOCAL, &batch, false)
                .unwrap();
            assert_eq!(report.resolved_ids, [(0, song.id.clone())]);
            assert_eq!(
                (
                    report.local.added,
                    report.local.existing,
                    report.local.replaced
                ),
                (1, 1, 0)
            );
        }
        assert_eq!(db.list_musics(LIST_LOCAL).unwrap().len(), 6);
    }

    #[test]
    fn alias_before_scan_root_keeps_identity_and_replacements_opt_in() {
        let fixture = TestDb::new();
        let db = fixture.db();
        let root = fixture.dir.join("album");
        fs::create_dir(&root).unwrap();
        let file = root.join("track.wav");
        fs::write(&file, wav()).unwrap();
        let mut original = local::import_local_file(&file).unwrap();
        original.file_path = Some(format!("{}/./album//track.wav", fixture.dir.display()));
        db.add_musics(LIST_LOCAL, std::slice::from_ref(&original), false)
            .unwrap();
        let cancel = Cancellation::default();
        let scan = |full| db.scan_folder(&root, full, &cancel).unwrap();
        for (full, reads) in [(false, 1), (false, 0), (true, 1)] {
            let preview = scan(full);
            assert_eq!((preview.counts.reads, preview.counts.unchanged), (reads, 1));
            assert_eq!(preview.selected(), (0, 0));
            assert_eq!(preview.apply(&db, &cancel).unwrap(), 0);
        }
        let mut changed = wav();
        changed[46] ^= 1;
        fs::write(&file, changed).unwrap();
        let preview = scan(true);
        assert_eq!((preview.counts.changed, preview.counts.added), (1, 0));
        assert_eq!(preview.selected(), (0, 0));
        assert_eq!(preview.apply(&db, &cancel).unwrap(), 0);
        let songs = db.list_musics(LIST_LOCAL).unwrap();
        assert_eq!(songs.len(), 1);
        assert_eq!(songs[0].id, original.id);
        assert_eq!(songs[0].file_path, original.file_path);
        let preview = scan(false);
        preview
            .select(text(&file.canonicalize().unwrap()).unwrap(), true)
            .unwrap();
        assert_eq!(preview.apply(&db, &cancel).unwrap(), 1);
        let songs = db.list_musics(LIST_LOCAL).unwrap();
        assert_eq!(songs.len(), 1);
        assert_ne!(songs[0].id, original.id);
    }

    #[test]
    fn snapshot_seeks_folder_index_with_component_and_windows_boundaries() {
        let fixture = TestDb::new();
        let db = fixture.db();
        let conn = db.conn.lock().unwrap();
        conn.execute_batch(&format!(
            "CREATE INDEX IF NOT EXISTS idx_folder_windows ON local_file_index({WINDOWS_PATH})"
        ))
        .unwrap();
        for (root, path, sibling, index) in [
            (
                "/music",
                "/music/disc/a.wav",
                "/music-old/b.wav",
                "idx_folder_file_path",
            ),
            (
                r"D:\Music",
                r"\\?\d:\MUSIC\a.wav",
                "D:/music2/b.wav",
                "idx_folder_windows",
            ),
            (
                r"\\server\Share",
                r"\\?\UNC\Server\share\a.wav",
                r"\\server\SHARE-2\b.wav",
                "idx_folder_windows",
            ),
            (
                "F:/Été",
                "F:/ÉTÉ/a.wav",
                "G:/Été/b.wav",
                "idx_folder_windows",
            ),
        ] {
            for item in [path, sibling] {
                conn.execute("INSERT INTO my_list_music_info(id,list_id,name,singer,source,file_path) VALUES(?1,?2,'','','local',?1)", params![item, LIST_LOCAL]).unwrap();
            }
            let query = reference_query(is_windows_path(root), ReferenceQuery::Recordings);
            let (start, end) = path_bounds(root);
            let plan = conn
                .prepare(&format!("EXPLAIN QUERY PLAN {query}"))
                .unwrap()
                .query_map(params![start, end], |r| r.get::<_, String>(3))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            let reference_index = if is_windows_path(root) {
                "idx_local_windows_path"
            } else {
                "idx_local_path"
            };
            assert!(
                plan.iter()
                    .any(|step| step.contains("SEARCH") && step.contains(reference_index))
                    && plan
                        .iter()
                        .any(|step| step.contains("idx_local_path_aliases")),
                "{plan:?}"
            );
            let sql = snapshot_query(is_windows_path(root));
            let (start, end) = path_bounds(root);
            let args = params![LIST_LOCAL, start, end];
            let mut plan = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let plan = plan
                .query_map(args, |r| r.get::<_, String>(3))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            assert!(
                plan.iter()
                    .any(|step| step.contains("SEARCH") && step.contains(index)),
                "{plan:?}"
            );
            assert!(
                plan.iter().any(|step| step.contains("idx_folder_aliases")),
                "{plan:?}"
            );
            let mut stmt = conn.prepare(&sql).unwrap();
            let paths = stmt
                .query_map(args, |r| r.get::<_, String>(0))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            assert_eq!(paths, [path]);
        }
    }

    #[cfg(unix)]
    #[test]
    fn skipped_symlinks_do_not_block_unrelated_additions() {
        let fixture = TestDb::new();
        let db = fixture.db();
        let root = fixture.dir.join("music");
        fs::create_dir(&root).unwrap();
        let cancel = Cancellation::default();
        let scan = || db.scan_folder(&root, false, &cancel).unwrap();
        for name in ["linked.wav", "broken.wav", "gone.wav"] {
            fs::write(root.join(name), wav()).unwrap();
        }
        scan().apply(&db, &cancel).unwrap();
        let external = fixture.dir.join("other.wav");
        fs::rename(root.join("linked.wav"), &external).unwrap();
        std::os::unix::fs::symlink(external, root.join("linked.wav")).unwrap();
        fs::remove_file(root.join("broken.wav")).unwrap();
        std::os::unix::fs::symlink("no-target", root.join("broken.wav")).unwrap();
        fs::remove_file(root.join("gone.wav")).unwrap();
        fs::write(root.join("new.wav"), wav()).unwrap();
        let draft = scan();
        assert_eq!(
            (
                draft.counts.failed,
                draft.counts.missing,
                draft.counts.added
            ),
            (2, 1, 1)
        );
        assert_eq!(draft.apply(&db, &cancel).unwrap(), 1);
        assert_eq!(db.list_musics(LIST_LOCAL).unwrap().len(), 4);
        assert_eq!(scan().counts.added, 0);
    }

    #[test]
    fn incremental_preview_is_selective_and_cannot_overwrite_a_newer_commit() {
        let fixture = TestDb::new();
        let db = fixture.db();
        let root = fixture.dir.join("music");
        fs::create_dir(&root).unwrap();
        let cancel = Cancellation::default();
        let scan = || db.scan_folder(&root, false, &cancel).unwrap();
        for name in ["a.wav", "b.wav", "c.wav"] {
            fs::write(root.join(name), wav()).unwrap();
        }
        let draft = scan();
        assert_eq!(draft.counts.added, 3);
        assert!(db.music_folders().unwrap().is_empty());
        let other = Db::open(db.path().into()).unwrap();
        let stale = other.scan_folder(&root, false, &cancel).unwrap();
        assert_eq!(draft.apply(&db, &cancel).unwrap(), 3);
        assert!(stale.apply(&other, &cancel).is_err());
        assert_eq!(
            scan().counts,
            Counts {
                unchanged: 3,
                ..Default::default()
            }
        );
        let original = db.list_musics(LIST_LOCAL).unwrap()[0].clone();
        db.toggle_favorite(&original, false).unwrap();
        db.set_lyric_offset(&original.id, 555).unwrap();
        let mut changed = wav();
        changed[46] = 4;
        let path = root.join("a.wav");
        let previous = path.metadata().unwrap().modified().unwrap();
        fs::write(&path, changed).unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(previous + std::time::Duration::from_secs(5))
            .unwrap();
        fs::remove_file(root.join("b.wav")).unwrap();
        for name in ["d.wav", "e.wav"] {
            fs::write(root.join(name), wav()).unwrap();
        }
        let draft = scan();
        assert_eq!(
            draft.counts,
            Counts {
                added: 2,
                changed: 1,
                missing: 1,
                unchanged: 1,
                reads: 3,
                failed: 0
            }
        );
        let aborted = Cancellation::default();
        aborted.cancel();
        assert!(draft.apply(&db, &aborted).is_err());
        assert_eq!(db.list_musics(LIST_LOCAL).unwrap().len(), 3);
        assert_eq!(draft.selected(), (2, 0));
        assert_eq!(draft.apply(&db, &cancel).unwrap(), 2);
        assert_eq!(db.list_musics(LIST_LOCAL).unwrap().len(), 5);
        let next = scan();
        assert_eq!(next.counts.added, 0);
        let row = next
            .page(0)
            .unwrap()
            .into_iter()
            .find(|r| r.kind == Changed)
            .unwrap();
        next.select(&row.path, true).unwrap();
        next.select(&row.path, true).unwrap();
        assert_eq!(next.selected(), (0, 1));
        next.apply(&db, &cancel).unwrap();
        assert_eq!(db.list_musics(LIST_LOVE).unwrap()[0].id, original.id);
        let updated = db.list_musics(LIST_LOCAL).unwrap();
        assert_eq!(updated.len(), 5);
        assert!(updated.iter().all(|s| s.id != original.id));
        assert_eq!(db.lyric_offset(&updated.last().unwrap().id).unwrap(), 0);
        db.forget_folder(&root).unwrap();
        assert!(db.music_folders().unwrap().is_empty());
        assert!(path.exists());
        assert_eq!(db.list_musics(LIST_LOCAL).unwrap().len(), 5);
    }

    #[cfg(unix)]
    #[test]
    fn inaccessible_subdirectory_and_cancelled_walk_do_not_create_empty_previews() {
        use std::os::unix::fs::PermissionsExt;
        let fixture = TestDb::new();
        let db = fixture.db();
        let root = fixture.dir.join("music");
        let child = root.join("disc");
        fs::create_dir_all(&child).unwrap();
        fs::write(child.join("a.wav"), wav()).unwrap();
        let cancel = Cancellation::default();
        db.scan_folder(&root, false, &cancel)
            .unwrap()
            .apply(&db, &cancel)
            .unwrap();
        fs::set_permissions(&child, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read_dir(&child).is_err() {
            assert!(db.scan_folder(&root, false, &cancel).is_err());
        }
        fs::set_permissions(&child, fs::Permissions::from_mode(0o700)).unwrap();
        cancel.cancel();
        assert!(db.scan_folder(&root, true, &cancel).is_err());
        assert_eq!(db.list_musics(LIST_LOCAL).unwrap().len(), 1);
    }

    #[test]
    fn full_rescan_only_writes_changed_tags_or_stamps() {
        let fixture = TestDb::new();
        let db = fixture.db();
        let root = fixture.dir.join("album");
        fs::create_dir(&root).unwrap();
        let path = root.join("one.wav");
        fs::write(&path, wav()).unwrap();
        let cancel = Cancellation::default();
        let scan = |full| db.scan_folder(&root, full, &cancel).unwrap();
        assert_eq!(scan(false).apply(&db, &cancel).unwrap(), 1);
        let reader = Connection::open(db.path()).unwrap();
        reader
            .execute_batch(
                "CREATE TABLE stamp_updates(id TEXT);
            CREATE TRIGGER count_stamps AFTER UPDATE ON local_file_index
            BEGIN INSERT INTO stamp_updates VALUES(NEW.id); END;",
            )
            .unwrap();
        let writes = || {
            reader
                .query_row("SELECT count(*) FROM stamp_updates", [], |row| {
                    row.get::<_, usize>(0)
                })
                .unwrap()
        };
        let meta = || {
            reader
                .query_row(
                    "SELECT meta FROM my_list_music_info WHERE list_id=?",
                    [LIST_LOCAL],
                    |row| row.get::<_, String>(0),
                )
                .unwrap()
        };
        let initial = meta();
        let revision = db.revision();
        let epoch = db.folder_revision().unwrap();
        for _ in 0..2 {
            let draft = scan(true);
            assert_eq!((draft.counts.reads, draft.counts.unchanged), (1, 1));
            assert_eq!(
                draft
                    .stage
                    .lock()
                    .db
                    .query_row("SELECT count(*) FROM files WHERE dirty", [], |r| r
                        .get::<_, usize>(0))
                    .unwrap(),
                0
            );
            assert_eq!(draft.apply(&db, &cancel).unwrap(), 0);
        }
        assert_eq!(
            (
                db.folder_revision().unwrap() - epoch,
                db.revision() - revision,
                writes()
            ),
            (2, 0, 0)
        );
        assert_eq!(meta(), initial);
        let time = path.metadata().unwrap().modified().unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(time + std::time::Duration::from_secs(10))
            .unwrap();
        assert_eq!(scan(false).apply(&db, &cancel).unwrap(), 0);
        assert_eq!(scan(false).counts.reads, 0);
        assert_eq!((db.revision(), writes()), (revision, 1));
        reader.execute("UPDATE my_list_music_info SET meta=json_set(meta,'$.lxLocalQuality','legacy','$.extra',42) WHERE list_id=?",[LIST_LOCAL]).unwrap();
        assert_eq!(scan(true).apply(&db, &cancel).unwrap(), 0);
        assert_eq!(db.revision(), revision + 1);
        let updated: serde_json::Value = serde_json::from_str(&meta()).unwrap();
        assert_eq!(updated["extra"], 42);
        assert_eq!(updated["lxLocalQuality"], "WAV · 16 bit · 8 kHz");
        assert_eq!(scan(false).counts.reads, 0);
        fs::remove_file(&path).unwrap();
        scan(false).apply(&db, &cancel).unwrap();
        let after_missing = writes();
        scan(false).apply(&db, &cancel).unwrap();
        assert_eq!(writes(), after_missing);
        fs::write(&path, wav()).unwrap();
        scan(false).apply(&db, &cancel).unwrap();
        assert_eq!(writes(), after_missing + 1);
        // Even a no-write refresh must reject changes after the preview.
        let preview = scan(true);
        let mut replaced = wav();
        replaced[46] ^= 1;
        fs::write(&path, replaced).unwrap();
        assert!(preview.apply(&db, &cancel).is_err());
    }

    #[test]
    fn rescan_detects_equal_stamp_replacement_and_offline_drive_never_commits() {
        let fixture = TestDb::new();
        let db = fixture.db();
        let root = fixture.dir.join("album");
        fs::create_dir(&root).unwrap();
        let path = root.join("one.wav");
        fs::write(&path, wav()).unwrap();
        let token = Cancellation::default();
        let scan = |full| db.scan_folder(&root, full, &token);
        scan(false).unwrap().apply(&db, &token).unwrap();
        let time = path.metadata().unwrap().modified().unwrap();
        let mut data = wav();
        data[46] = 5;
        fs::write(&path, data).unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(time)
            .unwrap();
        assert_eq!(scan(false).unwrap().counts.reads, 0);
        fs::write(root.join("bad.mp3"), b"bad").unwrap();
        let full = scan(true).unwrap();
        assert_eq!((full.counts.changed, full.counts.failed), (1, 1));
        fs::rename(&root, fixture.dir.join("offline")).unwrap();
        assert!(full.apply(&db, &token).is_err());
        assert!(scan(false).is_err());
        assert_eq!(db.list_musics(LIST_LOCAL).unwrap().len(), 1);
    }

    #[test]
    fn folder_selection_pagination_rollback_and_backup_rebuild() {
        let fixture = TestDb::new();
        let db = fixture.db();
        let root = fixture.dir.join("library");
        fs::create_dir(&root).unwrap();
        for i in 0..135 {
            fs::write(root.join(format!("{i:03}.wav")), wav()).unwrap();
        }
        let cancel = Cancellation::default();
        let preview = db.scan_folder(&root, false, &cancel).unwrap();
        assert_eq!(preview.page(3).unwrap().len(), 15);
        assert!(preview.page(usize::MAX).is_err());
        let skip = preview.page(0).unwrap().remove(0);
        preview.select(&skip.path, false).unwrap();
        preview.select(&skip.path, false).unwrap();
        assert_eq!(preview.selected(), (134, 0));
        db.conn.lock().unwrap().execute_batch("CREATE TRIGGER fail_batch BEFORE INSERT ON my_list_music_info WHEN NEW.name='134' BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
        assert!(preview.apply(&db, &cancel).is_err());
        assert!(db.list_musics(LIST_LOCAL).unwrap().is_empty());
        assert!(db.music_folders().unwrap().is_empty());
        db.conn
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER fail_batch")
            .unwrap();
        assert_eq!(preview.apply(&db, &cancel).unwrap(), 134);
        let mut backup = db.export_data_backup().unwrap();
        let track = &mut backup
            .lists
            .iter_mut()
            .find(|list| list.id == LIST_LOCAL)
            .unwrap()
            .list[0];
        let meta = track.meta.as_mut().unwrap();
        meta["album_artist"] = "Artist".into();
        meta["disc_number"] = 2.into();
        meta["track_number"] = 3.into();
        db.restore_data_backup_with(&backup, || Ok(())).unwrap();
        let count: i64 = db.reader.lock().unwrap().query_row("SELECT count(*) FROM local_file_index WHERE album_artist='Artist' AND disc_number=2 AND track_number=3 AND bytes IS NULL", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 1);
        assert_eq!(
            db.scan_folder(&root, false, &cancel).unwrap().counts.added,
            1
        );
    }

    #[test]
    #[ignore = "creates 10,000 local WAVE files and measures scan resource use"]
    fn folder_scan_benchmark() {
        let fixture = TestDb::new();
        let db = fixture.db();
        let root = fixture.dir.join("music");
        fs::create_dir(&root).unwrap();
        for i in 0..10_000 {
            fs::write(root.join(format!("{i}.wav")), wav()).unwrap();
        }
        let cancel = Cancellation::default();
        let start = std::time::Instant::now();
        let first = db.scan_folder(&root, false, &cancel).unwrap();
        assert_eq!(first.counts.reads, 10_000);
        eprintln!("scan 10k: {:?}", start.elapsed());
        first.apply(&db, &cancel).unwrap();
        drop(first);
        let second = std::time::Instant::now();
        let preview = db.scan_folder(&root, false, &cancel).unwrap();
        eprintln!(
            "update 10k: {:?}, total: {:?}, {:?}",
            second.elapsed(),
            start.elapsed(),
            preview.counts
        );
        assert_eq!(
            preview.counts,
            Counts {
                unchanged: 10_000,
                ..Default::default()
            }
        );
        drop(preview);
        let revision = db.revision();
        let epoch = db.folder_revision().unwrap();
        for _ in 0..2 {
            let start = std::time::Instant::now();
            let full = db.scan_folder(&root, true, &cancel).unwrap();
            assert_eq!((full.counts.reads, full.counts.unchanged), (10_000, 10_000));
            assert_eq!(full.apply(&db, &cancel).unwrap(), 0);
            eprintln!("full rescan and commit 10k: {:?}", start.elapsed());
        }
        // Only the two preview commits should advance the epoch, not 20,000 rows.
        assert_eq!(db.folder_revision().unwrap(), epoch + 2);
        assert_eq!(db.revision(), revision);
        std::thread::scope(|scope| {
            let walk = scope.spawn(|| db.scan_folder(&root, true, &cancel));
            std::thread::sleep(std::time::Duration::from_millis(10));
            let start = std::time::Instant::now();
            cancel.cancel();
            assert!(walk.join().unwrap().is_err());
            eprintln!("cancel 10k: {:?}", start.elapsed());
        });
        let start = std::time::Instant::now();
        let (tracks, failures) = local::import_local_dir_report(&root);
        assert_eq!(failures, 0);
        let stats = db
            .add_musics_resolving_ids(LIST_LOCAL, &tracks, false)
            .unwrap()
            .local;
        assert_eq!(
            (stats.added, stats.existing, stats.replaced),
            (0, 10_000, 0)
        );
        assert_eq!(db.list_musics(LIST_LOCAL).unwrap().len(), 10_000);
        eprintln!("re-import 10k: {:?}, {stats}", start.elapsed());
    }
}
