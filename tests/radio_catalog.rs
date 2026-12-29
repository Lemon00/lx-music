#![cfg(feature = "desktop")]

use gtk::prelude::*;
use lx_music_gtk::{
    application::state::AppState,
    core::{
        db::Db,
        models::Page,
        runtime_settings::RuntimeSettings,
        settings::{Settings, SettingsFile},
    },
    player::Player,
    source::{registry::UserApiRegistry, SourceHub},
    ui,
};
use std::{path::PathBuf, sync::Arc, time::Duration};

struct Fixture {
    window: gtk::ApplicationWindow,
    state: Arc<AppState>,
    directory: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.window.destroy();
        ui::shutdown();
        self.state.player.shutdown();
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

fn find_widget<T: IsA<gtk::Widget> + Clone + glib::object::IsClass>(
    root: &impl IsA<gtk::Widget>,
    class: &str,
) -> Option<T> {
    let widget = root.as_ref();
    if widget.has_css_class(class) {
        return widget.clone().downcast::<T>().ok();
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if let Some(found) = find_widget(&widget, class) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

fn button_with_label(root: &impl IsA<gtk::Widget>, label: &str) -> Option<gtk::Button> {
    let widget = root.as_ref();
    if let Some(button) = widget.downcast_ref::<gtk::Button>() {
        if button.label().as_deref() == Some(label) {
            return Some(button.clone());
        }
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if let Some(button) = button_with_label(&widget, label) {
            return Some(button);
        }
        child = widget.next_sibling();
    }
    None
}

fn settle() {
    let main_loop = glib::MainLoop::new(None, false);
    let finished = main_loop.clone();
    glib::timeout_add_local_once(Duration::from_millis(150), move || finished.quit());
    main_loop.run();
}

fn capture_dialog(window: &gtk::Window, name: &str) {
    let Some(directory) = std::env::var_os("LX_UI_CAPTURE_DIR") else {
        return;
    };
    let directory = PathBuf::from(directory);
    std::fs::create_dir_all(&directory).unwrap();
    let node = (0..10)
        .find_map(|_| {
            window.queue_draw();
            settle();
            let paintable = gtk::WidgetPaintable::new(Some(window));
            let snapshot = gtk::Snapshot::new();
            paintable.snapshot(&snapshot, window.width() as f64, window.height() as f64);
            snapshot.to_node()
        })
        .expect("radio page should have a painted frame");
    let renderer = gtk::gsk::CairoRenderer::new();
    renderer
        .realize(Option::<&gtk::gdk::Surface>::None)
        .unwrap();
    renderer
        .render_texture(&node, None)
        .save_to_png(directory.join(format!("{name}.png")))
        .unwrap();
    renderer.unrealize();
}

#[test]
fn radio_catalog_navigation_and_stale_results() {
    if gtk::init().is_err() {
        assert!(std::env::var_os("CI").is_none(), "GTK tests need a display");
        eprintln!("skipping radio GTK test: no display");
        return;
    }
    let directory = std::env::temp_dir().join(format!("lx-radio-ui-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&directory).unwrap();
    let db = Arc::new(Db::open(directory.join("test.sqlite")).unwrap());
    let settings = Arc::new(RuntimeSettings::new(Settings {
        is_agree_pact: true,
        last_search_source: "local".into(),
        last_songlist_source: "local".into(),
        last_leaderboard_source: "local".into(),
        ..Settings::default()
    }));
    let sources = Arc::new(SourceHub::with_registry(
        db.clone(),
        settings.clone(),
        UserApiRegistry::new(directory.join("apis.json"), directory.join("scripts")),
    ));
    let (player, accept_live) =
        Player::with_test_sink(db.clone(), sources.clone(), settings.clone());
    let state = AppState::from_components(
        db,
        settings,
        sources,
        player,
        SettingsFile::new(directory.join("settings.json")),
    );
    let app = gtk::Application::builder()
        .application_id("io.github.lxmusic.RadioCatalogTest")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(None::<&gio::Cancellable>).unwrap();
    state.goto_page(Page::Radio);
    let fixture = Fixture {
        window: ui::build(&app, state.clone()),
        state,
        directory,
    };
    fixture.window.set_default_size(1080, 760);
    settle();
    assert_radio_catalog_navigation(&fixture.window, &fixture.state, accept_live);
}

fn assert_radio_catalog_navigation(
    window: &gtk::ApplicationWindow,
    state: &Arc<AppState>,
    accept_live: impl Fn() -> lx_music_gtk::player::stream::LiveAudioSource,
) {
    use lx_music_gtk::radio::{RadioCatalogEntry, RadioCategory, RadioStation};
    let stations = [
        RadioStation {
            uuid: "catalog-cnr".into(),
            name: "CNR 中国之声".into(),
            country_code: "CN".into(),
            is_domestic: true,
            ..Default::default()
        },
        RadioStation {
            uuid: "catalog-traffic".into(),
            name: "四川交通广播".into(),
            country_code: "CN".into(),
            is_domestic: true,
            ..Default::default()
        },
    ];
    state
        .radio
        .store()
        .unwrap()
        .replace_synced(&stations, 1)
        .unwrap();
    state
        .radio
        .set_catalog_entries(
            "catalog-cnr",
            &[RadioCatalogEntry {
                category: RadioCategory::Recommended,
                group: String::new(),
                position: 0,
            }],
        )
        .unwrap();
    state.goto_page(Page::Radio);
    settle();
    let stack = find_widget::<gtk::Stack>(window, "lx-content").unwrap();
    let page = stack.visible_child().unwrap();
    let list = find_widget::<gtk::ListView>(&page, "lx-music-list").unwrap();
    for category in RadioCategory::ALL {
        assert!(button_with_label(&page, category.label())
            .unwrap()
            .is_visible());
    }
    let wait_for_group = |category, group: &str| {
        for _ in 0..30 {
            if *state.navigation.radio_category.lock() == category
                && *state.navigation.radio_group.lock() == group
                && list.model().unwrap().n_items() == 1
            {
                return;
            }
            settle();
        }
        panic!("radio navigation did not settle at {category:?} / {group}");
    };
    button_with_label(&page, "推荐电台").unwrap().emit_clicked();
    wait_for_group(RadioCategory::Recommended, "");
    button_with_label(&page, "精选综合").unwrap().emit_clicked();
    button_with_label(&page, "国内电台").unwrap().emit_clicked();
    button_with_label(&page, "推荐电台").unwrap().emit_clicked();
    wait_for_group(RadioCategory::Recommended, "");
    for _ in 0..3 {
        settle();
    }
    assert_eq!(
        *state.navigation.radio_category.lock(),
        RadioCategory::Recommended
    );
    assert_eq!(state.navigation.radio_group.lock().as_str(), "");
    assert_eq!(list.model().unwrap().n_items(), 1);
    button_with_label(&page, "精选综合").unwrap().emit_clicked();
    for _ in 0..30 {
        if button_with_label(&page, "交通城市 (1)").is_some() {
            break;
        }
        settle();
    }
    button_with_label(&page, "交通城市 (1)")
        .unwrap()
        .emit_clicked();
    wait_for_group(RadioCategory::Comprehensive, "交通城市");
    // The click sets navigation immediately; let its own async result land before counting wakes.
    settle();
    capture_dialog(window.upcast_ref(), "radio-catalog-comprehensive");
    verify_radio_refresh(&page, &list, state);
    // A stopped stream keeps its channel context in the playback detail page.
    // The fixture has no stream URL, so this does not open a network stream.
    let icons = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let mut playing = stations[0].clone();
    playing.favicon = format!("http://{}/current.png", icons.server_addr());
    state.player.play_radio_index(vec![playing], 0);
    state.player.stop();
    state.goto_page(Page::PlayDetail);
    settle();
    let detail = stack.visible_child().unwrap();
    let live = find_widget::<gtk::Label>(window, "lx-dock-live").unwrap();
    for _ in 0..30 {
        if live.is_mapped() {
            break;
        }
        settle();
    }
    assert!(live.is_mapped());
    assert_eq!(live.text(), "直播 · 已停止");
    assert!(!find_widget::<gtk::DrawingArea>(window, "lx-dock-progress")
        .unwrap()
        .is_mapped());
    assert_eq!(
        find_widget::<gtk::Label>(&detail, "lx-detail-title")
            .unwrap()
            .text(),
        "CNR 中国之声"
    );
    let pixbuf =
        gtk::gdk_pixbuf::Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 12, 12).unwrap();
    pixbuf.fill(0x4477bbff);
    let image = pixbuf.save_to_bufferv("png", &[]).unwrap();
    // The dock and detail view each receive art at their own decode resolution.
    for _ in 0..2 {
        let request = icons
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .expect("missing radio artwork");
        assert_eq!(request.url(), "/current.png");
        request
            .respond(tiny_http::Response::from_data(image.clone()))
            .unwrap();
    }
    settle();
    assert!(button_with_label(&detail, "桌面歌词")
        .unwrap()
        .is_sensitive());
    let favorite = find_widget::<gtk::Button>(&detail, "lx-dock-fav").unwrap();
    let was_favorite = state.radio.is_favorite("catalog-cnr");
    favorite.emit_clicked();
    settle();
    assert_eq!(state.radio.is_favorite("catalog-cnr"), !was_favorite);
    favorite.emit_clicked();
    settle();
    assert!(!state.radio.is_favorite("catalog-cnr"));
    ui::tray::favorite_current(state);
    ui::tray::favorite_current(state);
    assert!(state.radio.is_favorite("catalog-cnr"));
    capture_dialog(window.upcast_ref(), "radio-playback-detail");
    verify_live_status(state, &detail, accept_live);
    button_with_label(&detail, "浏览其他电台")
        .unwrap()
        .emit_clicked();
    settle();
    assert_eq!(*state.navigation.page.lock(), Page::Radio);
    let radio = stack.visible_child().unwrap();
    let name = find_widget::<gtk::ListView>(&radio, "lx-music-list").unwrap();
    assert!(name.model().is_some());
    state.goto_page(Page::List);
    settle();
}

fn entry_with_placeholder(root: &gtk::Widget, text: &str) -> Option<gtk::Entry> {
    if let Some(entry) = root.downcast_ref::<gtk::Entry>() {
        if entry.placeholder_text().as_deref() == Some(text) {
            return Some(entry.clone());
        }
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        if let Some(found) = entry_with_placeholder(&widget, text) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

fn verify_radio_refresh(page: &gtk::Widget, list: &gtk::ListView, state: &Arc<AppState>) {
    use lx_music_gtk::{
        radio::CustomStationInput,
        ui::bus::{emit, UiWake},
    };
    use std::{cell::Cell, rc::Rc};
    let model = list.model().unwrap();
    let changes = Rc::new(Cell::new(0));
    let count = changes.clone();
    let observer = model.connect_items_changed(move |_, _, _, _| count.set(count.get() + 1));
    for _ in 0..3 {
        emit(UiWake::Data);
        settle();
    }
    let stable = changes.replace(0);
    let filter = entry_with_placeholder(page, "筛选分组…").unwrap();
    for part in ["交", "交通", "交通城"] {
        filter.set_text(part);
        emit(UiWake::Data);
    }
    settle();
    let early = changes.get();
    settle();
    settle();
    let filtered = changes.replace(0);
    assert_eq!(state.navigation.radio_group.lock().as_str(), "交通城市");
    // Explicit actions consume a pending filter rather than querying twice.
    filter.set_text("交通");
    button_with_label(page, "搜索").unwrap().emit_clicked();
    for _ in 0..3 {
        settle();
    }
    let explicit = changes.replace(0);
    model.disconnect(observer);
    let query = entry_with_placeholder(page, "搜索当前分类或分组…").unwrap();
    let scope = find_widget::<gtk::DropDown>(page, "lx-radio-scope").expect("radio search scope");
    query.set_text("CNR");
    query.emit_activate();
    settle();
    assert_eq!(model.n_items(), 0, "other group not part of scoped search");
    scope.set_selected(1);
    query.emit_activate();
    settle();
    assert_eq!(model.n_items(), 1, "local cross-group search");
    assert_eq!(
        find_widget::<gtk::Label>(list, "lx-row-title")
            .unwrap()
            .text(),
        "CNR 中国之声"
    );
    scope.set_selected(2);
    // Selecting online must not publish existing local text before submission.
    assert!(!state
        .navigation
        .radio_online
        .load(std::sync::atomic::Ordering::Relaxed));
    let mirror = tiny_http::Server::http("127.0.0.1:0").unwrap();
    state
        .radio
        .api()
        .use_test_mirror(mirror.server_addr().to_ip().unwrap());
    let search = |name: &str| {
        query.set_text(name);
        query.emit_activate();
        let request = mirror
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .unwrap();
        assert!(request.url().starts_with("/json/stations/search?"));
        assert!(request.url().contains(&format!("name={name}")));
        request
    };
    let respond = |req: tiny_http::Request, title: &str| {
        let body = serde_json::json!([{"stationuuid": title, "name": title, "url": "http://127.0.0.1:9/audio"}]);
        req.respond(tiny_http::Response::from_string(body.to_string()))
            .unwrap();
    };
    let old = search("previous");
    respond(search("latest"), "Latest response");
    let title = || {
        find_widget::<gtk::Label>(list, "lx-row-title")
            .unwrap()
            .text()
    };
    settle();
    assert_eq!(title(), "Latest response");
    respond(old, "Late response");
    emit(UiWake::Data);
    settle();
    assert_eq!(title(), "Latest response");
    let cancelled = search("cancelled");
    button_with_label(page, "清除").unwrap().emit_clicked();
    settle();
    respond(cancelled, "Cancelled response");
    settle();
    assert_eq!(scope.selected(), 0);
    assert_eq!(title(), "四川交通广播");
    assert!(mirror
        .recv_timeout(Duration::from_millis(100))
        .unwrap()
        .is_none());

    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let mut custom = Vec::new();
    for i in 0..12 {
        custom.push(
            state
                .radio
                .add_custom_station(&CustomStationInput {
                    name: format!("Fixture {i}"),
                    url: format!("http://{}/stream/{i}", server.server_addr()),
                    favicon: format!("http://{}/icon/{i}", server.server_addr()),
                    ..Default::default()
                })
                .unwrap(),
        );
    }
    button_with_label(page, "我的收藏").unwrap().emit_clicked();
    for _ in 0..20 {
        settle();
        if model.n_items() == 12 {
            break;
        }
    }
    assert_eq!(model.n_items(), 12);
    let mut icons = std::collections::HashSet::new();
    let mut batch_sizes = Vec::new();
    for _ in 0..9 {
        let mut batch = 0;
        while let Some(req) = server.recv_timeout(Duration::from_millis(100)).unwrap() {
            assert!(req.url().starts_with("/icon/"));
            assert!(icons.insert(req.url().to_owned()));
            req.respond(tiny_http::Response::empty(404)).unwrap();
            batch += 1;
        }
        batch_sizes.push(batch);
        settle();
        if icons.len() == 12 {
            break;
        }
    }
    let snapshot = state.radio.is_favorite(&custom[0].uuid);
    eprintln!("radio model changes: stable={stable}, early={early}, filtered={filtered}, explicit={explicit}; icon batches={batch_sizes:?}, favorite={snapshot}");
    assert_eq!((stable, early, filtered, explicit), (0, 0, 2, 2));
    assert_eq!(icons.len(), 12);
    assert!(batch_sizes.into_iter().all(|n| n <= 2));
    assert!(snapshot);
    // Navigation drops the old inbox, not the URL failure backoff.
    state.goto_page(Page::List);
    settle();
    state.goto_page(Page::Radio);
    settle();
    emit(UiWake::Data);
    settle();
    assert_eq!(model.n_items(), 12);
    assert!(server
        .recv_timeout(Duration::from_millis(200))
        .unwrap()
        .is_none());
    state.radio.toggle_favorite(&custom[0]).unwrap();
    settle();
    assert_eq!(model.n_items(), 11);
    state.radio.toggle_favorite(&custom[0]).unwrap();
    state.radio.remove_custom_station(&custom[0].uuid).unwrap();
    assert!(!state.radio.is_favorite(&custom[0].uuid));
    button_with_label(page, "推荐电台").unwrap().emit_clicked();
    settle();
}

fn verify_live_status(
    state: &Arc<AppState>,
    detail: &gtk::Widget,
    accept_live: impl Fn() -> lx_music_gtk::player::stream::LiveAudioSource,
) {
    use std::io::Write;
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    state.player.play_radio(
        lx_music_gtk::radio::RadioStation {
            uuid: "live-fixture".into(),
            name: "Local fixture".into(),
            url: format!("http://{}/icy.wav", server.server_addr()),
            ..Default::default()
        },
        Vec::new(),
    );
    let mut out = server
        .recv_timeout(Duration::from_secs(3))
        .unwrap()
        .unwrap()
        .into_writer();
    let status = || {
        find_widget::<gtk::Label>(detail, "lx-state-title")
            .unwrap()
            .text()
    };
    let subtitle = || {
        find_widget::<gtk::Label>(detail, "lx-detail-sub")
            .unwrap()
            .text()
    };
    settle();
    assert_eq!(status(), "正在连接直播");
    // Large mono WAV, sent in two controlled bursts with one title per burst.
    // Keep the socket open so a real underrun occurs rather than a reconnect.
    out.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nicy-metaint: 16384\r\nConnection: close\r\n\r\n").unwrap();
    let mut audio = b"RIFF\x24\x00\x10\x00WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\0\0\x10\0".to_vec();
    audio.resize(16384, 0);
    let mut send = |bytes: &[u8], title: &str| {
        out.write_all(bytes).unwrap();
        let mut metadata = format!("StreamTitle='{title}';").into_bytes();
        metadata.resize(32, 0);
        out.write_all(&[2]).unwrap();
        out.write_all(&metadata).unwrap();
        out.write_all(&[0; 16384]).unwrap();
        out.write_all(&[0]).unwrap();
        out.flush().unwrap();
    };
    send(&audio, "First song");
    let mut source = accept_live();
    settle();
    assert_eq!(status(), "正在收听直播");
    assert_eq!(subtitle(), "First song");
    assert_eq!(source.by_ref().take(20000).count(), 20000);
    settle();
    assert!(state.player.is_buffering());
    assert_eq!(status(), "正在缓冲直播");
    send(&[0; 16384], "Second song");
    for _ in 0..10 {
        settle();
        if subtitle() == "Second song" {
            break;
        }
    }
    assert_eq!(subtitle(), "Second song");
    assert!(source.next().is_some());
    settle();
    assert!(!state.player.is_buffering());
    assert_eq!(status(), "正在收听直播");
    state.player.stop();
    assert!(source.next().is_none());
    settle();
    assert_eq!(status(), "收听已停止");
}
