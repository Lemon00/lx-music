//! Opt-in real-source/device profiling. Run a copy beside an empty portable/.
//! Arguments: source.js [search keyword] [platform] [saved-song.json].
#[cfg(feature = "desktop")]
mod desktop {
    use anyhow::{ensure, Context, Result};
    use gtk::prelude::*;
    use lx_music_gtk::{
        application::state::AppState,
        core::{
            models::{MusicInfo, Page, PlayMode, LIST_DEFAULT},
            settings::{Settings, SettingsFile},
        },
        ui,
    };
    use serde_json::json;
    use std::{
        path::Path,
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        },
        time::{Duration, Instant},
    };

    fn phase(root: &Path, name: &str, state: &AppState) -> Result<()> {
        lx_music_gtk::core::storage::atomic_write(
            &root.join("phase.json"),
            &serde_json::to_vec(&json!({
                "phase": name, "playing": state.player.is_playing(), "loaded": state.player.is_loaded(),
                "position_ms": state.player.position_ms(), "duration_ms": state.player.duration_ms(),
            }))?,
        )?;
        println!("PHASE {name}");
        Ok(())
    }

    fn wait_loaded(state: &AppState) -> Result<()> {
        let start = Instant::now();
        while !state.player.is_loaded() || state.player.position_ms() < 300 {
            ensure!(
                start.elapsed() < Duration::from_secs(100),
                "playback timed out: {}",
                state.player.status()
            );
            ensure!(
                !state.player.status().contains("播放失败"),
                "{}",
                state.player.status()
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    fn wait_playing(state: &AppState, seconds: u64) -> Result<()> {
        let started = Instant::now();
        let position = state.player.position_ms();
        while started.elapsed() < Duration::from_secs(seconds) {
            ensure!(
                state.player.is_loaded() && state.player.is_playing(),
                "playback interrupted during measurement at {} ms: {}",
                state.player.position_ms(),
                state.player.status()
            );
            std::thread::sleep(Duration::from_millis(250));
        }
        ensure!(
            state.player.position_ms().saturating_sub(position) >= seconds * 1000 - 500,
            "playback clock did not advance through the measured interval"
        );
        Ok(())
    }

    fn scenario(root: &Path, state: &Arc<AppState>, args: &[String]) -> Result<()> {
        let script = std::fs::read_to_string(&args[1])?;
        let imported = state
            .sources
            .import_user_api(&script, Some("profile-source.js"))?;
        println!("IMPORTED {}", imported.name);
        state.bump_source_epoch();
        phase(root, "idle", state)?;
        std::thread::sleep(Duration::from_secs(18));
        phase(root, "loading", state)?;
        let song: MusicInfo = if let Some(path) = args.get(4) {
            serde_json::from_slice(&std::fs::read(path)?)?
        } else {
            let keyword = args.get(2).map(String::as_str).unwrap_or("稻香");
            let platform = args.get(3).map(String::as_str).unwrap_or("kw");
            let (result, _) = state.sources.search(keyword, platform, 1)?;
            result
                .list
                .into_iter()
                .next()
                .context("no search results")?
        };
        println!(
            "TRACK {} / {} / {}",
            song.name,
            song.singer,
            song.source.id()
        );
        state
            .db
            .add_musics(LIST_DEFAULT, std::slice::from_ref(&song), false)?;
        state.goto_page(Page::List);
        state.player.play_music(song.clone());
        wait_loaded(state)?;
        ensure!(
            state.player.duration_ms() > 75_000,
            "track too short for profiling"
        );
        std::fs::write(root.join("song.json"), serde_json::to_vec_pretty(&song)?)?;
        // Save the exact downloaded audio for controlled repeat measurements.
        let mut replay = song;
        if replay.file_path.is_none() {
            let audio = std::fs::read_dir(root.join("cache"))?
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .find(|p| p.extension().is_some_and(|e| e == "audio"))
                .context("downloaded audio cache missing")?;
            replay.file_path = Some(audio.to_string_lossy().into_owned());
        }
        std::fs::write(
            root.join("replay-song.json"),
            serde_json::to_vec_pretty(&replay)?,
        )?;
        phase(root, "playing", state)?;
        wait_playing(state, 32)?;
        state.player.pause();
        let paused = state.player.position_ms();
        phase(root, "paused", state)?;
        std::thread::sleep(Duration::from_secs(22));
        ensure!(
            state.player.position_ms() == paused,
            "paused clock advanced"
        );
        ensure!(state.player.seek(15_000), "paused seek failed");
        state.player.resume();
        std::thread::sleep(Duration::from_secs(2));
        ensure!(
            state.player.is_playing() && state.player.position_ms() > 15_000,
            "resume failed"
        );
        phase(root, "resumed", state)?;
        wait_playing(state, 18)?;
        state.player.stop();
        phase(root, "stopped", state)?;
        std::thread::sleep(Duration::from_secs(22));
        state.player.play_music(replay);
        wait_loaded(state)?;
        state.player.pause();
        ensure!(
            state
                .player
                .seek(state.player.duration_ms().saturating_sub(1500)),
            "end seek failed"
        );
        state.player.resume();
        let end = Instant::now();
        while state.player.is_loaded() {
            ensure!(
                end.elapsed() < Duration::from_secs(10),
                "natural end did not stop"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        phase(root, "ended", state)?;
        std::thread::sleep(Duration::from_secs(18));
        phase(root, "controls", state)?;
        // Rebuild/remove live effects while the device is suspended. Seeking
        // must still reach a device callback instead of deadlocking.
        let replay: MusicInfo =
            serde_json::from_slice(&std::fs::read(root.join("replay-song.json"))?)?;
        state.player.play_music(replay);
        wait_loaded(state)?;
        state.player.pause();
        let mut settings = state.settings.snapshot();
        settings.sound_effect_reverb_enable = true;
        state.player.apply_fx_settings(&settings);
        std::thread::sleep(Duration::from_millis(750));
        ensure!(state.player.seek(2000), "paused effects seek failed");
        settings.sound_effect_reverb_enable = false;
        state.player.apply_fx_settings(&settings);
        std::thread::sleep(Duration::from_millis(750));
        ensure!(state.player.seek(3000), "paused effects bypass seek failed");
        state.player.resume();
        std::thread::sleep(Duration::from_secs(2));
        ensure!(
            state.player.position_ms() > 3000 && state.player.is_playing(),
            "effects resume failed"
        );
        state.player.stop();
        println!("PASS pause/seek/resume, stop/replay, natural end, live effects on/off");
        Ok(())
    }

    pub fn run() -> Result<()> {
        let args: Vec<_> = std::env::args().collect();
        ensure!(
            args.len() >= 2,
            "usage: playback_profile source.js [keyword] [platform] [saved-song.json]"
        );
        let root = std::env::current_exe()?
            .parent()
            .context("executable directory")?
            .join("portable");
        ensure!(
            root.is_dir() && root.read_dir()?.next().is_none(),
            "empty portable/ required"
        );
        lx_music_gtk::runtime_env::prepare_runtime_env();
        SettingsFile::default().save(&Settings {
            is_agree_pact: true,
            // Automated runs stay silent while still decoding and mixing audio.
            volume: 0.0,
            play_mode: PlayMode::None,
            tray_enable: false,
            hotkey_local_enable: false,
            hotkey_global_enable: false,
            power_save_blocker: false,
            download_enable: false,
            last_search_source: "local".into(),
            auto_skip_on_error: false,
            ..Default::default()
        })?;
        let state = AppState::new()?;
        let done = Arc::new(AtomicBool::new(false));
        let finished = done.clone();
        let state_work = state.clone();
        let (ready, ui_ready) = std::sync::mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("lx-profile".into())
            .spawn(move || {
                let result = ui_ready
                    .recv_timeout(Duration::from_secs(60))
                    .context("GTK window did not initialize")
                    .and_then(|()| scenario(&root, &state_work, &args));
                let _ = std::fs::write(
                    root.join("source-log.json"),
                    serde_json::to_vec_pretty(&state_work.sources.js_logs()).unwrap(),
                );
                let report = match &result {
                    Ok(()) => json!({"ok":true}),
                    Err(e) => json!({"ok":false,"error":format!("{e:#}")}),
                };
                let _ = std::fs::write(
                    root.join("result.json"),
                    serde_json::to_vec_pretty(&report).unwrap(),
                );
                finished.store(true, Ordering::Release);
                result
            })?;
        let app = gtk::Application::builder()
            .application_id("org.lxmusic.PlaybackProfile")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        let state_ui = state.clone();
        app.connect_activate(move |app| {
            if let Some(settings) = gtk::Settings::default() {
                settings.set_gtk_enable_animations(false);
            }
            let window = ui::build(app, state_ui.clone());
            window.set_title(Some("Playback profile (automated)"));
            window.set_can_focus(false);
            let ready = ready.clone();
            glib::idle_add_local_once(move || {
                let _ = ready.send(());
            });
            let done = done.clone();
            let app = app.clone();
            glib::timeout_add_local(Duration::from_secs(1), move || {
                if done.load(Ordering::Acquire) {
                    window.close();
                    app.quit();
                    glib::ControlFlow::Break
                } else {
                    glib::ControlFlow::Continue
                }
            });
        });
        app.run_with_args::<&str>(&[]);
        ui::shutdown();
        state.player.shutdown();
        worker
            .join()
            .map_err(|_| anyhow::anyhow!("profile worker panicked"))?
    }
}

#[cfg(feature = "desktop")]
fn main() -> anyhow::Result<()> {
    desktop::run()
}
#[cfg(not(feature = "desktop"))]
fn main() {
    panic!("desktop feature required");
}
