//! Opt-in desktop-device smoke test. Copy the built executable to an isolated
//! directory with an empty `portable/` sibling before running it. It uses only
//! loopback HTTP and generated silent PCM; it never requests a music platform.
use anyhow::{ensure, Context, Result};
use lx_music_gtk::{
    application::{downloads::DownloadService, library::LibraryService},
    core::{
        db::Db,
        models::{DownloadStatus, MusicInfo, PlayMode, Quality, LIST_DEFAULT, LIST_LOVE},
        runtime_settings::RuntimeSettings,
        settings::{Settings, SettingsFile},
    },
    player::Player,
    services::{openapi::OpenApi, sync::SyncService},
    source::{registry::UserApiRegistry, SourceHub},
};
use serde_json::{json, Value};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

struct FixtureServer {
    base: String,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl FixtureServer {
    fn start() -> Result<Self> {
        let server =
            tiny_http::Server::http("127.0.0.1:0").map_err(|e| anyhow::anyhow!(e.to_string()))?;
        let base = format!("http://{}", server.server_addr());
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let worker = thread::spawn(move || {
            while !stopped.load(Ordering::Acquire) {
                let Ok(Some(request)) = server.recv_timeout(Duration::from_millis(100)) else {
                    continue;
                };
                let path = request.url().split('?').next().unwrap_or("");
                let bytes = match path {
                    "/audio.wav" => silent_wav(10),
                    "/search" => json!({"list": [{"id": "fixture", "source": "kw", "name": "运行验证", "singer": "本地夹具", "duration_ms": 10000}]}).to_string().into_bytes(),
                    "/lyric" => json!({"lyric": "[00:00.00]运行验证歌词"}).to_string().into_bytes(),
                    _ => b"{}".to_vec(),
                };
                let _ = request.respond(tiny_http::Response::from_data(bytes));
            }
        });
        Ok(Self {
            base,
            stop,
            thread: Some(worker),
        })
    }
}

impl Drop for FixtureServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn silent_wav(seconds: u32) -> Vec<u8> {
    let size = seconds * 8000 * 2;
    let mut bytes = b"RIFF".to_vec();
    bytes.extend_from_slice(&(36 + size).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&8000u32.to_le_bytes());
    bytes.extend_from_slice(&16000u32.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&size.to_le_bytes());
    bytes.resize(44 + size as usize, 0);
    bytes
}

fn wait_for(label: &str, condition: impl Fn() -> bool) -> Result<()> {
    let until = Instant::now() + Duration::from_secs(15);
    while !condition() {
        ensure!(Instant::now() < until, "timed out: {label}");
        thread::sleep(Duration::from_millis(20));
    }
    println!("PASS {label}");
    Ok(())
}

fn available_port() -> Result<u16> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port())
}

fn scenario(root: &Path) -> Result<Value> {
    let fixture = FixtureServer::start()?;
    let settings = Arc::new(RuntimeSettings::new(Settings {
        custom_source_endpoint: fixture.base.clone(),
        download_enable: true,
        download_save_path: root.join("downloads").to_string_lossy().into_owned(),
        download_save_group: false,
        download_embed_pic: false,
        download_embed_lyric: false,
        download_embed_tlyric: false,
        download_embed_rlyric: false,
        download_embed_lxlyric: false,
        download_lrc: true,
        download_lrc_format: "gbk".into(),
        // The fixture provides WAVE bytes; this does not test music-platform quality.
        play_quality: Quality::Wav,
        power_save_blocker: false,
        tray_enable: false,
        is_agree_pact: true,
        is_save_play_time: true,
        ..Default::default()
    }));
    let db = Arc::new(Db::open(root.join("smoke.sqlite"))?);
    let hub = Arc::new(SourceHub::with_registry(
        db.clone(),
        settings.clone(),
        UserApiRegistry::new(root.join("apis.json"), root.join("scripts")),
    ));
    let script = format!(
        r#"/** @name Runtime smoke */
const {{ EVENT_NAMES, on, send }} = lx;
on(EVENT_NAMES.request, () => Promise.resolve({}));
send(EVENT_NAMES.inited, {{status: true, sources: {{kw: {{type: 'music', actions: ['musicUrl'], qualitys: ['flac']}}}}}});
"#,
        serde_json::to_string(&format!("{}/audio.wav", fixture.base))?
    );
    let js = hub.import_user_api(&script, Some("smoke.js"))?;
    let http = hub.import_user_api(&fixture.base, None)?;
    hub.activate_user_api(&http.id)?;
    ensure!(
        hub.active_api_id()? == js.id,
        "HTTP activation replaced JS source"
    );
    let (results, _) = hub.search("运行验证", "custom", 1)?;
    ensure!(results.list.len() == 1, "HTTP search response missing");
    let song = results.list[0].clone();
    db.add_musics(LIST_DEFAULT, std::slice::from_ref(&song), false)?;
    let library = LibraryService::new(db.clone(), settings.clone());
    ensure!(library.toggle_favorite(&song)?, "favorite was not added");
    println!("PASS HTTP search -> JS selection -> library/favorite");

    let downloads = DownloadService::new(db.clone(), hub.clone(), settings.clone());
    downloads.enqueue(song.clone(), LIST_DEFAULT)?;
    wait_for("JS resolve -> HTTP download -> completed", || {
        db.try_downloads()
            .is_ok_and(|tasks| tasks.iter().any(|t| t.status == DownloadStatus::Completed))
    })?;
    let task = db
        .try_downloads()?
        .into_iter()
        .find(|t| t.status == DownloadStatus::Completed)
        .unwrap();
    ensure!(
        Path::new(&task.save_path).is_file(),
        "download file missing"
    );
    ensure!(
        Path::new(&task.save_path).with_extension("lrc").is_file(),
        "GBK lyric sidecar missing"
    );

    let peer = Db::open(root.join("peer.sqlite"))?;
    let sync_port = available_port()?;
    let sync =
        SyncService::spawn_server(db.clone(), sync_port, false).map_err(anyhow::Error::msg)?;
    lx_music_gtk::services::sync::pull_snapshot(
        &peer,
        hub.http(),
        &format!("127.0.0.1:{sync_port}"),
    )?;
    ensure!(
        peer.list_musics(LIST_LOVE)?.len() == 1,
        "favorite did not sync"
    );
    println!("PASS sync export -> HTTP -> transaction import");

    let player = Player::new(db.clone(), hub.clone(), settings.clone())?;
    player.set_volume(0.0);
    player.play_music(song.clone());
    wait_for("online resource -> actual device and decoder", || {
        player.is_loaded() && player.is_playing()
    })
    .with_context(|| player.status())?;
    wait_for("playback clock advances", || player.position_ms() >= 200)?;
    let api_port = available_port()?;
    let api = OpenApi::spawn(player.clone(), api_port, false, "fixture-token".into());
    ensure!(!api.bind_failed(), "API bind failed");
    let client = hub.http().client()?;
    let api_base = format!("http://127.0.0.1:{api_port}");
    ensure!(
        client
            .get(format!("{api_base}/status"))
            .send()?
            .status()
            .as_u16()
            == 401,
        "API auth missing"
    );
    client
        .post(format!("{api_base}/pause"))
        .bearer_auth("fixture-token")
        .send()?
        .error_for_status()?;
    ensure!(!player.is_playing(), "API pause failed");
    let paused = player.position_ms();
    thread::sleep(Duration::from_millis(120));
    ensure!(player.position_ms() == paused, "pause clock is moving");
    ensure!(player.seek(1500), "real decoder seek failed");
    client
        .post(format!("{api_base}/play"))
        .bearer_auth("fixture-token")
        .send()?
        .error_for_status()?;
    wait_for("API resume after seek", || {
        player.is_playing() && player.position_ms() > 1600
    })?;

    hub.activate_user_api("")?;
    let downloaded = MusicInfo {
        file_path: Some(task.save_path.clone()),
        ..song
    };
    player.play_music(downloaded.clone());
    wait_for("downloaded platform track plays with JS disabled", || {
        player.is_loaded() && player.is_playing()
    })
    .with_context(|| player.status())?;
    ensure!(player.queue_len() == 1, "download duplicated queue entry");
    ensure!(
        player.current().unwrap().file_path == downloaded.file_path,
        "stale online queue entry"
    );
    let settings_file = SettingsFile::new(root.join("smoke-settings.json"));
    settings_file.save(&settings.snapshot())?;
    ensure!(
        settings_file.load()?.custom_source_endpoint == fixture.base,
        "settings round trip failed"
    );

    // New lightweight features use the same actual device and offline file.
    let second = MusicInfo {
        id: "local_second".into(),
        name: "原列表第二首".into(),
        ..downloaded.clone()
    };
    let inserted = MusicInfo {
        id: "local_inserted".into(),
        name: "临时插播".into(),
        ..downloaded.clone()
    };
    player.play_list(
        LIST_DEFAULT,
        vec![downloaded.clone(), second.clone()].into(),
        0,
    );
    wait_for("base playlist loaded", || player.is_loaded())?;
    player.enqueue_later(inserted.clone(), false)?;
    player.next();
    wait_for("play later uses actual audio device", || {
        player.is_loaded() && player.current_id_eq(&inserted.id)
    })?;
    player.next();
    wait_for("play later returns to original list", || {
        player.is_loaded() && player.current_id_eq(&second.id)
    })?;
    ensure!(
        player.queue_len() == 2 && player.later_queue().is_empty(),
        "temporary queue contaminated base list"
    );
    player.apply_lyric_if_current(
        &second.id,
        lx_music_gtk::core::models::LyricInfo {
            lyric: "[offset:100]\n[00:02.00]微调验证".into(),
            ..Default::default()
        },
    );
    player.adjust_lyric_offset(&second.id, Some(200))?;
    ensure!(
        player.lyric_lines(false)[0].time_ms == 2100,
        "lyric offset mismatch"
    );
    ensure!(
        db.search_list_musics(LIST_DEFAULT, "运行验证", 1)?
            .songs
            .len()
            == 1,
        "playlist search failed"
    );
    player.apply_playback_settings(&settings.snapshot());
    ensure!(player.seek(2500), "seek before saving session failed");
    player.pause();
    let saved_position = player.position_ms();
    player.shutdown();
    api.stop();
    let player = Player::new(db.clone(), hub.clone(), settings.clone())?;
    player.set_volume(0.0);
    ensure!(player.restore_session(true)?, "session not restored");
    ensure!(
        player.current_id_eq(&second.id) && player.position_ms() == saved_position,
        "restored wrong track or position"
    );
    ensure!(
        !player.is_loaded() && !player.is_playing(),
        "paused session opened device or autoplayed"
    );
    player.resume();
    wait_for("resumed session seeks actual decoder", || {
        player.is_loaded() && player.position_ms() >= saved_position
    })?;
    println!("PASS temporary queue, playlist search, lyric offset, paused session restore and actual decoder resume");

    player.set_mode(PlayMode::None);
    ensure!(player.seek(9600), "seek before natural end failed");
    wait_for("natural end stops without a GTK callback", || {
        !player.is_loaded() && !player.is_playing()
    })?;
    player.shutdown();
    sync.stop();
    downloads.stop();
    println!("PASS owned service shutdown");
    Ok(json!({
        "http_search": true, "js_playback": true, "download": true,
        "actual_audio_device": true, "audible_quality_checked": false,
        "pause_resume_seek": true, "offline_download_playback": true,
        "natural_end": true, "api_auth": true, "sync_roundtrip": true,
        "settings_roundtrip": true, "shutdown": true,
        "play_later_return": true, "playlist_search": true, "lyric_offset": true,
        "session_restore_paused": true, "session_resume_seek": true,
        "external_music_platforms_contacted": false,
    }))
}

fn main() -> Result<()> {
    let portable = std::env::current_exe()?
        .parent()
        .context("executable directory missing")?
        .join("portable");
    ensure!(
        portable.is_dir() && portable.read_dir()?.next().is_none(),
        "run a copy of this executable next to an EMPTY portable/ directory"
    );
    let root = lx_music_gtk::core::paths::app_dir();
    ensure!(
        root.starts_with(&portable),
        "fixture must use portable storage"
    );
    let result = scenario(&root);
    let report = match &result {
        Ok(report) => report.clone(),
        Err(error) => json!({"ok": false, "error": format!("{error:#}")}),
    };
    std::fs::write(
        root.join("runtime-smoke.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    result.map(|_| ())
}
