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

struct TestDirectory(PathBuf);

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct TestWindow {
    window: gtk::ApplicationWindow,
    state: Arc<AppState>,
}

impl Drop for TestWindow {
    fn drop(&mut self) {
        self.window.destroy();
        ui::shutdown();
        self.state.player.shutdown();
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

fn controllers<T: IsA<glib::Object> + IsA<gtk::EventController> + glib::object::IsClass>(
    widget: &impl IsA<gtk::Widget>,
) -> Vec<T> {
    let model = widget.observe_controllers();
    (0..model.n_items())
        .filter_map(|index| model.item(index).and_downcast::<T>())
        .collect()
}

fn settle() {
    let main_loop = glib::MainLoop::new(None, false);
    let finished = main_loop.clone();
    glib::timeout_add_local_once(Duration::from_millis(300), move || finished.quit());
    main_loop.run();
}

fn press_on(window: &gtk::ApplicationWindow, target: &impl IsA<gtk::Widget>) {
    let bounds = target.compute_bounds(window).unwrap();
    let click_x = f64::from(bounds.x() + bounds.width() / 2.0);
    let click_y = f64::from(bounds.y() + bounds.height() / 2.0);
    for click in controllers::<gtk::GestureClick>(window) {
        if click.propagation_phase() == gtk::PropagationPhase::Capture {
            click.emit_by_name::<()>("pressed", &[&1i32, &click_x, &click_y]);
        }
    }
}

#[test]
fn toolbar_suggestions_preserve_input_and_dismissal() {
    if gtk::init().is_err() {
        assert!(std::env::var_os("CI").is_none(), "GTK tests need a display");
        eprintln!("skipping GTK input test: no display");
        return;
    }
    let directory = TestDirectory(
        std::env::temp_dir().join(format!("lx-search-input-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir_all(&directory.0).unwrap();
    let db = Arc::new(Db::open(directory.0.join("test.sqlite")).unwrap());
    db.add_history("晴天");
    let settings = Arc::new(RuntimeSettings::new(Settings {
        is_agree_pact: true,
        last_search_source: "local".into(),
        last_songlist_source: "local".into(),
        ..Settings::default()
    }));
    let sources = Arc::new(SourceHub::with_registry(
        db.clone(),
        settings.clone(),
        UserApiRegistry::new(directory.0.join("apis.json"), directory.0.join("scripts")),
    ));
    let player = Player::new(db.clone(), sources.clone(), settings.clone()).unwrap();
    let state = AppState::from_components(
        db,
        settings,
        sources,
        player,
        SettingsFile::new(directory.0.join("settings.json")),
    );
    let app = gtk::Application::builder()
        .application_id("io.github.lxmusic.SearchInputTest")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(None::<&gio::Cancellable>).unwrap();
    let fixture = TestWindow {
        window: ui::build(&app, state.clone()),
        state: state.clone(),
    };
    settle();
    let entry = find_widget::<gtk::Entry>(&fixture.window, "lx-search-field").unwrap();
    let popover = find_widget::<gtk::Popover>(&entry, "lx-suggest-pop").unwrap();
    let text = entry.delegate().and_downcast::<gtk::Text>().unwrap();
    let keys = controllers::<gtk::EventControllerKey>(&entry)
        .into_iter()
        .next()
        .unwrap();
    let mut failures = Vec::new();

    assert!(entry.grab_focus());
    entry.set_text("晴");
    keys.emit_by_name::<bool>(
        "key-pressed",
        &[
            &gtk::gdk::Key::Escape,
            &0u32,
            &gtk::gdk::ModifierType::empty(),
        ],
    );
    settle();
    if popover.is_visible() {
        failures.push("Escape before the debounce expires must cancel pending suggestions");
    }

    entry.set_text("");
    entry.set_text("晴");
    settle();
    assert!(popover.is_visible());
    assert!(text.has_focus(), "suggestions must not steal entry focus");
    assert!(keys.emit_by_name::<bool>(
        "key-pressed",
        &[
            &gtk::gdk::Key::Escape,
            &0u32,
            &gtk::gdk::ModifierType::empty()
        ],
    ));
    settle();
    assert!(!popover.is_visible());
    assert!(text.has_focus());

    entry.set_text("");
    entry.set_text("晴");
    settle();
    assert!(popover.is_visible());
    press_on(&fixture.window, &entry);
    settle();
    assert!(
        popover.is_visible(),
        "clicking the entry must preserve suggestions"
    );
    let title = find_widget::<gtk::Label>(&fixture.window, "lx-page-title").unwrap();
    press_on(&fixture.window, &title);
    settle();
    if popover.is_visible() {
        failures.push("clicking outside on a non-focusable label must dismiss suggestions");
    }
    entry.set_text("晴天");
    press_on(&fixture.window, &title);
    settle();
    assert!(
        !popover.is_visible(),
        "clicking outside must cancel pending suggestions"
    );

    entry.set_text("");
    text.emit_by_name::<()>("preedit-changed", &[&"qing"]);
    settle();
    assert!(
        !popover.is_visible(),
        "pending history must stop during preedit"
    );
    assert!(text.has_focus());
    assert!(entry.text().is_empty());
    text.emit_by_name::<()>("preedit-changed", &[&""]);
    let im_context = controllers::<gtk::EventControllerKey>(&text)
        .into_iter()
        .find_map(|controller| controller.im_context())
        .unwrap();
    im_context.emit_by_name::<()>("commit", &[&"晴天"]);
    settle();
    assert_eq!(entry.text(), "晴天");
    assert!(popover.is_visible());
    assert!(text.has_focus());

    entry.set_text("晴");
    entry.emit_activate();
    settle();
    assert_eq!(state.navigation.search_text.lock().as_str(), "晴");
    assert!(
        !popover.is_visible(),
        "submission must cancel pending history"
    );

    entry.set_text("晴天");
    let clear = find_widget::<gtk::Button>(&fixture.window, "lx-search-clear").unwrap();
    assert!(clear.grab_focus());
    settle();
    assert!(
        !popover.is_visible(),
        "history must stay closed after focus leaves"
    );

    state.goto_page(Page::SongList);
    settle();
    assert!(entry.grab_focus());
    entry.set_text("天");
    settle();
    assert!(popover.is_visible());
    assert!(text.has_focus());
    let suggestion = find_widget::<gtk::Button>(&popover, "lx-suggest-row").unwrap();
    assert!(suggestion.grab_focus());
    suggestion.emit_clicked();
    settle();
    assert_eq!(*state.navigation.page.lock(), Page::Search);
    assert_eq!(state.navigation.search_text.lock().as_str(), "晴天");
    assert_eq!(entry.text(), "晴天");
    assert!(!popover.is_visible());
    if !text.has_focus() {
        failures.push("activating a keyboard-focused suggestion must restore entry focus");
    }

    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
