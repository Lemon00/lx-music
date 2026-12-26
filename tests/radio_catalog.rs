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
    let player = Player::new(db.clone(), sources.clone(), settings.clone()).unwrap();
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
    assert_radio_catalog_navigation(&fixture.window, &fixture.state);
}

fn assert_radio_catalog_navigation(window: &gtk::ApplicationWindow, state: &Arc<AppState>) {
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
    capture_dialog(window.upcast_ref(), "radio-catalog-comprehensive");
    // A stopped stream keeps its channel context in the playback detail page.
    // The fixture has no stream URL, so this does not open a network stream.
    state.player.play_radio_index(vec![stations[0].clone()], 0);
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
    let favorite = find_widget::<gtk::Button>(&detail, "lx-dock-fav").unwrap();
    let was_favorite = state.radio.is_favorite("catalog-cnr");
    favorite.emit_clicked();
    settle();
    assert_eq!(state.radio.is_favorite("catalog-cnr"), !was_favorite);
    capture_dialog(window.upcast_ref(), "radio-playback-detail");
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
