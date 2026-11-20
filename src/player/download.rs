use crate::core::db::Db;
use crate::core::models::{DownloadStatus, DownloadTask};
use crate::core::settings::Settings;
use crate::source::SourceHub;
use lofty::config::WriteOptions;
use lofty::file::AudioFile;
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::prelude::{Accessor, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::{ItemKey, ItemValue, Tag, TagItem};
use std::collections::HashSet;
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
}

impl DownloadWorker {
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    /// Scheduler loop plus up to `max_jobs` real concurrent transfers. Each
    /// job reports back on a channel; the scheduler owns every DB write-back.
    pub fn spawn(db: Arc<Db>, sources: Arc<SourceHub>, max_jobs: u32) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let alive = Arc::new(AtomicBool::new(true));
        let flag = stop.clone();
        let alive_thread = alive.clone();
        // A `Run` row left behind by a killed process is not actually running.
        db.recover_downloads();
        let jobs = (max_jobs.max(1) as usize).min(8);
        let enabled = Arc::new(AtomicBool::new(true));
        let spawned = thread::Builder::new()
            .name("lx-download".into())
            .stack_size(crate::core::mem::WORKER_STACK)
            .spawn(move || {
                let (result_tx, result_rx) = mpsc::channel::<JobResult>();
                let mut inflight: HashSet<String> = HashSet::new();
                let mut last_settings: Option<Instant> = None;
                loop {
                    while let Ok(finished) = result_rx.try_recv() {
                        inflight.remove(&finished.task.id);
                        finalize_download(&db, finished);
                    }
                    if flag.load(Ordering::Relaxed) {
                        break;
                    }
                    if last_settings.map_or(true, |t| t.elapsed() >= Duration::from_secs(1)) {
                        enabled.store(Settings::load().download_enable, Ordering::Relaxed);
                        last_settings = Some(Instant::now());
                    }
                    let free = jobs.saturating_sub(inflight.len());
                    if !enabled.load(Ordering::Relaxed) || free == 0 {
                        thread::sleep(Duration::from_millis(200));
                        continue;
                    }
                    let mut started = 0usize;
                    for mut task in db.downloads() {
                        if started >= free {
                            break;
                        }
                        if task.status != DownloadStatus::Waiting || inflight.contains(&task.id) {
                            continue;
                        }
                        task.status = DownloadStatus::Run;
                        task.status_text = "下载中".into();
                        let _ = db.save_download(&task);
                        inflight.insert(task.id.clone());
                        started += 1;
                        let tx: Sender<JobResult> = result_tx.clone();
                        let db_c = db.clone();
                        let sources_c = sources.clone();
                        let enabled_c = enabled.clone();
                        let failed = task.clone();
                        if thread::Builder::new()
                            .name("lx-download-job".into())
                            .stack_size(crate::core::mem::WORKER_STACK)
                            .spawn(move || {
                                let outcome = run_one(&db_c, &sources_c, &mut task, &enabled_c);
                                let _ = tx.send(JobResult { task, outcome });
                            })
                            .is_err()
                        {
                            // Spawn failed after the row was marked Run. Report
                            // it so the slot is freed and the UI shows an error.
                            let _ = result_tx.send(JobResult {
                                task: failed,
                                outcome: JobOutcome::Failed("无法创建下载线程".into()),
                            });
                        }
                    }
                    thread::sleep(Duration::from_millis(if started == 0 { 400 } else { 100 }));
                }
                alive_thread.store(false, Ordering::Relaxed);
            });
        if spawned.is_err() {
            alive.store(false, Ordering::Relaxed);
        }
        Self { stop, alive }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        self.alive.store(false, Ordering::Relaxed);
    }
}

enum JobOutcome {
    Done,
    Cancelled(String),
    Failed(String),
}

struct JobResult {
    task: DownloadTask,
    outcome: JobOutcome,
}

/// Every late write-back is a guarded `UPDATE`, so a pause or removal issued
/// while the transfer was in flight always wins and cannot be undone.
fn finalize_download(db: &Db, result: JobResult) {
    let JobResult { mut task, outcome } = result;
    match outcome {
        JobOutcome::Done => {
            task.status = DownloadStatus::Completed;
            task.status_text = "已完成".into();
            let _ = db.finish_download(&task);
        }
        JobOutcome::Failed(reason) => {
            task.status = DownloadStatus::Error;
            task.status_text = reason;
            let _ = db.finish_download(&task);
        }
        JobOutcome::Cancelled(reason) => {
            db.pause_download_if_running(&task.id, &format!("已暂停（{reason}）"));
        }
    }
}

fn cancellation(db: &Db, task: &DownloadTask, enabled: &AtomicBool) -> Option<String> {
    if !enabled.load(Ordering::Relaxed) {
        return Some("下载已被禁用".into());
    }
    if !matches!(db.download_status(&task.id), Some(DownloadStatus::Run)) {
        return Some("任务已暂停或被移除".into());
    }
    None
}

fn discard_part(save_path: &str) {
    let _ = fs::remove_file(format!("{save_path}.part"));
}

fn run_one(
    db: &Db,
    sources: &SourceHub,
    task: &mut DownloadTask,
    enabled: &AtomicBool,
) -> JobOutcome {
    // One settings snapshot per job — helpers must not re-read the config file.
    let settings = Settings::load();
    if let Some(parent) = Path::new(&task.save_path).parent() {
        if let Err(e) = fs::create_dir_all(parent) {
            return JobOutcome::Failed(e.to_string());
        }
    }
    if Path::new(&task.save_path).exists() {
        task.downloaded = fs::metadata(&task.save_path).map(|m| m.len()).unwrap_or(0);
        task.total = task.downloaded;
        return JobOutcome::Done;
    }

    let url = match resolve_download_url(sources, task, &settings) {
        Ok(url) => url,
        Err(e) => return JobOutcome::Failed(e),
    };
    if let Some(reason) = cancellation(db, task, enabled) {
        return JobOutcome::Cancelled(reason);
    }
    if Path::new(&url).exists() {
        match fs::copy(&url, &task.save_path) {
            Ok(n) => {
                task.downloaded = n;
                task.total = n;
            }
            Err(e) => return JobOutcome::Failed(e.to_string()),
        }
    } else {
        let mut resp = match crate::core::http::get(&url) {
            Ok(resp) => resp,
            Err(e) => return JobOutcome::Failed(e),
        };
        if !resp.status().is_success() {
            return JobOutcome::Failed(format!("HTTP {}", resp.status()));
        }
        task.total = resp.content_length().unwrap_or(0);
        // Stream to a `.part` file so a large flac never sits in memory, and
        // check cancellation + persist progress on a slow cadence (not per chunk).
        let tmp = format!("{}.part", task.save_path);
        let file = match fs::File::create(&tmp) {
            Ok(file) => file,
            Err(e) => return JobOutcome::Failed(e.to_string()),
        };
        let mut file = io::BufWriter::new(file);
        let mut buf = [0u8; 64 * 1024];
        let mut written = 0u64;
        let mut last_tick = Instant::now();
        loop {
            if last_tick.elapsed() >= Duration::from_millis(400) {
                if let Some(reason) = cancellation(db, task, enabled) {
                    drop(file);
                    discard_part(&task.save_path);
                    return JobOutcome::Cancelled(reason);
                }
                db.set_download_progress(&task.id, written, task.total);
                last_tick = Instant::now();
            }
            let n = match resp.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) => {
                    drop(file);
                    discard_part(&task.save_path);
                    return JobOutcome::Failed(format!("下载中断: {e}"));
                }
            };
            if let Err(e) = file.write_all(&buf[..n]) {
                drop(file);
                discard_part(&task.save_path);
                return JobOutcome::Failed(e.to_string());
            }
            written += n as u64;
            task.downloaded = written;
        }
        if let Err(e) = file.flush() {
            drop(file);
            discard_part(&task.save_path);
            return JobOutcome::Failed(e.to_string());
        }
        drop(file);
        if let Some(reason) = cancellation(db, task, enabled) {
            discard_part(&task.save_path);
            return JobOutcome::Cancelled(reason);
        }
        if let Err(e) = fs::rename(&tmp, &task.save_path) {
            discard_part(&task.save_path);
            return JobOutcome::Failed(e.to_string());
        }
        if task.total == 0 {
            task.total = written;
        }
    }
    write_sidecars(sources, task, &settings);
    embed_metadata(sources, task, &settings);
    let _ = db.save_url(&task.music.id, &task.save_path);
    JobOutcome::Done
}

/// Resolve a download URL, optionally retrying alternate user APIs when
/// `download_use_other_source` is enabled.
fn resolve_download_url(
    sources: &SourceHub,
    task: &DownloadTask,
    settings: &Settings,
) -> Result<String, String> {
    if task.music.source == crate::core::models::Source::Local {
        return task
            .music
            .file_path
            .clone()
            .filter(|p| Path::new(p).exists())
            .ok_or_else(|| "本地文件不存在".to_string());
    }

    match sources.music_url_quality(&task.music, task.quality) {
        Ok(url) if !url.is_empty() => return Ok(url),
        Ok(_) => {}
        Err(e) => {
            if !settings.download_use_other_source {
                return Err(e.to_string());
            }
            eprintln!("download primary source failed, trying alternates: {e}");
        }
    }

    if !settings.download_use_other_source {
        return Err("未获取到下载地址".into());
    }

    let active = sources.active_api_id();
    let mut last_err = "未获取到下载地址".to_string();
    for api in SourceHub::load_user_apis() {
        if api.id == active {
            continue;
        }
        match sources.activate_user_api(&api.id) {
            Ok(()) => match sources.music_url_quality(&task.music, task.quality) {
                Ok(url) if !url.is_empty() => {
                    eprintln!("download retry succeeded via {}", api.name);
                    let _ = sources.activate_user_api(&active);
                    return Ok(url);
                }
                Ok(_) => last_err = format!("{} 返回空地址", api.name),
                Err(e) => last_err = format!("{}: {e}", api.name),
            },
            Err(e) => last_err = format!("切换到 {} 失败: {e}", api.name),
        }
    }
    let _ = sources.activate_user_api(&active);
    Err(last_err)
}

fn write_sidecars(sources: &SourceHub, task: &DownloadTask, settings: &Settings) {
    if !settings.download_lrc {
        return;
    }
    let Ok(lyric) = sources.lyric(&task.music) else {
        return;
    };
    if !lyric.lyric.is_empty() {
        write_text_sidecar(&task.save_path, "lrc", &lyric.lyric, &settings.download_lrc_format);
    }
    if settings.download_tlrc {
        if let Some(t) = lyric.tlyric.as_deref().filter(|s| !s.is_empty()) {
            write_text_sidecar(&task.save_path, "tlrc", t, &settings.download_lrc_format);
        }
    }
    if settings.download_rlrc {
        if let Some(r) = lyric.rlyric.as_deref().filter(|s| !s.is_empty()) {
            write_text_sidecar(&task.save_path, "rlrc", r, &settings.download_lrc_format);
        }
    }
    if settings.download_lxlrc {
        if let Some(lx) = lyric.lxlyric.as_deref().filter(|s| !s.is_empty()) {
            write_text_sidecar(&task.save_path, "lxlrc", lx, &settings.download_lrc_format);
        }
    }
}

fn write_text_sidecar(audio_path: &str, ext: &str, text: &str, format: &str) {
    let path = Path::new(audio_path).with_extension(ext);
    if format.eq_ignore_ascii_case("gbk") {
        let (encoded, _, _) = encoding_rs::GBK.encode(text);
        let _ = fs::write(path, encoded.as_ref());
    } else {
        let _ = fs::write(path, text);
    }
}

fn embed_metadata(sources: &SourceHub, task: &DownloadTask, settings: &Settings) {
    let path = Path::new(&task.save_path);
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(ext.as_str(), "wav" | "pcm") {
        eprintln!("skip tag embed for unsupported container: {ext}");
        return;
    }
    if !(settings.download_embed_pic
        || settings.download_embed_lyric
        || settings.download_embed_tlyric
        || settings.download_embed_rlyric
        || settings.download_embed_lxlyric)
    {
        return;
    }

    let Ok(mut tagged) = Probe::open(path).and_then(|p| p.read()) else {
        eprintln!("tag embed: cannot open {}", task.save_path);
        return;
    };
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
            if let Ok(bytes) = fetch_bytes(&pic_url) {
                let mime = guess_mime(&pic_url, &bytes);
                let picture = Picture::new_unchecked(
                    PictureType::CoverFront,
                    Some(mime),
                    None,
                    bytes,
                );
                tag.remove_picture_type(PictureType::CoverFront);
                tag.push_picture(picture);
            }
        }
    }

    let lyric = sources.lyric(&task.music).unwrap_or_default();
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

    if let Err(e) = tagged.save_to_path(path, WriteOptions::default()) {
        eprintln!("tag embed save failed: {e}");
    }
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

fn fetch_bytes(url: &str) -> Result<Vec<u8>, String> {
    if Path::new(url).exists() {
        let meta = fs::metadata(url).map_err(|e| e.to_string())?;
        if meta.len() > MAX_COVER_BYTES {
            return Err("封面文件过大".into());
        }
        return fs::read(url).map_err(|e| e.to_string());
    }
    let resp = crate::core::http::get(url)?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    if resp
        .content_length()
        .is_some_and(|size| size > MAX_COVER_BYTES)
    {
        return Err("封面响应过大".into());
    }
    let mut bytes = Vec::new();
    let mut limited = resp.take(MAX_COVER_BYTES + 1);
    limited
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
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
