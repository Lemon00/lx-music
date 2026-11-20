#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod core;
mod player;
mod services;
mod source;
mod ui;

use gio::ApplicationFlags;
use gtk::prelude::*;
use std::sync::{Arc, Mutex};

fn main() -> anyhow::Result<()> {
    // Must happen before any GTK/GIO init so portable schemas and loaders resolve.
    core::paths::prepare_runtime_env();

    let state = core::state::AppState::new()?;
    core::scheme::apply_startup_args(&state);

    // Keep stoppable service handles so shutdown can still tear them down even
    // though they start only after the first window frame.
    let openapi_slot: Arc<Mutex<Option<services::openapi::OpenApi>>> = Arc::new(Mutex::new(None));
    let sync_slot: Arc<Mutex<Option<services::sync::SyncService>>> = Arc::new(Mutex::new(None));

    // NON_UNIQUE avoids D-Bus single-instance register timeouts when a previous
    // process is hung / zombie, or the session bus is slow / broken.
    // Application::run initializes GTK once — do not also call gtk::init().
    let app = gtk::Application::builder()
        .application_id("org.lxmusic.gtk")
        .flags(ApplicationFlags::NON_UNIQUE)
        .build();

    app.connect_startup(|_| {
        ui::icon::install();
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
    });

    let state_ui = state.clone();
    let openapi_ui = openapi_slot.clone();
    let sync_ui = sync_slot.clone();
    app.connect_activate(move |app| {
        let window = ui::build(app, state_ui.clone());
        let hotkeys = ui::hotkey::HotKeyManager::new();
        hotkeys.attach_local(&window, &state_ui);
        hotkeys.start_global(state_ui.clone());
        let _tray = ui::tray::TrayController::try_create(state_ui.clone(), window.clone());
        #[cfg(target_os = "windows")]
        if state_ui.settings.lock().show_task_progress {
            let _taskbar = ui::taskbar::TaskbarProgress::spawn(state_ui.clone());
            std::mem::forget(_taskbar);
        }
        std::mem::forget(_tray);
        std::mem::forget(hotkeys);

        // Defer non-first-frame work until after present() so the window paints sooner.
        let state = state_ui.clone();
        let openapi_slot = openapi_ui.clone();
        let sync_slot = sync_ui.clone();
        gtk::glib::idle_add_local_once(move || {
            let settings = state.settings.lock().clone();
            state.player.apply_fx_settings(&settings);
            state.start_download_worker_if_needed();
            if settings.open_api_enable {
                // Never start an unauthenticated listener: mint a token if empty.
                let mut token = settings.open_api_token.clone();
                if token.trim().is_empty() {
                    token = uuid::Uuid::new_v4().simple().to_string();
                    state.settings.lock().open_api_token = token.clone();
                    state.persist_now();
                    state.toast("已自动生成开放 API 令牌，可在设置中查看");
                }
                if settings.open_api_bind_lan {
                    state.toast("开放 API 已允许局域网访问，请保管访问令牌");
                }
                let api = services::openapi::OpenApi::spawn(
                    state.player.clone(),
                    settings.open_api_port,
                    settings.open_api_bind_lan,
                    token,
                );
                if api.bind_failed() {
                    state.toast(format!(
                        "本地接口端口 {} 绑定失败，请检查端口占用",
                        settings.open_api_port
                    ));
                }
                *openapi_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(api);
            }
            if settings.sync_enable && settings.sync_mode == "server" {
                let port = settings.sync_server_port.parse().unwrap_or(23332);
                // false → 127.0.0.1 only; LAN bind requires an explicit setting.
                let sync = services::sync::SyncService::spawn_server(state.db.clone(), port, false);
                *sync_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(sync);
            }
            services::power::spawn(state.clone(), state.player.subscribe());
            #[cfg(target_os = "linux")]
            services::mpris::spawn(state.clone(), state.player.subscribe());
        });
    });
    app.run();
    // The last settings write is debounced by 400 ms; flush it before exit so
    // the final toggle is not lost.
    state.persist_now();
    state.stop_download_worker();
    if let Some(api) = openapi_slot
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        api.stop();
    }
    if let Some(sync) = sync_slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
        sync.stop();
    }
    Ok(())
}
