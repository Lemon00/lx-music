//! Local metadata import.
use crate::core::models::MusicInfo;
use lofty::file::{AudioFile, FileType, TaggedFile, TaggedFileExt};
use sha2::{Digest, Sha256};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Audio file suffixes offered by both the file picker and recursive import.
pub const LOCAL_AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "mp2", "mp1", "flac", "wav", "wave", "ogg", "m4a", "m4b", "m4r", "aac", "opus", "wma",
];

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

pub(super) fn quality_label(file: &TaggedFile) -> String {
    let format = match file.file_type() {
        FileType::Flac => "FLAC",
        FileType::Wav => "WAV",
        FileType::Mpeg => "MP3",
        FileType::Mp4 => "M4A",
        FileType::Aac => "AAC",
        FileType::Vorbis => "Vorbis",
        FileType::Opus => "Opus",
        FileType::Aiff => "AIFF",
        FileType::Ape => "APE",
        _ => "音频文件",
    };
    let props = file.properties();
    let mut parts = vec![format.to_owned()];
    if let Some(bits) = props.bit_depth().filter(|&n| n > 0) {
        parts.push(format!("{bits} bit"));
    } else if let Some(kbps) = props.audio_bitrate().filter(|&n| n > 0) {
        parts.push(format!("{kbps} kbps"));
    }
    if let Some(rate) = props.sample_rate().filter(|&n| n > 0) {
        parts.push(format!("{} kHz", f64::from(rate) / 1000.0));
    }
    parts.join(" · ")
}

pub fn import_local_file(path: &Path) -> anyhow::Result<MusicInfo> {
    use lofty::prelude::Accessor;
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
    music.meta = Some(serde_json::json!({
        "lxLocalFingerprint": fingerprint,
        "lxLocalQuality": quality_label(&tagged),
    }));
    Ok(music)
}

pub fn import_local_dir(dir: &Path) -> Vec<MusicInfo> {
    import_local_dir_report(dir).0
}

pub fn import_local_dir_report(dir: &Path) -> (Vec<MusicInfo>, usize) {
    let mut songs = Vec::new();
    let mut skipped = 0;
    for entry in walkdir::WalkDir::new(dir) {
        let Ok(entry) = entry else {
            skipped += 1;
            continue;
        };
        if entry.file_type().is_file()
            && entry
                .path()
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|ext| {
                    LOCAL_AUDIO_EXTENSIONS
                        .iter()
                        .any(|suffix| ext.eq_ignore_ascii_case(suffix))
                })
        {
            match import_local_file(entry.path()) {
                Ok(track) => songs.push(track),
                Err(_) => skipped += 1,
            }
        }
    }
    (songs, skipped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestDb;

    #[test]
    fn nested_folder_import_counts_unreadable_audio_and_keeps_file_quality() {
        let fixture = TestDb::new();
        let nested = fixture.dir.join("album/disc");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(fixture.dir.join("one.wav"), crate::test_support::wav()).unwrap();
        std::fs::write(nested.join("two.WAV"), crate::test_support::wav()).unwrap();
        std::fs::write(nested.join("three.WaVe"), crate::test_support::wav()).unwrap();
        std::fs::write(nested.join("broken.mp3"), b"bad").unwrap();
        std::fs::write(nested.join("notes.txt"), b"ignore").unwrap();
        let (songs, skipped) = import_local_dir_report(&fixture.dir);
        assert_eq!((songs.len(), skipped), (3, 1));
        assert!(songs
            .iter()
            .all(|track| track.meta.as_ref().unwrap()["lxLocalQuality"] == "WAV · 16 bit · 8 kHz"));
    }

    #[test]
    fn flac_stream_info_provides_quality_without_online_preferences() {
        let fixture = TestDb::new();
        // Minimal STREAMINFO block, 44.1 kHz stereo, 24 bits per sample.
        let mut bytes = b"fLaC".to_vec();
        bytes.extend([128, 0, 0, 34, 16, 0, 16, 0, 0, 0, 0, 0, 0, 0]);
        bytes.extend(((44100u64 << 44) | (1 << 41) | (23 << 36) | 44100).to_be_bytes());
        bytes.extend([0; 16]);
        let path = fixture.dir.join("test.flac");
        std::fs::write(&path, bytes).unwrap();
        let track = import_local_file(&path).unwrap();
        let expected = "FLAC · 24 bit · 44.1 kHz";
        assert_eq!(track.meta.unwrap()["lxLocalQuality"], expected);
        let (_, quality) = super::super::replaygain::read_playback_info(
            &path,
            super::super::diagnostics::ReplayGainMode::Off,
        );
        assert_eq!(quality.as_deref(), Some(expected));
    }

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
