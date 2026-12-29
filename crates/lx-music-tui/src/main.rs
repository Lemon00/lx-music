mod app;
mod theme;
mod ui;
mod widgets;

use app::{App, AsyncMsg};
use crossbeam_channel::{after, never, select, unbounded};
use crossterm::{
    event::{self, Event},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use lx_music_core::{
    application::{runtime::AppRuntime, scheme, state::AppState},
    core::{events::DataEvent, mem, runtime_settings::RuntimeHints},
};
use ratatui::{backend::CrosstermBackend, Terminal};
use std::io;
use std::time::Instant;

fn restore_terminal() {
    let _ = disable_raw_mode();
    let _ = execute!(io::stdout(), LeaveAlternateScreen);
}

fn main() -> anyhow::Result<()> {
    if scheme::has_version_flag(std::env::args_os().skip(1)) {
        println!("{} {}", env!("CARGO_BIN_NAME"), lx_music_core::VERSION);
        return Ok(());
    }

    mem::configure_allocator();

    let no_fx = std::env::args().any(|arg| arg == "--no-fx");
    let lightweight = std::env::args().any(|arg| arg == "--lightweight");
    let state = AppState::new()?;
    if lightweight {
        state.set_hints(RuntimeHints {
            window_visible: true,
            in_tray: false,
            force_lightweight: true,
        });
    }
    scheme::apply_startup_args(&state);
    let runtime = AppRuntime::start(state.clone());

    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        default_hook(info);
    }));

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    let (async_tx, async_rx) = unbounded::<AsyncMsg>();
    let (term_tx, term_rx) = unbounded::<Event>();
    std::thread::Builder::new()
        .name("lx-tui-input".into())
        .spawn(move || {
            while let Ok(ev) = event::read() {
                if term_tx.send(ev).is_err() {
                    break;
                }
            }
        })?;

    let player_rx = state.player.subscribe();
    let source_tx = async_tx.clone();
    let _source_sub = state.sources.subscribe_js_status(move |_| {
        let _ = source_tx.send(AsyncMsg::SourceChanged);
    });
    let mut app = App::new(state.clone(), async_tx.clone(), no_fx);

    let app_tx = async_tx.clone();
    let _app_sub = state.events.subscribe(move |ev| {
        use lx_music_core::application::state::AppEvent;
        match ev {
            AppEvent::Notification => {
                let _ = app_tx.send(AsyncMsg::StateNotification);
            }
            AppEvent::SettingsChanged => {
                let _ = app_tx.send(AsyncMsg::SettingsChanged);
            }
            AppEvent::RadioChanged => {
                let _ = app_tx.send(AsyncMsg::RadioChanged);
            }
            _ => {}
        }
    });

    let db_tx = async_tx.clone();
    let _db_sub = state.db.subscribe(move |ev| match ev {
        DataEvent::LibraryChanged => {
            let _ = db_tx.send(AsyncMsg::LibraryChanged);
        }
        DataEvent::DownloadsChanged => {
            let _ = db_tx.send(AsyncMsg::DownloadsChanged);
        }
        DataEvent::DownloadProgress { .. } => {}
    });

    let mut last_tick = Instant::now();

    loop {
        terminal.draw(|frame| ui::draw(frame, &app))?;
        if app.should_quit {
            break;
        }
        // One-shot deadlines do not wake an idle terminal. Use the previous
        // tick time so frequent input/events cannot postpone animation forever.
        let ticker = app
            .next_redraw(last_tick, Instant::now())
            .map(after)
            .unwrap_or_else(never);

        select! {
            recv(term_rx) -> ev => {
                match ev {
                    Ok(Event::Key(key)) if key.kind == crossterm::event::KeyEventKind::Press => {
                        app.handle_key(key);
                    }
                    Ok(Event::Resize(_, _)) => {
                        let _ = terminal.autoresize();
                    }
                    Err(_) => break,
                    _ => {}
                }
            }
            recv(player_rx) -> ev => {
                if let Ok(ev) = ev {
                    app.on_player_event(ev);
                }
            }
            recv(async_rx) -> msg => {
                if let Ok(msg) = msg {
                    app.on_async(msg);
                }
            }
            recv(ticker) -> _ => {
                app.on_tick();
                last_tick = Instant::now();
            }
        }
    }

    restore_terminal();
    drop(runtime);
    if let Err(err) = state.persist_now() {
        eprintln!("保存设置失败: {err}");
    }
    Ok(())
}
