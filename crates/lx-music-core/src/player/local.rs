//! Local metadata import.
use crate::core::models::MusicInfo;
use sha2::{Digest, Sha256};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

fn local_content_fingerprint(path: &Path) -> anyhow::Result<String> {
    const SAMPLE: u64 = 16 * 1024;
    let mut file = std::fs::File::open(path)?;
    let length = file.metadata()?.len();
    let mut hasher = Sha256::new();
    hasher.update(length.to_le_bytes());
    if length <= SAMPLE * 3 {
        let mut bytes = vec![0; length as usize];
        file.read_exact(&mut bytes)?;
        hasher.update(bytes);
    } else {
        let mut buffer = [0; SAMPLE as usize];
        for offset in [0, (length - SAMPLE) / 2, length - SAMPLE] {
            file.seek(SeekFrom::Start(offset))?;
            file.read_exact(&mut buffer)?;
            hasher.update(buffer);
        }
    }
    Ok(hex::encode(hasher.finalize()))
}

pub fn import_local_file(path: &Path) -> anyhow::Result<MusicInfo> {
    use lofty::file::AudioFile;
    use lofty::prelude::{Accessor, TaggedFileExt};
    let canonical = path.canonicalize()?;
    let path = canonical.as_path();
    let path_text = path
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("音频路径不是有效的 Unicode 文本"))?;
    if !std::fs::metadata(path)?.is_file() {
        anyhow::bail!("不是音频文件: {}", path.display());
    }

    let tagged = lofty::probe::Probe::open(path)?
        .options(lofty::config::ParseOptions::new().read_cover_art(false))
        .read()?;
    let (name, singer, album, duration_ms) = {
        let tag = tagged.primary_tag();
        let name = tag
            .and_then(|t| t.title().map(|s| s.to_string()))
            .unwrap_or_else(|| {
                path.file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into()
            });
        let singer = tag
            .and_then(|t| t.artist().map(|s| s.to_string()))
            .unwrap_or_default();
        let album = tag
            .and_then(|t| t.album().map(|s| s.to_string()))
            .unwrap_or_default();
        let duration_ms = tagged.properties().duration().as_millis() as u64;
        (name, singer, album, duration_ms)
    };
    let fingerprint = local_content_fingerprint(path)?;
    let mut music = MusicInfo::local(
        MusicInfo::local_import_id(path_text, &fingerprint),
        name,
        singer,
        album,
        path_text.into(),
        duration_ms,
    );
    music.meta = Some(serde_json::json!({"lxLocalFingerprint": fingerprint}));
    Ok(music)
}

pub fn import_local_dir(dir: &Path) -> Vec<MusicInfo> {
    let exts = ["mp3", "flac", "wav", "ogg", "m4a", "aac", "opus", "wma"];
    walkdir::WalkDir::new(dir)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .filter(|e| {
            e.path()
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| exts.contains(&s.to_ascii_lowercase().as_str()))
                .unwrap_or(false)
        })
        .filter_map(|e| import_local_file(e.path()).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestDb;

    #[test]
    fn non_audio_and_corrupt_audio_are_rejected() {
        let fixture = TestDb::new();
        for name in ["notes.txt", "broken.mp3"] {
            let path = fixture.dir.join(name);
            std::fs::write(&path, b"not audio").unwrap();
            assert!(import_local_file(&path).is_err(), "{name}");
        }
    }

    #[test]
    fn equivalent_paths_have_one_stable_identity() {
        let fixture = TestDb::new();
        let path = fixture.dir.join("track.wav");
        let mut wav = b"RIFF".to_vec();
        wav.extend_from_slice(&38u32.to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&8000u32.to_le_bytes());
        wav.extend_from_slice(&16000u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&2u32.to_le_bytes());
        wav.extend_from_slice(&0i16.to_le_bytes());
        std::fs::write(&path, wav).unwrap();
        std::fs::create_dir(fixture.dir.join("nested")).unwrap();
        let alias = fixture.dir.join("nested/../track.wav");
        let first = import_local_file(&path).unwrap();
        let second = import_local_file(&alias).unwrap();
        assert_eq!(first.id, second.id);
        assert_eq!(first.file_path, second.file_path);
        assert!(Path::new(first.file_path.as_ref().unwrap()).is_absolute());
    }

    #[test]
    fn different_file_contents_have_different_identities() {
        let fixture = TestDb::new();
        let path = fixture.dir.join("track.wav");
        let first = crate::test_support::wav();
        let mut second = first.clone();
        *second.last_mut().unwrap() = 1;
        std::fs::write(&path, &first).unwrap();
        let first_info = import_local_file(&path).unwrap();
        std::fs::write(&path, &second).unwrap();
        let second_info = import_local_file(&path).unwrap();
        assert_ne!(first_info.id, second_info.id);
    }
}
