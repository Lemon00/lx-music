use crate::core::db::Db;
use crate::core::models::{DownloadStatus, DownloadTask};
use crate::core::runtime_settings::RuntimeSettings;
use crate::core::settings::Settings;
use crate::source::SourceHub;
use lofty::config::WriteOptions;
use lofty::file::AudioFile;
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::prelude::{Accessor, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::{ItemKey, ItemValue, Tag, TagItem};
use std::collections::HashMap;
use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

pub struct DownloadWorker {
    stop: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl DownloadWorker {
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    /// Scheduler loop plus up to `max_jobs` real concurrent transfers. Each
    /// job reports back on a channel; the scheduler owns every DB write-back.
    pub fn spawn(
        db: Arc<Db>,
        sources: Arc<SourceHub>,
        settings: Arc<RuntimeSettings>,
    ) -> anyhow::Result<Self> {
        let lease = db.lock_download_worker()?;
        Self::spawn_with_lease(db, sources, settings, lease)
    }

    pub(crate) fn spawn_with_lease(
        db: Arc<Db>,
        sources: Arc<SourceHub>,
        settings: Arc<RuntimeSettings>,
        lease: fs::File,
    ) -> anyhow::Result<Self> {
        let lease = Arc::new(lease);
        db.try_recover_downloads()?;
        let stop = Arc::new(AtomicBool::new(false));
        let alive = Arc::new(AtomicBool::new(true));
        let flag = stop.clone();
        let alive_thread = alive.clone();
        let spawned = thread::Builder::new()
            .name("lx-download".into())
            .stack_size(crate::core::mem::WORKER_STACK)
            .spawn(move || {
                let _lease = lease;
                let _alive = AliveGuard(alive_thread);
                let scheduler = thread::current();
                let wake = scheduler.clone();
                let _subscription = db.subscribe(move |event| {
                    if matches!(event, crate::core::events::DataEvent::DownloadsChanged) {
                        wake.unpark();
                    }
                });
                let wake = scheduler.clone();
                let _source_subscription = sources.subscribe_js_status(move |status| {
                    if !status.loading {
                        wake.unpark();
                    }
                });
                let (result_tx, result_rx) = mpsc::channel::<JobResult>();
                let mut inflight = Transfers {
                    stop: flag.clone(),
                    jobs: HashMap::new(),
                };
                let mut pending = Vec::new();
                loop {
                    while let Ok(finished) = result_rx.try_recv() {
                        if let Some((_, job)) = inflight.jobs.remove(&finished.task.id) {
                            let _ = job.join();
                        }
                        pending.push(finished);
                    }
                    pending.retain(|finished| match finalize_download(&db, finished) {
                        Ok(()) => false,
                        Err(error) => {
                            eprintln!("保存下载结果失败，将重试: {error}");
                            true
                        }
                    });
                    if flag.load(Ordering::Relaxed) {
                        for id in inflight.jobs.keys() {
                            db.pause_download_if_running(id, "已暂停（下载已停止）");
                        }
                        // Give transfers a short window to observe cancellation and
                        // remove their partial files, but never keep the process alive
                        // for a stalled socket. Unfinished jobs are detached: each one
                        // keeps a lease clone, so a replacement worker still cannot
                        // overlap their file writes.
                        let deadline = Instant::now() + Duration::from_secs(2);
                        while !inflight.jobs.is_empty() {
                            let remaining = deadline.saturating_duration_since(Instant::now());
                            if remaining.is_zero() {
                                break;
                            }
                            match result_rx.recv_timeout(remaining) {
                                Ok(finished) => {
                                    if let Some((_, job)) = inflight.jobs.remove(&finished.task.id)
                                    {
                                        let _ = job.join();
                                    }
                                    pending.push(finished);
                                }
                                Err(_) => break,
                            }
                        }
                        inflight.jobs.clear();
                        while let Ok(finished) = result_rx.try_recv() {
                            pending.push(finished);
                        }
                        for finished in &pending {
                            if let Err(error) = finalize_download(&db, finished) {
                                eprintln!("退出时保存下载结果失败: {error}");
                            }
                        }
                        break;
                    }
                    let (enabled, jobs) = {
                        let s = settings.read();
                        (s.download_enable, s.download_max_num.clamp(1, 8) as usize)
                    };
                    let free = jobs.saturating_sub(inflight.jobs.len());
                    if !enabled || free == 0 || !pending.is_empty() {
                        thread::park_timeout(if pending.is_empty() {
                            Duration::from_secs(5)
                        } else {
                            Duration::from_millis(400)
                        });
                        continue;
                    }
                    let mut started = 0usize;
                    let tasks = match db.waiting_downloads(jobs, sources.js_status().loading) {
                        Ok(tasks) => tasks,
                        Err(error) => {
                            eprintln!("读取下载任务失败: {error}");
                            thread::park_timeout(Duration::from_millis(400));
                            continue;
                        }
                    };
                    for mut task in tasks {
                        if started >= free {
                            break;
                        }
                        if task.status != DownloadStatus::Waiting
                            || inflight.jobs.contains_key(&task.id)
                            || inflight
                                .jobs
                                .values()
                                .any(|(path, _)| path == &task.save_path)
                        {
                            continue;
                        }
                        task.status = DownloadStatus::Run;
                        task.status_text = "下载中".into();
                        match db.claim_download(&task.id) {
                            Ok(true) => {}
                            Ok(false) => continue,
                            Err(error) => {
                                eprintln!("领取下载任务失败: {error}");
                                continue;
                            }
                        }
                        started += 1;
                        let tx: Sender<JobResult> = result_tx.clone();
                        let db_c = db.clone();
                        let sources_c = sources.clone();
                        let settings_c = settings.clone();
                        let stop_c = flag.clone();
                        let failed = task.clone();
                        let task_id = task.id.clone();
                        let save_path = task.save_path.clone();
                        let job_lease = _lease.clone();
                        let wake = scheduler.clone();
                        match thread::Builder::new()
                            .name("lx-download-job".into())
                            .stack_size(crate::core::mem::WORKER_STACK)
                            .spawn(move || {
                                let _lease = job_lease;
                                let outcome = isolate_transfer(|| {
                                    run_one(&db_c, &sources_c, &mut task, &settings_c, &stop_c)
                                });
                                let _ = tx.send(JobResult { task, outcome });
                                wake.unpark();
                            }) {
                            Ok(job) => {
                                inflight.jobs.insert(task_id, (save_path, job));
                            }
                            Err(_) => {
                                // Spawn failed after the row was marked Run. Report
                                // it so the slot is freed and the UI shows an error.
                                let _ = result_tx.send(JobResult {
                                    task: failed,
                                    outcome: JobOutcome::Failed("无法创建下载线程".into()),
                                });
                                scheduler.unpark();
                            }
                        }
                    }
                    // unpark retains an early notification. The timeout also catches
                    // jobs enqueued by a different process with its own event bus.
                    thread::park_timeout(Duration::from_secs(5));
                }
            });
        let thread = spawned?;
        Ok(Self {
            stop,
            alive,
            thread: Some(thread),
        })
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        self.wake();
    }

    pub(crate) fn wake(&self) {
        if let Some(thread) = &self.thread {
            thread.thread().unpark();
        }
    }
}

struct AliveGuard(Arc<AtomicBool>);
impl Drop for AliveGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

struct Transfers {
    stop: Arc<AtomicBool>,
    jobs: HashMap<String, (String, thread::JoinHandle<()>)>,
}
impl Drop for Transfers {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for (_, (_, job)) in self.jobs.drain() {
            let _ = job.join();
        }
    }
}

fn isolate_transfer(run: impl FnOnce() -> JobOutcome) -> JobOutcome {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(run))
        .unwrap_or_else(|_| JobOutcome::Failed("下载线程发生异常".into()))
}
impl Drop for DownloadWorker {
    fn drop(&mut self) {
        self.stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

enum JobOutcome {
    Done,
    SidecarWarning(String),
    SourceLoading,
    Cancelled(String),
    Failed(String),
}

struct JobResult {
    task: DownloadTask,
    outcome: JobOutcome,
}

/// Every late write-back is a guarded `UPDATE`, so a pause or removal issued
/// while the transfer was in flight always wins and cannot be undone.
fn finalize_download(db: &Db, result: &JobResult) -> anyhow::Result<()> {
    let mut task = result.task.clone();
    match &result.outcome {
        JobOutcome::SourceLoading => db.defer_download_for_source(&task.id),
        JobOutcome::Done => {
            task.status = DownloadStatus::Completed;
            task.status_text = "已完成".into();
            db.finish_download(&task)
        }
        JobOutcome::SidecarWarning(reason) => {
            task.status = DownloadStatus::Completed;
            task.status_text = format!("音频已完成；歌词失败：{reason}");
            db.finish_download(&task)
        }
        JobOutcome::Failed(reason) => {
            task.status = DownloadStatus::Error;
            task.status_text = reason.clone();
            db.finish_download(&task)
        }
        JobOutcome::Cancelled(reason) => {
            db.try_pause_download_if_running(&task.id, &format!("已暂停（{reason}）"))
        }
    }
}

fn cancellation(
    db: &Db,
    task: &DownloadTask,
    runtime: &RuntimeSettings,
    stop: &AtomicBool,
) -> Option<String> {
    if stop.load(Ordering::Relaxed) {
        return Some("下载已停止".into());
    }
    if !runtime.read().download_enable {
        return Some("下载已被禁用".into());
    }
    match db.read_download_status(&task.id) {
        Ok(Some(DownloadStatus::Run)) => {}
        Ok(_) => return Some("任务已暂停或被移除".into()),
        Err(error) => return Some(format!("读取任务状态失败: {error}")),
    }
    None
}

struct PartialFile(std::path::PathBuf);
const MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;
impl Drop for PartialFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn run_one(
    db: &Db,
    sources: &SourceHub,
    task: &mut DownloadTask,
    runtime: &RuntimeSettings,
    stop: &AtomicBool,
) -> JobOutcome {
    if let Some(reason) = cancellation(db, task, runtime, stop) {
        return JobOutcome::Cancelled(reason);
    }
    let settings = runtime.snapshot();
    let destination = std::path::PathBuf::from(&task.save_path);
    if let Some(parent) = destination.parent().filter(|p| !p.as_os_str().is_empty()) {
        if let Err(error) = fs::create_dir_all(parent) {
            return JobOutcome::Failed(error.to_string());
        }
    }
    match existing_download(&destination, settings.download_skip_exist) {
        Ok(Some(size)) => {
            task.downloaded = size;
            task.total = task.downloaded;
            return sidecar_outcome(sources, task, &settings);
        }
        Ok(None) => {}
        Err(error) => return JobOutcome::Failed(error.to_string()),
    }
    let url = match resolve_download_url(sources, task, &settings) {
        Ok(url) => url,
        Err(outcome) => return outcome,
    };
    if let Some(reason) = cancellation(db, task, runtime, stop) {
        return JobOutcome::Cancelled(reason);
    }
    // Never trust old progress when a retry starts a fresh, non-range transfer.
    task.downloaded = 0;
    task.total = 0;
    let mut input: Box<dyn Read> = if Path::new(&url).is_file() {
        match fs::File::open(&url).and_then(|file| Ok((file.metadata()?.len(), file))) {
            Ok((len, file)) => {
                task.total = len;
                Box::new(file)
            }
            Err(error) => return JobOutcome::Failed(error.to_string()),
        }
    } else {
        match sources.http().get(&url) {
            Ok(response)
                if response.status().is_success()
                    && response.status() != reqwest::StatusCode::PARTIAL_CONTENT =>
            {
                task.total = response.content_length().unwrap_or(0);
                Box::new(response)
            }
            Ok(response) => {
                return JobOutcome::Failed(format!("HTTP {}，未收到完整音频", response.status()))
            }
            Err(error) => return JobOutcome::Failed(error),
        }
    };
    if task.total > MAX_DOWNLOAD_BYTES {
        return JobOutcome::Failed("音频文件超过 512 MiB 限制".into());
    }
    let temporary = destination.with_extension(format!("{}.part", uuid::Uuid::new_v4()));
    let file = match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
    {
        Ok(file) => file,
        Err(error) => return JobOutcome::Failed(error.to_string()),
    };
    // Declared before the writer so unwinding closes the file before cleanup.
    let partial = PartialFile(temporary);
    let mut writer = io::BufWriter::new(file);
    let mut buffer = [0u8; 64 * 1024];
    let mut last_tick = Instant::now();
    loop {
        if stop.load(Ordering::Relaxed) {
            return JobOutcome::Cancelled("下载已停止".into());
        }
        if last_tick.elapsed() >= Duration::from_millis(400) {
            if let Some(reason) = cancellation(db, task, runtime, stop) {
                return JobOutcome::Cancelled(reason);
            }
            if let Err(error) = db.try_set_download_progress(&task.id, task.downloaded, task.total)
            {
                return JobOutcome::Failed(format!("保存下载进度失败: {error}"));
            }
            last_tick = Instant::now();
        }
        let count = match input.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) => return JobOutcome::Failed(format!("下载中断: {error}")),
        };
        if task.downloaded.saturating_add(count as u64) > MAX_DOWNLOAD_BYTES {
            return JobOutcome::Failed("音频文件超过 512 MiB 限制".into());
        }
        if let Err(error) = writer.write_all(&buffer[..count]) {
            return JobOutcome::Failed(error.to_string());
        }
        task.downloaded += count as u64;
    }
    drop(input);
    if task.downloaded == 0 || (task.total != 0 && task.total != task.downloaded) {
        return JobOutcome::Failed("音频文件为空或传输长度不完整".into());
    }
    task.total = task.downloaded;
    if let Err(error) = writer.flush() {
        return JobOutcome::Failed(error.to_string());
    }
    drop(writer);
    if let Some(reason) = cancellation(db, task, runtime, stop) {
        return JobOutcome::Cancelled(reason);
    }
    // Tag only the private staging file. A failure cannot corrupt an existing
    // destination, and a removed task is checked again before publication.
    if let Err(error) = embed_metadata(sources, task, &settings, &partial.0) {
        return JobOutcome::Failed(format!("写入音频标签失败: {error}"));
    }
    // Tag writing can be disabled (and WAVE skips tags entirely). Completion
    // must still mean that the staged response contains decodable audio.
    if let Err(error) = super::resource::validate_audio(&partial.0) {
        return JobOutcome::Failed(format!("下载内容不是有效音频: {error}"));
    }
    if let Some(reason) = cancellation(db, task, runtime, stop) {
        return JobOutcome::Cancelled(reason);
    }
    if let Err(error) = fs::rename(&partial.0, &destination) {
        return JobOutcome::Failed(error.to_string());
    }
    if let Err(error) = db.save_url(&task.music.id, &task.save_path) {
        eprintln!("记录下载文件地址失败: {error}");
    }
    sidecar_outcome(sources, task, &settings)
}

fn sidecar_outcome(sources: &SourceHub, task: &DownloadTask, settings: &Settings) -> JobOutcome {
    match write_sidecars(sources, task, settings) {
        Ok(()) => JobOutcome::Done,
        Err(error) => JobOutcome::SidecarWarning(error.to_string()),
    }
}

/// Resolve a download URL, optionally retrying alternate user APIs when
/// `download_use_other_source` is enabled.
fn resolve_download_url(
    sources: &SourceHub,
    task: &DownloadTask,
    settings: &Settings,
) -> Result<String, JobOutcome> {
    if task.music.file_path.is_some() || task.music.source == crate::core::models::Source::Local {
        return task
            .music
            .file_path
            .clone()
            .filter(|p| Path::new(p).is_file())
            .ok_or_else(|| JobOutcome::Failed("本地文件不存在".into()));
    }

    match sources.music_url_quality(&task.music, task.quality) {
        Ok(url) if !url.is_empty() => return Ok(url),
        Ok(_) => {}
        Err(e) => {
            // A reload can start between claiming a task and resolving its URL.
            // It is transient even when alternate sources are enabled.
            if e.downcast_ref() == Some(&crate::source::PlaybackBlock::Loading) {
                return Err(JobOutcome::SourceLoading);
            }
            if !settings.download_use_other_source {
                return Err(JobOutcome::Failed(e.to_string()));
            }
            eprintln!("download primary source failed, trying alternates: {e}");
        }
    }

    if !settings.download_use_other_source {
        return Err(JobOutcome::Failed("未获取到下载地址".into()));
    }

    let failed = |error: anyhow::Error| JobOutcome::Failed(error.to_string());
    let active = sources.active_api_id().map_err(failed)?;
    let mut last_err = "未获取到下载地址".to_string();
    for api in sources.user_apis().map_err(failed)? {
        if api.id == active || !api.is_js() || !api.enabled {
            continue;
        }
        match sources.download_url_from_api(&api, &task.music, task.quality) {
            Ok(url) if !url.is_empty() => {
                eprintln!("download retry succeeded via {}", api.name);
                return Ok(url);
            }
            Ok(_) => last_err = format!("{} 返回空地址", api.name),
            Err(e) => last_err = format!("{}: {e}", api.name),
        }
    }
    Err(JobOutcome::Failed(last_err))
}

/// Both enqueue and worker execution use this policy, including after restart.
/// A stale HTML/error file must not count as a completed audio download.
pub(crate) fn existing_download(path: &Path, skip: bool) -> anyhow::Result<Option<u64>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            anyhow::ensure!(metadata.is_file(), "下载目标不是普通文件");
            Ok(
                (skip && metadata.len() > 0 && super::resource::validate_audio(path).is_ok())
                    .then_some(metadata.len()),
            )
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn write_sidecars(
    sources: &SourceHub,
    task: &DownloadTask,
    settings: &Settings,
) -> anyhow::Result<()> {
    if !settings.download_lrc {
        return Ok(());
    }
    let lyric = sources.lyric(&task.music)?;
    write_lyric_sidecars(task, settings, &lyric)
}

fn write_lyric_sidecars(
    task: &DownloadTask,
    settings: &Settings,
    lyric: &crate::core::models::LyricInfo,
) -> anyhow::Result<()> {
    anyhow::ensure!(!lyric.lyric.trim().is_empty(), "未获取到歌词");
    let mut failures = Vec::new();
    for (enabled, ext, text) in [
        (true, "lrc", Some(lyric.lyric.as_str())),
        (settings.download_tlrc, "tlrc", lyric.tlyric.as_deref()),
        (settings.download_rlrc, "rlrc", lyric.rlyric.as_deref()),
        (settings.download_lxlrc, "lxlrc", lyric.lxlyric.as_deref()),
    ] {
        if let Some(text) = text.filter(|text| enabled && !text.is_empty()) {
            if let Err(error) =
                write_text_sidecar(&task.save_path, ext, text, &settings.download_lrc_format)
            {
                failures.push(format!("{ext}: {error}"));
            }
        }
    }
    anyhow::ensure!(failures.is_empty(), "{}", failures.join("；"));
    Ok(())
}

fn write_text_sidecar(audio_path: &str, ext: &str, text: &str, format: &str) -> anyhow::Result<()> {
    let path = Path::new(audio_path).with_extension(ext);
    if format.eq_ignore_ascii_case("gbk") {
        let (encoded, _, replaced) = encoding_rs::GBK.encode(text);
        anyhow::ensure!(!replaced, "歌词含 GBK 无法表示的字符，请切换 UTF-8");
        crate::core::storage::atomic_write(&path, encoded.as_ref())
    } else {
        crate::core::storage::atomic_write(&path, text.as_bytes())
    }
}

fn embed_metadata(
    sources: &SourceHub,
    task: &DownloadTask,
    settings: &Settings,
    path: &Path,
) -> Result<(), String> {
    let ext = Path::new(&task.save_path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(ext.as_str(), "wav" | "pcm") {
        eprintln!("skip tag embed for unsupported container: {ext}");
        return Ok(());
    }
    if !(settings.download_embed_pic
        || settings.download_embed_lyric
        || settings.download_embed_tlyric
        || settings.download_embed_rlyric
        || settings.download_embed_lxlyric)
    {
        return Ok(());
    }

    let mut tagged = Probe::open(path)
        .map_err(|e| e.to_string())?
        .guess_file_type()
        .map_err(|e| e.to_string())?
        .read()
        .map_err(|e| e.to_string())?;
    let tag_type = tagged.primary_tag_type();
    let tag = if let Some(existing) = tagged.primary_tag_mut() {
        existing
    } else {
        tagged.insert_tag(Tag::new(tag_type));
        tagged.primary_tag_mut().expect("just inserted")
    };

    if tag.title().is_none() && !task.music.name.is_empty() {
        tag.set_title(task.music.name.clone());
    }
    if tag.artist().is_none() && !task.music.singer.is_empty() {
        tag.set_artist(task.music.singer.clone());
    }
    if tag.album().is_none() && !task.music.album.is_empty() {
        tag.set_album(task.music.album.clone());
    }

    if settings.download_embed_pic {
        if let Some(pic_url) = sources.pic(&task.music) {
            if let Ok(bytes) = fetch_bytes(sources.http(), &pic_url) {
                let mime = guess_mime(&pic_url, &bytes);
                let picture =
                    Picture::new_unchecked(PictureType::CoverFront, Some(mime), None, bytes);
                tag.remove_picture_type(PictureType::CoverFront);
                tag.push_picture(picture);
            }
        }
    }

    let lyric = if settings.download_embed_lyric
        || settings.download_embed_tlyric
        || settings.download_embed_rlyric
        || settings.download_embed_lxlyric
    {
        sources.lyric(&task.music).unwrap_or_default()
    } else {
        Default::default()
    };
    if settings.download_embed_lyric && !lyric.lyric.is_empty() {
        insert_lyrics(tag, &lyric.lyric, "lyrics");
    }
    if settings.download_embed_tlyric {
        if let Some(t) = lyric.tlyric.as_deref().filter(|s| !s.is_empty()) {
            insert_lyrics(tag, t, "translation");
        }
    }
    if settings.download_embed_rlyric {
        if let Some(r) = lyric.rlyric.as_deref().filter(|s| !s.is_empty()) {
            insert_lyrics(tag, r, "roma");
        }
    }
    if settings.download_embed_lxlyric {
        if let Some(lx) = lyric.lxlyric.as_deref().filter(|s| !s.is_empty()) {
            // Store lxlyric as unsynced text with a distinct description; full
            // SYLT encoding is format-specific and left for a later pass.
            insert_lyrics(tag, lx, "lxlyric");
        }
    }

    tagged
        .save_to_path(path, WriteOptions::default())
        .map_err(|e| e.to_string())
}

fn insert_lyrics(tag: &mut Tag, text: &str, description: &str) {
    // Prefer ItemKey::Lyrics; for extra lyric streams use a Comment with a
    // description so they don't collide with the primary USLT frame.
    if description == "lyrics" {
        tag.insert_text(ItemKey::Lyrics, text.to_string());
        return;
    }
    let mut item = TagItem::new(ItemKey::Comment, ItemValue::Text(text.to_string()));
    item.set_description(description.to_string());
    tag.insert(item);
}

const MAX_COVER_BYTES: u64 = 1024 * 1024;

fn fetch_bytes(http: &crate::core::http::HttpClient, url: &str) -> Result<Vec<u8>, String> {
    if Path::new(url).exists() {
        let file = fs::File::open(url).map_err(|e| e.to_string())?;
        let meta = file.metadata().map_err(|e| e.to_string())?;
        if !meta.is_file() || meta.len() > MAX_COVER_BYTES {
            return Err("封面文件过大".into());
        }
        return read_cover(file);
    }
    let resp = http.get(url)?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    if resp
        .content_length()
        .is_some_and(|size| size > MAX_COVER_BYTES)
    {
        return Err("封面响应过大".into());
    }
    read_cover(resp)
}

fn read_cover(input: impl Read) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let mut limited = input.take(MAX_COVER_BYTES + 1);
    limited.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_COVER_BYTES {
        return Err("封面响应过大".into());
    }
    Ok(bytes)
}

fn guess_mime(url: &str, bytes: &[u8]) -> MimeType {
    let lower = url.to_ascii_lowercase();
    if lower.contains(".png") || bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        MimeType::Png
    } else if lower.contains(".gif") || bytes.starts_with(b"GIF8") {
        MimeType::Gif
    } else if lower.contains(".bmp") {
        MimeType::Bmp
    } else {
        MimeType::Jpeg
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        core::models::{MusicInfo, Quality},
        source::registry::UserApiRegistry,
        test_support::TestDb,
    };

    fn sources(fixture: &TestDb, settings: Arc<RuntimeSettings>) -> Arc<SourceHub> {
        Arc::new(SourceHub::with_registry(
            fixture.db(),
            settings,
            UserApiRegistry::new(fixture.dir.join("apis.json"), fixture.dir.join("scripts")),
        ))
    }

    fn task(fixture: &TestDb) -> DownloadTask {
        let input = fixture.dir.join("source.wav");
        fs::write(&input, crate::test_support::wav()).unwrap();
        DownloadTask {
            id: "job".into(),
            music: MusicInfo::local(
                "local-track".into(),
                "track".into(),
                String::new(),
                String::new(),
                input.to_str().unwrap().into(),
                0,
            ),
            status: DownloadStatus::Run,
            status_text: String::new(),
            downloaded: 0,
            total: 0,
            quality: Quality::Wav,
            save_path: fixture.dir.join("output.wav").to_str().unwrap().into(),
        }
    }

    #[test]
    fn startup_downloads_wait_for_the_source_without_blocking_local_files() {
        let fixture = TestDb::new();
        let db = fixture.db();
        let settings = Arc::new(RuntimeSettings::new(Settings {
            download_enable: true,
            download_max_num: 1,
            download_embed_pic: false,
            download_use_other_source: true,
            ..Settings::default()
        }));
        let sources = sources(&fixture, settings.clone());
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let script = r#"/** @name download-fixture */
const { EVENT_NAMES, on, send } = lx;
on(EVENT_NAMES.request, () => Promise.resolve('http://SERVER/track.wav'));
send(EVENT_NAMES.inited, { status: true, sources: { kw: { type: 'music', actions: ['musicUrl'], qualitys: ['128k'] } } });
"#.replace("SERVER", &server.server_addr().to_string());
        let api = sources.import_user_api(&script, Some("source.js")).unwrap();
        sources.activate_user_api("").unwrap();
        db.try_set_kv("api_source", &api.id).unwrap();
        sources.startup_pending(true);
        let local = task(&fixture);
        for id in ["recovered", "waiting", "pause", "remove"] {
            let mut job = local.clone();
            job.id = id.into();
            job.music.source = crate::core::models::Source::Kw;
            job.music.file_path = None;
            if id != "recovered" {
                job.status = DownloadStatus::Waiting;
            }
            job.save_path = fixture
                .dir
                .join(format!("{id}.wav"))
                .to_str()
                .unwrap()
                .into();
            db.save_download(&job).unwrap();
        }
        db.save_download(&local).unwrap();
        let worker = DownloadWorker::spawn(db.clone(), sources.clone(), settings).unwrap();
        let wait_done = |id| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while db.download_status(id) != Some(DownloadStatus::Completed) {
                assert!(Instant::now() < deadline, "{:?}", db.download_by_id(id));
                thread::sleep(Duration::from_millis(10));
            }
        };
        wait_done(&local.id);
        for id in ["recovered", "waiting", "pause", "remove"] {
            assert_eq!(db.download_status(id), Some(DownloadStatus::Waiting));
        }
        assert!(db
            .set_download_status("pause", DownloadStatus::Pause, "已暂停")
            .unwrap());
        assert!(db.remove_download("remove").unwrap());
        sources.init_user_api().unwrap();
        for id in ["recovered", "waiting"] {
            let request = server
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
                .unwrap();
            request
                .respond(tiny_http::Response::from_data(crate::test_support::wav()))
                .unwrap();
            wait_done(id);
        }
        drop(worker);
        assert_eq!(db.download_status("pause"), Some(DownloadStatus::Pause));
        assert_eq!(db.download_status("remove"), None);
    }

    #[test]
    fn source_loading_after_claim_defers_only_running_jobs() {
        let fixture = TestDb::new();
        let db = fixture.db();
        let settings = Arc::new(RuntimeSettings::new(Settings::default()));
        let sources = sources(&fixture, settings.clone());
        let mut job = task(&fixture);
        job.music.source = crate::core::models::Source::Kw;
        job.music.file_path = None;
        job.downloaded = 42;
        db.save_download(&job).unwrap();
        sources.startup_pending(true);
        let outcome = run_one(&db, &sources, &mut job, &settings, &AtomicBool::new(false));
        assert!(matches!(outcome, JobOutcome::SourceLoading));
        let result = JobResult { task: job, outcome };
        let id = &result.task.id;
        finalize_download(&db, &result).unwrap();
        let deferred = db.download_by_id(id).unwrap().unwrap();
        assert_eq!(
            (deferred.status, deferred.downloaded),
            (DownloadStatus::Waiting, 42)
        );
        assert!(db.claim_download(id).unwrap());
        assert!(db
            .set_download_status(id, DownloadStatus::Pause, "已暂停")
            .unwrap());
        finalize_download(&db, &result).unwrap();
        assert_eq!(db.download_status(id), Some(DownloadStatus::Pause));
        assert!(db.remove_download(id).unwrap());
        finalize_download(&db, &result).unwrap();
        assert_eq!(db.download_status(id), None);
        // When startup actually finishes without a source, report the error.
        sources.init_user_api().unwrap();
        assert!(matches!(
            resolve_download_url(&sources, &result.task, &settings.snapshot()),
            Err(JobOutcome::Failed(_))
        ));
    }

    #[test]
    fn scheduler_skips_corrupt_history_and_quarantines_a_full_bad_batch() {
        let fixture = TestDb::new();
        let db = fixture.db();
        let settings = Arc::new(RuntimeSettings::new(Settings {
            download_enable: true,
            download_max_num: 1,
            download_lrc: false,
            ..Settings::default()
        }));
        let mut job = task(&fixture);
        for (id, status) in [
            ("history", DownloadStatus::Completed),
            ("broken", DownloadStatus::Waiting),
        ] {
            job.id = id.into();
            job.status = status;
            db.save_download(&job).unwrap();
        }
        rusqlite::Connection::open(db.path())
            .unwrap()
            .execute("UPDATE download_list SET music_json='{'", [])
            .unwrap();
        let worker =
            DownloadWorker::spawn(db.clone(), sources(&fixture, settings.clone()), settings)
                .unwrap();
        let wait_for = |id: &str, status| {
            let deadline = Instant::now() + Duration::from_secs(4);
            while db.download_status(id) != Some(status) {
                assert!(
                    Instant::now() < deadline,
                    "{id}: {:?}",
                    db.download_status(id)
                );
                thread::sleep(Duration::from_millis(10));
            }
        };
        wait_for("broken", DownloadStatus::Error);
        job.id = "valid".into();
        db.enqueue_download(&job).unwrap();
        wait_for("valid", DownloadStatus::Completed);
        assert_eq!(
            fs::read(&job.save_path).unwrap(),
            crate::test_support::wav()
        );
        assert_eq!(
            db.download_status("history"),
            Some(DownloadStatus::Completed)
        );
        let list = db.download_list().unwrap();
        assert_eq!(list.skipped, 2);
        assert_eq!(list.tasks.len(), 1);
        assert_eq!(list.tasks[0].id, "valid");
        assert!(db.try_downloads().is_err());
        assert!(!db.has_pending_downloads().unwrap());
        drop(worker);
    }

    #[test]
    fn sidecar_failure_is_visible_and_retry_never_changes_audio() {
        let fixture = TestDb::new();
        let settings = Arc::new(RuntimeSettings::new(Settings {
            download_enable: true,
            download_lrc: true,
            ..Settings::default()
        }));
        let sources = sources(&fixture, settings.clone());
        let mut task = task(&fixture);
        fixture
            .db()
            .save_lyric(
                &task.music.id,
                &crate::core::models::LyricInfo {
                    lyric: "[00:01]测试歌词".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        // A directory in the target's place forces the atomic rename to fail.
        let lrc = Path::new(&task.save_path).with_extension("lrc");
        fs::create_dir(&lrc).unwrap();
        fixture.db().save_download(&task).unwrap();
        let outcome = run_one(
            &fixture.db(),
            &sources,
            &mut task,
            &settings,
            &AtomicBool::new(false),
        );
        assert!(matches!(outcome, JobOutcome::SidecarWarning(_)));
        finalize_download(
            &fixture.db(),
            &JobResult {
                task: task.clone(),
                outcome,
            },
        )
        .unwrap();
        let completed = fixture.db().try_downloads().unwrap().remove(0);
        assert_eq!(completed.status, DownloadStatus::Completed);
        assert!(completed.status_text.contains("歌词失败"));
        let audio = fs::read(&task.save_path).unwrap();
        fs::remove_dir(&lrc).unwrap();
        let service =
            crate::application::downloads::DownloadService::new(fixture.db(), sources, settings);
        let mut broken = completed.clone();
        broken.id = "broken".into();
        fixture.db().save_download(&broken).unwrap();
        rusqlite::Connection::open(fixture.db().path())
            .unwrap()
            .execute(
                "UPDATE download_list SET music_json='{' WHERE id='broken'",
                [],
            )
            .unwrap();
        service.retry_sidecars(&task.id).unwrap();
        assert!(service.retry_sidecars("broken").is_err());
        fixture.db().remove_download("broken").unwrap();
        assert_eq!(fs::read(&task.save_path).unwrap(), audio);
        assert_eq!(fs::read_to_string(&lrc).unwrap(), "[00:01]测试歌词");
        assert_eq!(
            fixture.db().try_downloads().unwrap()[0].status_text,
            "已完成"
        );
        fixture.db().remove_download(&task.id).unwrap();
        assert!(!fixture
            .db()
            .finish_sidecar_retry(&task.id, &task.save_path, "已完成")
            .unwrap());
        assert!(service.retry_sidecars(&task.id).is_err());
    }

    #[test]
    fn lyric_fetch_and_encoding_errors_do_not_claim_success_or_destroy_previous_file() {
        let fixture = TestDb::new();
        let settings = Arc::new(RuntimeSettings::new(Settings {
            download_lrc: true,
            ..Settings::default()
        }));
        let sources = sources(&fixture, settings.clone());
        let task = task(&fixture);
        // Malformed manual data must propagate rather than silently fall back.
        fixture
            .db()
            .try_set_kv(&format!("manual_lyric:{}", task.music.id), "broken")
            .unwrap();
        assert!(matches!(
            sidecar_outcome(&sources, &task, &settings.snapshot()),
            JobOutcome::SidecarWarning(_)
        ));
        let lrc = Path::new(&task.save_path).with_extension("lrc");
        fs::write(&lrc, "previous").unwrap();
        assert!(write_text_sidecar(&task.save_path, "lrc", "🎵", "gbk").is_err());
        assert_eq!(fs::read_to_string(&lrc).unwrap(), "previous");
        write_text_sidecar(&task.save_path, "lrc", "updated", "utf8").unwrap();
        assert_eq!(fs::read_to_string(&lrc).unwrap(), "updated");
        assert!(!fs::read_dir(&fixture.dir).unwrap().any(|entry| entry
            .unwrap()
            .path()
            .extension()
            .is_some_and(|ext| ext == "tmp")));
    }

    #[test]
    fn second_scheduler_cannot_recover_a_live_workers_jobs() {
        let fixture = TestDb::new();
        let settings = Arc::new(RuntimeSettings::new(Settings {
            download_enable: false,
            ..Settings::default()
        }));
        let sources = sources(&fixture, settings.clone());
        let first = DownloadWorker::spawn(fixture.db(), sources.clone(), settings.clone()).unwrap();
        let task = task(&fixture);
        fixture.db().save_download(&task).unwrap();
        let other = Arc::new(Db::open(fixture.dir.join("test.sqlite")).unwrap());
        let second = DownloadWorker::spawn(other, sources.clone(), settings.clone());
        assert!(
            second.is_err(),
            "a second scheduler must not reset the first scheduler's jobs"
        );
        assert_eq!(
            fixture.db().download_status(&task.id),
            Some(DownloadStatus::Run)
        );
        drop(first);
        let replacement = DownloadWorker::spawn(fixture.db(), sources, settings).unwrap();
        assert_eq!(
            fixture.db().download_status(&task.id),
            Some(DownloadStatus::Waiting)
        );
        drop(replacement);
    }

    #[test]
    fn empty_existing_file_is_retried_instead_of_marked_complete() {
        let fixture = TestDb::new();
        let settings = Arc::new(RuntimeSettings::new(Settings::default()));
        let sources = sources(&fixture, settings.clone());
        let mut task = task(&fixture);
        fs::write(&task.save_path, b"").unwrap();
        fixture.db().save_download(&task).unwrap();
        assert!(matches!(
            run_one(
                &fixture.db(),
                &sources,
                &mut task,
                &settings,
                &AtomicBool::new(false)
            ),
            JobOutcome::Done
        ));
        assert!(task.downloaded > 0);
        assert_eq!(
            fs::read(&task.save_path).unwrap(),
            crate::test_support::wav()
        );
    }

    #[test]
    fn existing_directory_is_not_a_completed_audio_file() {
        let fixture = TestDb::new();
        let settings = Arc::new(RuntimeSettings::new(Settings::default()));
        let sources = sources(&fixture, settings.clone());
        let mut task = task(&fixture);
        fs::create_dir(&task.save_path).unwrap();
        fixture.db().save_download(&task).unwrap();
        assert!(matches!(
            run_one(
                &fixture.db(),
                &sources,
                &mut task,
                &settings,
                &AtomicBool::new(false)
            ),
            JobOutcome::Failed(_)
        ));
    }

    #[test]
    fn metadata_failure_preserves_destination_and_cleans_staging() {
        let fixture = TestDb::new();
        let settings = Arc::new(RuntimeSettings::new(Settings {
            download_skip_exist: false,
            download_embed_pic: true,
            ..Settings::default()
        }));
        let sources = sources(&fixture, settings.clone());
        let mut task = task(&fixture);
        task.save_path = fixture.dir.join("output.mp3").to_str().unwrap().into();
        fs::write(task.music.file_path.as_ref().unwrap(), b"invalid audio").unwrap();
        fs::write(&task.save_path, b"existing destination").unwrap();
        fixture.db().save_download(&task).unwrap();
        let result = run_one(
            &fixture.db(),
            &sources,
            &mut task,
            &settings,
            &AtomicBool::new(false),
        );
        assert!(matches!(result, JobOutcome::Failed(ref error) if error.contains("标签")));
        assert_eq!(fs::read(&task.save_path).unwrap(), b"existing destination");
        assert!(!fs::read_dir(&fixture.dir)
            .unwrap()
            .flatten()
            .any(|e| e.path().extension().is_some_and(|ext| ext == "part")));
    }

    #[test]
    fn metadata_uses_content_probe_for_private_part_file() {
        let fixture = TestDb::new();
        let settings = Arc::new(RuntimeSettings::new(Settings {
            download_embed_pic: true,
            download_embed_lxlyric: false,
            ..Settings::default()
        }));
        let sources = sources(&fixture, settings.clone());
        let mut task = task(&fixture);
        // Use an unknown final extension to exercise metadata independently of
        // the explicit WAV/PCM opt-out. The staging container is valid WAVE.
        task.save_path = fixture.dir.join("output.audio").to_str().unwrap().into();
        let staging = fixture.dir.join("private.part");
        let mut wav = b"RIFF".to_vec();
        wav.extend_from_slice(&40u32.to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&8000u32.to_le_bytes());
        wav.extend_from_slice(&16000u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&4u32.to_le_bytes());
        wav.extend_from_slice(&[0; 4]);
        fs::write(&staging, wav).unwrap();
        embed_metadata(&sources, &task, &settings.snapshot(), &staging).unwrap();
        let tagged = Probe::open(&staging)
            .unwrap()
            .guess_file_type()
            .unwrap()
            .read()
            .unwrap();
        assert_eq!(
            tagged.primary_tag().unwrap().title().as_deref(),
            Some("track")
        );
    }

    #[test]
    fn cancelled_download_never_replaces_the_destination() {
        let fixture = TestDb::new();
        let settings = Arc::new(RuntimeSettings::new(Settings::default()));
        let sources = sources(&fixture, settings.clone());
        let mut task = task(&fixture);
        fixture.db().save_download(&task).unwrap();
        assert!(matches!(
            run_one(
                &fixture.db(),
                &sources,
                &mut task,
                &settings,
                &AtomicBool::new(true)
            ),
            JobOutcome::Cancelled(_)
        ));
        assert!(!Path::new(&task.save_path).exists());
    }

    #[test]
    fn transfer_panic_reports_failure_and_cleans_staging() {
        let fixture = TestDb::new();
        let path = fixture.dir.join("panic.part");
        let result = isolate_transfer(|| {
            let _partial = PartialFile(path.clone());
            fs::write(&path, b"partial").unwrap();
            panic!("fixture transfer panic");
        });
        assert!(matches!(result, JobOutcome::Failed(_)));
        assert!(!path.exists());
    }

    #[test]
    fn finalization_errors_can_be_retried_and_pause_wins() {
        let fixture = TestDb::new();
        let task = task(&fixture);
        fixture.db().save_download(&task).unwrap();
        let writer = rusqlite::Connection::open(fixture.dir.join("test.sqlite")).unwrap();
        writer.execute_batch("CREATE TRIGGER fail_finish BEFORE UPDATE ON download_list WHEN NEW.status = 'Completed' BEGIN SELECT RAISE(FAIL, 'fixture write failure'); END;").unwrap();
        let result = JobResult {
            task,
            outcome: JobOutcome::Done,
        };
        assert!(finalize_download(&fixture.db(), &result).is_err());
        assert_eq!(
            fixture.db().download_status(&result.task.id),
            Some(DownloadStatus::Run)
        );
        writer.execute_batch("DROP TRIGGER fail_finish").unwrap();
        finalize_download(&fixture.db(), &result).unwrap();
        assert_eq!(
            fixture.db().download_status(&result.task.id),
            Some(DownloadStatus::Completed)
        );
        fixture.db().save_download(&result.task).unwrap();
        fixture
            .db()
            .try_pause_download_if_running(&result.task.id, "paused")
            .unwrap();
        finalize_download(&fixture.db(), &result).unwrap();
        assert_eq!(
            fixture.db().download_status(&result.task.id),
            Some(DownloadStatus::Pause)
        );
    }

    #[test]
    fn cover_limit_is_enforced_while_reading() {
        assert!(read_cover(std::io::repeat(0).take(MAX_COVER_BYTES + 1)).is_err());
        assert_eq!(read_cover(&b"cover"[..]).unwrap(), b"cover");
    }

    #[test]
    fn invalid_audio_is_rejected_even_when_tag_writing_is_disabled() {
        let fixture = TestDb::new();
        let settings = Arc::new(RuntimeSettings::new(Settings {
            download_skip_exist: false,
            download_embed_pic: false,
            download_embed_lyric: false,
            download_embed_tlyric: false,
            download_embed_rlyric: false,
            download_embed_lxlyric: false,
            ..Settings::default()
        }));
        let sources = sources(&fixture, settings.clone());
        let mut task = task(&fixture);
        fs::write(
            task.music.file_path.as_ref().unwrap(),
            b"<html>upstream error</html>",
        )
        .unwrap();
        fs::write(&task.save_path, b"existing file").unwrap();
        fixture.db().save_download(&task).unwrap();
        let result = run_one(
            &fixture.db(),
            &sources,
            &mut task,
            &settings,
            &AtomicBool::new(false),
        );
        assert!(matches!(result, JobOutcome::Failed(ref error) if error.contains("有效音频")));
        assert_eq!(fs::read(&task.save_path).unwrap(), b"existing file");
        assert!(!fs::read_dir(&fixture.dir)
            .unwrap()
            .flatten()
            .any(|entry| entry.path().extension().is_some_and(|ext| ext == "part")));
    }

    #[test]
    fn oversized_download_is_rejected_before_creating_staging_file() {
        let fixture = TestDb::new();
        let settings = Arc::new(RuntimeSettings::new(Settings::default()));
        let sources = sources(&fixture, settings.clone());
        let mut task = task(&fixture);
        let input = fs::OpenOptions::new()
            .write(true)
            .open(task.music.file_path.as_ref().unwrap())
            .unwrap();
        input.set_len(MAX_DOWNLOAD_BYTES + 1).unwrap();
        drop(input);
        fixture.db().save_download(&task).unwrap();
        let result = run_one(
            &fixture.db(),
            &sources,
            &mut task,
            &settings,
            &AtomicBool::new(false),
        );
        assert!(matches!(result, JobOutcome::Failed(ref error) if error.contains("512 MiB")));
        assert!(!Path::new(&task.save_path).exists());
        assert_eq!(task.downloaded, 0);
    }
}
