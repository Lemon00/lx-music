//! Playlist exchange plugins (M3U / M3U8 import & export).

use crate::core::models::MusicInfo;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExportReport {
    pub content: String,
    pub exported_tracks: usize,
    pub skipped_online: usize,
}

#[derive(Debug, Clone, Default)]
pub struct ImportReport {
    pub tracks: Vec<MusicInfo>,
    /// Populated after the parsed playlist has been written to the library.
    pub stats: crate::core::models::LocalImportStats,
    pub skipped_missing: usize,
    pub skipped_invalid: usize,
}

pub trait ExchangePlugin: Send + Sync {
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    fn extensions(&self) -> &'static [&'static str];
    fn export_playlist(
        &self,
        musics: &[MusicInfo],
        base_dir: Option<&Path>,
    ) -> anyhow::Result<ExportReport>;
    fn import_playlist(&self, raw: &str, base_dir: Option<&Path>) -> anyhow::Result<ImportReport>;
}

pub struct M3uExchangePlugin;

impl ExchangePlugin for M3uExchangePlugin {
    fn id(&self) -> &'static str {
        "core.exchange.m3u"
    }

    fn name(&self) -> &'static str {
        "M3U / M3U8 歌单"
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["m3u8", "m3u"]
    }

    fn export_playlist(
        &self,
        musics: &[MusicInfo],
        base_dir: Option<&Path>,
    ) -> anyhow::Result<ExportReport> {
        let mut out = String::from("#EXTM3U\n");
        let mut report = ExportReport::default();
        let mut base = None;
        let mut base_resolved = false;

        for music in musics {
            let Some(raw_path) = music.file_path.as_deref().filter(|p| !p.trim().is_empty()) else {
                // Never persist temporary signed online URLs into playlist files.
                report.skipped_online += 1;
                continue;
            };
            if raw_path.contains("://") {
                report.skipped_online += 1;
                continue;
            }
            anyhow::ensure!(
                !raw_path.contains(['\r', '\n', '\0']),
                "歌曲路径含有 M3U 无法表示的控制字符"
            );
            let secs = if music.duration_ms > 0 {
                (music.duration_ms / 1000) as i64
            } else {
                -1
            };
            let title = if music.singer.trim().is_empty() {
                sanitize_extinf_text(&music.name)
            } else {
                format!(
                    "{} - {}",
                    sanitize_extinf_text(&music.singer),
                    sanitize_extinf_text(&music.name)
                )
            };
            let path = export_path(Path::new(raw_path))?;
            if !base_resolved {
                base = base_dir.map(export_path).transpose()?;
                base_resolved = true;
            }
            let relative = base.as_ref().and_then(|base| path.strip_prefix(base).ok());
            let mut formatted_path = relative.unwrap_or(&path).to_string_lossy().into_owned();
            #[cfg(windows)]
            {
                formatted_path = formatted_path.replace('\\', "/");
            }
            if formatted_path.starts_with('#') {
                formatted_path.insert_str(0, "./");
            }
            // Import trims entry separators; encode significant edge whitespace.
            if formatted_path.trim() != formatted_path {
                formatted_path = reqwest::Url::from_file_path(&path)
                    .map_err(|_| anyhow::anyhow!("无法导出歌曲路径"))?
                    .to_string();
            }

            out.push_str(&format!("#EXTINF:{secs},{title}\n"));
            out.push_str(&formatted_path);
            out.push('\n');
            anyhow::ensure!(
                out.len() <= crate::core::storage::MAX_JSON_BYTES,
                "歌单文件过大"
            );
            report.exported_tracks += 1;
        }
        report.content = out;
        Ok(report)
    }

    fn import_playlist(&self, raw: &str, base_dir: Option<&Path>) -> anyhow::Result<ImportReport> {
        anyhow::ensure!(
            raw.len() <= crate::core::storage::MAX_JSON_BYTES,
            "歌单文件过大"
        );
        let content = raw.strip_prefix('\u{feff}').unwrap_or(raw);
        let mut report = ImportReport::default();

        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let Some(resolved) = resolve_m3u_entry(trimmed, base_dir) else {
                report.skipped_invalid += 1;
                continue;
            };
            if !resolved.is_file() {
                report.skipped_missing += 1;
                continue;
            }
            match crate::player::import_local_file(&resolved) {
                Ok(music) => report.tracks.push(music),
                Err(_) => report.skipped_invalid += 1,
            }
        }
        Ok(report)
    }
}

fn sanitize_extinf_text(s: &str) -> String {
    s.chars()
        .map(|ch| if ch == '\r' || ch == '\n' { ' ' } else { ch })
        .collect::<String>()
        .trim()
        .to_string()
}

fn resolve_m3u_entry(entry: &str, base_dir: Option<&Path>) -> Option<PathBuf> {
    let lower = entry.to_ascii_lowercase();
    let path = if lower.starts_with("file:") {
        let url = reqwest::Url::parse(entry).ok()?;
        if url.query().is_some() || url.fragment().is_some() {
            return None;
        }
        url.to_file_path().ok()?
    } else if entry.contains("://") {
        return None;
    } else {
        PathBuf::from(entry)
    };

    if path.is_relative() {
        base_dir.map(|base| base.join(path))
    } else {
        Some(path)
    }
}

fn portable_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy();
        if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{unc}"));
        }
        if let Some(drive) = text.strip_prefix(r"\\?\") {
            return PathBuf::from(drive);
        }
    }
    path.to_path_buf()
}

fn export_path(path: &Path) -> anyhow::Result<PathBuf> {
    // Existing local tracks are canonicalized before they enter MusicInfo.  Do
    // the same for the playlist directory so Windows path comparisons use the
    // same spelling even when the caller supplied a differently-cased path.
    // A missing track or destination still needs to be exportable, so retain
    // the absolute-path fallback.
    let path = path.canonicalize().or_else(|_| std::path::absolute(path))?;
    Ok(portable_path(&path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imported_local_track_roundtrips_relative_comment_like_name_and_file_uri() {
        let fixture = crate::test_support::TestDb::new();
        let path = fixture.dir.join("#曲目 with spaces.wav");
        std::fs::write(&path, crate::test_support::wav()).unwrap();
        let music = crate::player::import_local_file(&path).unwrap();
        let plugin = M3uExchangePlugin;
        #[cfg(windows)]
        let export_base = PathBuf::from(fixture.dir.to_string_lossy().to_ascii_uppercase());
        #[cfg(not(windows))]
        let export_base = fixture.dir.clone();
        let export = plugin
            .export_playlist(std::slice::from_ref(&music), Some(&export_base))
            .unwrap();
        assert!(export.content.contains("\n./#曲目 with spaces.wav\n"));
        let imported = plugin
            .import_playlist(&export.content, Some(&fixture.dir))
            .unwrap();
        assert_eq!(imported.tracks[0].id, music.id);

        let mut url = reqwest::Url::from_file_path(&path).unwrap();
        url.set_host(Some("localhost")).unwrap();
        let imported_uri = plugin
            .import_playlist(url.as_str(), Some(&fixture.dir))
            .unwrap();
        assert_eq!(imported_uri.tracks[0].id, music.id);
    }

    #[test]
    fn export_does_not_write_signed_urls_or_injected_playlist_entries() {
        let plugin = M3uExchangePlugin;
        let mut music = MusicInfo {
            file_path: Some("https://example.test/audio?token=secret".into()),
            ..Default::default()
        };
        let report = plugin
            .export_playlist(std::slice::from_ref(&music), None)
            .unwrap();
        assert_eq!(report.skipped_online, 1);
        assert!(!report.content.contains("secret"));
        music.file_path = Some("track.wav\nhttps://example.test/injected".into());
        // Even URL-looking invalid paths must never add a playlist entry.
        let report = plugin
            .export_playlist(std::slice::from_ref(&music), None)
            .unwrap();
        assert_eq!(report.exported_tracks, 0);
        music.file_path = Some("track.wav\nother.wav".into());
        assert!(plugin.export_playlist(&[music], None).is_err());
    }

    #[test]
    fn m3u_export_writes_relative_local_paths_and_skips_online_tracks() {
        let base = std::env::temp_dir().join("lx-m3u-export-test");
        let local_file = base.join("album").join("song.wav");
        let mut local = MusicInfo::local(
            "local_1".into(),
            "测试曲目".into(),
            "歌手".into(),
            "专辑".into(),
            local_file.to_string_lossy().into_owned(),
            125_000,
        );
        local.qualitys = vec![String::from("wav")];

        let online = MusicInfo {
            id: "wy_123".into(),
            name: "在线歌曲".into(),
            singer: "歌手B".into(),
            ..Default::default()
        };

        let plugin = M3uExchangePlugin;
        let report = plugin
            .export_playlist(&[local, online], Some(&base))
            .unwrap();
        assert_eq!(report.exported_tracks, 1);
        assert_eq!(report.skipped_online, 1);
        assert!(report.content.starts_with("#EXTM3U\n"));
        assert!(report.content.contains("#EXTINF:125,歌手 - 测试曲目\n"));
        assert!(report.content.contains("album/song.wav\n"));
        assert!(!report.content.contains("wy_123"));
    }

    #[test]
    fn m3u_import_handles_bom_comments_relative_missing_and_invalid_entries() {
        let fixture = crate::test_support::TestDb::new();
        let sub = fixture.dir.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let valid_wav = sub.join("ok.wav");
        std::fs::write(&valid_wav, crate::test_support::wav()).unwrap();
        let bad_file = fixture.dir.join("notes.txt");
        std::fs::write(&bad_file, b"not audio").unwrap();

        let playlist = "\u{feff}#EXTM3U\n# comment\n#EXTINF:1,OK\nsub/ok.wav\nmissing.mp3\nnotes.txt\nhttps://example.com/stream.mp3\n".to_string();
        let plugin = M3uExchangePlugin;
        let report = plugin
            .import_playlist(&playlist, Some(&fixture.dir))
            .unwrap();
        assert_eq!(report.tracks.len(), 1);
        assert_eq!(report.tracks[0].name, "ok");
        assert_eq!(report.skipped_missing, 1);
        assert_eq!(report.skipped_invalid, 2);
    }
}
