//! Resolves and caches playable resources independently of audio output.
use crate::core::{
    db::Db,
    models::{LyricInfo, MusicInfo, Quality, Source as MusicSource},
    paths::cache_dir,
};
use crate::source::SourceHub;
use std::{
    io::{BufWriter, Write},
    path::Path,
    sync::Arc,
};

pub trait MediaResources: Send + Sync {
    fn playable(
        &self,
        music: &MusicInfo,
        quality: Quality,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<String, String>;
    fn lyric(&self, music: &MusicInfo) -> anyhow::Result<LyricInfo>;
}

pub(super) struct SourceResources {
    pub db: Arc<Db>,
    pub sources: Arc<SourceHub>,
}
impl MediaResources for SourceResources {
    fn playable(
        &self,
        music: &MusicInfo,
        quality: Quality,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<String, String> {
        resolve_playable(&self.db, &self.sources, quality, music, cancelled)
    }
    fn lyric(&self, music: &MusicInfo) -> anyhow::Result<LyricInfo> {
        self.sources.lyric(music)
    }
}

pub(super) fn resolve_playable(
    db: &Db,
    sources: &SourceHub,
    quality: Quality,
    music: &MusicInfo,
    cancelled: &dyn Fn() -> bool,
) -> std::result::Result<String, String> {
    use sha2::{Digest, Sha256};
    if cancelled() {
        return Err("播放已取消".into());
    }
    // Downloaded tracks retain their platform identity for lyrics/metadata.
    // An explicit file path is the playback resource, regardless of that identity.
    if music.file_path.is_some() || music.source == MusicSource::Local {
        return music
            .file_path
            .clone()
            .filter(|path| Path::new(path).is_file())
            .ok_or_else(|| "本地文件不存在".into());
    }
    let namespace = sources
        .playback_cache_namespace()
        .map_err(|error| error.to_string())?;
    let cache_key = format!(
        "v2:{}",
        hex::encode(Sha256::digest(
            format!("{}|{}|{}", music.id, quality.as_str(), namespace).as_bytes()
        ))
    );
    if let Some(url) = db.read_url(&cache_key).map_err(|error| error.to_string())? {
        match cache_remote(sources.http(), &cache_key, &url, cancelled) {
            Ok(path) => return Ok(path),
            Err(_) if cancelled() => return Err("播放已取消".into()),
            Err(_) => db
                .invalidate_url(&cache_key)
                .map_err(|error| error.to_string())?,
        }
    }
    let url = sources
        .music_url_quality(music, quality)
        .map_err(|error| error.to_string())?;
    if cancelled()
        || namespace
            != sources
                .playback_cache_namespace()
                .map_err(|error| error.to_string())?
    {
        return Err("播放或音源已变更".into());
    }
    if Path::new(&url).is_file() {
        return Ok(url);
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err("源返回的地址无效".into());
    }
    let path = cache_remote(sources.http(), &cache_key, &url, cancelled)?;
    if let Err(error) = db.save_url(&cache_key, &url) {
        eprintln!("保存播放地址缓存失败: {error}");
    }
    Ok(path)
}

fn cache_remote(
    http: &crate::core::http::HttpClient,
    key: &str,
    url: &str,
    cancelled: &dyn Fn() -> bool,
) -> std::result::Result<String, String> {
    cache_remote_in(http, &cache_dir(), key, url, cancelled)
}

fn cache_path(dir: &Path, key: &str, url: &str) -> std::path::PathBuf {
    use sha2::{Digest, Sha256};
    let digest = hex::encode(Sha256::digest(format!("{key}\0{url}").as_bytes()));
    dir.join(format!("{digest}.audio"))
}

pub(super) fn validate_audio(path: &Path) -> Result<(), String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("音频缓存不是普通文件".into());
    }
    let mut decoder = rodio::Decoder::new(std::io::BufReader::new(file))
        .map_err(|e| format!("无效音频缓存: {e}"))?;
    if decoder.next().is_none() {
        return Err("音频响应没有可播放的采样".into());
    }
    Ok(())
}

struct CachePartial(std::path::PathBuf);
impl Drop for CachePartial {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn cache_remote_in(
    http: &crate::core::http::HttpClient,
    dir: &Path,
    key: &str,
    url: &str,
    cancelled: &dyn Fn() -> bool,
) -> Result<String, String> {
    use std::io::Read;
    let dest = cache_path(dir, key, url);
    if cancelled() {
        return Err("播放已取消".into());
    }
    if dest.is_file() && validate_audio(&dest).is_ok() {
        return Ok(dest.to_string_lossy().into());
    }
    std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    let tmp = dest.with_extension(format!("{}.part", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut response = http.get(url)?;
        if !response.status().is_success()
            || response.status() == reqwest::StatusCode::PARTIAL_CONTENT
        {
            return Err(format!("HTTP {}", response.status()));
        }
        const MAX_TRACK_BYTES: u64 = 512 * 1024 * 1024;
        let expected = response.content_length();
        if expected.is_some_and(|size| size > MAX_TRACK_BYTES) {
            return Err("音频文件超过 512 MiB 限制".into());
        }
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|error| error.to_string())?;
        let _partial = CachePartial(tmp.clone());
        let mut writer = BufWriter::new(file);
        let mut buffer = [0u8; 64 * 1024];
        let mut written = 0u64;
        loop {
            if cancelled() {
                return Err("播放已取消".into());
            }
            let count = response
                .read(&mut buffer)
                .map_err(|error| error.to_string())?;
            if count == 0 {
                break;
            }
            written += count as u64;
            if written > MAX_TRACK_BYTES {
                return Err("音频文件超过 512 MiB 限制".into());
            }
            writer
                .write_all(&buffer[..count])
                .map_err(|error| error.to_string())?;
        }
        writer.flush().map_err(|error| error.to_string())?;
        if written == 0 || expected.is_some_and(|size| size != written) {
            return Err("音频响应为空或长度不完整".into());
        }
        drop(writer);
        validate_audio(&tmp)?;
        if cancelled() {
            return Err("播放已取消".into());
        }
        std::fs::rename(&tmp, &dest).map_err(|error| error.to_string())?;
        Ok(dest.to_string_lossy().into_owned())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    } else {
        prune_audio_cache(dir, &dest);
    }
    result
}

/// Keep the on-disk audio cache from growing without bound on low-RAM machines.
const MAX_AUDIO_CACHE_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub file_count: usize,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheCleanReport {
    pub removed_files: usize,
    pub freed_bytes: u64,
    pub skipped_active: usize,
    pub failed_files: usize,
}

pub fn cache_stats() -> CacheStats {
    cache_stats_in(&cache_dir())
}

pub fn cache_stats_in(dir: &Path) -> CacheStats {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return CacheStats::default();
    };
    let mut stats = CacheStats::default();
    for entry in entries.flatten() {
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        if entry.path().extension().and_then(|s| s.to_str()) != Some("audio") {
            continue;
        }
        if let Ok(meta) = entry.metadata() {
            stats.file_count += 1;
            stats.total_bytes = stats.total_bytes.saturating_add(meta.len());
        }
    }
    stats
}

pub fn clear_cache(active_path: Option<&Path>) -> CacheCleanReport {
    clear_cache_in(&cache_dir(), active_path)
}

pub fn clear_cache_in(dir: &Path, active_path: Option<&Path>) -> CacheCleanReport {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return CacheCleanReport::default();
    };
    let active_norm =
        active_path.map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()));
    let mut report = CacheCleanReport::default();
    for entry in entries.flatten() {
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("audio") {
            continue;
        }
        let is_active = active_norm.as_ref().is_some_and(|active| {
            let candidate = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            &candidate == active
        });
        if is_active {
            report.skipped_active += 1;
            continue;
        }
        let len = entry.metadata().map(|m| m.len()).unwrap_or(0);
        match std::fs::remove_file(&path) {
            Ok(()) => {
                report.removed_files += 1;
                report.freed_bytes = report.freed_bytes.saturating_add(len);
            }
            Err(_) => {
                report.failed_files += 1;
            }
        }
    }
    report
}

fn prune_audio_cache(dir: &Path, keep: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(std::path::PathBuf, u64, std::time::SystemTime)> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
        // Never reap a half-written file or the one we are about to decode.
        .filter(|e| {
            e.path().extension().and_then(|s| s.to_str()) == Some("audio")
                && e.path().as_path() != keep
        })
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            let modified = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            Some((e.path(), meta.len(), modified))
        })
        .collect();
    let mut total: u64 = files.iter().map(|(_, len, _)| *len).sum::<u64>()
        + keep.metadata().map(|meta| meta.len()).unwrap_or(0);
    if total <= MAX_AUDIO_CACHE_BYTES {
        return;
    }
    files.sort_by_key(|(_, _, modified)| *modified);
    for (path, len, _) in files {
        if total <= MAX_AUDIO_CACHE_BYTES {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{http::HttpClient, runtime_settings::RuntimeSettings, settings::Settings};
    use crate::test_support::TestDb;
    use std::io::{Read, Write};
    use std::time::Duration;

    #[test]
    fn cross_module_downloaded_platform_track_uses_its_file_without_a_script() {
        let fixture = TestDb::new();
        let path = fixture.dir.join("download.wav");
        std::fs::write(&path, crate::test_support::wav()).unwrap();
        let sources = SourceHub::with_registry(
            fixture.db(),
            Arc::new(RuntimeSettings::new(Settings::default())),
            crate::source::registry::UserApiRegistry::new(
                fixture.dir.join("apis.json"),
                fixture.dir.join("scripts"),
            ),
        );
        let music = MusicInfo {
            id: "kw_downloaded".into(),
            source: MusicSource::Kw,
            file_path: Some(path.to_string_lossy().into_owned()),
            ..Default::default()
        };
        assert_eq!(
            resolve_playable(&fixture.db(), &sources, Quality::Flac, &music, &|| false).unwrap(),
            music.file_path.as_deref().unwrap()
        );
        std::fs::remove_file(path).unwrap();
        let error = resolve_playable(&fixture.db(), &sources, Quality::Flac, &music, &|| false)
            .unwrap_err();
        assert!(error.contains("本地文件"), "{error}");
    }

    fn wav() -> Vec<u8> {
        let mut data = b"RIFF".to_vec();
        data.extend_from_slice(&40u32.to_le_bytes());
        data.extend_from_slice(b"WAVEfmt ");
        data.extend_from_slice(&16u32.to_le_bytes());
        data.extend_from_slice(&1u16.to_le_bytes());
        data.extend_from_slice(&1u16.to_le_bytes());
        data.extend_from_slice(&8000u32.to_le_bytes());
        data.extend_from_slice(&16000u32.to_le_bytes());
        data.extend_from_slice(&2u16.to_le_bytes());
        data.extend_from_slice(&16u16.to_le_bytes());
        data.extend_from_slice(b"data");
        data.extend_from_slice(&4u32.to_le_bytes());
        data.extend_from_slice(&[0; 4]);
        data
    }

    fn serve(status: &str, body: Vec<u8>, length: usize) -> (String, std::thread::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!(
            "http://{}/track/{}",
            listener.local_addr().unwrap(),
            uuid::Uuid::new_v4()
        );
        let header =
            format!("HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n");
        let worker = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(
                            std::time::Instant::now() < deadline,
                            "fixture request missing"
                        );
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(e) => panic!("{e}"),
                }
            };
            // Windows inherits the listener's nonblocking mode on accept.
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
                assert!(request.len() <= 4096, "fixture request header too large");
            }
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&body);
        });
        (url, worker)
    }

    fn http() -> HttpClient {
        HttpClient::new(Arc::new(RuntimeSettings::new(Settings::default())))
    }

    #[test]
    fn empty_and_corrupt_cache_are_replaced_with_valid_audio() {
        for old in [Vec::new(), b"an HTML error page".to_vec()] {
            let fixture = TestDb::new();
            let body = wav();
            let (url, server) = serve("200 OK", body.clone(), body.len());
            let dest = cache_path(&fixture.dir, "key", &url);
            std::fs::write(&dest, old).unwrap();
            let path = cache_remote_in(&http(), &fixture.dir, "key", &url, &|| false).unwrap();
            server.join().unwrap();
            assert_eq!(std::fs::read(path).unwrap(), body);
            // A valid hit needs no live server.
            assert!(cache_remote_in(&http(), &fixture.dir, "key", &url, &|| false).is_ok());
        }
    }

    #[test]
    fn bad_http_audio_never_becomes_a_cache_hit() {
        for (status, body, length) in [
            ("206 Partial Content", wav(), wav().len()),
            ("200 OK", wav(), wav().len() + 100),
            ("200 OK", b"not audio".to_vec(), 9),
            ("200 OK", Vec::new(), 0),
        ] {
            let fixture = TestDb::new();
            let (url, server) = serve(status, body, length);
            assert!(cache_remote_in(&http(), &fixture.dir, "key", &url, &|| false).is_err());
            server.join().unwrap();
            assert!(!cache_path(&fixture.dir, "key", &url).exists());
            assert!(!std::fs::read_dir(&fixture.dir)
                .unwrap()
                .flatten()
                .any(|e| e.path().extension().is_some_and(|ext| ext == "part")));
        }
    }

    #[test]
    fn cancelling_during_transfer_removes_the_staging_file() {
        let fixture = TestDb::new();
        let body = wav();
        let (url, server) = serve("200 OK", body.clone(), body.len());
        let cancelled = || {
            std::fs::read_dir(&fixture.dir)
                .unwrap()
                .flatten()
                .any(|e| e.path().extension().is_some_and(|ext| ext == "part"))
        };
        assert!(cache_remote_in(&http(), &fixture.dir, "key", &url, &cancelled).is_err());
        server.join().unwrap();
        assert!(!cancelled());
        assert!(!cache_path(&fixture.dir, "key", &url).exists());
    }

    #[test]
    fn changed_url_cannot_reuse_the_previous_file() {
        let fixture = TestDb::new();
        let client = http();
        let first = wav();
        let (url, server) = serve("200 OK", first.clone(), first.len());
        let old = cache_remote_in(&client, &fixture.dir, "key", &url, &|| false).unwrap();
        server.join().unwrap();
        let mut second = wav();
        second[44] = 1;
        let (url, server) = serve("200 OK", second.clone(), second.len());
        let new = cache_remote_in(&client, &fixture.dir, "key", &url, &|| false).unwrap();
        server.join().unwrap();
        assert_eq!(std::fs::read(old).unwrap(), first);
        assert_eq!(std::fs::read(new).unwrap(), second);
    }

    #[test]
    fn cache_stats_and_clear_protect_active_and_part_files() {
        let fixture = TestDb::new();
        let active = fixture.dir.join("active.audio");
        let stale = fixture.dir.join("stale.audio");
        let partial = fixture.dir.join("downloading.audio.part");
        std::fs::write(&active, vec![1u8; 100]).unwrap();
        std::fs::write(&stale, vec![2u8; 250]).unwrap();
        std::fs::write(&partial, vec![3u8; 50]).unwrap();

        let stats = cache_stats_in(&fixture.dir);
        assert_eq!(
            stats,
            CacheStats {
                file_count: 2,
                total_bytes: 350,
            }
        );

        let report = clear_cache_in(&fixture.dir, Some(&active));
        assert_eq!(
            report,
            CacheCleanReport {
                removed_files: 1,
                freed_bytes: 250,
                skipped_active: 1,
                failed_files: 0,
            }
        );
        assert!(active.exists());
        assert!(!stale.exists());
        assert!(partial.exists());
    }
}
