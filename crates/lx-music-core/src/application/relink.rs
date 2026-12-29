//! Explicit, bounded directory inspection. Nothing runs until requested.
use crate::core::{db::Db, models::MusicInfo};
use rusqlite::{params, Connection};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

#[derive(Clone, Default, Debug)]
pub struct Cancellation(Arc<AtomicBool>);
impl Cancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
    pub fn check(&self) -> anyhow::Result<()> {
        anyhow::ensure!(!self.is_cancelled(), "操作已取消");
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileState {
    Missing,
    Replaced,
    Unavailable,
}
#[derive(Clone, Debug)]
pub struct MissingFile {
    pub music: MusicInfo,
    pub state: FileState,
    pub candidates: Vec<PathBuf>,
}
#[derive(Clone, Debug, Default)]
pub struct RelinkPreview {
    pub entries: Vec<MissingFile>,
    pub checked: usize,
    pub truncated: bool,
}

pub fn preview(
    db: &Db,
    folder: Option<&Path>,
    cancel: &Cancellation,
) -> anyhow::Result<RelinkPreview> {
    inspect(db, folder, true, cancel)
}

/// Fast, read-only path check. Only a deep preview can propose replacements.
pub(super) fn quick_check(db: &Db, cancel: &Cancellation) -> anyhow::Result<RelinkPreview> {
    inspect(db, None, false, cancel)
}

fn inspect(
    db: &Db,
    folder: Option<&Path>,
    verify_identity: bool,
    cancel: &Cancellation,
) -> anyhow::Result<RelinkPreview> {
    let mut report = RelinkPreview::default();
    let mut cursor: Option<(String, String)> = None;
    for page in 1..=100 {
        cancel.check()?;
        let batch = db.local_songs_after(
            cursor
                .as_ref()
                .map(|(id, path)| (id.as_str(), path.as_str())),
        )?;
        cursor = batch
            .songs
            .last()
            .and_then(|song| Some((song.id.clone(), song.file_path.clone()?)));
        for music in batch.songs {
            cancel.check()?;
            report.checked += 1;
            let file = music.file_path.as_deref().unwrap_or_default();
            let path = Path::new(file);
            let state = match std::fs::metadata(path) {
                Ok(meta) if meta.is_file() && !verify_identity => continue,
                Ok(meta) if meta.is_file() => {
                    match crate::player::local::recording_matches(db, &music, file) {
                        Ok(true) => continue,
                        Ok(false) => FileState::Replaced,
                        Err(_) => FileState::Unavailable,
                    }
                }
                Err(error)
                    if error.kind() == std::io::ErrorKind::NotFound
                        && path.parent().is_some_and(Path::is_dir) =>
                {
                    FileState::Missing
                }
                _ => FileState::Unavailable,
            };
            report.entries.push(MissingFile {
                music,
                state,
                candidates: Vec::new(),
            });
            if report.entries.len() == 500 {
                report.truncated = true;
                break;
            }
        }
        if report.truncated || !batch.has_more {
            break;
        }
        if page == 100 {
            report.truncated = true;
        }
    }
    if let Some(folder) = folder {
        anyhow::ensure!(folder.is_dir(), "请选择可访问的目录");
        use crate::core::db::folders::path_key;
        let mut wanted = std::collections::HashMap::<_, Vec<_>>::new();
        for (index, row) in report.entries.iter().enumerate() {
            let old = Path::new(row.music.file_path.as_deref().unwrap_or_default());
            if let Some(name) = old.file_name() {
                let path = old.canonicalize().unwrap_or_else(|_| old.to_owned());
                wanted
                    .entry(name.to_owned())
                    .or_default()
                    .push((index, path_key(&path.to_string_lossy())));
            }
        }
        if wanted.is_empty() {
            cancel.check()?;
            return Ok(report);
        }
        for (count, entry) in walkdir::WalkDir::new(folder)
            .follow_links(false)
            .max_depth(32)
            .max_open(8)
            .into_iter()
            .enumerate()
        {
            cancel.check()?;
            if count >= 50_000 {
                report.truncated = true;
                break;
            }
            let Ok(entry) = entry else {
                continue;
            };
            let Some(rows) = wanted.get(entry.file_name()) else {
                continue;
            };
            if !entry.file_type().is_file() {
                continue;
            }
            let Ok(path) = entry.path().canonicalize() else {
                continue;
            };
            let key = path_key(&path.to_string_lossy());
            for (index, old) in rows {
                if *old == key {
                    continue;
                }
                let candidates = &mut report.entries[*index].candidates;
                if candidates.len() < 5 {
                    candidates.push(path.clone());
                } else {
                    report.truncated = true;
                }
            }
        }
    }
    cancel.check()?;
    Ok(report)
}

const BATCH_SIZE: usize = 500;
type PathChange = (String, String, String);

/// Each confirmation refers to a specific position in an immutable, disk-backed
/// preview. Failed or stale confirmations can never advance to another batch.
#[derive(Clone, Debug)]
pub struct Mapping {
    pub(super) old: PathBuf,
    pub(super) root: PathBuf,
    pub eligible: usize,
    pub missing: usize,
    pub conflicts: usize,
    pub unverifiable: usize,
    db_path: PathBuf,
    revision: i64,
    cursor: i64,
    stage: Arc<parking_lot::Mutex<Connection>>,
}
impl Mapping {
    pub fn batch_len(&self) -> usize {
        self.eligible.min(BATCH_SIZE)
    }

    pub fn apply(&self, db: &Db, cancel: &Cancellation) -> anyhow::Result<Vec<PathChange>> {
        self.apply_batch(db, cancel).map(|(changes, _)| changes)
    }

    pub(super) fn apply_batch(
        &self,
        db: &Db,
        cancel: &Cancellation,
    ) -> anyhow::Result<(Vec<PathChange>, Self)> {
        cancel.check()?;
        anyhow::ensure!(self.eligible > 0, "没有可迁移的歌曲");
        anyhow::ensure!(
            self.db_path == db.path() && db.folder_revision()? == self.revision,
            "目录或曲库已更新，请重新预览"
        );
        let mut next = self.clone();
        let mut changes = Vec::with_capacity(self.batch_len());
        let mut aliases = Vec::with_capacity(self.batch_len());
        let mut fingerprints = Vec::with_capacity(self.batch_len());
        let prefix = self
            .old
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("旧目录编码无效"))?;
        {
            let stage = self.stage.lock();
            let mut stmt = stage.prepare(
                "SELECT rowid,id,old_paths,new,fp FROM candidates
                WHERE rowid > ? AND id IS NOT NULL ORDER BY rowid LIMIT ?",
            )?;
            let mut rows = stmt.query(params![self.cursor, BATCH_SIZE])?;
            while let Some(row) = rows.next()? {
                cancel.check()?;
                let mut paths: Vec<String> = serde_json::from_str(row.get_ref(2)?.as_str()?)?;
                for path in &paths {
                    anyhow::ensure!(!Path::new(path).try_exists()?, "原文件已恢复，请重新预览");
                }
                let new: String = row.get(3)?;
                let fingerprint: String = row.get(4)?;
                anyhow::ensure!(
                    mapped_file(&self.root, prefix, &paths)?.as_deref() == Some(Path::new(&new)),
                    "候选文件已越出新目录或路径已变化"
                );
                verify_fingerprint(Path::new(&new), &fingerprint)?;
                let old = paths
                    .pop()
                    .ok_or_else(|| anyhow::anyhow!("迁移预览缺少原路径"))?;
                changes.push((row.get(1)?, old, new));
                aliases.push(paths);
                fingerprints.push(fingerprint);
                next.cursor = row.get(0)?;
            }
        }
        cancel.check()?;
        anyhow::ensure!(
            changes.len() == self.batch_len(),
            "迁移预览不完整，请重新预览"
        );
        next.eligible -= changes.len();
        let moved_root = if next.eligible == 0
            && self.missing == 0
            && self.conflicts == 0
            && self.unverifiable == 0
        {
            self.old.to_str().zip(self.root.to_str())
        } else {
            None
        };
        let fps: Vec<_> = fingerprints.iter().map(String::as_str).collect();
        next.revision = db.relink_verified(
            &changes,
            Some(&fps),
            Some((self.revision, &aliases)),
            moved_root,
        )?;
        Ok((changes, next))
    }
}

pub fn map_root(db: &Db, old: &Path, new: &Path, cancel: &Cancellation) -> anyhow::Result<Mapping> {
    use crate::core::db::folders::{path_key, relative};
    cancel.check()?;
    let root = new.canonicalize()?;
    anyhow::ensure!(root.is_dir(), "目标目录不可用");
    let prefix = old
        .to_str()
        .filter(|p| !p.is_empty())
        .ok_or_else(|| anyhow::anyhow!("旧目录不能为空"))?;
    let new_path = root
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("新目录编码无效"))?;
    anyhow::ensure!(
        path_key(prefix) != path_key(new_path) && relative(new_path, prefix).is_none(),
        "新目录必须位于旧目录之外"
    );
    let mut stage = Connection::open("")?;
    stage.execute_batch(
        "PRAGMA cache_size=-1024;
        CREATE TABLE candidates(key TEXT PRIMARY KEY, id TEXT, old_paths TEXT, new TEXT, fp TEXT);",
    )?;
    let tx = stage.transaction()?;
    let revision = db.stage_mapping(&tx, prefix, new_path, cancel)?;
    let mut occupied = tx.prepare("SELECT EXISTS(SELECT 1 FROM owners WHERE key=? AND id<>?)")?;
    let mut insert = tx.prepare(
        "INSERT INTO candidates VALUES(?,?,?,?,?)
        ON CONFLICT(key) DO UPDATE SET id=NULL",
    )?;
    let (mut matched, mut missing, mut conflicts, mut unverifiable) = (0, 0, 0, 0);
    {
        // Group equivalent spellings before checking every copy's fingerprint.
        // Keep the original strings for the guarded writes and history updates.
        let mut groups = tx.prepare(
            "SELECT id,json_group_array(DISTINCT path),MIN(fp),MAX(fp),COUNT(fp)=COUNT(*)
            FROM refs GROUP BY id,key ORDER BY id,key",
        )?;
        let mut rows = groups.query([])?;
        while let Some(row) = rows.next()? {
            cancel.check()?;
            let id = row.get_ref(0)?.as_str()?;
            let raw_paths = row.get_ref(1)?.as_str()?;
            let paths: Vec<String> = serde_json::from_str(raw_paths)?;
            let first = row.get_ref(2)?.as_str_or_null()?;
            let last = row.get_ref(3)?.as_str_or_null()?;
            if first != last
                || paths
                    .iter()
                    .any(|path| !matches!(Path::new(path).try_exists(), Ok(false)))
            {
                conflicts += 1;
                continue;
            }
            let complete: bool = row.get(4)?;
            let Some(expected) = first.filter(|_| complete) else {
                unverifiable += 1;
                continue;
            };
            let canonical = match mapped_file(&root, prefix, &paths) {
                Ok(Some(path)) => path,
                Ok(None) => {
                    missing += 1;
                    continue;
                }
                Err(_) => {
                    unverifiable += 1;
                    continue;
                }
            };
            let Some(target) = canonical.to_str() else {
                unverifiable += 1;
                continue;
            };
            let key = path_key(target);
            if occupied.query_row(params![key, id], |row| row.get::<_, bool>(0))? {
                conflicts += 1;
                continue;
            }
            if crate::player::local::local_content_fingerprint(&canonical)
                .as_deref()
                .ok()
                != Some(expected)
            {
                unverifiable += 1;
                continue;
            }
            // A stale favorite may refer to a different recording at this path.
            // Only verified matches compete; two real owners are ambiguous.
            insert.execute(params![key, id, raw_paths, target, expected])?;
            matched += 1;
        }
    }
    cancel.check()?;
    drop(occupied);
    drop(insert);
    tx.execute_batch("DROP TABLE refs; DROP TABLE owners;")?;
    tx.commit()?;
    anyhow::ensure!(
        db.folder_revision()? == revision,
        "扫描期间曲库已更新，请重新预览"
    );
    let eligible: usize = stage.query_row("SELECT count(id) FROM candidates", [], |r| r.get(0))?;
    Ok(Mapping {
        old: old.into(),
        root,
        eligible,
        missing,
        conflicts: conflicts + (matched - eligible),
        unverifiable,
        db_path: db.path().to_owned(),
        revision,
        cursor: 0,
        stage: Arc::new(parking_lot::Mutex::new(stage)),
    })
}

// Windows case variants can name distinct files on the destination disk.
// Accept one unambiguous match, never pick an arbitrary directory spelling.
fn mapped_file(root: &Path, prefix: &str, paths: &[String]) -> anyhow::Result<Option<PathBuf>> {
    use crate::core::db::folders::relative;
    let mut found = None;
    for path in paths {
        let suffix = relative(path, prefix).ok_or_else(|| anyhow::anyhow!("无效的相对路径"))?;
        let candidate = match root.join(suffix).canonicalize() {
            Ok(candidate) => candidate,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        anyhow::ensure!(
            candidate.starts_with(root) && candidate.is_file(),
            "候选路径无效"
        );
        anyhow::ensure!(
            found.as_ref().is_none_or(|p| p == &candidate),
            "匹配到多个候选文件"
        );
        found = Some(candidate);
    }
    Ok(found)
}

fn verify_fingerprint(path: &Path, fingerprint: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        crate::player::local::local_content_fingerprint(path)? == fingerprint,
        "候选文件内容不匹配，请重新预览"
    );
    Ok(())
}

fn verify_candidate(
    old: &str,
    new: &Path,
    fingerprint: &str,
    candidates: &[PathBuf],
    replaced: bool,
) -> anyhow::Result<String> {
    let old = Path::new(old);
    if old.try_exists()? {
        // Only an explicitly detected replacement may coexist with the new
        // path. Fail closed on unreadable files and on a restored recording.
        anyhow::ensure!(
            replaced && crate::player::local::local_content_fingerprint(old)? != fingerprint,
            "原文件已恢复，请重新预览"
        );
    }
    let canonical = new.canonicalize()?;
    // Windows callers may supply the preview path without its verbatim prefix.
    anyhow::ensure!(candidates.contains(&canonical), "请选择预览中的候选文件");
    verify_fingerprint(&canonical, fingerprint)?;
    canonical
        .into_os_string()
        .into_string()
        .map_err(|_| anyhow::anyhow!("无效音频路径"))
}

/// Validate selected audio files before a single transactional path update.
pub fn apply(
    db: &Db,
    selected: &[(MissingFile, PathBuf)],
    cancel: &Cancellation,
) -> anyhow::Result<Vec<PathChange>> {
    anyhow::ensure!(selected.len() <= BATCH_SIZE, "一次最多重新定位 500 首");
    let mut changes = Vec::with_capacity(selected.len());
    let mut fingerprints = Vec::with_capacity(selected.len());
    for (row, new) in selected {
        cancel.check()?;
        let old = row
            .music
            .file_path
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("原路径为空"))?;
        let fingerprint = row
            .music
            .local_fingerprint()
            .ok_or_else(|| anyhow::anyhow!("缺少文件指纹，请重新导入: {}", row.music.name))?;
        let target = verify_candidate(
            old,
            new,
            fingerprint,
            &row.candidates,
            row.state == FileState::Replaced,
        )?;
        changes.push((row.music.id.clone(), old.to_owned(), target));
        fingerprints.push(fingerprint);
    }
    cancel.check()?;
    db.relink_verified(&changes, Some(&fingerprints), None, None)?;
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::models::{LIST_DEFAULT, LIST_LOVE};
    #[test]
    fn mapping_finds_aliases_before_both_roots_and_preserves_conflicting_owners() {
        use crate::core::models::LIST_LOCAL;
        use crate::test_support::{wav, TestDb};
        let fixture = TestDb::new();
        let db = fixture.db();
        let cancel = Cancellation::default();
        let old = fixture.dir.join("old");
        let new = fixture.dir.join("new");
        std::fs::create_dir(&old).unwrap();
        for name in ["regular", "alias", "occupied"] {
            std::fs::write(old.join(format!("{name}.wav")), wav()).unwrap();
        }
        db.scan_folder(&old, false, &cancel)
            .unwrap()
            .apply(&db, &cancel)
            .unwrap();
        let conn = Connection::open(db.path()).unwrap();
        conn.execute(
            "UPDATE my_list_music_info SET file_path=? WHERE name='alias'",
            [format!("{}/./old//alias.wav", fixture.dir.display())],
        )
        .unwrap();
        let favorite = old.join("favorite.wav");
        std::fs::write(&favorite, wav()).unwrap();
        let mut song = crate::player::import_local_file(&favorite).unwrap();
        song.file_path = Some(format!("{}//old/favorite.wav", fixture.dir.display()));
        db.toggle_favorite(&song, false).unwrap();
        std::fs::rename(&old, &new).unwrap();
        let mut owner = crate::player::import_local_file(&new.join("occupied.wav")).unwrap();
        owner.file_path = Some(format!("{}/./new/occupied.wav", fixture.dir.display()));
        db.add_musics(LIST_DEFAULT, std::slice::from_ref(&owner), false)
            .unwrap();

        let draft = map_root(&db, &old, &new, &cancel).unwrap();
        assert_eq!((draft.eligible, draft.conflicts), (3, 1));
        assert_eq!(draft.apply(&db, &cancel).unwrap().len(), 3);
        assert_ne!(db.music_folders().unwrap(), [new.canonicalize().unwrap()]);
        assert_eq!(
            db.list_musics(LIST_DEFAULT).unwrap()[0].file_path,
            owner.file_path
        );
        db.remove_musics(LIST_DEFAULT, &[owner.id]).unwrap();
        let remaining = map_root(&db, &old.join("."), &new, &cancel).unwrap();
        assert_eq!(remaining.eligible, 1);
        remaining.apply(&db, &cancel).unwrap();
        assert_eq!(db.music_folders().unwrap(), [new.canonicalize().unwrap()]);
        assert_eq!(db.list_musics(LIST_LOCAL).unwrap().len(), 3);
        assert!(preview(&db, None, &cancel).unwrap().entries.is_empty());
    }

    #[test]
    fn restored_alias_migration_checks_and_updates_all_spellings_of_a_song() {
        use crate::core::models::LIST_LOCAL;
        let fixture = crate::test_support::TestDb::new();
        let db = fixture.db();
        let cancel = Cancellation::default();
        let old = fixture.dir.join("old");
        let new = fixture.dir.join("new");
        std::fs::create_dir(&old).unwrap();
        let tracks = ["ok", "unverified", "conflict"].map(|name| {
            let path = old.join(format!("{name}.wav"));
            std::fs::write(&path, crate::test_support::wav()).unwrap();
            crate::player::import_local_file(&path).unwrap()
        });
        db.add_musics(LIST_LOCAL, &tracks, false).unwrap();
        let mut copies = tracks.clone();
        for song in &mut copies {
            song.file_path = Some(format!(
                "{}/./old//{}.wav",
                fixture.dir.display(),
                song.name
            ));
        }
        copies[1].meta = None;
        copies[2].meta.as_mut().unwrap()["lxLocalFingerprint"] = "different".into();
        db.add_musics(LIST_LOVE, &copies, false).unwrap();
        std::fs::rename(&old, &new).unwrap();
        let draft = map_root(&db, &old, &new, &cancel).unwrap();
        assert_eq!(
            (draft.eligible, draft.unverifiable, draft.conflicts),
            (1, 1, 1)
        );
        assert_eq!(draft.apply(&db, &cancel).unwrap().len(), 1);
        for (list, before) in [(LIST_LOCAL, tracks), (LIST_LOVE, copies)] {
            let result = db.list_musics(list).unwrap();
            assert_eq!(result[0].id, before[0].id);
            assert_eq!(
                result[0].file_path.as_deref(),
                new.join("ok.wav").canonicalize().unwrap().to_str()
            );
            for i in 1..3 {
                assert_eq!(result[i].file_path, before[i].file_path);
            }
        }
    }

    #[test]
    fn mapping_checks_every_copy_before_offering_a_batch() {
        use crate::core::models::LIST_LOCAL;
        for reverse in [false, true] {
            for incomplete in [LIST_LOCAL, LIST_LOVE] {
                let fixture = crate::test_support::TestDb::new();
                let db = fixture.db();
                let cancel = Cancellation::default();
                let old = fixture.dir.join("old");
                let new = fixture.dir.join("new");
                std::fs::create_dir(&old).unwrap();
                let tracks = ["missing", "conflicting", "ok"].map(|name| {
                    let path = old.join(format!("{name}.wav"));
                    std::fs::write(&path, crate::test_support::wav()).unwrap();
                    crate::player::import_local_file(&path).unwrap()
                });
                let mut lists = [LIST_LOCAL, LIST_LOVE];
                if reverse {
                    lists.reverse();
                }
                for list in lists {
                    let mut copies = tracks.clone();
                    if list == incomplete {
                        copies[0].meta = None;
                        copies[1].meta.as_mut().unwrap()["lxLocalFingerprint"] = "different".into();
                    }
                    db.add_musics(list, &copies, false).unwrap();
                }
                std::fs::rename(&old, &new).unwrap();
                let preview = map_root(&db, &old, &new, &cancel).unwrap();
                assert_eq!(
                    (preview.eligible, preview.unverifiable, preview.conflicts),
                    (1, 1, 1)
                );
                assert_eq!(preview.apply(&db, &cancel).unwrap()[0].0, tracks[2].id);
                for list in lists {
                    let result = db.list_musics(list).unwrap();
                    for (copy, original) in result.iter().zip(&tracks).take(2) {
                        assert_eq!(copy.file_path, original.file_path);
                    }
                    assert_eq!(
                        result[2].file_path.as_deref(),
                        new.join("ok.wav").canonicalize().unwrap().to_str()
                    );
                }
            }
        }
    }

    #[test]
    fn mapping_includes_playlist_only_songs_and_rejects_ambiguous_targets() {
        let fixture = crate::test_support::TestDb::new();
        let db = fixture.db();
        let cancel = Cancellation::default();
        let new = fixture.dir.join("new");
        std::fs::create_dir(&new).unwrap();
        // map_root probes the old files. A made-up UNC host can time out on
        // Windows, so exercise verbatim and ordinary drive paths there.
        let (stored, old) = if cfg!(windows) {
            (
                fixture.dir.canonicalize().unwrap().join("Music"),
                fixture.dir.join("music"),
            )
        } else {
            (
                PathBuf::from(r"\\?\UNC\NAS\Music"),
                PathBuf::from(r"\\nas\music"),
            )
        };
        let [favorite, custom, blocked] = ["favorite", "custom", "blocked"].map(|name| {
            let path = new.join(format!("{name}.wav"));
            std::fs::write(&path, crate::test_support::wav()).unwrap();
            let mut song = crate::player::import_local_file(&path).unwrap();
            song.file_path = Some(format!(r"{}\{name}.wav", stored.display()));
            song
        });
        let mut sibling = favorite.clone();
        sibling.id = "sibling".into();
        sibling.file_path = Some(format!("{}-old/favorite.wav", old.display()));
        db.add_musics(LIST_LOVE, &[favorite.clone(), sibling], false)
            .unwrap();
        let (list, _, _) = db
            .create_playlist_snapshot("custom", &[custom.clone(), blocked.clone()])
            .unwrap();
        // The same ID at the destination is not enough: another ID owns it too.
        let mut first = blocked.clone();
        first.file_path = Some(
            new.join("blocked.wav")
                .canonicalize()
                .unwrap()
                .to_str()
                .unwrap()
                .into(),
        );
        let mut second = first.clone();
        second.id = "other-owner".into();
        db.add_musics(LIST_DEFAULT, &[first, second], false)
            .unwrap();
        let preview = map_root(&db, &old, &new, &cancel).unwrap();
        assert_eq!(
            (
                preview.eligible,
                preview.conflicts,
                preview.missing,
                preview.unverifiable
            ),
            (2, 1, 0, 0)
        );
        preview.apply(&db, &cancel).unwrap();
        for (id, original) in [(LIST_LOVE, favorite), (&list, custom)] {
            let updated = db.list_musics(id).unwrap().remove(0);
            assert_eq!(updated.id, original.id);
            assert!(Path::new(updated.file_path.as_ref().unwrap()).is_file());
        }
        assert_eq!(
            db.list_musics(&list).unwrap()[1].file_path,
            blocked.file_path
        );
    }

    #[test]
    fn mapping_of_a_legacy_windows_root_counts_conflicts_and_rolls_back_stale_batch() {
        let fixture = crate::test_support::TestDb::new();
        let db = fixture.db();
        let token = Cancellation::default();
        let old = Path::new(r"d:\Album");
        let root = fixture.dir.join("target");
        std::fs::create_dir_all(root.join("Disc")).unwrap();
        let mut tracks = Vec::new();
        for i in 0..5 {
            let target = root.join(format!("Disc/{i}.wav"));
            std::fs::write(&target, crate::test_support::wav()).unwrap();
            let mut song = crate::player::import_local_file(&target).unwrap();
            if i == 2 {
                db.toggle_favorite(&song, false).unwrap();
            }
            if i == 3 {
                song.meta = None;
            }
            if i == 4 {
                std::fs::remove_file(&target).unwrap();
            }
            song.id = format!("legacy-{i}");
            song.file_path = Some(format!(r"\\?\D:\ALBUM\Disc\{i}.wav"));
            tracks.push(song);
        }
        db.add_musics(LIST_DEFAULT, &tracks, false).unwrap();
        let draft = map_root(&db, old, &root, &token).unwrap();
        assert_eq!(
            (
                draft.eligible,
                draft.conflicts,
                draft.unverifiable,
                draft.missing
            ),
            (2, 1, 1, 1)
        );
        let extra = crate::player::import_local_file(&root.join("Disc/1.wav")).unwrap();
        db.toggle_favorite(&extra, false).unwrap();
        assert!(draft.apply(&db, &token).is_err());
        assert_eq!(
            db.list_musics(LIST_DEFAULT).unwrap()[0].file_path,
            tracks[0].file_path
        );
        assert_eq!(map_root(&db, old, &root, &token).unwrap().eligible, 1);
    }

    #[test]
    fn mapping_rejects_new_old_root_references_in_any_playlist() {
        use crate::core::models::LIST_LOCAL;
        let fixture = crate::test_support::TestDb::new();
        let db = fixture.db();
        let peer = Db::open(db.path().to_owned()).unwrap();
        let cancel = Cancellation::default();
        let old = fixture.dir.join("old");
        let new = fixture.dir.join("new");
        std::fs::create_dir(&old).unwrap();
        std::fs::write(old.join("one.wav"), crate::test_support::wav()).unwrap();
        db.scan_folder(&old, false, &cancel)
            .unwrap()
            .apply(&db, &cancel)
            .unwrap();
        let original = db.list_musics(LIST_LOCAL).unwrap().remove(0);
        std::fs::rename(&old, &new).unwrap();
        let preview = map_root(&db, &old, &new, &cancel).unwrap();
        std::fs::create_dir(&old).unwrap();
        let other = old.join("two.wav");
        std::fs::write(&other, crate::test_support::wav()).unwrap();
        peer.toggle_favorite(&crate::player::import_local_file(&other).unwrap(), false)
            .unwrap();
        assert!(preview.apply(&db, &cancel).is_err());
        assert_eq!(db.music_folders().unwrap(), [old.canonicalize().unwrap()]);
        assert_eq!(
            db.list_musics(LIST_LOCAL).unwrap()[0].file_path,
            original.file_path
        );
    }

    #[test]
    fn stale_favorite_cannot_reserve_the_replacement_recording() {
        use crate::core::models::LIST_LOCAL;
        let fixture = crate::test_support::TestDb::new();
        let db = fixture.db();
        let cancel = Cancellation::default();
        let old = fixture.dir.join("old");
        let new = fixture.dir.join("new");
        std::fs::create_dir(&old).unwrap();
        let file = old.join("song.wav");
        let mut bytes = crate::test_support::wav();
        std::fs::write(&file, &bytes).unwrap();
        let mut favorite = crate::player::import_local_file(&file).unwrap();
        favorite.id = "a-legacy".into(); // sorted before the new local ID
        db.toggle_favorite(&favorite, false).unwrap();
        bytes[46] = 3;
        std::fs::write(&file, bytes).unwrap();
        db.add_musics(
            LIST_LOCAL,
            &[crate::player::import_local_file(&file).unwrap()],
            false,
        )
        .unwrap();
        std::fs::rename(&old, &new).unwrap();
        let preview = map_root(&db, &old, &new, &cancel).unwrap();
        assert_eq!(
            (preview.eligible, preview.unverifiable, preview.conflicts),
            (1, 1, 0)
        );
        preview.apply(&db, &cancel).unwrap();
        assert_eq!(
            db.list_musics(LIST_LOVE).unwrap()[0].file_path,
            favorite.file_path
        );
        assert_eq!(
            db.list_musics(LIST_LOCAL).unwrap()[0].file_path.as_deref(),
            new.join("song.wav").canonicalize().unwrap().to_str()
        );
    }

    #[test]
    fn mapping_revalidates_and_resumes_without_changing_order_or_identity() {
        use crate::core::models::LIST_LOCAL;
        let fixture = crate::test_support::TestDb::new();
        let db = fixture.db();
        let token = Cancellation::default();
        let old = fixture.dir.join("old");
        let new = fixture.dir.join("new");
        std::fs::create_dir_all(old.join("disc")).unwrap();
        let tracks: Vec<_> = (0..1201)
            .map(|i| {
                let path = old.join(format!("disc/{i}.wav"));
                std::fs::write(&path, crate::test_support::wav()).unwrap();
                crate::player::import_local_file(&path).unwrap()
            })
            .collect();
        db.add_musics(LIST_LOCAL, &tracks, false).unwrap();
        db.scan_folder(&old, false, &token)
            .unwrap()
            .apply(&db, &token)
            .unwrap();
        db.toggle_favorite(&tracks[1], false).unwrap();
        db.set_lyric_offset(&tracks[1].id, 650).unwrap();
        std::fs::rename(&old, &new).unwrap();
        let scan = || map_root(&db, &old, &new, &token).unwrap();
        let first = scan();
        assert_eq!(first.eligible, 1201);
        let first_track = tracks.iter().min_by_key(|track| &track.id).unwrap();
        let target = &new.join("disc").join(format!("{}.wav", first_track.name));
        std::fs::write(target, b"replaced").unwrap();
        assert!(first.apply(&db, &token).is_err());
        assert_eq!(scan().unverifiable, 1);
        std::fs::write(target, crate::test_support::wav()).unwrap();
        let mut current = first.clone();
        for n in [500, 500, 201] {
            let (changes, next) = current.apply_batch(&db, &token).unwrap();
            assert_eq!(changes.len(), n);
            assert_eq!(next.eligible, current.eligible - n);
            assert!(Arc::ptr_eq(&first.stage, &next.stage));
            assert!(current.apply(&db, &token).is_err());
            current = next;
        }
        assert_eq!(current.eligible, 0);
        assert_eq!(scan().eligible, 0);
        assert_eq!(db.music_folders().unwrap(), [new.canonicalize().unwrap()]);
        let result = db.list_musics(LIST_LOCAL).unwrap();
        assert!(result.iter().zip(&tracks).all(|(a, b)| a.id == b.id));
        assert_eq!(
            db.list_musics(LIST_LOVE).unwrap()[0].file_path,
            result[1].file_path
        );
        assert_eq!(db.lyric_offset(&tracks[1].id).unwrap(), 650);
    }

    #[cfg(unix)]
    #[test]
    fn mapping_rejects_symlinks_outside_destination_even_after_preview() {
        let fixture = crate::test_support::TestDb::new();
        let db = fixture.db();
        let token = Cancellation::default();
        let old = fixture.dir.join("old");
        let new = fixture.dir.join("new");
        std::fs::create_dir(&old).unwrap();
        let path = old.join("track.wav");
        std::fs::write(&path, crate::test_support::wav()).unwrap();
        db.add_musics(
            LIST_DEFAULT,
            &[crate::player::import_local_file(&path).unwrap()],
            false,
        )
        .unwrap();
        std::fs::rename(&old, &new).unwrap();
        let draft = map_root(&db, &old, &new, &token).unwrap();
        let target = new.join("track.wav");
        let outside = fixture.dir.join("outside.wav");
        std::fs::rename(&target, &outside).unwrap();
        std::os::unix::fs::symlink(outside, target).unwrap();
        assert!(draft.apply(&db, &token).is_err());
        assert_eq!(map_root(&db, &old, &new, &token).unwrap().unverifiable, 1);
    }

    #[test]
    fn quick_path_check_leaves_same_path_replacements_to_deep_preview() {
        let fixture = crate::test_support::TestDb::new();
        let db = fixture.db();
        let cancel = Cancellation::default();
        let paths = ["gone.wav", "changed.wav", "unchanged.wav"].map(|name| fixture.dir.join(name));
        let tracks = paths.each_ref().map(|path| {
            std::fs::write(path, crate::test_support::wav()).unwrap();
            crate::player::import_local_file(path).unwrap()
        });
        db.add_musics(LIST_DEFAULT, &tracks, false).unwrap();
        std::fs::remove_file(&paths[0]).unwrap();
        std::fs::write(&paths[1], b"different").unwrap();
        let quick = quick_check(&db, &cancel).unwrap();
        assert_eq!((quick.checked, quick.entries.len()), (3, 1));
        assert_eq!(quick.entries[0].state, FileState::Missing);
        assert!(quick.entries[0].candidates.is_empty());
        let deep = preview(&db, None, &cancel).unwrap();
        assert_eq!((deep.checked, deep.entries.len()), (3, 2));
        assert!(deep
            .entries
            .iter()
            .any(|row| row.state == FileState::Replaced));
        cancel.cancel();
        assert!(quick_check(&db, &cancel).is_err());
    }

    #[test]
    fn relink_candidate_limit_excludes_the_original_before_counting() {
        let fixture = crate::test_support::TestDb::new();
        let db = fixture.db();
        let cancel = Cancellation::default();
        let root = fixture.dir.join("files");
        for n in 0..6 {
            let folder = root.join(n.to_string());
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("song.wav"), b"other").unwrap();
        }
        let paths: Vec<_> = walkdir::WalkDir::new(&root)
            .into_iter()
            .flatten()
            .filter(|e| e.file_type().is_file())
            .map(|e| e.into_path())
            .collect();
        let (old, correct) = (&paths[0], &paths[5]);
        std::fs::write(old, crate::test_support::wav()).unwrap();
        let song = crate::player::import_local_file(old).unwrap();
        db.add_musics(LIST_DEFAULT, std::slice::from_ref(&song), false)
            .unwrap();
        std::fs::write(old, b"other").unwrap();
        std::fs::write(correct, crate::test_support::wav()).unwrap();
        let report = preview(&db, Some(&root), &cancel).unwrap();
        let row = &report.entries[0];
        assert_eq!(row.state, FileState::Replaced);
        assert_eq!(row.candidates.len(), 5);
        assert!(row.candidates.contains(&correct.canonicalize().unwrap()));
        assert!(!row.candidates.contains(&old.canonicalize().unwrap()));
        assert!(!report.truncated);
        std::fs::write(root.join("song.wav"), b"extra").unwrap();
        let report = preview(&db, Some(&root), &cancel).unwrap();
        assert!(report.truncated);
        assert_eq!(report.entries[0].candidates.len(), 5);
        apply(&db, &[(row.clone(), correct.clone())], &cancel).unwrap();
        assert_eq!(db.list_musics(LIST_DEFAULT).unwrap()[0].id, song.id);
    }

    #[test]
    fn relink_preview_requires_explicit_selection_and_preserves_identity() {
        let fixture = crate::test_support::TestDb::new();
        let old_dir = fixture.dir.join("old");
        let new_dir = fixture.dir.join("new");
        std::fs::create_dir_all(&old_dir).unwrap();
        std::fs::create_dir_all(&new_dir).unwrap();
        let old = old_dir.join("song.wav");
        let new = new_dir.join("song.wav");
        std::fs::write(&old, crate::test_support::wav()).unwrap();
        let song = crate::player::import_local_file(&old).unwrap();
        let db = fixture.db();
        db.set_lyric_offset(&song.id, 600).unwrap();
        db.toggle_favorite(&song, false).unwrap();
        fixture
            .db()
            .add_musics(LIST_DEFAULT, std::slice::from_ref(&song), false)
            .unwrap();
        std::fs::rename(&old, &new).unwrap();
        let token = Cancellation::default();
        let report = preview(&fixture.db(), Some(&new_dir), &token).unwrap();
        assert_eq!(report.entries[0].state, FileState::Missing);
        let selection = [(report.entries[0].clone(), new.clone())];
        let unlisted = new_dir.join("other.wav");
        std::fs::copy(&new, &unlisted).unwrap();
        assert!(apply(
            &db,
            &[(report.entries[0].clone(), unlisted.clone())],
            &token
        )
        .is_err());
        std::fs::remove_file(unlisted).unwrap();
        let mut other = crate::test_support::wav();
        *other.last_mut().unwrap() = 1;
        std::fs::write(&new, &other).unwrap();
        assert!(apply(&db, &selection, &token).is_err());
        std::fs::write(&new, crate::test_support::wav()).unwrap();
        apply(&db, &selection, &token).unwrap();
        db.add_musics(
            LIST_DEFAULT,
            &crate::player::import_local_dir(&new_dir),
            false,
        )
        .unwrap();
        let rows = db.list_musics(LIST_DEFAULT).unwrap();
        assert_eq!(rows.len(), 1);
        let updated = &rows[0];
        assert_eq!(updated.id, song.id);
        assert!(Path::new(updated.file_path.as_ref().unwrap()).is_file());
        assert_eq!(db.lyric_offset(&updated.id).unwrap(), 600);
        assert_eq!(
            db.list_musics(LIST_LOVE).unwrap()[0].file_path,
            updated.file_path
        );
        std::fs::copy(&new, &old).unwrap();
        let copy = crate::player::import_local_file(&old).unwrap();
        for _ in 0..2 {
            db.add_musics(LIST_DEFAULT, std::slice::from_ref(&copy), false)
                .unwrap();
        }
        let rows = db.list_musics(LIST_DEFAULT).unwrap();
        assert_eq!(rows.len(), 2);
        assert_ne!(rows[1].id, song.id);
        std::fs::write(&old, other).unwrap();
        db.add_musics(
            LIST_DEFAULT,
            &[crate::player::import_local_file(&old).unwrap()],
            false,
        )
        .unwrap();
        let replaced = db.list_musics(LIST_DEFAULT).unwrap();
        assert_eq!(replaced.len(), 2);
        assert_ne!(replaced[1].id, rows[1].id);
        assert_eq!(db.lyric_offset(&replaced[1].id).unwrap(), 0);
        token.cancel();
        assert!(preview(&fixture.db(), None, &token).is_err());
    }

    #[test]
    fn relink_requires_a_fingerprint_and_an_unoccupied_destination() {
        let fixture = crate::test_support::TestDb::new();
        let db = fixture.db();
        let path = fixture.dir.join("song.wav");
        std::fs::write(&path, crate::test_support::wav()).unwrap();
        let candidate = crate::player::import_local_file(&path).unwrap();
        let mut original = candidate.clone();
        original.id = "original".into();
        original.file_path = Some(
            fixture
                .dir
                .join("old/song.wav")
                .to_string_lossy()
                .into_owned(),
        );
        db.add_musics(LIST_DEFAULT, &[original], false).unwrap();
        let token = Cancellation::default();
        let report = preview(&db, Some(&fixture.dir), &token).unwrap();
        let mut selection = [(report.entries[0].clone(), path)];
        db.toggle_favorite(&candidate, false).unwrap();
        assert!(apply(&db, &selection, &token).is_err());
        db.toggle_favorite(&candidate, false).unwrap();
        selection[0].0.music.meta = None;
        assert!(apply(&db, &selection, &token).is_err());
        assert_eq!(
            db.list_musics(LIST_DEFAULT).unwrap()[0].file_path,
            report.entries[0].music.file_path
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "50k existing rows, 10k WAVE paths, indexed append and scoped migration"]
    fn populated_folder_benchmark() {
        use crate::core::models::LIST_LOCAL;
        use std::{
            fs,
            time::{Duration, Instant},
        };
        let peak = || {
            let stats = fs::read_to_string("/proc/self/status").unwrap();
            stats
                .lines()
                .find(|line| line.starts_with("VmHWM:"))
                .unwrap()
                .to_owned()
        };
        let files = crate::test_support::TestDb::new();
        let old = files.dir.join("old");
        let new = files.dir.join("new");
        fs::create_dir_all(old.join("one")).unwrap();
        fs::create_dir_all(old.join("set")).unwrap();
        let sample = old.join("one/track.wav");
        fs::write(&sample, crate::test_support::wav()).unwrap();
        for i in 1..10_000 {
            let dir = if i <= 1201 {
                old.join("set")
            } else {
                old.clone()
            };
            fs::hard_link(&sample, dir.join(format!("{i}.wav"))).unwrap();
        }
        for indexed in [false, true] {
            let fixture = crate::test_support::TestDb::new();
            let db = fixture.db();
            let mut conn = Connection::open(db.path()).unwrap();
            let seed = fixture.dir.join("offline");
            let tx = conn.transaction().unwrap();
            if !indexed {
                tx.execute_batch("DROP INDEX idx_music_list_ord").unwrap();
            }
            tx.execute(
                "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<50000)
                INSERT INTO my_list_music_info(id,list_id,name,singer,source,file_path)
                SELECT 'local-'||i,?1,'song','','local',?2||'/'||i||'.wav' FROM n",
                params![LIST_LOCAL, seed.to_str().unwrap()],
            )
            .unwrap();
            tx.execute("INSERT INTO my_list_music_info_order SELECT list_id,id,rowid FROM my_list_music_info",[]).unwrap();
            tx.commit().unwrap();
            let tail = "SELECT COALESCE(MAX(ord),0) FROM my_list_music_info_order WHERE list_id=?";
            let plan: String = conn
                .query_row(&format!("EXPLAIN QUERY PLAN {tail}"), [LIST_LOCAL], |row| {
                    row.get(3)
                })
                .unwrap();
            let start = Instant::now();
            for _ in 0..79 {
                assert_eq!(
                    conn.query_row(tail, [LIST_LOCAL], |row| row.get::<_, usize>(0))
                        .unwrap(),
                    50000
                );
            }
            eprintln!(
                "indexed={indexed}: {plan}; 79 lookups {:?}",
                start.elapsed()
            );
            let cancel = Cancellation::default();
            let preview = db.scan_folder(&old, false, &cancel).unwrap();
            let start = Instant::now();
            assert_eq!(preview.apply(&db, &cancel).unwrap(), 10000);
            eprintln!("indexed={indexed}: append 10k {:?}", start.elapsed());
            drop(preview);
            if !indexed {
                continue;
            }
            let tx = conn.transaction().unwrap();
            let free = |db: &Connection| {
                db.query_row(
                    "SELECT freelist_count*page_size FROM pragma_freelist_count, pragma_page_size",
                    [],
                    |row| row.get::<_, usize>(0),
                )
                .unwrap()
            };
            let before = free(&tx);
            tx.execute_batch("DROP INDEX idx_music_list_ord").unwrap();
            eprintln!("order index at 60k: {} bytes", free(&tx) - before);
            tx.rollback().unwrap();
            fs::rename(&old, &new).unwrap();
            eprintln!("before mapping {}", peak());
            for (subdir, count) in [("absent", 0), ("one", 1), ("set", 1201)] {
                let start = Instant::now();
                let mut draft = map_root(
                    &db,
                    &old.join(subdir),
                    &new.join(if count == 0 { "" } else { subdir }),
                    &cancel,
                )
                .unwrap();
                assert_eq!(draft.eligible, count);
                eprintln!("map {count} {:?} {}", start.elapsed(), peak());
                if count == 1201 {
                    let start = Instant::now();
                    for n in [500, 500, 201] {
                        let (changes, next) = draft.apply_batch(&db, &cancel).unwrap();
                        assert_eq!(changes.len(), n);
                        draft = next;
                    }
                    eprintln!("3 commits {:?} {}", start.elapsed(), peak());
                }
            }
            std::thread::scope(|scope| {
                let job = scope.spawn(|| map_root(&db, &seed, &new, &cancel));
                std::thread::sleep(Duration::from_millis(10));
                let start = Instant::now();
                cancel.cancel();
                assert!(job
                    .join()
                    .unwrap()
                    .unwrap_err()
                    .to_string()
                    .contains("取消"));
                eprintln!("cancel during 50k preview {:?}", start.elapsed());
            });
        }
    }
}
