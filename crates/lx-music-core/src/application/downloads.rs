//! Download commands own validation and scheduling; callers never write queue states.
use crate::core::{
    db::Db,
    models::{DownloadStatus, DownloadTask, MusicInfo},
    runtime_settings::RuntimeSettings,
};
use crate::player::download::DownloadWorker;
use crate::source::SourceHub;
use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Debug, PartialEq, Eq)]
pub enum EnqueueResult {
    Added,
    AlreadyQueued,
    AlreadyExists,
}

pub struct DownloadService {
    db: Arc<Db>,
    sources: Arc<SourceHub>,
    settings: Arc<RuntimeSettings>,
    worker: Mutex<Option<DownloadWorker>>,
    closed: AtomicBool,
    delegated: AtomicBool,
    sidecar_retry: Mutex<()>,
}
impl DownloadService {
    pub fn new(db: Arc<Db>, sources: Arc<SourceHub>, settings: Arc<RuntimeSettings>) -> Self {
        Self {
            db,
            sources,
            settings,
            worker: Mutex::new(None),
            closed: AtomicBool::new(false),
            delegated: AtomicBool::new(false),
            sidecar_retry: Mutex::new(()),
        }
    }
    pub fn enqueue(&self, music: MusicInfo, group: &str) -> anyhow::Result<EnqueueResult> {
        anyhow::ensure!(!self.closed.load(Ordering::Acquire), "下载服务已关闭");
        let settings = self.settings.read().clone();
        if !settings.download_enable {
            anyhow::bail!("下载未启用，请先在设置里打开");
        }
        // Remote metadata is sanitized *before* substitution so it can never
        // introduce a new path segment. Template separators (e.g. 歌手/歌名)
        // stay as explicit segments and are sanitized individually.
        let name = sanitize_path_segment(&music.name, "未知歌曲");
        let singer = sanitize_path_segment(&music.singer, "未知歌手");
        let template = settings
            .download_file_name
            .replace("歌名", &name)
            .replace("歌手", &singer);
        let root = std::path::PathBuf::from(&settings.download_save_path);
        let mut dir = root.clone();
        if settings.download_save_group {
            dir.push(sanitize_path_segment(group, "列表"));
        }
        let mut relative = std::path::PathBuf::new();
        for segment in template.split(|c| c == '/' || c == '\\') {
            if !segment.trim().is_empty() {
                relative.push(sanitize_path_segment(segment, "歌曲"));
            }
        }
        if relative.as_os_str().is_empty() {
            relative.push("歌曲");
        }
        let quality = settings.play_quality;
        let ext = quality.extension();
        // Stable short hash keeps two different songs with the same title from
        // overwriting each other's file.
        let tag = download_tag(&music, quality);
        let stem = relative
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("歌曲");
        let file_name = format!("{stem}_{tag}.{ext}");
        if let Some(parent) = relative.parent() {
            dir.push(parent);
        }
        let dir_can = prepare_download_dir(&root, &dir)?;
        let path = dir_can.join(file_name);
        if skip_existing_download(&path, settings.download_skip_exist)? {
            return Ok(EnqueueResult::AlreadyExists);
        }
        let task = DownloadTask {
            id: uuid::Uuid::new_v4().to_string(),
            music,
            status: crate::core::models::DownloadStatus::Waiting,
            status_text: "等待下载".into(),
            downloaded: 0,
            total: 0,
            quality,
            save_path: path.to_string_lossy().into(),
        };
        if !self.db.enqueue_download(&task)? {
            return Ok(EnqueueResult::AlreadyQueued);
        }
        self.start_if_needed()
            .map_err(|e| anyhow::anyhow!("任务已入库，调度器启动失败: {e}"))?;
        Ok(EnqueueResult::Added)
    }

    pub fn pause(&self, id: &str) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.db
                .set_download_status(id, DownloadStatus::Pause, "已暂停")?,
            "任务不存在或已结束"
        );
        Ok(())
    }
    pub fn resume(&self, id: &str) -> anyhow::Result<()> {
        anyhow::ensure!(!self.closed.load(Ordering::Acquire), "下载服务已关闭");
        anyhow::ensure!(self.settings.read().download_enable, "下载未启用");
        anyhow::ensure!(
            self.db
                .set_download_status(id, DownloadStatus::Waiting, "等待下载")?,
            "任务不存在、不能继续或同一路径已有下载任务"
        );
        self.start_if_needed()
            .map_err(|e| anyhow::anyhow!("任务已恢复等待，调度器启动失败: {e}"))
    }
    pub fn remove(&self, id: &str) -> anyhow::Result<()> {
        anyhow::ensure!(self.db.remove_download(id)?, "任务已不存在");
        Ok(())
    }

    /// Blocking sidecar-only retry; call on a worker, never re-fetch the audio.
    pub fn retry_sidecars(&self, id: &str) -> anyhow::Result<()> {
        let _retry = self
            .sidecar_retry
            .try_lock()
            .ok_or_else(|| anyhow::anyhow!("歌词正在重试，请稍后再试"))?;
        anyhow::ensure!(!self.closed.load(Ordering::Acquire), "下载服务已关闭");
        let task = self
            .db
            .download_by_id(id)?
            .ok_or_else(|| anyhow::anyhow!("任务已不存在"))?;
        anyhow::ensure!(task.status == DownloadStatus::Completed, "请先完成音频下载");
        let settings = self.settings.snapshot();
        anyhow::ensure!(settings.download_lrc, "请先启用歌词下载");
        anyhow::ensure!(
            crate::player::download::existing_download(
                std::path::Path::new(&task.save_path),
                true
            )?
            .is_some(),
            "音频文件不存在或无效"
        );
        let result = crate::player::download::write_sidecars(&self.sources, &task, &settings);
        let text = match &result {
            Ok(()) => "已完成".to_string(),
            Err(error) => format!("音频已完成；歌词失败：{error}"),
        };
        anyhow::ensure!(
            self.db.finish_sidecar_retry(id, &task.save_path, &text)?,
            "任务已移除或变化"
        );
        result
    }
    pub fn start_if_needed(&self) -> anyhow::Result<()> {
        let mut worker = self.worker.lock();
        anyhow::ensure!(!self.closed.load(Ordering::Acquire), "下载服务已关闭");
        if !self.settings.read().download_enable {
            return Ok(());
        }
        if let Some(active) = worker.as_ref().filter(|w| w.is_alive()) {
            active.wake();
            return Ok(());
        }
        if !self.db.has_pending_downloads()? {
            self.delegated.store(false, Ordering::Release);
            return Ok(());
        }
        let Some(lease) = self.db.try_lock_download_worker()? else {
            // The peer scheduler polls this shared queue even without our event bus.
            self.delegated.store(true, Ordering::Release);
            return Ok(());
        };
        *worker = Some(DownloadWorker::spawn_with_lease(
            self.db.clone(),
            self.sources.clone(),
            self.settings.clone(),
            lease,
        )?);
        self.delegated.store(false, Ordering::Release);
        Ok(())
    }

    pub(super) fn poll_peer(&self) -> anyhow::Result<()> {
        self.db.poll_external_downloads()?;
        if self.delegated.load(Ordering::Acquire) && !self.closed.load(Ordering::Acquire) {
            self.start_if_needed()?;
        }
        Ok(())
    }
    pub fn stop(&self) {
        self.closed.store(true, Ordering::Release);
        if let Some(worker) = self.worker.lock().take() {
            worker.stop();
        }
    }
}

fn download_tag(music: &MusicInfo, quality: crate::core::models::Quality) -> String {
    let mut hash = Sha256::new();
    hash.update(music.source.id().as_bytes());
    hash.update([0]);
    hash.update(music.id.as_bytes());
    hash.update([0]);
    hash.update(quality.as_str().as_bytes());
    hex::encode(&hash.finalize()[..16])
}

fn skip_existing_download(path: &std::path::Path, skip: bool) -> anyhow::Result<bool> {
    Ok(crate::player::download::existing_download(path, skip)?.is_some())
}

#[cfg(test)]
mod audit_tests {
    use super::*;

    #[test]
    fn download_identity_includes_platform_and_quality() {
        use crate::core::models::{Quality, Source};
        let first = MusicInfo {
            id: "same-id".into(),
            source: Source::Kw,
            ..Default::default()
        };
        let second = MusicInfo {
            source: Source::Wy,
            ..first.clone()
        };
        assert_ne!(
            download_tag(&first, Quality::Q128k),
            download_tag(&second, Quality::Q128k)
        );
        assert_ne!(
            download_tag(&first, Quality::Q128k),
            download_tag(&first, Quality::Flac)
        );
        assert_eq!(
            download_tag(&first, Quality::Q128k),
            download_tag(&first, Quality::Q128k)
        );
    }

    #[test]
    fn skip_existing_requires_a_nonempty_regular_file() {
        let fixture = crate::test_support::TestDb::new();
        let path = fixture.dir.join("download.mp3");
        assert!(!skip_existing_download(&path, true).unwrap());
        std::fs::write(&path, []).unwrap();
        assert!(!skip_existing_download(&path, true).unwrap());
        std::fs::write(&path, b"audio").unwrap();
        assert!(!skip_existing_download(&path, true).unwrap());
        std::fs::write(&path, crate::test_support::wav()).unwrap();
        assert!(skip_existing_download(&path, true).unwrap());
        assert!(!skip_existing_download(&path, false).unwrap());
        assert!(skip_existing_download(&fixture.dir, true).is_err());
        assert!(skip_existing_download(&fixture.dir, false).is_err());
    }
}
impl Drop for DownloadService {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(super) fn prepare_download_dir(
    root: &std::path::Path,
    dir: &std::path::Path,
) -> anyhow::Result<std::path::PathBuf> {
    anyhow::ensure!(!root.as_os_str().is_empty(), "下载根目录为空");
    let relative = dir.strip_prefix(root)?;
    std::fs::create_dir_all(root)?;
    let root = root.canonicalize()?;
    let mut current = root.clone();
    for component in relative.components() {
        let std::path::Component::Normal(segment) = component else {
            anyhow::bail!("下载目录包含非法路径段");
        };
        let next = current.join(segment);
        match std::fs::create_dir(&next) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
        current = next.canonicalize()?;
        anyhow::ensure!(
            current.starts_with(&root) && current.is_dir(),
            "下载目录超出根目录或不是文件夹"
        );
    }
    Ok(current)
}

/// Make one path segment safe on Windows and POSIX. Remote titles must never
/// be able to escape the configured download directory or produce an invalid
/// / reserved / over-long file name.
pub(super) fn sanitize_path_segment(raw: &str, fallback: &str) -> String {
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    let cleaned: String = raw
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let trimmed = cleaned
        .trim()
        .trim_end_matches(|c: char| c == '.' || c == ' ');
    let stem = trimmed.split('.').next().unwrap_or("").to_ascii_uppercase();
    let mut segment = if trimmed.is_empty() || RESERVED.contains(&stem.as_str()) {
        fallback.to_string()
    } else {
        trimmed.to_string()
    };
    // Leave room for the hash and extension within a 255-byte filename.
    // Counting characters alone allows 120 Chinese characters to exceed it.
    if segment.len() > 200 {
        let mut end = 200;
        while !segment.is_char_boundary(end) {
            end -= 1;
        }
        segment.truncate(end);
    }
    // Truncation can expose a formerly internal trailing dot/space.
    segment.trim_end_matches(['.', ' ']).to_string()
}
