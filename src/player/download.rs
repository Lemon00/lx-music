use crate::core::db::Db;
use crate::core::models::{DownloadStatus, DownloadTask};
use crate::source::SourceHub;
use lofty::config::WriteOptions;
use lofty::file::AudioFile;
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::prelude::{Accessor, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::{ItemKey, ItemValue, Tag, TagItem};
use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;
use crate::ui::bus::UiWake;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

pub struct DownloadWorker {
    stop: Arc<AtomicBool>,
}

impl DownloadWorker {
    pub fn spawn(db: Arc<Db>, sources: Arc<SourceHub>, max_jobs: u32) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let jobs = max_jobs.max(1) as usize;
        let mut last_rev = u64::MAX;
        thread::Builder::new()
            .name("lx-download".into())
            .stack_size(crate::core::mem::WORKER_STACK)
            .spawn(move || loop {
                if flag.load(Ordering::Relaxed) {
                    break;
                }
                let rev = db.revision();
                if rev == last_rev {
                    thread::sleep(Duration::from_secs(2));
                    continue;
                }
                let tasks = db.downloads();
                let running = tasks
                    .iter()
                    .filter(|t| t.status == DownloadStatus::Run)
                    .count();
                if running >= jobs {
                    thread::sleep(Duration::from_millis(400));
                    continue;
                }
                let Some(mut task) = tasks
                    .into_iter()
                    .find(|t| t.status == DownloadStatus::Waiting)
                else {
                    last_rev = rev;
                    thread::sleep(Duration::from_secs(2));
                    continue;
                };
                task.status = DownloadStatus::Run;
                task.status_text = "下载中".into();
                let _ = db.save_download(&task);
                crate::ui::bus::emit(UiWake::Data);
                match run_one(&db, &sources, &mut task) {
                    Ok(()) => {
                        let paused = db
                            .downloads()
                            .into_iter()
                            .any(|saved| saved.id == task.id && saved.status == DownloadStatus::Pause);
                        if paused {
                            task.status = DownloadStatus::Pause;
                            task.status_text = "已暂停（当前文件已完成，可继续播放）".into();
                        } else {
                            task.status = DownloadStatus::Completed;
                            task.status_text = "已完成".into();
                        }
                    }
                    Err(e) => {
                        task.status = DownloadStatus::Error;
                        task.status_text = e;
                    }
                }
                let _ = db.save_download(&task);
                crate::ui::bus::emit(UiWake::Data);
            })
            .ok();
        Self { stop }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn run_one(db: &Db, sources: &SourceHub, task: &mut DownloadTask) -> Result<(), String> {
    if let Some(parent) = Path::new(&task.save_path).parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    if Path::new(&task.save_path).exists() {
        task.downloaded = fs::metadata(&task.save_path).map(|m| m.len()).unwrap_or(0);
        task.total = task.downloaded;
        return Ok(());
    }

    let url = resolve_download_url(sources, task)?;
    if Path::new(&url).exists() {
        fs::copy(&url, &task.save_path).map_err(|e| e.to_string())?;
        task.downloaded = fs::metadata(&task.save_path).map(|m| m.len()).unwrap_or(0);
        task.total = task.downloaded;
    } else {
        let mut resp = reqwest::blocking::get(&url).map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status()));
        }
        task.total = resp.content_length().unwrap_or(0);
        // Stream to a `.part` file so a large flac never sits in memory.
        let tmp = format!("{}.part", task.save_path);
        let written = {
            let file = fs::File::create(&tmp).map_err(|e| e.to_string())?;
            let mut file = io::BufWriter::new(file);
            let n = resp.copy_to(&mut file).map_err(|e| e.to_string())?;
            file.flush().map_err(|e| e.to_string())?;
            n
        };
        fs::rename(&tmp, &task.save_path).map_err(|e| e.to_string())?;
        task.downloaded = written;
        if task.total == 0 {
            task.total = written;
        }
    }
    write_sidecars(sources, task);
    embed_metadata(sources, task);
    let _ = db.save_url(&task.music.id, &task.save_path);
    Ok(())
}

/// Resolve a download URL, optionally retrying alternate user APIs when
/// `download_use_other_source` is enabled.
fn resolve_download_url(sources: &SourceHub, task: &DownloadTask) -> Result<String, String> {
    if task.music.source == crate::core::models::Source::Local {
        return task
            .music
            .file_path
            .clone()
            .filter(|p| Path::new(p).exists())
            .ok_or_else(|| "本地文件不存在".to_string());
    }

    match sources.music_url(&task.music) {
        Ok(url) if !url.is_empty() => return Ok(url),
        Ok(_) => {}
        Err(e) => {
            let settings = crate::core::settings::Settings::load();
            if !settings.download_use_other_source {
                return Err(e.to_string());
            }
            eprintln!("download primary source failed, trying alternates: {e}");
        }
    }

    let settings = crate::core::settings::Settings::load();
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
            Ok(()) => match sources.music_url(&task.music) {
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

fn write_sidecars(sources: &SourceHub, task: &DownloadTask) {
    let settings = crate::core::settings::Settings::load();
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

fn embed_metadata(sources: &SourceHub, task: &DownloadTask) {
    let settings = crate::core::settings::Settings::load();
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

const MAX_COVER_BYTES: u64 = 5 * 1024 * 1024;

fn fetch_bytes(url: &str) -> Result<Vec<u8>, String> {
    if Path::new(url).exists() {
        let meta = fs::metadata(url).map_err(|e| e.to_string())?;
        if meta.len() > MAX_COVER_BYTES {
            return Err("封面文件过大".into());
        }
        return fs::read(url).map_err(|e| e.to_string());
    }
    let resp = reqwest::blocking::get(url).map_err(|e| e.to_string())?;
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
