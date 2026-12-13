//! Metadata plugins: bounded local embedded cover extraction and manual lyric bindings.

use crate::core::db::Db;
use crate::core::models::{LyricInfo, MusicInfo};
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const MAX_EMBEDDED_COVER_BYTES: usize = 4 * 1024 * 1024;
const MAX_COVER_CACHE_ENTRIES: usize = 24;

pub trait CoverProvider: Send + Sync {
    fn id(&self) -> &'static str;
    fn cover_bytes(&self, music: &MusicInfo) -> Option<Vec<u8>>;
}

pub trait LyricProvider: Send + Sync {
    fn id(&self) -> &'static str;
    fn lyric(&self, music: &MusicInfo) -> Option<LyricInfo>;
}

struct CoverCacheEntry {
    path: PathBuf,
    modified: Option<SystemTime>,
    bytes: Option<Vec<u8>>,
}

#[derive(Default)]
pub struct EmbeddedCoverProvider {
    cache: Mutex<VecDeque<CoverCacheEntry>>,
}

impl EmbeddedCoverProvider {
    pub fn new() -> Self {
        Self::default()
    }

    fn extract_from_path(path: &Path) -> Option<Vec<u8>> {
        use lofty::picture::PictureType;
        use lofty::prelude::TaggedFileExt;

        let tagged = lofty::read_from_path(path).ok()?;
        let tag = tagged.primary_tag().or_else(|| tagged.first_tag())?;
        let pictures = tag.pictures();
        let pic = pictures
            .iter()
            .find(|p| p.pic_type() == PictureType::CoverFront)
            .or_else(|| pictures.first())?;
        let data = pic.data();
        if data.is_empty() || data.len() > MAX_EMBEDDED_COVER_BYTES {
            return None;
        }
        Some(data.to_vec())
    }
}

impl CoverProvider for EmbeddedCoverProvider {
    fn id(&self) -> &'static str {
        "core.metadata.embedded_cover"
    }

    fn cover_bytes(&self, music: &MusicInfo) -> Option<Vec<u8>> {
        let raw_path = music
            .file_path
            .as_deref()
            .filter(|p| !p.trim().is_empty())?;
        let path = PathBuf::from(raw_path);
        let modified = std::fs::metadata(&path)
            .ok()
            .and_then(|meta| meta.modified().ok());

        {
            let mut cache = self.cache.lock();
            if let Some(pos) = cache
                .iter()
                .position(|entry| entry.path == path && entry.modified == modified)
            {
                let hit = cache.remove(pos)?;
                let out = hit.bytes.clone();
                cache.push_back(hit);
                return out;
            }
        }

        let extracted = Self::extract_from_path(&path);
        let mut cache = self.cache.lock();
        cache.retain(|entry| entry.path != path);
        if cache.len() >= MAX_COVER_CACHE_ENTRIES {
            cache.pop_front();
        }
        cache.push_back(CoverCacheEntry {
            path,
            modified,
            bytes: extracted.clone(),
        });
        extracted
    }
}

pub struct ManualLyricProvider;

impl ManualLyricProvider {
    fn kv_key(music_id: &str) -> String {
        format!("manual_lyric:{music_id}")
    }

    pub fn load(db: &Db, music_id: &str) -> anyhow::Result<Option<LyricInfo>> {
        let Some(raw) = db.read_kv(&Self::kv_key(music_id))? else {
            return Ok(None);
        };
        let info: LyricInfo = serde_json::from_str(&raw)?;
        anyhow::ensure!(
            !info.lyric.trim().is_empty(),
            "手动歌词为空，请重新绑定或清除"
        );
        Ok(Some(info))
    }

    pub fn save(db: &Db, music_id: &str, info: &LyricInfo) -> anyhow::Result<()> {
        anyhow::ensure!(!music_id.trim().is_empty(), "歌曲 ID 为空");
        anyhow::ensure!(!info.lyric.trim().is_empty(), "歌词内容为空");
        let serialized = serde_json::to_string(info)?;
        db.try_set_kv(&Self::kv_key(music_id), &serialized)
    }

    pub fn clear(db: &Db, music_id: &str) -> anyhow::Result<()> {
        db.delete_kv(&Self::kv_key(music_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_lyric_save_load_and_clear_stays_separate_from_cache() {
        let fixture = crate::test_support::TestDb::new();
        let db = fixture.db();
        let info = LyricInfo {
            lyric: "[00:01.00]手动绑定歌词".into(),
            tlyric: Some("[00:01.00]Manual Lyric".into()),
            ..Default::default()
        };
        ManualLyricProvider::save(&db, "song_1", &info).unwrap();
        let loaded = ManualLyricProvider::load(&db, "song_1").unwrap().unwrap();
        assert_eq!(loaded.lyric, info.lyric);
        assert_eq!(loaded.tlyric, info.tlyric);
        assert!(db.get_lyric("song_1").is_none());

        ManualLyricProvider::clear(&db, "song_1").unwrap();
        assert!(ManualLyricProvider::load(&db, "song_1").unwrap().is_none());
    }

    #[test]
    fn embedded_cover_provider_handles_missing_and_non_embedded_files_safely() {
        let fixture = crate::test_support::TestDb::new();
        let wav_path = fixture.dir.join("plain.wav");
        std::fs::write(&wav_path, crate::test_support::wav()).unwrap();

        let provider = EmbeddedCoverProvider::new();
        let track = MusicInfo::local(
            "local_wav".into(),
            "Plain".into(),
            String::new(),
            String::new(),
            wav_path.to_string_lossy().into_owned(),
            1000,
        );
        assert!(provider.cover_bytes(&track).is_none());
        // Second read hits bounded cache without error.
        assert!(provider.cover_bytes(&track).is_none());

        let online = MusicInfo {
            id: "online_1".into(),
            ..Default::default()
        };
        assert!(provider.cover_bytes(&online).is_none());
    }
}
