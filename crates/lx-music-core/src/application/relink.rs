//! Explicit, bounded directory inspection. Nothing runs until requested.
use crate::core::{db::Db, models::MusicInfo};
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
            let path = Path::new(music.file_path.as_deref().unwrap_or_default());
            if path.is_file() {
                continue;
            }
            let state = match std::fs::metadata(path) {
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
        let wanted = report
            .entries
            .iter()
            .filter_map(|row| {
                Path::new(row.music.file_path.as_deref()?)
                    .file_name()
                    .map(|name| name.to_os_string())
            })
            .collect::<std::collections::HashSet<_>>();
        if wanted.is_empty() {
            cancel.check()?;
            return Ok(report);
        }
        let mut matches: std::collections::HashMap<std::ffi::OsString, Vec<PathBuf>> =
            Default::default();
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
            if entry.file_type().is_file() && wanted.contains(entry.file_name()) {
                let paths = matches.entry(entry.file_name().to_os_string()).or_default();
                if paths.len() < 5 {
                    paths.push(entry.path().to_path_buf());
                }
            }
        }
        for row in &mut report.entries {
            let old = Path::new(row.music.file_path.as_deref().unwrap_or_default());
            if let Some(paths) = old.file_name().and_then(|name| matches.get(name)) {
                row.candidates = paths.clone();
            }
        }
    }
    cancel.check()?;
    Ok(report)
}

/// Validate selected audio files before a single transactional path update.
/// Stable song IDs preserve favorites, ordering and manually bound lyrics.
pub fn apply(
    db: &Db,
    selected: &[(MissingFile, PathBuf)],
    cancel: &Cancellation,
) -> anyhow::Result<Vec<(String, String, String)>> {
    anyhow::ensure!(selected.len() <= 500, "一次最多重新定位 500 首");
    let mut changes = Vec::with_capacity(selected.len());
    for (row, new) in selected {
        cancel.check()?;
        let old = row
            .music
            .file_path
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("原路径为空"))?;
        anyhow::ensure!(!Path::new(old).is_file(), "原文件已恢复，请重新预览");
        anyhow::ensure!(row.candidates.contains(new), "请选择预览中的候选文件");
        let fingerprint = row
            .music
            .local_fingerprint()
            .ok_or_else(|| anyhow::anyhow!("缺少文件指纹，请重新导入: {}", row.music.name))?;
        let music = crate::player::import_local_file(new)?;
        anyhow::ensure!(
            music.local_fingerprint() == Some(fingerprint),
            "候选文件内容不匹配: {}",
            row.music.name
        );
        changes.push((
            row.music.id.clone(),
            old.to_string(),
            music.file_path.unwrap(),
        ));
    }
    cancel.check()?;
    db.relink_local_paths(&changes)?;
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::models::{LIST_DEFAULT, LIST_LOVE};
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
}
