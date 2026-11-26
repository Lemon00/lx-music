//! Isolated GTK interaction smoke. Requires an empty portable/ beside the executable.
#[cfg(feature = "desktop")]
mod desktop {
    use anyhow::{ensure, Context, Result};
    use gtk::prelude::*;
    use lx_music_gtk::{
        application::state::AppState,
        core::{
            models::*,
            settings::{Settings, SettingsFile},
        },
        ui,
    };
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        },
        time::{Duration, Instant},
    };

    fn find<T: IsA<gtk::Widget> + Clone + glib::object::IsClass>(
        root: &gtk::Widget,
        predicate: impl Fn(&T) -> bool + Copy,
    ) -> Option<T> {
        if let Ok(widget) = root.clone().downcast::<T>() {
            if predicate(&widget) {
                return Some(widget);
            }
        }
        let mut child = root.first_child();
        while let Some(widget) = child {
            if let Some(found) = find(&widget, predicate) {
                return Some(found);
            }
            child = widget.next_sibling();
        }
        None
    }
    fn button(root: &gtk::Widget, label: &str) -> Result<gtk::Button> {
        find(root, |button: &gtk::Button| {
            button.label().as_deref() == Some(label)
        })
        .context(format!("missing button {label}"))
    }
    fn count(root: &gtk::Widget) -> u32 {
        find(root, |view: &gtk::ListView| view.is_mapped())
            .and_then(|v| v.model())
            .map(|m| m.n_items())
            .unwrap_or(0)
    }
    fn capture(window: &gtk::ApplicationWindow, name: &str) -> Result<bool> {
        let paintable = gtk::WidgetPaintable::new(Some(window));
        let snapshot = gtk::Snapshot::new();
        paintable.snapshot(&snapshot, window.width() as f64, window.height() as f64);
        // A model update can precede the next GTK frame. Retry on the next test
        // tick instead of treating an unpainted frame as a product failure.
        let Some(node) = snapshot.to_node() else {
            return Ok(false);
        };
        let renderer = gtk::gsk::CairoRenderer::new();
        renderer.realize(Option::<&gtk::gdk::Surface>::None)?;
        let texture = renderer.render_texture(&node, None);
        texture.save_to_png(lx_music_gtk::core::paths::app_dir().join(name))?;
        renderer.unrealize();
        Ok(true)
    }

    pub fn run() -> Result<()> {
        let portable = std::env::current_exe()?
            .parent()
            .context("executable directory")?
            .join("portable");
        ensure!(
            portable.is_dir() && portable.read_dir()?.next().is_none(),
            "empty portable/ required"
        );
        let server =
            tiny_http::Server::http("127.0.0.1:0").map_err(|e| anyhow::anyhow!(e.to_string()))?;
        let address = server.server_addr().to_ip().context("fixture address")?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let requests = Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));
        let seen = requests.clone();
        let worker = std::thread::spawn(move || {
            while !stopped.load(Ordering::Relaxed) {
                if let Ok(Some(request)) = server.recv_timeout(Duration::from_millis(100)) {
                    let url = request.url().to_string();
                    seen.lock().push(url.clone());
                    let parsed = reqwest::Url::parse(&url)
                        .or_else(|_| reqwest::Url::parse(&format!("http://fixture{url}")));
                    let pn = parsed
                        .ok()
                        .and_then(|u| {
                            u.query_pairs()
                                .find(|(k, _)| k == "pn")
                                .map(|(_, v)| v.parse::<u32>().unwrap_or(0))
                        })
                        .unwrap_or(0);
                    let n = if pn == 0 { 100 } else { 5 };
                    let rows: Vec<_> = (0..n).map(|i| serde_json::json!({"MUSICRID": format!("MUSIC_{}", pn * 100 + i), "SONGNAME": format!("online-{}", pn * 100 + i), "ARTIST": "fixture"})).collect();
                    let response = serde_json::json!({"result": "ok", "musiclist": rows});
                    let _ = request.respond(tiny_http::Response::from_string(response.to_string()));
                }
            }
        });
        let settings = Settings {
            is_agree_pact: true,
            last_search_source: "local".into(),
            download_enable: false,
            tray_enable: false,
            hotkey_global_enable: false,
            proxy_enable: true,
            proxy_host: "127.0.0.1".into(),
            proxy_port: address.port().to_string(),
            ..Default::default()
        };
        SettingsFile::default().save(&settings)?;
        let state = AppState::new()?;
        let songs: Vec<_> = (0..205)
            .map(|i| MusicInfo {
                id: format!("test-{i}"),
                name: format!("needle-{i}"),
                source: Source::Local,
                ..Default::default()
            })
            .collect();
        state.db.add_musics(LIST_DEFAULT, &songs, false)?;
        *state.navigation.current_list_id.lock() = LIST_DEFAULT.into();
        state.goto_page(Page::List);
        let outcome = Rc::new(RefCell::new(None::<Result<()>>));
        let result = outcome.clone();
        let state_ui = state.clone();
        let app = gtk::Application::builder()
            .application_id("org.lxmusic.FeatureSmoke")
            .build();
        app.connect_activate(move |app| {
            let window = ui::build(app, state_ui.clone());
            let stage = Cell::new(0);
            let started = Instant::now();
            let state = state_ui.clone();
            let result = result.clone();
            let app = app.clone();
            glib::timeout_add_local(Duration::from_millis(100), move || {
                let root = window.clone().upcast::<gtk::Widget>();
                let step = (|| -> Result<bool> {
                    ensure!(started.elapsed() < Duration::from_secs(30), "UI stage {} timed out: {}", stage.get(), *state.toast.lock());
                    let entry = find(&root, |e: &gtk::Entry| e.widget_name() == "playlist-search").context("search entry")?;
                    let local = entry.parent().and_then(|p| p.parent()).context("list panel")?;
                    match stage.get() {
                        0 if count(&local) == 205 => {
                            let more = find(&local, |b: &gtk::Button| b.widget_name() == "remove" && b.is_mapped()).context("song menu")?;
                            let bounds = more.compute_bounds(&root).context("song menu bounds")?;
                            ensure!(bounds.x() + bounds.width() <= window.width() as f32, "song menu clipped outside window");
                            more.emit_clicked(); stage.set(10);
                        }
                        10 => {
                            button(&root, "加入稍后播放")?.emit_clicked();
                            ensure!(state.player.later_queue().len() == 1, "song menu did not enqueue");
                            entry.set_text("needle"); entry.emit_activate(); stage.set(1);
                        }
                        1 if count(&local) == 100 => { button(&local, "下一页")?.emit_clicked(); stage.set(2); }
                        2 if count(&local) == 100 && find(&local, |l: &gtk::Label| l.text().contains("搜索第 2 页")).is_some() => {
                            button(&local, "下一页")?.emit_clicked(); stage.set(3);
                        }
                        3 if count(&local) == 5 => {
                            ensure!(!button(&local, "下一页")?.is_sensitive(), "extra local page");
                            if !capture(&window, "search-page.png")? { return Ok(false); }
                            entry.set_text("missing"); entry.emit_activate();
                            entry.set_text("needle-204"); entry.emit_activate(); stage.set(4);
                        }
                        4 if count(&local) == 1 => { button(&local, "清除搜索")?.emit_clicked(); stage.set(5); }
                        5 if count(&local) == 205 => {
                            find(&root, |b: &gtk::MenuButton| b.widget_name() == "later-queue").context("queue button")?.popup(); stage.set(6);
                        }
                        6 => {
                            let queue = find(&root, |b: &gtk::MenuButton| b.widget_name() == "later-queue").context("queue button")?;
                            let pop = queue.popover().context("queue popover")?.upcast::<gtk::Widget>();
                            button(&pop, "清空待播")?.emit_clicked();
                            ensure!(state.player.later_queue().is_empty(), "queue clear failed");
                            *state.navigation.selected_songlist.lock() = Some(OnlineSongList {
                                id: "fixture".into(), name: "分页夹具".into(), source: Source::Kw,
                                author: "fixture".into(), desc: String::new(), img: String::new(), play_count: String::new(), total: 105,
                            });
                            state.navigation.songlist_page.store(1, Ordering::Relaxed);
                            state.goto_page(Page::SongListDetail); stage.set(7);
                        }
                        7 if count(&root) == 100 && button(&root, "播放当前页").is_ok() => {
                            let play = button(&root, "播放当前页")?;
                            let detail = play.parent().and_then(|p| p.parent()).context("detail panel")?;
                            button(&detail, "下一页")?.emit_clicked(); stage.set(8);
                        }
                        8 if count(&root) == 5 => {
                            let detail = button(&root, "播放当前页")?.parent().and_then(|p| p.parent()).context("detail panel")?;
                            ensure!(!button(&detail, "下一页")?.is_sensitive(), "extra online page");
                            if !capture(&window, "online-page.png")? { return Ok(false); }
                            button(&detail, "上一页")?.emit_clicked(); stage.set(9);
                        }
                        9 if count(&root) == 100 => { println!("PASS GTK search paging, stale query, clear, queue menu and online paging"); return Ok(true); }
                        _ => {}
                    }
                    Ok(false)
                })();
                match step {
                    Ok(false) => glib::ControlFlow::Continue,
                    done => {
                        *result.borrow_mut() = Some(done.map(|_| ()));
                        window.close(); app.quit(); glib::ControlFlow::Break
                    }
                }
            });
        });
        app.run_with_args::<&str>(&[]);
        ui::shutdown();
        state.player.shutdown();
        stop.store(true, Ordering::Relaxed);
        worker
            .join()
            .map_err(|_| anyhow::anyhow!("fixture thread panic"))?;
        outcome
            .borrow_mut()
            .take()
            .context("GUI did not complete")??;
        ensure!(
            requests
                .lock()
                .iter()
                .any(|u| u.contains("pn=1") && u.contains("rn=100")),
            "second page not requested through adapter"
        );
        std::fs::write(
            portable.join("ui-result.json"),
            serde_json::to_vec_pretty(&serde_json::json!({"ok":true,"requests":*requests.lock()}))?,
        )?;
        Ok(())
    }
}
#[cfg(feature = "desktop")]
fn main() -> anyhow::Result<()> {
    desktop::run()
}
#[cfg(not(feature = "desktop"))]
fn main() {}
