#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use lx_music_gtk::{application, runtime_env, ui};

use gio::ApplicationFlags;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

struct UiControllers {
    _hotkeys: ui::hotkey::HotKeyManager,
    _tray: Option<ui::tray::TrayController>,
    #[cfg(target_os = "windows")]
    _taskbar: Option<ui::taskbar::TaskbarProgress>,
}

fn main() -> anyhow::Result<()> {
    if application::scheme::has_version_flag(std::env::args_os().skip(1)) {
        #[cfg(target_os = "windows")]
        {
            use windows::Win32::System::Console::{
                AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE,
            };

            // GUI executables have no console by default. Keep redirected stdout
            // intact; attach to the launching terminal only when stdout is absent.
            if unsafe { GetStdHandle(STD_OUTPUT_HANDLE) }.map_or(true, |handle| handle.is_invalid())
            {
                let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
            }
        }
        println!("{} {}", env!("CARGO_BIN_NAME"), lx_music_core::VERSION);
        return Ok(());
    }

    // Must happen before any GTK/GIO init so portable schemas and loaders resolve.
    runtime_env::prepare_runtime_env();

    let state = application::state::AppState::new()?;
    application::scheme::apply_startup_args(&state);

    let runtime: Rc<RefCell<Option<application::runtime::AppRuntime>>> =
        Rc::new(RefCell::new(None));
    let runtime_ui = runtime.clone();
    let exiting = Rc::new(Cell::new(false));
    let exiting_ui = exiting.clone();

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
    let controllers: Rc<RefCell<Option<UiControllers>>> = Rc::new(RefCell::new(None));
    let controllers_ui = controllers.clone();
    app.connect_activate(move |app| {
        if let Some(window) = app.windows().into_iter().next() {
            window.present();
            return;
        }
        let window = ui::build(app, state_ui.clone());
        let hotkeys = ui::hotkey::HotKeyManager::new();
        hotkeys.attach_local(&window, &state_ui);
        hotkeys.start_global(state_ui.clone());
        let tray = ui::tray::TrayController::try_create(state_ui.clone(), window.clone());
        #[cfg(target_os = "windows")]
        let taskbar = if state_ui.settings.read().show_task_progress {
            Some(ui::taskbar::TaskbarProgress::spawn(state_ui.clone()))
        } else {
            None
        };
        *controllers_ui.borrow_mut() = Some(UiControllers {
            _hotkeys: hotkeys,
            _tray: tray,
            #[cfg(target_os = "windows")]
            _taskbar: taskbar,
        });

        // Defer non-first-frame work until after present() so the window paints sooner.
        let state = state_ui.clone();
        let runtime = runtime_ui.clone();
        let exiting = exiting_ui.clone();
        gtk::glib::idle_add_local_once(move || {
            if !exiting.get() && runtime.borrow().is_none() {
                *runtime.borrow_mut() = Some(application::runtime::AppRuntime::start(state));
            }
        });
    });
    let exit_code = app.run_with_args::<&str>(&[]);
    exiting.set(true);
    controllers.borrow_mut().take();
    ui::shutdown();
    runtime.borrow_mut().take();
    // The last settings write is debounced by 400 ms; flush it before exit so
    // the final toggle is not lost.
    if let Err(error) = state.persist_now() {
        eprintln!("保存设置失败: {error}");
    }
    anyhow::ensure!(
        exit_code == glib::ExitCode::SUCCESS,
        "GTK 应用退出失败: {exit_code:?}"
    );
    Ok(())
}
