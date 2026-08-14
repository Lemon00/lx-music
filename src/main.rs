mod builtin_board;
mod builtin_search;
mod builtin_songlist;
mod custom_source;
mod db;
mod desktop_lyric;
mod download;
mod error;
mod hotkey;
mod js_crypto;
mod js_engine;
mod js_source;
mod lyric;
mod mem;
mod models;
mod openapi;
mod paths;
mod player;
mod power;
mod scheme;
mod settings;
mod settings_ui;
mod sound_effect;
mod source;
mod state;
mod sync;
mod theme;
mod tray;
#[cfg(target_os = "windows")]
mod taskbar;
#[cfg(target_os = "linux")]
mod mpris_service;
mod ui_bus;
mod ui;

use gio::ApplicationFlags;
use gtk::prelude::*;

fn main() -> anyhow::Result<()> {
    // Must happen before GTK/GIO init so portable schemas and loaders resolve.
    paths::prepare_runtime_env();
    gtk::init().map_err(|e| {
        anyhow::anyhow!(
            "无法初始化 GTK4：{e}\n请在图形桌面会话中运行，并确认已安装 GTK4 运行库（libgtk-4）。"
        )
    })?;
    gtk::glib::ThreadPool::set_max_unused_threads(Some(2));
    gtk::glib::ThreadPool::set_max_idle_time(2_000);
    if std::env::var("GSK_RENDERER")
        .unwrap_or_default()
        .eq_ignore_ascii_case("cairo")
    {
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_enable_animations(false);
        }
    }

    let state = state::AppState::new()?;
    scheme::apply_startup_args(&state);
    if !state.sources.active_api_id().is_empty() {
        let sources = state.sources.clone();
        let _ = std::thread::Builder::new()
            .name("lx-user-api-init".into())
            .stack_size(crate::mem::JS_THREAD_STACK)
            .spawn(move || sources.init_user_api());
    }
    state.start_download_worker_if_needed();
    let settings = state.settings.lock().clone();
    let _openapi = if settings.open_api_enable {
        Some(openapi::OpenApi::spawn(
            state.player.clone(),
            settings.open_api_port,
            settings.open_api_bind_lan,
        ))
    } else {
        None
    };
    let _sync = if settings.sync_enable && settings.sync_mode == "server" {
        let port = settings.sync_server_port.parse().unwrap_or(23332);
        Some(sync::SyncService::spawn_server(
            state.db.clone(),
            port,
            false,
        ))
    } else {
        None
    };

    // Power-save inhibitor listens on its own player subscription.
    power::spawn(state.clone(), state.player.subscribe());
    #[cfg(target_os = "linux")]
    mpris_service::spawn(state.clone(), state.player.subscribe());

    // NON_UNIQUE avoids D-Bus single-instance register timeouts when a previous
    // process is hung / zombie, or the session bus is slow / broken.
    let app = gtk::Application::builder()
        .application_id("org.lxmusic.gtk")
        .flags(ApplicationFlags::NON_UNIQUE)
        .build();
    let state_ui = state.clone();
    app.connect_activate(move |app| {
        {
            let s = state_ui.settings.lock().clone();
            state_ui.player.apply_fx_settings(&s);
        }
        let window = ui::build(app, state_ui.clone());
        let hotkeys = hotkey::HotKeyManager::new();
        hotkeys.attach_local(&window, &state_ui);
        hotkeys.start_global(state_ui.clone());
        let _tray = tray::TrayController::try_create(state_ui.clone(), window.clone());
        #[cfg(target_os = "windows")]
        if state_ui.settings.lock().show_task_progress {
            let _taskbar = taskbar::TaskbarProgress::spawn(
                state_ui.clone(),
                state_ui.player.subscribe(),
            );
            std::mem::forget(_taskbar);
        }
        std::mem::forget(_tray);
        std::mem::forget(hotkeys);
    });
    app.run();
    state.stop_download_worker();
    if let Some(api) = _openapi.as_ref() {
        api.stop();
    }
    if let Some(sync) = _sync.as_ref() {
        sync.stop();
    }
    state.persist();
    Ok(())
}
