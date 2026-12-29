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
    if widget.has_css_class(class) || widget.widget_name().as_str() == class {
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
        .expect("interface should have a painted frame");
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

#[cfg(target_os = "windows")]
#[allow(dead_code)]
#[path = "../src/ui/native_window.rs"]
mod native_window;

#[track_caller]
fn wait_for(check: impl Fn() -> bool) {
    for _ in 0..60 {
        if check() {
            return;
        }
        settle();
    }
    assert!(check(), "UI did not reach expected state");
}

fn resize(window: &gtk::ApplicationWindow, width: i32) {
    window.set_default_size(width, 760);
    #[cfg(target_os = "windows")]
    native_window::resize_client(window, width, 760);
    settle();
    settle();
}

fn fixture_response(url: &str) -> serde_json::Value {
    use serde_json::json;
    if url.contains("/rank/song") {
        return json!({"errcode":0,"data":{"info":(0..12).map(|i| json!({
            "hash":format!("rank-{i}"),"filename":format!("林间电台 - 榜单歌曲 {i}"),
            "duration":239,"album_name":"暮色来信"
        })).collect::<Vec<_>>()}});
    }
    if url.contains("getTagList") {
        return json!({"code":200,"data":[]});
    }
    if url.contains("getRcmTagList") {
        return json!({"code":200,"data":[{"data":[{"id":"101","digest":"10000","name":"酷我爵士"}]}]});
    }
    if url.contains("getSpecial") {
        return json!({"status":1,"data":{"hotTag":{"data":{"jazz":{"special_id":"202","special_name":"酷狗爵士"}}}}});
    }
    if url.contains("specialList") {
        return json!({"status":1,"data":{"info":[{"specialid":"42","specialname":"酷狗 · 山海之间","nickname":"编辑精选","songcount":8}]}});
    }
    if url.contains("pl.svc") {
        if url.contains("pid=99&pn=0") {
            // A full source page can contain no playable/parseable rows.
            return json!({"result":"ok", "musiclist":vec![json!({}); 100]});
        }
        let next = url.contains("pn=1");
        let rows: Vec<_> = (0..if next {5} else {100}).map(|i| json!({"MUSICRID":format!("MUSIC_{}",i+if next {100} else {0}),"SONGNAME":format!("雾岛来信 {i}"),"ARTIST":"林间电台","ALBUM":"暮色来信","DURATION":"239"})).collect();
        return json!({"result":"ok","musiclist":rows});
    }
    if url.contains("getRcmPlayList") || url.contains("getTagPlayList") {
        let names = [
            "雾里有回声",
            "海边的旧磁带",
            "森林慢行",
            "午夜蓝调",
            "落日放映室",
            "凌晨的电波",
        ];
        let rows:Vec<_> = names.iter().enumerate().map(|(i,name)| json!({"id":format!("{}",i+1),"name":name,"uname":"编辑精选","total":105,"listencnt":12800})).collect();
        return json!({"code":200,"data":{"data":rows}});
    }
    json!({"status":1,"data":{"info":[]}})
}

#[test]
fn multi_source_discovery_detail_and_responsive_shell() {
    use lx_music_gtk::core::models::{MusicInfo, SettingTab, Source, LIST_DEFAULT};
    use std::sync::atomic::{AtomicBool, Ordering};
    if gtk::init().is_err() {
        assert!(std::env::var_os("CI").is_none(), "GTK tests need a display");
        return;
    }
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let address = server.server_addr().to_ip().unwrap();
    let stopped = Arc::new(AtomicBool::new(false));
    let done = stopped.clone();
    let requests = Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));
    let recorded = requests.clone();
    let worker = std::thread::spawn(move || {
        while !done.load(Ordering::Relaxed) {
            if let Ok(Some(request)) = server.recv_timeout(Duration::from_millis(100)) {
                let url = request.url().to_string();
                recorded.lock().push(url.clone());
                eprintln!("fixture request: {url}");
                let response = fixture_response(&url);
                // Deliberately complete a previous provider's filtered result late.
                if url.contains("getTagPlayList") {
                    std::thread::sleep(Duration::from_millis(350));
                }
                let _ = request.respond(tiny_http::Response::from_string(response.to_string()));
            }
        }
    });
    let directory = std::env::temp_dir().join(format!("lx-interface-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&directory).unwrap();
    let db = Arc::new(Db::open(directory.join("test.sqlite")).unwrap());
    let settings = Arc::new(RuntimeSettings::new(Settings {
        is_agree_pact: true,
        tray_enable: false,
        hotkey_global_enable: false,
        last_songlist_source: "kw".into(),
        last_leaderboard_source: "local".into(),
        last_search_source: "local".into(),
        proxy_enable: true,
        proxy_host: "127.0.0.1".into(),
        proxy_port: address.port().to_string(),
        ..Settings::default()
    }));
    let sources = Arc::new(SourceHub::with_registry(
        db.clone(),
        settings.clone(),
        UserApiRegistry::new(directory.join("apis.json"), directory.join("scripts")),
    ));
    let player = Player::new(db.clone(), sources.clone(), settings.clone()).unwrap();
    let state = AppState::from_components(
        db,
        settings,
        sources,
        player,
        SettingsFile::new(directory.join("settings.json")),
    );
    state.goto_page(Page::SongList);
    let app = gtk::Application::builder()
        .application_id("io.github.lxmusic.InterfaceTest")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(None::<&gio::Cancellable>).unwrap();
    let fixture = Fixture {
        window: ui::build(&app, state.clone()),
        state: state.clone(),
        directory,
    };
    let window = &fixture.window;
    resize(window, 1280);
    let feature = find_widget::<gtk::Label>(window, "lx-hero-title").unwrap();
    wait_for(|| feature.text() == "雾里有回声");
    let hint = find_widget::<gtk::Button>(window, "lx-playback-hint").unwrap();
    assert!(hint.is_mapped() && hint.label().unwrap().contains("尚未启用"));
    state
        .sources
        .set_endpoint("https://example.invalid/discovery")
        .unwrap();
    wait_for(|| {
        hint.label()
            .is_some_and(|label| label.contains("HTTP 音源"))
    });
    state.sources.set_endpoint("").unwrap();
    wait_for(|| hint.label().is_some_and(|label| label.contains("尚未启用")));
    let sources = find_widget::<gtk::Box>(window, "lx-source-selector").unwrap();
    let source_model = sources.observe_children();
    assert_eq!(
        source_model.n_items(),
        5,
        "all online songlist providers stay accessible"
    );
    let kw = button_with_label(&sources, Source::Kw.short())
        .unwrap()
        .downcast::<gtk::ToggleButton>()
        .unwrap();
    let kg = button_with_label(&sources, Source::Kg.short())
        .unwrap()
        .downcast::<gtk::ToggleButton>()
        .unwrap();
    assert!(kw.is_active());
    capture_dialog(window.upcast_ref(), "discovery-wide");
    for (w, h) in [(980, 670), (820, 540)] {
        window.set_default_size(w, h);
        #[cfg(target_os = "windows")]
        native_window::resize_client(window, w, h);
        settle();
        settle();
        capture_dialog(window.upcast_ref(), &format!("discovery-{w}x{h}"));
        let cover = find_widget::<gtk::Box>(window, "lx-tile-cover-wrap").unwrap();
        let view = cover.ancestor(gtk::ScrolledWindow::static_type()).unwrap();
        let bounds = cover.compute_bounds(&view).unwrap();
        assert!(
            bounds.y() >= 0.0 && bounds.y() + bounds.height() <= view.height() as f32 + 1.0,
            "first cover at {w}x{h}: {bounds:?} in {}",
            view.height()
        );
    }
    resize(window, 1280);
    wait_for(|| button_with_label(window, "酷我爵士").is_some());
    button_with_label(window, "酷我爵士")
        .unwrap()
        .downcast::<gtk::ToggleButton>()
        .unwrap()
        .set_active(true);
    settle();
    kg.set_active(true);
    wait_for(|| feature.text() == "酷狗 · 山海之间");
    assert!(state.navigation.songlist_tag_id.lock().is_empty());
    assert_eq!(state.navigation.songlist_source.lock().as_str(), "kg");
    wait_for(|| button_with_label(window, "酷狗爵士").is_some());
    assert!(
        button_with_label(window, "酷我爵士").is_none(),
        "old source tags must be removed"
    );
    button_with_label(window, "打开歌单  →")
        .unwrap()
        .emit_clicked();
    wait_for(|| *state.navigation.page.lock() == Page::SongListDetail);
    assert_eq!(
        state
            .navigation
            .selected_songlist
            .lock()
            .as_ref()
            .unwrap()
            .source,
        Source::Kg
    );
    button_with_label(window, "← 返回").unwrap().emit_clicked();
    settle();
    assert!(kg.is_active());
    kw.set_active(true);
    wait_for(|| feature.text() == "雾里有回声");
    button_with_label(window, "打开歌单  →")
        .unwrap()
        .emit_clicked();
    let rows = || {
        find_widget::<gtk::Stack>(window, "lx-content")
            .unwrap()
            .visible_child()
            .and_then(|page| find_widget::<gtk::ListView>(&page, "lx-music-list"))
            .and_then(|view| view.model())
            .map(|model| model.n_items())
            .unwrap_or(0)
    };
    wait_for(|| rows() == 100);
    capture_dialog(window.upcast_ref(), "playlist-detail");
    assert!(!requests
        .lock()
        .iter()
        .any(|url| url.contains("pid=1") && url.contains("pn=1")));
    button_with_label(window, "继续加载")
        .unwrap()
        .emit_clicked();
    wait_for(|| button_with_label(window, "播放已加载 (105)").is_some());
    assert_eq!(
        rows(),
        100,
        "explicit continuation must preserve the visible page"
    );
    assert!(!button_with_label(window, "继续加载")
        .unwrap()
        .is_sensitive());
    button_with_label(window, "播放已加载 (105)")
        .unwrap()
        .emit_clicked();
    wait_for(|| state.player.queue_len() == 105 && state.player.status().contains("尚未启用"));
    assert_eq!(state.player.index(), 0);
    state.player.stop();
    button_with_label(window, "下一页").unwrap().emit_clicked();
    wait_for(|| rows() == 5);
    assert!(!button_with_label(window, "下一页").unwrap().is_sensitive());
    assert!(requests
        .lock()
        .iter()
        .any(|url| url.contains("pid=1") && url.contains("pn=1")));
    state
        .navigation
        .selected_songlist
        .lock()
        .as_mut()
        .unwrap()
        .id = "digest-8__99".into();
    button_with_label(window, "上一页").unwrap().emit_clicked();
    wait_for(|| button_with_label(window, "播放已加载 (0)").is_some());
    assert_eq!(rows(), 0);
    button_with_label(window, "继续加载")
        .unwrap()
        .emit_clicked();
    wait_for(|| button_with_label(window, "播放已加载 (5)").is_some());
    let play = button_with_label(window, "播放已加载 (5)").unwrap();
    assert!(play.is_sensitive());
    play.emit_clicked();
    wait_for(|| state.player.queue_len() == 5);
    state.player.stop();
    let songs: Vec<_> = (0..32)
        .map(|i| MusicInfo {
            id: format!("fixture-{i}"),
            name: format!("长歌名 · 山海之间 {i}"),
            singer: "林间电台".into(),
            album: "暮色来信".into(),
            source: Source::Local,
            ..Default::default()
        })
        .collect();
    state.db.add_musics(LIST_DEFAULT, &songs, false).unwrap();
    *state.navigation.current_list_id.lock() = LIST_DEFAULT.into();
    for width in [1280, 980, 820, 1280] {
        state.goto_page(Page::List);
        resize(window, width);
        let sidebar = find_widget::<gtk::Box>(window, "lx-sidebar").unwrap();
        assert_eq!(
            window.has_css_class("lx-compact"),
            width < 1040,
            "width {} actual {}",
            width,
            window.width()
        );
        assert!(if width < 1040 {
            sidebar.width() <= 70
        } else {
            sidebar.width() >= 180
        });
        let visible = find_widget::<gtk::Stack>(window, "lx-content")
            .unwrap()
            .visible_child()
            .unwrap();
        let row = find_widget::<gtk::Box>(&visible, "lx-row").unwrap();
        let actions = find_widget::<gtk::Box>(&row, "lx-row-actions").unwrap();
        let bounds = actions.compute_bounds(window).unwrap();
        assert!(
            bounds.x() + bounds.width() <= window.width() as f32,
            "row actions outside {width}px window: {bounds:?}"
        );
        capture_dialog(window.upcast_ref(), &format!("library-{width}"));
    }
    // Opening the queue must not squeeze or enlarge the main window.
    for song in songs.iter().take(3) {
        state.player.enqueue_later(song.clone(), false).unwrap();
    }
    let before = (window.width(), window.height());
    let queue = find_widget::<gtk::Box>(window, "lx-queue-drawer").unwrap();
    let reveal = queue.parent().and_downcast::<gtk::Revealer>().unwrap();
    let queue_toggle = find_widget::<gtk::Button>(window, "later-queue").unwrap();
    queue_toggle.emit_clicked();
    settle();
    settle();
    assert!(reveal.reveals_child());
    assert_eq!(before, (window.width(), window.height()));
    capture_dialog(window.upcast_ref(), "queue-overlay");
    resize(window, 820);
    let mut violations = Vec::new();
    assert_controls_fit(queue.upcast_ref(), window, "queue at 820", &mut violations);
    assert!(violations.is_empty(), "{}", violations.join("\n"));
    capture_dialog(window.upcast_ref(), "queue-820");
    queue_toggle.emit_clicked();
    state.player.clear_later();
    resize(window, 1280);
    settle();
    for (tab, name) in [
        (SettingTab::Basic, "settings"),
        (SettingTab::SoundEffect, "effects"),
        (SettingTab::DesktopLyric, "desktop-lyrics"),
        (SettingTab::Network, "network"),
    ] {
        *state.navigation.setting_tab.lock() = tab;
        state.goto_page(Page::Setting);
        settle();
        capture_dialog(window.upcast_ref(), name);
    }
    for (page, name) in [
        (Page::Search, "search"),
        (Page::Leaderboard, "board"),
        (Page::Download, "download"),
        (Page::PlayDetail, "playing"),
    ] {
        state.goto_page(page);
        settle();
        capture_dialog(window.upcast_ref(), name);
    }
    state.goto_page(Page::SongList);
    settle();
    ui::theme::apply_from_settings(&Settings {
        theme_id: "tianqing_dark".into(),
        ..state.settings.read().clone()
    });
    settle();
    capture_dialog(window.upcast_ref(), "discovery-dark");
    verify_all_modules(window, &state);
    verify_source_status(window, &state);
    window.close();
    stopped.store(true, Ordering::Relaxed);
    worker.join().unwrap();
}

fn verify_all_modules(window: &gtk::ApplicationWindow, state: &Arc<AppState>) {
    let mut violations = Vec::new();
    state.goto_page(Page::Leaderboard);
    settle();
    let board_page = find_widget::<gtk::Stack>(window, "lx-content")
        .unwrap()
        .visible_child()
        .unwrap();
    let platforms = find_widget::<gtk::Box>(&board_page, "lx-board-sources").unwrap();
    assert_eq!(platforms.observe_children().n_items(), 5);
    button_with_label(&platforms, "酷狗")
        .unwrap()
        .downcast::<gtk::ToggleButton>()
        .unwrap()
        .set_active(true);
    wait_for(|| {
        find_widget::<gtk::ListView>(&board_page, "lx-music-list")
            .and_then(|list| list.model())
            .is_some_and(|model| model.n_items() == 12)
    });
    assert!(button_with_label(&board_page, "播放全部")
        .unwrap()
        .is_sensitive());
    use lx_music_gtk::core::models::{
        DownloadStatus, DownloadTask, MusicInfo, Quality, SettingTab,
    };
    for (index, status) in [
        DownloadStatus::Completed,
        DownloadStatus::Run,
        DownloadStatus::Pause,
        DownloadStatus::Error,
        DownloadStatus::Waiting,
    ]
    .into_iter()
    .enumerate()
    {
        state
            .db
            .save_download(&DownloadTask {
                id: format!("ui-download-{index}"),
                music: MusicInfo {
                    id: format!("download-{index}"),
                    name: format!("山海之间 · 很长的歌曲名称用于检查窗口缩窄时的显示 {index}"),
                    singer: "林间电台与城市音乐人".into(),
                    album: "午夜来信".into(),
                    ..Default::default()
                },
                status,
                status_text: "测试下载任务".into(),
                downloaded: 4_194_304,
                total: 8_388_608,
                quality: Quality::Q128k,
                save_path: "unused-test-path".into(),
            })
            .unwrap();
    }
    for theme in ["tianqing", "tianqing_dark"] {
        ui::theme::apply_from_settings(&Settings {
            theme_id: theme.into(),
            ..state.settings.read().clone()
        });
        for width in [820, 980, 1280] {
            resize(window, width);
            for page in [
                Page::SongList,
                Page::Search,
                Page::List,
                Page::Leaderboard,
                Page::Radio,
                Page::Download,
                Page::PlayDetail,
            ] {
                state.goto_page(page);
                settle();
                settle();
                if window.width() != width {
                    violations.push(format!("{page:?} at {width} grew to {}", window.width()));
                }
                let visible = find_widget::<gtk::Stack>(window, "lx-content")
                    .unwrap()
                    .visible_child()
                    .unwrap();
                assert_controls_fit(
                    &visible,
                    window,
                    &format!("{page:?} at {width}"),
                    &mut violations,
                );
                capture_dialog(
                    window.upcast_ref(),
                    &format!("module-{page:?}-{width}-{theme}"),
                );
            }
        }
        for width in [820, 1280] {
            resize(window, width);
            for (tab, _) in SettingTab::all() {
                *state.navigation.setting_tab.lock() = *tab;
                state.goto_page(Page::Setting);
                settle();
                if window.width() != width {
                    violations.push(format!("{tab:?} at {width} grew to {}", window.width()));
                }
                let visible = find_widget::<gtk::Stack>(window, "lx-content")
                    .unwrap()
                    .visible_child()
                    .unwrap();
                let dropdown =
                    find_widget::<gtk::DropDown>(&visible, "lx-setting-compact-nav").unwrap();
                assert_eq!(dropdown.is_visible(), width < 1040);
                assert_controls_fit(
                    &visible,
                    window,
                    &format!("{tab:?} at {width}"),
                    &mut violations,
                );
                capture_dialog(
                    window.upcast_ref(),
                    &format!("settings-{tab:?}-{width}-{theme}"),
                );
            }
        }
    }
    state.goto_page(Page::Download);
    settle();
    let visible = find_widget::<gtk::Stack>(window, "lx-content")
        .unwrap()
        .visible_child()
        .unwrap();
    button_with_label(&visible, "已完成")
        .unwrap()
        .emit_clicked();
    settle();
    settle();
    let progress = find_widget::<gtk::ProgressBar>(&visible, "lx-download-progress").unwrap();
    assert_eq!(progress.fraction(), 1.0);
    button_with_label(&visible, "正在下载")
        .unwrap()
        .emit_clicked();
    settle();
    settle();
    let progress = find_widget::<gtk::ProgressBar>(&visible, "lx-download-progress").unwrap();
    assert_eq!(progress.fraction(), 0.5);
    assert!(
        violations.is_empty(),
        "Layout violations:\n{}",
        violations.join("\n")
    );
}

fn assert_controls_fit(
    root: &gtk::Widget,
    window: &gtk::ApplicationWindow,
    context: &str,
    violations: &mut Vec<String>,
) {
    if !root.is_mapped() {
        return;
    }
    if root.is::<gtk::Button>()
        || root.is::<gtk::Entry>()
        || root.is::<gtk::DropDown>()
        || root.is::<gtk::Switch>()
    {
        if let Some(bounds) = root.compute_bounds(window) {
            if bounds.x() < -1.0 || bounds.x() + bounds.width() > window.width() as f32 + 1.0 {
                violations.push(format!(
                    "{context}: {} {:?} outside window: {bounds:?}",
                    root.type_().name(),
                    root.css_classes()
                ));
            }
        }
        return;
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        assert_controls_fit(&widget, window, context, violations);
        child = widget.next_sibling();
    }
}

// Pause the real loader at its loading event. Opening settings in this interval
// must not leave the status stuck or cause a rebuild when loading finishes.
fn verify_source_status(window: &gtk::ApplicationWindow, state: &Arc<AppState>) {
    use lx_music_gtk::core::models::SettingTab;
    let api = state.sources.import_user_api(r#"/** @name ui-fixture */
        const { EVENT_NAMES, on, send } = lx;
        on(EVENT_NAMES.request, () => Promise.resolve('https://example.invalid/audio'));
        send(EVENT_NAMES.inited, {status:true, sources:{kw:{type:'music', actions:['musicUrl'], qualitys:['128k']}}});"#, Some("fixture.js")).unwrap();
    state.sources.activate_user_api("").unwrap();
    state.db.try_set_kv("api_source", &api.id).unwrap();
    let (resume, gate) = crossbeam_channel::bounded(1);
    let pause = state.sources.subscribe_js_status(move |status| {
        if status.loading {
            gate.recv_timeout(Duration::from_secs(10)).unwrap();
        }
    });
    let hub = state.sources.clone();
    let worker = std::thread::spawn(move || hub.init_user_api());
    wait_for(|| state.sources.js_status().loading);
    *state.navigation.setting_tab.lock() = SettingTab::Source;
    state.goto_page(Page::Setting);
    let status = || {
        find_widget::<gtk::Label>(window, "lx-js-status")
            .unwrap()
            .text()
    };
    wait_for(|| find_widget::<gtk::Entry>(window, "lx-source-import").is_some());
    assert!(status().contains("正在加载"));
    let entry = find_widget::<gtk::Entry>(window, "lx-source-import").unwrap();
    entry.set_text("尚未保存");
    assert!(entry.grab_focus());
    let focus = GtkWindowExt::focus(window).unwrap();
    let check = |expected: &str| {
        // The loader notifies from a worker. Its GTK idle callback can run
        // after the first frame, especially during layout or a resize.
        wait_for(|| status().contains(expected));
        assert_eq!(
            find_widget::<gtk::Entry>(window, "lx-source-import").unwrap(),
            entry
        );
        assert_eq!(entry.text(), "尚未保存");
        assert_eq!(GtkWindowExt::focus(window).as_ref(), Some(&focus));
    };
    resume.send(()).unwrap();
    worker.join().unwrap().unwrap();
    drop(pause);
    check("已就绪");
    state.sources.activate_user_api("").unwrap();
    check("JS 音源未启用");
    std::fs::remove_file(api.script_path.unwrap()).unwrap();
    state.db.try_set_kv("api_source", &api.id).unwrap();
    assert!(state.sources.init_user_api().is_err());
    check("加载失败");
    state.remove_user_api(&api.id).unwrap();
    check("JS 音源未启用");
    wait_for(|| find_widget::<gtk::Box>(window, "lx-setting-source-row").is_none());
}
