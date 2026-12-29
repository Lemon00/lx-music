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

#[cfg(target_os = "windows")]
#[allow(dead_code)]
#[path = "../src/ui/native_window.rs"]
mod native_window;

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

fn wait_until(mut check: impl FnMut() -> bool, message: &str) {
    for _ in 0..20 {
        if check() {
            return;
        }
        settle();
    }
    panic!("{message}");
}

fn press_on(window: &gtk::ApplicationWindow, target: &impl IsA<gtk::Widget>) {
    // Resizing can queue a compact-header allocation after the ordinary settle.
    // Only synthesize a click once the target actually occupies the hit location.
    let target = target.as_ref();
    let (click_x, click_y) = (0..10)
        .find_map(|_| {
            settle();
            let bounds = target.compute_bounds(window)?;
            if !target.is_mapped() || bounds.width() <= 0.0 || bounds.height() <= 0.0 {
                return None;
            }
            let x = f64::from(bounds.x() + bounds.width() / 2.0);
            let y = f64::from(bounds.y() + bounds.height() / 2.0);
            window
                .pick(x, y, gtk::PickFlags::DEFAULT)
                .filter(|picked| picked == target || picked.is_ancestor(target))
                .map(|_| (x, y))
        })
        .expect("click target must be visible and hit-testable after layout settles");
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
    let filter = ui::local_audio_filter();
    let info = gio::FileInfo::new();
    for name in [
        "song.MP3",
        "song.FlAc",
        "song.WAV",
        "song.wave",
        "song.WaVe",
        "book.M4B",
    ] {
        info.set_display_name(name);
        assert!(filter.match_(&info), "{name}");
    }
    info.set_display_name("song.wav.txt");
    assert!(!filter.match_(&info));
    let directory = TestDirectory(
        std::env::temp_dir().join(format!("lx-search-input-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir_all(&directory.0).unwrap();
    let db = Arc::new(Db::open(directory.0.join("test.sqlite")).unwrap());
    db.save_search_history("晴天").unwrap();
    let settings = Arc::new(RuntimeSettings::new(Settings {
        is_agree_pact: true,
        last_search_source: "local".into(),
        last_songlist_source: "local".into(),
        last_leaderboard_source: "local".into(),
        last_leaderboard_id: String::new(),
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
    let mut fixture = TestWindow {
        window: ui::build(&app, state.clone()),
        state: state.clone(),
    };
    settle();
    find_widget::<gtk::Button>(&fixture.window, "lx-sidebar-library")
        .unwrap()
        .emit_clicked();
    settle();
    assert_eq!(
        *state.navigation.current_list_id.lock(),
        lx_music_gtk::core::models::LIST_LOCAL
    );
    assert!(
        find_widget::<gtk::Button>(&fixture.window, "lx-import-folder")
            .unwrap()
            .is_mapped()
    );
    assert!(
        find_widget::<gtk::Button>(&fixture.window, "lx-sidebar-library")
            .unwrap()
            .has_css_class("active")
    );
    let update = button_with_label(&fixture.window, "更新文件夹").unwrap();
    assert!(update.is_mapped());
    assert_local_actions_fit(&fixture.window, &state);
    update.emit_clicked();
    settle();
    let panel = gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|w| w.downcast::<gtk::Window>().ok())
        .find(|w| w.title().as_deref() == Some("命令与曲库工具"))
        .unwrap();
    let folder = find_widget::<gtk::Entry>(&panel, "lx-folder-input").unwrap();
    assert!(folder.is_mapped());
    let root = directory.0.join("empty");
    std::fs::create_dir(&root).unwrap();
    folder.set_text(root.to_str().unwrap());
    folder.emit_activate();
    let results = find_widget::<gtk::ListBox>(&panel, "lx-command-results").unwrap();
    wait_until(
        || {
            results.row_at_index(0).is_some_and(|row| {
                find_widget::<gtk::Label>(&row, "lx-command-row-title")
                    .is_some_and(|label| label.text().contains("记住此目录"))
            })
        },
        "folder preview did not load",
    );
    results.emit_by_name::<()>("row-activated", &[&results.row_at_index(0).unwrap()]);
    assert!(find_widget::<gtk::Box>(&panel, "lx-command-confirmation")
        .unwrap()
        .is_visible());
    panel.close();
    settle();
    assert!(state.db.music_folders().unwrap().is_empty());
    assert_library_split_resize(&fixture.window, &state);
    let entry = find_widget::<gtk::Entry>(&fixture.window, "lx-search-field").unwrap();
    let popover = find_widget::<gtk::Popover>(&entry, "lx-suggest-pop").unwrap();
    let text = entry.delegate().and_downcast::<gtk::Text>().unwrap();
    // The OS may activate another window during this test. GTK still records
    // which child owns focus, but has_focus() also requires an active toplevel.
    let entry_owns_focus = || text.is_focus() && (!fixture.window.is_active() || text.has_focus());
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
    assert!(
        entry_owns_focus(),
        "suggestions must not steal entry focus: active={}, root focus={:?}, text is_focus={}",
        fixture.window.is_active(),
        gtk::prelude::RootExt::focus(&fixture.window),
        text.is_focus()
    );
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
    assert!(entry_owns_focus());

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
    // The brand mark stays visible in both compact and wide headers.
    let title = find_widget::<gtk::Label>(&fixture.window, "lx-brand-mark").unwrap();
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
    assert!(entry_owns_focus());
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
    assert!(entry_owns_focus());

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
    assert!(entry_owns_focus());
    let suggestion = find_widget::<gtk::Button>(&popover, "lx-suggest-row").unwrap();
    assert!(suggestion.grab_focus());
    suggestion.emit_clicked();
    settle();
    assert_eq!(*state.navigation.page.lock(), Page::Search);
    assert_eq!(state.navigation.search_text.lock().as_str(), "晴天");
    assert_eq!(entry.text(), "晴天");
    assert!(!popover.is_visible());
    if !entry_owns_focus() {
        failures.push("activating a keyboard-focused suggestion must restore entry focus");
    }

    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert_song_columns(&fixture.window, &state);
    assert_detail_updates_after_lyric_edits(&fixture.window, &state);
    assert_player_modes(&fixture.window, &state);
    assert_command_palette_lifecycle(&fixture.window, &state);
    assert_download_progress(&fixture.window, &state);

    *state.navigation.setting_tab.lock() = lx_music_gtk::core::models::SettingTab::Basic;
    state.goto_page(Page::Setting);
    settle();
    button_with_label(&fixture.window, "较小")
        .unwrap()
        .emit_clicked();
    settle();
    settle();
    assert_eq!(
        (fixture.window.width(), fixture.window.height()),
        (900, 600)
    );
    let saved = state.settings_snapshot();
    assert_eq!((saved.window_width, saved.window_height), (900, 600));
    fixture.window.destroy();
    fixture.window = ui::build(&app, state.clone());
    settle();
    assert_eq!(
        (fixture.window.width(), fixture.window.height()),
        (900, 600)
    );
}

fn assert_download_progress(window: &gtk::ApplicationWindow, state: &Arc<AppState>) {
    use lx_music_gtk::core::models::{DownloadStatus, DownloadTask, MusicInfo, Quality};
    let task = DownloadTask {
        id: "test-progress".into(),
        music: MusicInfo {
            id: "song".into(),
            name: "进度测试".into(),
            ..Default::default()
        },
        status: DownloadStatus::Run,
        status_text: "下载中".into(),
        downloaded: 0,
        total: 100,
        quality: Quality::Wav,
        save_path: "test.wav".into(),
    };
    state.db.save_download(&task).unwrap();
    state.goto_page(Page::Download);
    let badge = find_widget::<gtk::Label>(window, "lx-nav-badge").unwrap();
    wait_until(|| badge.text() == "1", "pending count did not update");
    let bar = || find_widget::<gtk::ProgressBar>(window, "lx-download-progress");
    wait_until(|| bar().is_some(), "download row didn't bind");
    let original = bar().unwrap();
    assert_eq!(original.fraction(), 0.0);
    for bytes in [25, 50, 75] {
        state
            .db
            .try_set_download_progress(&task.id, bytes, 100)
            .unwrap();
    }
    wait_until(
        || original.fraction() == 0.75,
        "progress did not reach the bound row",
    );
    assert_eq!(bar().unwrap(), original);
    // An independent connection has no access to the window's event bus.
    let other = Db::open(state.db.path().to_owned()).unwrap();
    assert!(other.remove_download(&task.id).unwrap());
    wait_until(
        || bar().is_none() && badge.text() == "0",
        "peer removal was not reflected in the row and badge",
    );
}

fn assert_song_columns(window: &gtk::ApplicationWindow, state: &Arc<AppState>) {
    use lx_music_gtk::core::models::{MusicInfo, Source, LIST_DEFAULT};
    let songs: Vec<_> = (0..48)
        .map(|index| MusicInfo {
            id: format!("columns-{index}"),
            name: match index % 3 {
                0 => "排版 · 短歌名".into(),
                1 => "排版 · 很长的中文歌名 / A Long English Song Title".into(),
                _ => "排版 · 标准歌曲".into(),
            },
            singer: ["甲", "多位歌手 / A Very Long Artist Name", ""][index % 3].into(),
            album: ["专辑", "包含中文和 English 的很长专辑名称", ""][index % 3].into(),
            qualitys: match index % 3 {
                0 => vec![],
                1 => vec!["flac24bit".into()],
                _ => vec!["320k".into()],
            },
            duration_ms: [30_000, 234_000, 7_200_000][index % 3],
            interval: Some(["00:30", "03:54", "120:00"][index % 3].into()),
            source: Source::Local,
            ..Default::default()
        })
        .collect();
    state.db.add_musics(LIST_DEFAULT, &songs, false).unwrap();
    let original = state.settings.read().clone();
    *state.navigation.current_list_id.lock() = LIST_DEFAULT.into();
    *state.navigation.search_text.lock() = "排版".into();
    for page in [Page::List, Page::Search] {
        state.goto_page(page);
        settle();
        let stack = find_widget::<gtk::Stack>(window, "lx-content").unwrap();
        let page_widget = stack.visible_child().unwrap();
        let list = find_widget::<gtk::ListView>(&page_widget, "lx-music-list").unwrap();
        let scroll = list.parent().and_downcast::<gtk::ScrolledWindow>().unwrap();
        for _ in 0..20 {
            if find_widget::<gtk::Box>(&list, "lx-row").is_some() {
                break;
            }
            settle();
        }
        for (width, font_size, actions) in [(1280, 20, true), (1100, 26, false), (1440, 32, true)] {
            state.update_settings(|s| {
                s.font_size = font_size;
                s.list_action_buttons = actions;
            });
            window.set_default_size(width, 760);
            state.goto_page(page);
            settle();
            for bottom in [false, true] {
                let adjustment = scroll.vadjustment();
                adjustment.set_value(if bottom {
                    adjustment.upper() - adjustment.page_size()
                } else {
                    0.0
                });
                settle();
                let mut item = list.first_child();
                let mut checked = 0;
                while let Some(widget) = item {
                    item = widget.next_sibling();
                    let Some(row) = find_widget::<gtk::Box>(&widget, "lx-row") else {
                        continue;
                    };
                    let bounds = row.compute_bounds(&scroll).unwrap();
                    // Offscreen virtualized rows retain their previous allocation
                    // until GTK brings them back into view.
                    if !row.is_mapped()
                        || row.width() <= 0
                        || bounds.y() + bounds.height() <= 0.0
                        || bounds.y() >= scroll.height() as f32
                    {
                        continue;
                    }
                    for column in ["title", "artist", "album", "dur"] {
                        let Some(label) =
                            find_widget::<gtk::Label>(&row, &format!("lx-row-{column}"))
                        else {
                            continue;
                        };
                        let heading =
                            find_widget::<gtk::Label>(&page_widget, &format!("lx-head-{column}"))
                                .unwrap();
                        let expected = heading.compute_bounds(window).unwrap().x();
                        let actual = label.compute_bounds(window).unwrap().x();
                        assert!((expected - actual).abs() <= 1.0,
                        "{page:?}, {width}px, font {font_size}, row {checked}, {column}: heading {expected}, cell {actual}");
                    }
                    checked += 1;
                }
                assert!(checked >= 3, "exercise short, long and empty cells");
                if !bottom {
                    capture_dialog(
                        window.upcast_ref(),
                        &format!("columns-{page:?}-{font_size}"),
                    );
                }
            }
        }
    }
    state.update_settings(|s| {
        s.font_size = original.font_size;
        s.list_action_buttons = original.list_action_buttons;
    });
    window.set_default_size(original.window_width, original.window_height);
    settle();
}

fn assert_local_actions_fit(window: &gtk::ApplicationWindow, state: &Arc<AppState>) {
    let resize = |width, height| {
        window.set_default_size(width, height);
        #[cfg(target_os = "windows")]
        native_window::resize_client(window, width, height);
        wait_until(
            || window.width() == width && window.height() == height,
            "window did not resize for the playlist actions",
        );
        settle();
    };
    let original = state.settings.snapshot();
    let stack = find_widget::<gtk::Stack>(window, "lx-content").unwrap();
    let page = stack.visible_child().unwrap();
    let split = find_widget::<gtk::Paned>(&page, "lx-library-split").unwrap();
    let pane = split.end_child().unwrap();
    let initial_position = split.position();
    for (width, height, font_size, narrow_pane) in [
        (820, 540, 32, false),
        (820, 540, 32, true),
        (820, 540, 20, false),
        (1280, 760, 20, false),
    ] {
        state.update_settings(|s| s.font_size = font_size);
        resize(width, height);
        split.set_position(if narrow_pane {
            split.property::<i32>("max-position")
        } else {
            initial_position
        });
        settle();
        if narrow_pane {
            capture_dialog(window.upcast_ref(), "narrow-library");
        } else if width == 820 && font_size == 32 {
            capture_dialog(window.upcast_ref(), "compact-library");
        }
        let first_y = button_with_label(&page, "播放全部")
            .unwrap()
            .compute_bounds(&pane)
            .unwrap()
            .y();
        for name in [
            "播放全部",
            "导入歌曲",
            "导入文件夹",
            "更新文件夹",
            "筛选",
            "批量",
        ] {
            let button = button_with_label(&page, name).unwrap();
            let rect = button.compute_bounds(&pane).unwrap();
            let screen = button.compute_bounds(window).unwrap();
            if width == 1280 {
                assert_eq!(
                    rect.y(),
                    first_y,
                    "{name} should share a row with 播放全部 at {width}px, font {font_size}, pane {}px",
                    pane.width()
                );
            }
            assert!(
                button.is_mapped()
                    && rect.width() >= button.measure(gtk::Orientation::Horizontal, -1).0 as f32
                    && rect.height() > 0.0
                    && rect.x() >= 0.0
                    && rect.y() >= 0.0
                    && rect.x() + rect.width() <= pane.width() as f32
                    && rect.y() + rect.height() <= pane.height() as f32
                    && screen.x() + screen.width() <= window.width() as f32
                    && screen.y() + screen.height() <= window.height() as f32,
                "{name} at {width} font {font_size}: {screen:?} in window, {rect:?} in pane {}x{}",
                pane.width(),
                pane.height()
            );
        }
    }
    state.update_settings(|s| s.font_size = original.font_size);
    resize(original.window_width, original.window_height);
}

fn assert_library_split_resize(window: &gtk::ApplicationWindow, state: &Arc<AppState>) {
    use lx_music_gtk::core::models::Playlist;
    for index in 0..24 {
        state
            .db
            .add_list(&Playlist {
                id: format!("resize-fixture-{index}"),
                name: format!("阳光午后的音乐收藏 · {index:02}"),
                source: None,
                source_list_id: None,
                position: index + 50,
            })
            .unwrap();
    }
    let original = state.settings.read().clone();
    window.set_default_size(1280, 760);
    for page in [Page::List, Page::Leaderboard] {
        state.goto_page(page);
        settle();
        let stack = find_widget::<gtk::Stack>(window, "lx-content").unwrap();
        let page_widget = stack.visible_child().unwrap();
        let split = find_widget::<gtk::Paned>(&page_widget, "lx-library-split").unwrap();
        let rail = split.start_child().unwrap();
        let content = split.end_child().unwrap();
        let before = (rail.width(), content.width());
        let position = split.position();
        capture_dialog(window.upcast_ref(), &format!("library-{page:?}-before"));
        assert_splitter_hit_area(window, &split);
        split.set_position(position + 60);
        settle();
        assert!(
            rail.width() >= before.0 + 40,
            "{page:?}: moving the separator must widen the rail: before {before:?}, after {:?}, position {position} -> {}, limits {}..{}",
            (rail.width(), content.width()), split.position(),
            split.property::<i32>("min-position"), split.property::<i32>("max-position")
        );
        assert!(
            content.width() < before.1,
            "{page:?}: content must follow the divider"
        );
        assert!(
            content.width() >= 420,
            "{page:?}: song controls must remain accessible"
        );
        for theme in ["tianqing", "tianqing_dark"] {
            ui::theme::apply_from_settings(&Settings {
                theme_id: theme.into(),
                ..original.clone()
            });
            settle();
            capture_dialog(window.upcast_ref(), &format!("library-{page:?}-{theme}"));
        }
        ui::theme::apply_from_settings(&original);
        split.set_position(position);
        settle();
        assert!(
            (split.position() - position).abs() <= 2,
            "{page:?}: moving left must restore the width"
        );
        if page == Page::List {
            let scroll = rail
                .first_child()
                .unwrap()
                .next_sibling()
                .unwrap()
                .downcast::<gtk::ScrolledWindow>()
                .unwrap();
            let adjustment = scroll.vadjustment();
            assert!(
                adjustment.upper() > adjustment.page_size(),
                "many playlists must scroll inside the rail"
            );
            adjustment.set_value(adjustment.upper() - adjustment.page_size());
            settle();
            assert!(adjustment.value() > 0.0);
            capture_dialog(window.upcast_ref(), "library-scrolled");
        }
    }
    window.set_default_size(original.window_width, original.window_height);
    settle();
}

/// The visible handle must also be the pointer target, with room to grab it.
fn assert_splitter_hit_area(window: &gtk::ApplicationWindow, split: &gtk::Paned) {
    let mut child = split.first_child();
    let separator = loop {
        let widget = child.expect("paned must expose a separator");
        if widget.css_name() == "separator" {
            break widget;
        }
        child = widget.next_sibling();
    };
    let bounds = separator.compute_bounds(window).unwrap();
    assert!(
        bounds.width() >= 8.0,
        "separator needs a usable pointer hit area"
    );
    let target = window
        .pick(
            f64::from(bounds.x() + bounds.width() / 2.0),
            f64::from(bounds.y() + bounds.height() / 2.0),
            gtk::PickFlags::DEFAULT,
        )
        .unwrap();
    assert_eq!(
        target, separator,
        "nothing may cover the draggable separator"
    );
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

fn assert_player_modes(window: &gtk::ApplicationWindow, state: &Arc<AppState>) {
    state.goto_page(Page::PlayDetail);
    settle();
    capture_dialog(window.upcast_ref(), "detail-normal");
    let normal_size = (window.width(), window.height());
    let body = find_widget::<gtk::Box>(window, "lx-body").unwrap();
    let lyrics = find_widget::<gtk::ScrolledWindow>(window, "lx-detail-lyrics").unwrap();
    let lyric_bounds = lyrics.compute_bounds(window).unwrap();
    let lightweight = button_with_label(window, "轻量").unwrap();
    let mini = button_with_label(window, "迷你").unwrap();
    lightweight.emit_clicked();
    settle();
    capture_dialog(window.upcast_ref(), "detail-lightweight");
    assert!(state.policy().lightweight);
    assert!(body.is_mapped() && lyrics.is_mapped());
    assert_eq!(normal_size, (window.width(), window.height()));
    assert_eq!(lyric_bounds, lyrics.compute_bounds(window).unwrap());
    mini.emit_clicked();
    settle();
    capture_dialog(window.upcast_ref(), "detail-mini-lightweight");
    eprintln!("mini size: {} x {}", window.width(), window.height());
    assert!(!body.is_mapped());
    assert!(
        window.width() <= 640 && window.height() <= 220,
        "mini player must shrink to its controls, got {} x {}",
        window.width(),
        window.height()
    );
    let mini_size = (window.width(), window.height());
    let saved = state.settings_snapshot();
    assert_eq!((saved.window_width, saved.window_height), normal_size);
    lightweight.emit_clicked();
    settle();
    capture_dialog(window.upcast_ref(), "detail-mini-standard");
    assert!(!state.policy().lightweight);
    assert!(!body.is_mapped());
    assert_eq!(mini_size, (window.width(), window.height()));
    mini.emit_clicked();
    settle();
    capture_dialog(window.upcast_ref(), "detail-restored");
    assert!(body.is_mapped() && lyrics.is_mapped());
    assert!(window.is_resizable());
    assert_eq!(normal_size, (window.width(), window.height()));
    assert_eq!(*state.navigation.page.lock(), Page::PlayDetail);

    let menu = find_widget::<gtk::MenuButton>(window, "lx-lyric-menu").unwrap();
    menu.popup();
    settle();
    let popover = menu.popover().unwrap();
    assert!(popover.is_mapped());
    capture_widget(popover.upcast_ref(), "detail-lyric-menu");
    let original = state.settings.read().clone();
    ui::theme::apply_from_settings(&Settings {
        theme_id: "tianqing_dark".into(),
        ..original.clone()
    });
    settle();
    capture_widget(popover.upcast_ref(), "detail-lyric-menu-dark");
    ui::theme::apply_from_settings(&original);
    menu.popdown();
    settle();

    let saved = state.settings_snapshot();
    window.maximize();
    wait_until(|| window.is_maximized(), "window did not become maximized");
    mini.emit_clicked();
    for _ in 0..20 {
        if !window.is_maximized() && window.width() <= 640 && window.height() <= 220 {
            break;
        }
        settle();
    }
    assert!(
        !window.is_maximized() && window.width() <= 640 && window.height() <= 220,
        "mini player did not leave maximized mode: maximized={}, fullscreen={}, size={}x{}, default={:?}",
        window.is_maximized(),
        window.is_fullscreen(),
        window.width(),
        window.height(),
        window.default_size()
    );
    let maximized = state.settings_snapshot();
    assert!(maximized.window_maximized);
    assert_eq!(
        (maximized.window_width, maximized.window_height),
        (saved.window_width, saved.window_height)
    );
    mini.emit_clicked();
    wait_until(
        || window.is_maximized(),
        "leaving mini did not restore maximization",
    );
    window.unmaximize();
    settle();
}

fn assert_command_palette_lifecycle(window: &gtk::ApplicationWindow, state: &Arc<AppState>) {
    let button = find_widget::<gtk::Button>(window, "lx-tools-button").unwrap();
    button.emit_clicked();
    settle();
    let panel = gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Window>().ok())
        .find(|window| window.title().as_deref() == Some("命令与曲库工具"))
        .unwrap();
    assert!(!panel.is_decorated());
    let search = find_widget::<gtk::Entry>(&panel, "lx-command-search").unwrap();
    let list = find_widget::<gtk::ListBox>(&panel, "lx-command-results").unwrap();
    let settings = state.settings.read().clone();
    for (theme, size) in [
        ("tianqing", 20),
        ("tianqing_dark", 20),
        ("tianqing_dark", 26),
    ] {
        ui::theme::apply_from_settings(&Settings {
            theme_id: theme.into(),
            font_size: size,
            ..settings.clone()
        });
        settle();
        capture_dialog(&panel, &format!("commands-{theme}-{size}"));
    }
    ui::theme::apply_from_settings(&settings);
    assert!(search.grab_focus());
    let keys = controllers::<gtk::EventControllerKey>(&panel)
        .into_iter()
        .find(|keys| keys.propagation_phase() == gtk::PropagationPhase::Capture)
        .unwrap();
    assert!(keys.emit_by_name::<bool>(
        "key-pressed",
        &[
            &gtk::gdk::Key::Down,
            &0u32,
            &gtk::gdk::ModifierType::empty()
        ]
    ));
    assert!(list.selected_row().unwrap().has_focus());
    drop(keys);
    search.grab_focus();
    search.set_text("不存在的命令");
    settle();
    capture_dialog(&panel, "commands-empty");
    search.set_text("最近播放");
    for _ in 0..10 {
        settle();
        if list.row_at_index(0).is_some() {
            break;
        }
    }
    let row = list.row_at_index(0).unwrap();
    let label = find_widget::<gtk::Label>(&row, "lx-command-row-title").unwrap();
    assert_eq!(
        label.text(),
        "最近播放",
        "stale search must not overwrite the latest request"
    );
    list.emit_by_name::<()>("row-activated", &[&row]);
    for _ in 0..10 {
        settle();
        if list.row_at_index(0).is_some_and(|row| {
            find_widget::<gtk::Label>(&row, "lx-command-row-title")
                .is_some_and(|label| label.text().contains("清空播放记录"))
        }) {
            break;
        }
    }
    assert!(
        find_widget::<gtk::Label>(&list.row_at_index(0).unwrap(), "lx-command-row-title")
            .unwrap()
            .text()
            .contains("清空播放记录")
    );
    assert!(
        search.text().is_empty(),
        "category changes must clear stale query text"
    );
    list.emit_by_name::<()>("row-activated", &[&list.row_at_index(0).unwrap()]);
    settle();
    let confirmation = find_widget::<gtk::Box>(&panel, "lx-command-confirmation").unwrap();
    assert!(confirmation.is_visible());
    capture_dialog(&panel, "commands-confirm");
    find_widget::<gtk::Button>(&panel, "lx-command-cancel")
        .unwrap()
        .emit_clicked();
    assert!(!confirmation.is_visible());
    drop(confirmation);
    let weak = panel.downgrade();
    find_widget::<gtk::Button>(&panel, "lx-dialog-close")
        .unwrap()
        .emit_clicked();
    drop(label);
    drop(row);
    drop(list);
    drop(search);
    drop(panel);
    settle();
    assert!(
        weak.upgrade().is_none(),
        "closed tools must release their widgets and callbacks"
    );
    button.emit_clicked();
    settle();
    let panel = gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Window>().ok())
        .find(|window| window.title().as_deref() == Some("命令与曲库工具"))
        .unwrap();
    let search = find_widget::<gtk::Entry>(&panel, "lx-command-search").unwrap();
    search.set_text("音源");
    panel.close();
    settle();
}

/// Optional snapshots of the actual GTK widgets, using the isolated test profile.
fn capture_dialog(window: &gtk::Window, name: &str) {
    capture_widget(window.upcast_ref(), name);
}

fn capture_widget(window: &gtk::Widget, name: &str) {
    let Some(directory) = std::env::var_os("LX_UI_CAPTURE_DIR") else {
        return;
    };
    let directory = PathBuf::from(directory);
    std::fs::create_dir_all(&directory).unwrap();
    // A stylesheet change can invalidate the cached widget node before the
    // next frame. Request a draw and wait for GTK, rather than capture timing.
    let paintable = gtk::WidgetPaintable::new(Some(window));
    let node = (0..10)
        .find_map(|_| {
            window.queue_draw();
            settle();
            let snapshot = gtk::Snapshot::new();
            paintable.snapshot(&snapshot, window.width() as f64, window.height() as f64);
            snapshot.to_node()
        })
        .unwrap_or_else(|| panic!("{name} should have a painted frame"));
    let renderer = gtk::gsk::CairoRenderer::new();
    renderer
        .realize(Option::<&gtk::gdk::Surface>::None)
        .unwrap();
    let texture = renderer.render_texture(&node, None);
    texture
        .save_to_png(directory.join(format!("{name}.png")))
        .unwrap();
    renderer.unrealize();
}

fn assert_detail_updates_after_lyric_edits(window: &gtk::ApplicationWindow, state: &Arc<AppState>) {
    use lx_music_gtk::core::models::{LyricInfo, MusicInfo, Source, LIST_TEMP};
    state.update_settings(|s| {
        s.is_save_play_time = true;
        s.is_show_lyric_translation = true;
        s.is_play_lxlrc = false;
    });
    let music = MusicInfo {
        id: "detail-fixture".into(),
        name: "歌词与窗口回归测试".into(),
        singer: "本地测试歌曲".into(),
        source: Source::Local,
        duration_ms: 10_000,
        ..Default::default()
    };
    state
        .db
        .try_set_kv(
            "playback_session_v1",
            &serde_json::json!({
                "music": music, "list_id": LIST_TEMP, "anchor_id": null,
                "temporary": false, "position_ms": 1500, "playing": false
            })
            .to_string(),
        )
        .unwrap();
    assert!(state.player.restore_session(false).unwrap());
    state.player.apply_lyric_if_current(
        "detail-fixture",
        LyricInfo {
            lyric: "[00:01.00]原文".into(),
            tlyric: Some("[00:01.00]translation".into()),
            ..Default::default()
        },
    );
    state.goto_page(Page::PlayDetail);
    let lyric_button = || find_widget::<gtk::Button>(window, "lx-detail-lyric-btn");
    wait_until(|| lyric_button().is_some(), "lyric line did not appear");
    let before = lyric_button().unwrap();
    assert!(before.has_css_class("active"));
    state
        .player
        .adjust_lyric_offset("detail-fixture", Some(1200))
        .unwrap();
    // LyricChanged reaches GTK through the player event worker and an idle callback.
    wait_until(
        || lyric_button().is_some_and(|button| button != before),
        "seek handlers must be rebuilt with adjusted timestamps",
    );
    let after = lyric_button().unwrap();
    assert!(
        !after.has_css_class("active"),
        "the shifted line has not started yet"
    );
    let label = after.child().and_downcast::<gtk::Label>().unwrap();
    assert!(
        label.text().contains("translation"),
        "translation must follow the same offset"
    );
}
