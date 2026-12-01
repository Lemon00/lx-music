pub mod bus;
pub mod desktop_lyric;
pub mod hotkey;
pub mod icon;
mod library_actions;
mod playback_tools;
pub mod settings;
pub mod theme;
pub mod tray;

#[cfg(target_os = "windows")]
mod native_window;
#[cfg(target_os = "windows")]
pub mod taskbar;

use crate::application::state::{list_label, AppState};
use crate::core::models::{
    format_interval, Board, DownloadTask, MusicInfo, OnlineSongList, Page, Playlist, SearchType,
    SongListTag, SongListTags, Source, LIST_DEFAULT, LIST_LOVE,
};
use crate::player::{import_local_dir, import_local_file, PlayerEvent};
use bus::UiWake;
use gtk::prelude::*;
use gtk::{
    Align, Application, ApplicationWindow, Box as GtkBox, Button, Entry, FileDialog, GridView,
    Image, Label, ListBox, ListItem, ListView, MenuButton, NoSelection, Orientation, PolicyType,
    Popover, Revealer, Scale, ScrolledWindow, SignalListItemFactory, Stack, StringObject,
    ToggleButton, Window,
};
use pango::EllipsizeMode;
use parking_lot::Mutex as SyncMutex;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

static UI_GENERATION: AtomicU64 = AtomicU64::new(0);

struct PlaybarRuntime {
    stop: crossbeam_channel::Sender<()>,
    worker: Option<std::thread::JoinHandle<()>>,
    progress: Rc<RefCell<Option<glib::SourceId>>>,
}

impl Drop for PlaybarRuntime {
    fn drop(&mut self) {
        let _ = self.stop.try_send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        if let Some(source) = self.progress.borrow_mut().take() {
            source.remove();
        }
    }
}

struct MainUi {
    _data_events: crate::core::events::Subscription<crate::core::events::DataEvent>,
    _app_events: crate::core::events::Subscription<crate::application::state::AppEvent>,
    stack: Stack,
    window: ApplicationWindow,
    state: Arc<AppState>,
    nav_buttons: Rc<RefCell<Vec<(Page, Button)>>>,
    toast: Label,
    /// Bumped per toast so an older hide timer cannot clear a newer message.
    toast_gen: Rc<Cell<u32>>,
    lyric: Rc<RefCell<Option<Window>>>,
    search_entry: Entry,
    search_refresh: RefCell<Option<Rc<dyn Fn()>>>,
    page_refresh: RefCell<Vec<(&'static [Page], Rc<dyn Fn()>)>>,
}

thread_local! {
    static PLAYBAR_RUNTIME: RefCell<Option<PlaybarRuntime>> = const { RefCell::new(None) };
    static MAIN_UI: RefCell<Option<Rc<MainUi>>> = const { RefCell::new(None) };
    static PLAYBAR_HOOK: RefCell<Option<Rc<dyn Fn(PlayerEvent)>>> = const { RefCell::new(None) };
    static TOGGLE_SRC_APPLY: RefCell<Option<Rc<dyn Fn(u64, Vec<MusicInfo>)>>> =
        const { RefCell::new(None) };
    static COVER_APPLY: RefCell<Option<Rc<dyn Fn(u64, Option<Vec<u8>>)>>> =
        const { RefCell::new(None) };
}

pub(crate) fn toggle_main_window() {
    MAIN_UI.with(|slot| {
        if let Some(ui) = slot.borrow().as_ref() {
            if ui.window.is_visible() {
                ui.window.set_visible(false);
            } else {
                ui.window.present();
            }
        }
    });
}

fn wake_handler(ev: UiWake) {
    MAIN_UI.with(|slot| {
        let Some(ui) = slot.borrow().clone() else {
            return;
        };
        ui.dispatch(ev);
    });
}

impl MainUi {
    fn dispatch(&self, ev: UiWake) {
        match ev {
            UiWake::Page => self.show_current_page(),
            UiWake::Data => self.refresh_visible(),
            UiWake::Download => {
                self.refresh_download_badge();
                if *self.state.navigation.page.lock() == Page::Download {
                    self.refresh_visible();
                }
            }
            UiWake::Toast => {
                let msg = self.state.toast.lock().clone();
                if msg.is_empty() {
                    return;
                }
                self.toast.set_text(&msg);
                self.toast.set_visible(true);
                // Auto-dismiss: the label used to keep the last message forever.
                let gen = self.toast_gen.get().wrapping_add(1);
                self.toast_gen.set(gen);
                let toast = self.toast.clone();
                let toast_gen = self.toast_gen.clone();
                glib::timeout_add_local_once(std::time::Duration::from_millis(2600), move || {
                    if toast_gen.get() == gen {
                        toast.set_text("");
                        toast.set_visible(false);
                    }
                });
            }
            UiWake::Search => self.refresh_search(),
            UiWake::Lyric => self.sync_lyric(),
            UiWake::Settings => {
                theme::apply_from_settings(&self.state.settings.read());
                self.sync_lyric();
                self.refresh_visible();
            }
        }
    }

    fn refresh_search(&self) {
        if *self.state.navigation.page.lock() != Page::Search {
            return;
        }
        if let Some(refresh) = self.search_refresh.borrow().clone() {
            refresh();
        }
    }

    fn refresh_download_badge(&self) {
        let count = pending_download_count(&self.state);
        for (page, btn) in self.nav_buttons.borrow().iter() {
            if *page != Page::Download {
                continue;
            }
            if let Some(badge) = named_widget::<Label>(btn, "nav-badge") {
                badge.set_text(&count.to_string());
            }
        }
    }

    fn refresh_visible(&self) {
        let current = *self.state.navigation.page.lock();
        let ticks: Vec<Rc<dyn Fn()>> = self
            .page_refresh
            .borrow()
            .iter()
            .filter(|(pages, _)| pages.contains(&current))
            .map(|(_, tick)| tick.clone())
            .collect();
        for tick in ticks {
            tick();
        }
    }

    fn sync_lyric(&self) {
        let enable = self.state.settings.read().desktop_lyric_enable;
        if enable && self.lyric.borrow().is_none() {
            let window = crate::ui::desktop_lyric::open(&self.state);
            window.connect_close_request(|window| {
                let window = window.downgrade();
                // Defer settings events until the close handler and any RefCell
                // borrows in sync_lyric have returned.
                glib::idle_add_local_once(move || {
                    let ui = MAIN_UI.with(|slot| slot.borrow().clone());
                    if let Some(ui) = ui {
                        let matches = ui
                            .lyric
                            .borrow()
                            .as_ref()
                            .is_some_and(|current| window.upgrade().as_ref() == Some(current));
                        if matches {
                            ui.lyric.borrow_mut().take();
                            ui.state.update_settings(|s| s.desktop_lyric_enable = false);
                            ui.state.persist();
                        }
                    }
                });
                glib::Propagation::Proceed
            });
            *self.lyric.borrow_mut() = Some(window);
        }
        if !enable {
            if let Some(w) = self.lyric.borrow_mut().take() {
                w.close();
            }
        }
    }

    fn show_current_page(&self) {
        let page = *self.state.navigation.page.lock();
        if page == Page::Search {
            let keyword = self.state.navigation.search_text.lock().clone();
            if self.search_entry.text().as_str() != keyword {
                self.search_entry.set_text(&keyword);
            }
        }
        let name = page.name();
        ensure_page(&self.stack, page, &self.state, &self.window);
        if self.stack.visible_child_name().as_deref() != Some(name) {
            self.stack.set_visible_child_name(name);
            sync_sidebar_nav(&self.nav_buttons, page);
        }
        self.sync_lyric();
        self.refresh_visible();
        self.refresh_search();
    }
}

pub(crate) fn register_page_refresh(pages: &'static [Page], tick: Rc<dyn Fn()>) {
    MAIN_UI.with(|slot| {
        if let Some(ui) = slot.borrow().as_ref() {
            ui.page_refresh.borrow_mut().push((pages, tick));
        }
    });
}

/// Run `tick` when the widget is mapped and whenever `ui_bus` refreshes the page.
/// No periodic polling — async work completes via `spawn_fetch` → `bus::emit`.
pub(crate) fn bind_page_refresh(
    widget: &impl IsA<gtk::Widget>,
    pages: &'static [Page],
    tick: impl Fn() + 'static,
) {
    let tick = Rc::new(tick) as Rc<dyn Fn()>;
    register_page_refresh(pages, tick.clone());
    let widget = widget.clone().upcast::<gtk::Widget>();
    widget.connect_map(move |_| tick());
}

fn take_if_current<T>(
    pending: &Arc<SyncMutex<Option<(u64, T)>>>,
    gen: &Arc<AtomicU64>,
) -> Option<T> {
    match pending.lock().take() {
        Some((g, value)) if g == gen.load(Ordering::Relaxed) => Some(value),
        Some(_) | None => None,
    }
}

fn spawn_fetch<T: Send + 'static>(
    _name: &'static str,
    gen: &Arc<AtomicU64>,
    my_gen: u64,
    pending: &Arc<SyncMutex<Option<(u64, T)>>>,
    wake: UiWake,
    work: impl FnOnce() -> T + Send + 'static,
) {
    let gen = gen.clone();
    let pending = pending.clone();
    // Fetch pool (not the cover pool): page switches stay ahead of pic downloads.
    crate::core::worker::spawn_urgent(move || {
        if gen.load(Ordering::Relaxed) != my_gen {
            return;
        }
        let data = work();
        let mut slot = pending.lock();
        if gen.load(Ordering::Relaxed) != my_gen {
            return;
        }
        *slot = Some((my_gen, data));
        drop(slot);
        bus::emit(wake);
    });
}

pub fn build(app: &Application, state: Arc<AppState>) -> ApplicationWindow {
    shutdown();
    theme::apply_from_settings(&state.settings.read());
    install_app_actions(app, &state);

    // A corrupted config could store a zero/negative size, which creates a window
    // that never becomes visible.
    let (win_w, win_h) = {
        let s = state.settings.read();
        (
            s.window_width.clamp(640, 8000),
            s.window_height.clamp(480, 8000),
        )
    };
    // `LX_SHOT_SIZE=1120x700` forces the window geometry so a design screenshot
    // can be diffed against the mock-up regardless of the saved window size.
    let (win_w, win_h) = std::env::var("LX_SHOT_SIZE")
        .ok()
        .and_then(|s| {
            let (w, h) = s.split_once('x')?;
            Some((w.trim().parse::<i32>().ok()?, h.trim().parse::<i32>().ok()?))
        })
        .unwrap_or((win_w, win_h));
    let window = ApplicationWindow::builder()
        .application(app)
        .title("LX Music")
        .default_width(win_w)
        .default_height(win_h)
        .build();
    // The mock-ups draw their own chrome: no system frame, just the three dots.
    window.set_decorated(false);
    window.set_resizable(true);
    window.set_size_request(1200, 800);
    icon::apply_to_window(&window);
    if state.settings.read().start_in_fullscreen {
        window.fullscreen();
    }
    if state.settings.read().transparent_window {
        window.set_opacity(0.92);
    }

    let (search_capsule, search_entry) = build_toolbar(&state, &window);
    let header = build_header(&state, &window, &search_capsule);

    let revealer = Revealer::new();
    revealer.set_transition_type(gtk::RevealerTransitionType::Crossfade);
    revealer.set_transition_duration(200);
    revealer.set_reveal_child(false);

    let root = GtkBox::new(Orientation::Vertical, 0);
    root.add_css_class("lx-root");

    let body = GtkBox::new(Orientation::Horizontal, 0);
    body.add_css_class("lx-body");
    body.set_hexpand(true);
    body.set_vexpand(true);

    let (sidebar, nav_buttons) = build_sidebar(&state);
    // The mock-up pins the sidebar to 200px; box layout must not stretch it.
    sidebar.set_size_request(200, -1);
    sidebar.set_hexpand(false);
    sidebar.set_halign(Align::Start);
    sidebar.set_valign(Align::Fill);
    let main = GtkBox::new(Orientation::Vertical, 0);
    main.add_css_class("lx-main");
    main.set_hexpand(true);
    main.set_vexpand(true);

    let stack = Stack::new();
    stack.set_hexpand(true);
    stack.set_vexpand(true);
    stack.add_css_class("lx-content");
    // GSK cairo composites a full-page Crossfade on the CPU. Sidebar switches
    // should just show the already-built child.
    stack.set_transition_type(gtk::StackTransitionType::None);

    main.append(&stack);

    body.append(&sidebar);
    body.append(&main);
    root.append(&header);
    root.append(&body);

    // The player bar is the window's bottom rail: it runs edge to edge under the
    // sidebar too, like a desktop player status bar.
    let playbar = build_playbar(&state, &window);
    root.append(&playbar);

    let toast = Label::new(None);
    toast.add_css_class("lx-toast");
    toast.set_halign(Align::Center);
    toast.set_valign(Align::End);
    toast.set_margin_bottom(120);
    toast.set_visible(false);
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&root));
    overlay.add_overlay(&toast);

    let lyric_win: Rc<RefCell<Option<Window>>> = Rc::new(RefCell::new(None));
    let ui = Rc::new(MainUi {
        _data_events: state.db.subscribe(|event| {
            bus::emit(match event {
                crate::core::events::DataEvent::LibraryChanged => UiWake::Data,
                crate::core::events::DataEvent::DownloadsChanged => UiWake::Download,
            })
        }),
        _app_events: state.events.subscribe(|event| {
            bus::emit(match event {
                crate::application::state::AppEvent::NavigationChanged => UiWake::Page,
                crate::application::state::AppEvent::SearchRequested => UiWake::Search,
                crate::application::state::AppEvent::SourcesChanged => UiWake::Data,
                crate::application::state::AppEvent::SettingsChanged => UiWake::Settings,
                crate::application::state::AppEvent::Notification => UiWake::Toast,
            })
        }),
        stack: stack.clone(),
        window: window.clone(),
        state: state.clone(),
        nav_buttons,
        toast: toast.clone(),
        toast_gen: Rc::new(Cell::new(0)),
        lyric: lyric_win,
        search_entry,
        search_refresh: RefCell::new(None),
        page_refresh: RefCell::new(Vec::new()),
    });
    MAIN_UI.with(|slot| *slot.borrow_mut() = Some(ui.clone()));
    bus::set_handler(wake_handler);
    ui.show_current_page();

    // Design review helper: prefill and run a search so the populated layout can
    // be captured (`LX_SHOT_QUERY="晴天"`).
    if let Ok(query) = std::env::var("LX_SHOT_QUERY") {
        if !query.is_empty() {
            ui.search_entry.set_text(&query);
            *state.navigation.search_text.lock() = query;
            state.request_search();
        }
    }

    revealer.set_child(Some(&overlay));
    window.set_child(Some(&revealer));
    window.present();
    glib::idle_add_local_once({
        let revealer = revealer.clone();
        move || revealer.set_reveal_child(true)
    });
    maybe_snapshot(&window, &state);

    // Run startup side effects after the first frame so the window always shows.
    let state_start = state.clone();
    let window_start = window.clone();
    glib::idle_add_local_once(move || {
        if !state_start.settings.read().is_agree_pact {
            show_pact(&window_start, &state_start);
        }
        crate::core::mem::trim_rss();
    });
    window
}

/// Design-review helper: with `LX_SHOT=<path>` set, render the whole window off
/// screen once and quit. Used to diff the real layout against the mock-ups.
fn maybe_snapshot(window: &ApplicationWindow, state: &Arc<AppState>) {
    let Ok(path) = std::env::var("LX_SHOT") else {
        return;
    };
    // `LX_SHOT_PAGE=list|download|setting` jumps straight to a page first.
    if let Ok(page) = std::env::var("LX_SHOT_PAGE") {
        let page = match page.as_str() {
            "list" => Page::List,
            "download" => Page::Download,
            "setting" => Page::Setting,
            "board" => Page::Leaderboard,
            "songlist" => Page::SongList,
            _ => Page::Search,
        };
        state.goto_page(page);
    }
    // Pin the capture size so a persisted window size cannot skew the diff.
    if let Ok(size) = std::env::var("LX_SHOT_SIZE") {
        if let Some((w, h)) = size.split_once('x') {
            if let (Ok(w), Ok(h)) = (w.trim().parse::<i32>(), h.trim().parse::<i32>()) {
                window.set_default_size(w, h);
                window.set_size_request(w, h);
            }
        }
    }
    let window = window.clone();
    let delay = std::env::var("LX_SHOT_DELAY")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(1500);
    glib::timeout_add_local_once(std::time::Duration::from_millis(delay), move || {
        let width = window.width().max(1) as f64;
        let height = window.height().max(1) as f64;
        let paintable = gtk::WidgetPaintable::new(Some(&window));
        let snapshot = gtk::Snapshot::new();
        paintable.snapshot(&snapshot, width, height);
        let Some(node) = snapshot.to_node() else {
            eprintln!("shot: empty render node");
            return;
        };
        let renderer = gtk::gsk::CairoRenderer::new();
        if let Err(err) = renderer.realize(Option::<&gtk::gdk::Surface>::None) {
            eprintln!("shot: renderer realize failed: {err}");
            return;
        }
        let texture = renderer.render_texture(&node, Option::<&gtk::graphene::Rect>::None);
        match texture.save_to_png(&path) {
            Ok(()) => eprintln!("shot: saved {path}"),
            Err(err) => eprintln!("shot: save failed: {err}"),
        }
        window.close();
    });
}

/// Adds a page to the stack on first visit and keeps it for later switches.
fn ensure_page(stack: &Stack, page: Page, state: &Arc<AppState>, window: &ApplicationWindow) {
    let name = page.name();
    if stack.child_by_name(name).is_some() {
        return;
    }
    let child = match page {
        Page::Search => build_search_page(state),
        Page::SongList | Page::SongListDetail => build_songlist_page(state),
        Page::Leaderboard => build_board_page(state),
        Page::List => build_list_page(state, window),
        Page::Download => build_download_page(state),
        Page::Setting => crate::ui::settings::build(state, window),
    };
    stack.add_named(&child, Some(name));
}

fn install_app_actions(app: &Application, state: &Arc<AppState>) {
    let toggle = gio::SimpleAction::new("play-toggle", None);
    let state_c = state.clone();
    toggle.connect_activate(move |_, _| state_c.player.toggle());
    app.add_action(&toggle);
    app.set_accels_for_action("app.play-toggle", &[]);

    let next = gio::SimpleAction::new("play-next", None);
    let state_c = state.clone();
    next.connect_activate(move |_, _| state_c.player.next());
    app.add_action(&next);
    app.set_accels_for_action("app.play-next", &[]);

    let prev = gio::SimpleAction::new("play-prev", None);
    let state_c = state.clone();
    prev.connect_activate(move |_, _| state_c.player.prev());
    app.add_action(&prev);
    app.set_accels_for_action("app.play-prev", &[]);

    let mute = gio::SimpleAction::new("play-mute", None);
    let state_c = state.clone();
    mute.connect_activate(move |_, _| state_c.player.toggle_mute());
    app.add_action(&mute);
    app.set_accels_for_action("app.play-mute", &[]);
}

fn page_shell() -> GtkBox {
    let shell = GtkBox::new(Orientation::Vertical, 10);
    shell.add_css_class("lx-page");
    shell.set_vexpand(true);
    shell.set_hexpand(true);
    shell
}

fn page_frame() -> GtkBox {
    let shell = GtkBox::new(Orientation::Vertical, 0);
    shell.add_css_class("lx-page");
    shell.set_vexpand(true);
    shell.set_hexpand(true);
    shell
}

fn sync_sidebar_nav(buttons: &Rc<RefCell<Vec<(Page, Button)>>>, page: Page) {
    let nav_page = match page {
        Page::SongListDetail => Page::SongList,
        other => other,
    };
    for (p, btn) in buttons.borrow().iter() {
        let active = *p == nav_page;
        if active {
            btn.add_css_class("active");
        } else {
            btn.remove_css_class("active");
        }
        if let Some(dot) = named_widget::<GtkBox>(btn, "nav-dot") {
            dot.set_opacity(if active { 1.0 } else { 0.0 });
        }
    }
}

fn open_online_songlist(state: &Arc<AppState>, item: OnlineSongList, return_to: Page) {
    state.navigation.songlist_page.store(1, Ordering::Relaxed);
    *state.navigation.songlist_return_page.lock() = return_to;
    *state.navigation.selected_songlist.lock() = Some(item.clone());
    state.goto_page(Page::SongListDetail);
    state.toast(format!("打开歌单: {}", item.name));
}

fn traffic_dot(class: &str) -> Button {
    let dot = Button::new();
    dot.add_css_class("lx-dot");
    dot.add_css_class(class);
    dot.set_focusable(false);
    dot.set_valign(Align::Center);
    dot.set_halign(Align::Center);
    // Size comes from CSS only — set_size_request fights Adwaita's button floor
    // and floods Gtk-WARNING "adjusted size … must not decrease below".
    dot
}

/// Mock-up title bar: three traffic lights, wordmark, GTK badge, centred search
/// capsule and two round header buttons.
fn build_header(
    state: &Arc<AppState>,
    window: &ApplicationWindow,
    search: &GtkBox,
) -> gtk::WindowHandle {
    let left = GtkBox::new(Orientation::Horizontal, 0);
    left.set_valign(Align::Center);

    let dots = GtkBox::new(Orientation::Horizontal, 8);
    dots.set_margin_start(18);
    dots.set_valign(Align::Center);
    let red = traffic_dot("lx-dot-red");
    let yellow = traffic_dot("lx-dot-yellow");
    let green = traffic_dot("lx-dot-green");
    {
        let win = window.clone();
        red.connect_clicked(move |_| win.close());
    }
    {
        let win = window.clone();
        yellow.connect_clicked(move |_| win.minimize());
    }
    {
        let win = window.clone();
        green.connect_clicked(move |_| {
            if win.is_maximized() {
                win.unmaximize();
            } else {
                win.maximize();
            }
        });
    }
    dots.append(&red);
    dots.append(&yellow);
    dots.append(&green);

    let title = Label::new(Some("LX Music"));
    title.add_css_class("lx-app-title");
    title.set_margin_start(26);
    title.set_valign(Align::Center);
    let badge = Label::new(Some("GTK"));
    badge.add_css_class("lx-gtk-badge");
    badge.set_margin_start(14);
    badge.set_valign(Align::Center);

    left.append(&dots);
    left.append(&title);
    left.append(&badge);

    let right = GtkBox::new(Orientation::Horizontal, 12);
    right.set_margin_end(42);
    right.set_valign(Align::Center);

    let refresh = Button::from_icon_name("view-refresh-symbolic");
    refresh.add_css_class("lx-icon-btn");
    refresh.set_tooltip_text(Some("刷新当前页面"));
    {
        let state = state.clone();
        refresh.connect_clicked(move |_| {
            if *state.navigation.page.lock() == Page::Search {
                state.request_search();
            } else {
                state.source_epoch.fetch_add(1, Ordering::Relaxed);
                state.bump_settings_ui();
            }
        });
    }

    let account = MenuButton::new();
    account.set_icon_name("avatar-default-symbolic");
    account.add_css_class("lx-icon-btn");
    account.set_tooltip_text(Some("本地导入与关于"));
    let menu_box = GtkBox::new(Orientation::Vertical, 2);
    menu_box.set_margin_top(8);
    menu_box.set_margin_bottom(8);
    menu_box.set_margin_start(8);
    menu_box.set_margin_end(8);
    let import_files = Button::with_label("导入本地音乐");
    let import_dir = Button::with_label("导入本地文件夹");
    let about = Button::with_label("关于 LX Music");
    for b in [&import_files, &import_dir, &about] {
        b.add_css_class("lx-secondary");
        b.set_halign(Align::Fill);
        menu_box.append(b);
    }
    let menu_pop = Popover::new();
    menu_pop.set_child(Some(&menu_box));
    account.set_popover(Some(&menu_pop));
    {
        let state = state.clone();
        let win = window.clone();
        let pop = menu_pop.clone();
        import_files.connect_clicked(move |_| {
            pop.popdown();
            pick_local_files(&win, state.clone());
        });
    }
    {
        let state = state.clone();
        let win = window.clone();
        let pop = menu_pop.clone();
        import_dir.connect_clicked(move |_| {
            pop.popdown();
            pick_local_dir(&win, state.clone());
        });
    }
    {
        let pop = menu_pop.clone();
        let state = state.clone();
        about.connect_clicked(move |_| {
            pop.popdown();
            *state.navigation.setting_tab.lock() = crate::core::models::SettingTab::About;
            state.goto_page(Page::Setting);
        });
    }

    right.append(&refresh);
    right.append(&account);

    let center = gtk::CenterBox::new();
    center.set_start_widget(Some(&left));
    center.set_center_widget(Some(search));
    center.set_end_widget(Some(&right));
    center.set_hexpand(true);
    center.set_valign(Align::Center);

    // 58px bar with a hairline; the WindowHandle makes it drag the frameless window.
    let bar = GtkBox::new(Orientation::Vertical, 0);
    bar.add_css_class("lx-header");
    bar.set_valign(Align::Start);
    bar.append(&center);

    let handle = gtk::WindowHandle::new();
    handle.set_child(Some(&bar));
    handle
}

fn build_sidebar(state: &Arc<AppState>) -> (GtkBox, Rc<RefCell<Vec<(Page, Button)>>>) {
    let bar = GtkBox::new(Orientation::Vertical, 0);
    bar.add_css_class("lx-sidebar");

    let nav = GtkBox::new(Orientation::Vertical, 0);
    nav.add_css_class("lx-nav");
    let buttons = Rc::new(RefCell::new(Vec::new()));

    let sections: [(&str, &[(Page, &str)]); 2] = [
        (
            "在线音乐",
            &[
                (Page::Search, "搜索音乐"),
                (Page::SongList, "歌单精选"),
                (Page::Leaderboard, "巅峰榜单"),
            ],
        ),
        (
            "我的媒体库",
            &[
                (Page::List, "我喜欢"),
                (Page::Download, "下载管理"),
                (Page::Setting, "偏好设置"),
            ],
        ),
    ];

    for (index, (group_title, items)) in sections.iter().enumerate() {
        let group_label = Label::new(Some(*group_title));
        group_label.add_css_class("lx-sidebar-group-title");
        group_label.set_halign(Align::Start);
        if index > 0 {
            group_label.set_margin_top(20);
        }
        nav.append(&group_label);

        for &(page, text) in items.iter() {
            let content = GtkBox::new(Orientation::Horizontal, 0);
            let is_active = *state.navigation.page.lock() == page;

            let dot = GtkBox::new(Orientation::Vertical, 0);
            dot.add_css_class("lx-nav-dot");
            dot.set_widget_name("nav-dot");
            dot.set_size_request(6, 6);
            dot.set_margin_start(17);
            dot.set_margin_end(11);
            dot.set_valign(Align::Center);
            dot.set_halign(Align::Center);
            dot.set_opacity(if is_active { 1.0 } else { 0.0 });

            let label = Label::new(Some(text));
            label.set_halign(Align::Start);
            label.set_hexpand(true);

            content.append(&dot);
            content.append(&label);

            if page == Page::Download {
                let badge = Label::new(Some(&pending_download_count(state).to_string()));
                badge.add_css_class("lx-nav-badge");
                badge.set_widget_name("nav-badge");
                badge.set_size_request(28, 18);
                badge.set_halign(Align::End);
                badge.set_valign(Align::Center);
                badge.set_margin_end(14);
                content.append(&badge);
            }

            let btn = Button::new();
            btn.set_child(Some(&content));
            btn.set_halign(Align::Fill);
            if is_active {
                btn.add_css_class("active");
            }
            let state = state.clone();
            btn.connect_clicked(move |_| {
                state.goto_page(page);
            });
            nav.append(&btn);
            buttons.borrow_mut().push((page, btn));
        }
    }
    bar.append(&nav);
    (bar, buttons)
}

fn pending_download_count(state: &Arc<AppState>) -> usize {
    state.db.pending_download_count()
}

fn build_toolbar(state: &Arc<AppState>, window: &ApplicationWindow) -> (GtkBox, Entry) {
    let capsule = GtkBox::new(Orientation::Horizontal, 0);
    capsule.add_css_class("lx-search-capsule");
    capsule.set_valign(Align::Center);
    capsule.set_hexpand(false);

    let icon = Image::from_icon_name("system-search-symbolic");
    icon.set_pixel_size(13);
    icon.set_margin_start(15);
    icon.set_valign(Align::Center);

    let search = Entry::new();
    search.set_placeholder_text(Some("搜索音乐、歌手、歌单或专辑..."));
    search.add_css_class("lx-search-field");
    search.set_hexpand(true);
    search.set_valign(Align::Center);
    search.set_margin_start(8);
    search.set_text(&state.navigation.search_text.lock());

    let clear_icon = Image::from_icon_name("window-close-symbolic");
    clear_icon.set_pixel_size(8);
    let clear = Button::new();
    clear.add_css_class("lx-search-clear");
    clear.set_child(Some(&clear_icon));
    clear.set_valign(Align::Center);
    clear.set_halign(Align::End);
    clear.set_margin_end(10);
    clear.set_tooltip_text(Some("清空"));
    clear.set_visible(!search.text().is_empty());

    {
        let entry = search.clone();
        let state = state.clone();
        clear.connect_clicked(move |_| {
            entry.set_text("");
            *state.navigation.search_text.lock() = String::new();
        });
    }

    let submit = {
        let state = state.clone();
        Rc::new(move |entry: &Entry| {
            *state.navigation.search_text.lock() = entry.text().to_string();
            state.request_search();
        }) as Rc<dyn Fn(&Entry)>
    };

    // Recent keywords hang under the field: typing narrows the list, a click fills
    // the box and runs the search.
    let suggest_pop = Popover::new();
    suggest_pop.add_css_class("lx-suggest-pop");
    suggest_pop.set_has_arrow(false);
    suggest_pop.set_autohide(false);
    let suggest_box = GtkBox::new(Orientation::Vertical, 2);
    suggest_box.add_css_class("lx-suggest");
    suggest_box.set_size_request(320, -1);
    let suggest_head = Label::new(Some("最近搜索"));
    suggest_head.add_css_class("lx-suggest-head");
    suggest_head.set_halign(Align::Start);
    suggest_box.append(&suggest_head);
    let suggest_list = GtkBox::new(Orientation::Vertical, 0);
    suggest_box.append(&suggest_list);
    suggest_pop.set_child(Some(&suggest_box));
    suggest_pop.set_parent(&search);

    let suppress = Rc::new(Cell::new(false));
    let composing = Rc::new(Cell::new(false));
    let pending = Rc::new(Cell::new(0u32));
    {
        let click = gtk::GestureClick::new();
        click.set_button(0);
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        let entry = search.downgrade();
        let pop = suggest_pop.clone();
        let pending = pending.clone();
        click.connect_pressed(move |gesture, _, click_x, click_y| {
            let (Some(entry), Some(widget)) = (entry.upgrade(), gesture.widget()) else {
                return;
            };
            if gesture
                .current_event()
                .and_then(|event| event.surface())
                .is_some_and(|surface| Some(surface) == pop.surface())
            {
                return;
            }
            if widget
                .pick(click_x, click_y, gtk::PickFlags::DEFAULT)
                .is_some_and(|target| target == entry || target.is_ancestor(&entry))
            {
                return;
            }
            pending.set(pending.get().wrapping_add(1));
            pop.popdown();
        });
        window.add_controller(click);
    }
    let focus = gtk::EventControllerFocus::new();
    {
        let pop = suggest_pop.clone();
        let pending = pending.clone();
        focus.connect_leave(move |_| {
            pending.set(pending.get().wrapping_add(1));
            pop.popdown();
        });
    }
    search.add_controller(focus.clone());
    if let Some(text) = search.delegate().and_downcast::<gtk::Text>() {
        let composing = composing.clone();
        let pending = pending.clone();
        let pop = suggest_pop.clone();
        text.connect_preedit_changed(move |_, preedit| {
            composing.set(!preedit.is_empty());
            if composing.get() {
                pending.set(pending.get().wrapping_add(1));
                pop.popdown();
            }
        });
    }
    {
        let keys = gtk::EventControllerKey::new();
        let pop = suggest_pop.clone();
        let pending = pending.clone();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape {
                pending.set(pending.get().wrapping_add(1));
                if pop.is_visible() {
                    pop.popdown();
                    return glib::Propagation::Stop;
                }
            }
            glib::Propagation::Proceed
        });
        search.add_controller(keys);
    }
    // Last successfully read history, reused when the DB is busy.
    let snapshot: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let refresh_suggest = {
        let state = state.clone();
        let suggest_list = suggest_list.clone();
        let suggest_pop = suggest_pop.clone();
        let search_c = search.downgrade();
        let submit = submit.clone();
        let suppress = suppress.clone();
        let composing = composing.clone();
        let pending = pending.clone();
        let snapshot = snapshot.clone();
        Rc::new(move |entry: &Entry| {
            if !state.settings.read().search_show_history {
                suggest_pop.popdown();
                return;
            }
            if suppress.get() {
                return;
            }
            // A popover can only be raised once its anchor sits in a mapped toplevel;
            // programmatic `set_text` (startup prefill, hotkeys) must not realize it early.
            if !entry.is_mapped() || !focus.contains_focus() || composing.get() {
                return;
            }
            let query = entry.text().trim().to_lowercase();
            // Never block the main loop on the DB: fall back to the last snapshot
            // when a worker is mid-write.
            if let Some(fresh) = state.db.try_history(8) {
                *snapshot.borrow_mut() = fresh;
            }
            let items: Vec<String> = snapshot
                .borrow()
                .iter()
                .filter(|k| query.is_empty() || k.to_lowercase().contains(&query))
                .cloned()
                .collect();
            while let Some(child) = suggest_list.first_child() {
                suggest_list.remove(&child);
            }
            if items.is_empty() {
                suggest_pop.popdown();
                return;
            }
            for keyword in items {
                let row = Button::new();
                row.add_css_class("lx-suggest-row");
                row.set_halign(Align::Fill);
                row.set_focus_on_click(false);
                let label = Label::new(Some(&keyword));
                label.set_halign(Align::Start);
                label.set_xalign(0.0);
                label.set_ellipsize(EllipsizeMode::End);
                row.set_child(Some(&label));
                let search_c = search_c.clone();
                let submit = submit.clone();
                let suppress = suppress.clone();
                let pending = pending.clone();
                let pop = suggest_pop.downgrade();
                row.connect_clicked(move |_| {
                    let Some(search_c) = search_c.upgrade() else {
                        return;
                    };
                    suppress.set(true);
                    search_c.set_text(&keyword);
                    suppress.set(false);
                    pending.set(pending.get().wrapping_add(1));
                    if let Some(pop) = pop.upgrade() {
                        pop.popdown();
                    }
                    submit(&search_c);
                });
                suggest_list.append(&row);
            }
            if !suggest_pop.is_visible() {
                suggest_pop.popup();
            }
            // No grab_focus() here: calling it from inside the entry's own
            // `changed` handler re-enters GTK's focus logic.
        }) as Rc<dyn Fn(&Entry)>
    };
    {
        let refresh = refresh_suggest.clone();
        let pending = pending.clone();
        let suppress = suppress.clone();
        search.connect_changed(move |entry| {
            clear_icon_state(entry, entry.text().is_empty());
            let ticket = pending.get().wrapping_add(1);
            pending.set(ticket);
            if suppress.get() {
                return;
            }
            let entry = entry.downgrade();
            let refresh = refresh.clone();
            let pending = pending.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(180), move || {
                if pending.get() == ticket {
                    if let Some(entry) = entry.upgrade() {
                        refresh(&entry);
                    }
                }
            });
        });
    }
    {
        let submit = submit.clone();
        let pop = suggest_pop.clone();
        search.connect_activate(move |entry| {
            pending.set(pending.get().wrapping_add(1));
            pop.popdown();
            submit(entry);
        });
    }

    capsule.append(&icon);
    capsule.append(&search);
    capsule.append(&clear);
    (capsule, search)
}

/// Keeps the trailing clear glyph in sync with the entry contents.
fn clear_icon_state(_entry: &Entry, empty: bool) {
    // The clear button is found through its parent capsule so the caller does not
    // need to thread another handle around.
    if let Some(parent) = _entry.parent().and_downcast::<GtkBox>() {
        let mut child = parent.first_child();
        while let Some(widget) = child {
            if widget.has_css_class("lx-search-clear") {
                widget.set_visible(!empty);
            }
            child = widget.next_sibling();
        }
    }
}

fn build_search_page(state: &Arc<AppState>) -> GtkBox {
    let page = page_shell();
    page.set_spacing(0);

    // Title · result count · platform segmented control, all on one line.
    let head = GtkBox::new(Orientation::Horizontal, 0);
    head.set_margin_bottom(20);
    head.set_valign(Align::Center);

    let title = Label::new(Some("搜索音乐"));
    title.add_css_class("lx-page-title");
    title.set_valign(Align::End);
    let status = Label::new(Some("输入关键词开始搜索"));
    status.add_css_class("lx-page-count");
    status.set_margin_start(12);
    status.set_margin_bottom(3);
    status.set_valign(Align::End);
    status.set_ellipsize(EllipsizeMode::End);
    status.set_max_width_chars(26);
    head.append(&title);
    head.append(&status);

    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    head.append(&spacer);

    // 歌曲 / 歌单 switch: which result collection the query fills.
    let kinds = GtkBox::new(Orientation::Horizontal, 0);
    kinds.add_css_class("lx-segmented");
    kinds.set_valign(Align::Center);
    kinds.set_margin_end(10);
    let kind_now = state.navigation.search_type.lock().clone();
    for (id, name) in [("music", "歌曲"), ("songlist", "歌单")] {
        let btn = Button::with_label(name);
        if kind_now == id {
            btn.add_css_class("active");
        }
        let state_k = state.clone();
        let kinds_c = kinds.clone();
        let title_c = title.clone();
        btn.connect_clicked(move |clicked| {
            *state_k.navigation.search_type.lock() = id.to_string();
            state_k.navigation.search_page.store(1, Ordering::Relaxed);
            let mut child = kinds_c.first_child();
            while let Some(widget) = child {
                widget.remove_css_class("active");
                child = widget.next_sibling();
            }
            clicked.add_css_class("active");
            title_c.set_text(if id == "songlist" {
                "搜索歌单"
            } else {
                "搜索音乐"
            });
            bus::emit(UiWake::Search);
            state_k.persist();
        });
        kinds.append(&btn);
    }
    head.append(&kinds);

    let segmented = GtkBox::new(Orientation::Horizontal, 0);
    segmented.add_css_class("lx-segmented");
    segmented.set_valign(Align::Center);
    for (id, name) in [
        ("all", "聚合搜索"),
        ("kw", "酷我音乐"),
        ("kg", "酷狗音乐"),
        ("wy", "网易云"),
    ] {
        let btn = Button::with_label(name);
        if *state.navigation.search_source.lock() == id {
            btn.add_css_class("active");
        }
        let state_b = state.clone();
        let segmented_c = segmented.clone();
        btn.connect_clicked(move |clicked| {
            *state_b.navigation.search_source.lock() = id.to_string();
            state_b.navigation.search_page.store(1, Ordering::Relaxed);
            let mut child = segmented_c.first_child();
            while let Some(widget) = child {
                widget.remove_css_class("active");
                child = widget.next_sibling();
            }
            clicked.add_css_class("active");
            bus::emit(UiWake::Search);
        });
        segmented.append(&btn);
    }

    // Remaining platforms live behind a compact "更多" menu so the bar keeps the
    // four segments from the design.
    let more = MenuButton::new();
    more.add_css_class("lx-seg-more");
    more.set_label("更多");
    let pop = Popover::new();
    pop.add_css_class("lx-menu-popover");
    let pop_box = GtkBox::new(Orientation::Vertical, 2);
    for (id, name) in [
        ("tx", "企鹅音乐"),
        ("mg", "咪咕音乐"),
        ("local", "本地与收藏"),
        ("custom", "HTTP 音源"),
    ] {
        let item = Button::with_label(name);
        item.add_css_class("lx-menu-item");
        item.set_halign(Align::Fill);
        let state_b = state.clone();
        let segmented_c = segmented.clone();
        let pop_c = pop.downgrade();
        item.connect_clicked(move |_| {
            *state_b.navigation.search_source.lock() = id.to_string();
            state_b.navigation.search_page.store(1, Ordering::Relaxed);
            let mut child = segmented_c.first_child();
            while let Some(widget) = child {
                widget.remove_css_class("active");
                child = widget.next_sibling();
            }
            if let Some(pop) = pop_c.upgrade() {
                pop.popdown();
            }
            bus::emit(UiWake::Search);
        });
        pop_box.append(&item);
    }
    pop.set_child(Some(&pop_box));
    more.set_popover(Some(&pop));
    segmented.append(&more);

    head.append(&segmented);
    page.append(&head);

    let (list_view, store, songs, list_id) = virtual_music_view(state);
    *list_id.borrow_mut() = LIST_DEFAULT.into();
    let music_scroll = ScrolledWindow::builder()
        .hscrollbar_policy(PolicyType::Never)
        .vscrollbar_policy(PolicyType::Automatic)
        .vexpand(true)
        .margin_top(8)
        .child(&list_view)
        .build();

    let (songlist_view, songlist_store, songlist_items) =
        virtual_songlist_grid(state, Page::Search);
    let songlist_scroll = ScrolledWindow::builder()
        .hscrollbar_policy(PolicyType::Never)
        .vexpand(true)
        .margin_top(8)
        .child(&songlist_view)
        .build();

    // The column header belongs to the song table only; the 歌单 grid has no columns.
    let music_page = GtkBox::new(Orientation::Vertical, 0);
    music_page.append(&song_table_head());
    music_page.append(&music_scroll);

    let results = Stack::new();
    results.set_vexpand(true);
    results.add_named(&music_page, Some("music"));
    results.add_named(&songlist_scroll, Some("songlists"));

    let store_c = store.clone();
    let songs_c = songs.clone();
    let list_id_c = list_id.clone();
    let status_c = status.clone();
    let title_c = title.clone();
    let results_c = results.clone();
    let songlist_store_c = songlist_store.clone();
    let songlist_items_c = songlist_items.clone();
    let state_r = state.clone();
    let search_gen = Arc::new(AtomicU64::new(0));
    let search_pending: Arc<SyncMutex<Option<(u64, SearchPayload)>>> =
        Arc::new(SyncMutex::new(None));
    let last_search = Rc::new(RefCell::new(None::<SearchKey>));
    let pager = GtkBox::new(Orientation::Horizontal, 8);
    pager.add_css_class("lx-pager");
    pager.set_halign(Align::Center);
    pager.set_margin_top(14);
    pager.set_visible(false);
    let pager_c = pager.clone();
    let refresh: Rc<dyn Fn()> = Rc::new(move || {
        let keyword = state_r.navigation.search_text.lock().clone();
        let noun = if *state_r.navigation.search_type.lock() == "songlist" {
            "歌单"
        } else {
            "音乐"
        };
        title_c.set_text(&if keyword.is_empty() {
            format!("搜索{noun}")
        } else {
            format!("搜索{noun} \"{keyword}\"")
        });
        refresh_search_view(
            &store_c,
            &songs_c,
            &list_id_c,
            &status_c,
            &results_c,
            &songlist_store_c,
            &songlist_items_c,
            &state_r,
            &search_gen,
            &search_pending,
            &last_search,
            &pager_c,
        );
    });
    MAIN_UI.with(|slot| {
        if let Some(ui) = slot.borrow().as_ref() {
            *ui.search_refresh.borrow_mut() = Some(refresh.clone());
        }
    });
    refresh();

    page.append(&results);
    page.append(&pager);
    page
}

/// Rebuilds the pagination strip: ‹ 1 2 3 4 ›, five numbers around the active page.
fn rebuild_search_pager(pager: &GtkBox, state: &Arc<AppState>, pages: u32, page: u32) {
    while let Some(child) = pager.first_child() {
        pager.remove(&child);
    }
    if pages <= 1 {
        pager.set_visible(false);
        return;
    }
    pager.set_visible(true);

    let arrow = |icon: &str, target: u32, enabled: bool| {
        let btn = Button::from_icon_name(icon);
        btn.add_css_class("lx-page-nav");
        btn.set_size_request(36, 32);
        btn.set_sensitive(enabled);
        let state = state.clone();
        btn.connect_clicked(move |_| {
            state
                .navigation
                .search_page
                .store(target, Ordering::Relaxed);
            bus::emit(UiWake::Search);
        });
        btn
    };
    pager.append(&arrow(
        "go-previous-symbolic",
        page.saturating_sub(1).max(1),
        page > 1,
    ));

    let mut start = page.saturating_sub(2).max(1);
    let end = start.saturating_add(4).min(pages);
    start = end.saturating_sub(4).max(1);
    for num in start..=end {
        let btn = Button::with_label(&num.to_string());
        btn.add_css_class("lx-page-btn");
        btn.set_size_request(36, 32);
        if num == page {
            btn.add_css_class("active");
        }
        let state = state.clone();
        btn.connect_clicked(move |_| {
            state.navigation.search_page.store(num, Ordering::Relaxed);
            bus::emit(UiWake::Search);
        });
        pager.append(&btn);
    }

    pager.append(&arrow(
        "go-next-symbolic",
        page.saturating_add(1).min(pages),
        page < pages,
    ));
}

/// Header strip shared by the list pages: `# · 歌曲名称 · 歌手 · 专辑 · 时长 · 极速操作`.
fn song_table_head() -> GtkBox {
    let head = GtkBox::new(Orientation::Horizontal, 0);
    head.add_css_class("lx-table-head");
    head.set_valign(Align::Center);

    let first = Label::new(Some("#"));
    first.add_css_class("lx-col-head");
    first.set_margin_start(16);
    let first_cell = cell_wrap(&first, 64);
    head.append(&first_cell);

    head.append(&head_cell("歌曲名称", 316));
    head.append(&head_cell("歌手", 180));
    head.append(&head_cell("专辑", 180));

    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    head.append(&spacer);

    head.append(&head_cell("时长", 76));
    let action = Label::new(Some("极速操作"));
    action.add_css_class("lx-col-head");
    action.set_margin_start(14);
    let action_cell = cell_wrap(&action, 106);
    head.append(&action_cell);
    head
}

fn head_cell(text: &str, width: i32) -> GtkBox {
    let label = Label::new(Some(text));
    label.add_css_class("lx-col-head");
    cell_wrap(&label, width)
}

fn cell_wrap<T: IsA<gtk::Widget>>(child: &T, width: i32) -> GtkBox {
    let cell = GtkBox::new(Orientation::Horizontal, 0);
    cell.set_size_request(width, -1);
    cell.append(child);
    cell
}

type FetchResult<T> = Result<T, String>;

enum SearchPayload {
    Music {
        list: Vec<MusicInfo>,
        err: Option<String>,
        source: String,
        total: u32,
        page: u32,
        pages: u32,
    },
    SongLists(FetchResult<Vec<OnlineSongList>>),
}

type SearchKey = (String, String, SearchType, u64, u32, u64);

fn refresh_search_view(
    store: &gio::ListStore,
    songs: &Rc<RefCell<Arc<[MusicInfo]>>>,
    list_id: &Rc<RefCell<String>>,
    status: &Label,
    results: &Stack,
    songlist_store: &gio::ListStore,
    songlist_items: &Rc<RefCell<Arc<[OnlineSongList]>>>,
    state: &Arc<AppState>,
    gen: &Arc<AtomicU64>,
    pending: &Arc<SyncMutex<Option<(u64, SearchPayload)>>>,
    last_key: &Rc<RefCell<Option<SearchKey>>>,
    pager: &GtkBox,
) {
    let keyword = state.navigation.search_text.lock().clone();
    let source = state.navigation.search_source.lock().clone();
    let search_type = match state.navigation.search_type.lock().as_str() {
        "songlist" => SearchType::SongList,
        _ => SearchType::Music,
    };
    let nonce = state.navigation.search_nonce.load(Ordering::Relaxed);
    let page = state.navigation.search_page.load(Ordering::Relaxed).max(1);
    let key = (
        keyword.clone(),
        source.clone(),
        search_type,
        nonce,
        page,
        state.source_epoch.load(Ordering::Relaxed),
    );
    if last_key.borrow().as_ref() != Some(&key) {
        gen.fetch_add(1, Ordering::Relaxed);
        pending.lock().take();
    }

    if let Some(payload) = take_if_current(pending, gen) {
        match payload {
            SearchPayload::SongLists(result) => {
                let lists = match result {
                    Ok(lists) => lists,
                    Err(error) => {
                        status.set_text(&format!("歌单搜索失败: {error}"));
                        return;
                    }
                };
                rebuild_search_pager(pager, &state, 0, 1);
                if results.visible_child_name().as_deref() != Some("songlists") {
                    results.set_visible_child_name("songlists");
                }
                if lists.is_empty() {
                    status.set_text(
                        "没有歌单结果。可切换平台或检查网络；也可在设置中配置 HTTP 源扩展搜索。",
                    );
                } else {
                    status.set_text(&format!("歌单结果 {} 条", lists.len()));
                }
                set_online_songlists(songlist_store, songlist_items, Arc::from(lists));
            }
            SearchPayload::Music {
                list,
                err,
                source,
                total,
                page,
                pages,
            } => {
                if results.visible_child_name().as_deref() != Some("music") {
                    results.set_visible_child_name("music");
                }
                if list.is_empty() {
                    set_virtual_music_list(
                        &state,
                        store,
                        songs,
                        list_id,
                        Arc::from([]),
                        LIST_DEFAULT,
                    );
                    rebuild_search_pager(pager, &state, pages, page);
                    let tip = if let Some(err) = err {
                        format!("搜索失败（{source}）：{err}")
                    } else {
                        format!("没有搜索结果（{source}）")
                    };
                    status.set_text(&tip);
                } else {
                    let next = state.player.stash_and_slim(&list);
                    if total > 0 {
                        status.set_text(&format!("找到 {total} 首单曲"));
                    } else {
                        status.set_text(&format!("找到 {} 首单曲", list.len()));
                    }
                    set_virtual_music_list(&state, store, songs, list_id, next, LIST_DEFAULT);
                    rebuild_search_pager(pager, &state, pages, page);
                }
            }
        }
        // Fall through: a newer keyword/nonce may already be waiting.
    }

    if keyword.is_empty() {
        *last_key.borrow_mut() = None;
        let _ = gen.fetch_add(1, Ordering::Relaxed);
        let _ = pending.lock().take();
        set_virtual_music_list(&state, store, songs, list_id, Arc::from([]), LIST_DEFAULT);
        set_online_songlists(songlist_store, songlist_items, Arc::from([]));
        if results.visible_child_name().as_deref() != Some("music") {
            results.set_visible_child_name("music");
        }
        status.set_text("输入关键词开始搜索");
        rebuild_search_pager(pager, &state, 0, 1);
        return;
    }
    if *last_key.borrow() == Some(key.clone()) {
        return;
    }
    *last_key.borrow_mut() = Some(key);
    let my_gen = gen.fetch_add(1, Ordering::Relaxed) + 1;
    // Drop previous hits immediately so a same-length new search cannot leave stale rows.
    set_virtual_music_list(&state, store, songs, list_id, Arc::from([]), LIST_DEFAULT);
    set_online_songlists(songlist_store, songlist_items, Arc::from([]));
    if search_type == SearchType::SongList {
        if results.visible_child_name().as_deref() != Some("songlists") {
            results.set_visible_child_name("songlists");
        }
    } else if results.visible_child_name().as_deref() != Some("music") {
        results.set_visible_child_name("music");
    }
    status.set_text("搜索中…");
    let state_w = state.clone();
    spawn_fetch(
        "lx-search",
        gen,
        my_gen,
        pending,
        UiWake::Search,
        move || {
            if search_type == SearchType::SongList {
                SearchPayload::SongLists(
                    state_w
                        .sources
                        .search_songlists(&keyword, &source, page)
                        .map_err(|error| error.to_string()),
                )
            } else {
                match state_w.sources.search(&keyword, &source, page) {
                    Ok((result, pages)) => SearchPayload::Music {
                        list: result.list,
                        err: None,
                        source,
                        total: result.total,
                        page,
                        pages,
                    },
                    Err(error) => SearchPayload::Music {
                        list: Vec::new(),
                        err: Some(error.to_string()),
                        source,
                        total: 0,
                        page,
                        pages: 0,
                    },
                }
            }
        },
    );
}

/// A reusable virtualized music list. Only rows near the viewport allocate GTK
/// widgets; the backing `Arc` keeps one shared copy of the song metadata.
fn virtual_music_view(
    state: &Arc<AppState>,
) -> (
    ListView,
    gio::ListStore,
    Rc<RefCell<Arc<[MusicInfo]>>>,
    Rc<RefCell<String>>,
) {
    virtual_music_view_styled(state, RowStyle::WIDE)
}

fn virtual_music_view_styled(
    state: &Arc<AppState>,
    style: RowStyle,
) -> (
    ListView,
    gio::ListStore,
    Rc<RefCell<Arc<[MusicInfo]>>>,
    Rc<RefCell<String>>,
) {
    let view = ListView::default();
    view.set_vexpand(true);
    let store = gio::ListStore::new::<StringObject>();
    // NoSelection: Adwaita :selected uses accent_fg (white) and paints our
    // row buttons unreadable. Playing track is highlighted via `.active`.
    let selection = NoSelection::new(Some(store.clone()));
    view.set_model(Some(&selection));

    let songs: Rc<RefCell<Arc<[MusicInfo]>>> = Rc::new(RefCell::new(Arc::from([])));
    let list_id = Rc::new(RefCell::new(String::new()));
    let factory = SignalListItemFactory::new();
    let state_setup = state.clone();
    let songs_setup = songs.clone();
    let list_id_setup = list_id.clone();
    let store_setup = store.clone();
    factory.connect_setup(move |_, obj| {
        let list_item = obj.downcast_ref::<ListItem>().expect("ListItem").clone();
        list_item.set_activatable(true);
        let row = setup_music_row(
            &state_setup,
            songs_setup.clone(),
            list_id_setup.clone(),
            store_setup.clone(),
            list_item.clone(),
            style,
        );
        list_item.set_child(Some(&row));
    });
    let state_bind = state.clone();
    let songs_bind = songs.clone();
    factory.connect_bind(move |_, obj| {
        let item = obj.downcast_ref::<ListItem>().expect("ListItem");
        let index = item.position() as usize;
        let list = songs_bind.borrow();
        let Some(music) = list.get(index) else {
            return;
        };
        let Some(row) = item.child().and_downcast::<GtkBox>() else {
            return;
        };
        bind_music_row(&row, &state_bind, index, music);
    });
    view.set_factory(Some(&factory));

    let store_activate = store.clone();
    let state_activate = state.clone();
    let songs_activate = songs.clone();
    let list_id_activate = list_id.clone();
    view.connect_activate(move |_, pos| {
        let index = pos as usize;
        let list = songs_activate.borrow().clone();
        if index >= list.len() {
            return;
        }
        state_activate.play_from_list(&list_id_activate.borrow(), list, index);
        refresh_music_list_store(&store_activate);
    });

    (view, store, songs, list_id)
}

fn play_all_from_virtual(
    state: &Arc<AppState>,
    songs: &Rc<RefCell<Arc<[MusicInfo]>>>,
    list_id: &Rc<RefCell<String>>,
    store: &gio::ListStore,
) {
    let list = songs.borrow().clone();
    if list.is_empty() {
        state.toast("列表为空，无法播放");
        return;
    }
    state.play_from_list(&list_id.borrow(), list, 0);
    refresh_music_list_store(store);
}

fn make_play_all_button(
    state: Arc<AppState>,
    songs: Rc<RefCell<Arc<[MusicInfo]>>>,
    list_id: Rc<RefCell<String>>,
    store: gio::ListStore,
) -> Button {
    let btn = Button::with_label("播放全部");
    btn.add_css_class("lx-pill-primary");
    btn.connect_clicked(move |_| {
        play_all_from_virtual(&state, &songs, &list_id, &store);
    });
    btn
}

fn reset_index_store(store: &gio::ListStore, new_n: u32) {
    let old_n = store.n_items();
    if old_n > 0 {
        store.splice(0, old_n, &[] as &[StringObject]);
    }
    if new_n > 0 {
        let objects: Vec<StringObject> = (0..new_n)
            .map(|i| StringObject::new(&i.to_string()))
            .collect();
        store.splice(0, 0, &objects);
    }
}

fn refresh_music_list_store(store: &gio::ListStore) {
    let n = store.n_items();
    if n > 0 {
        store.items_changed(0, n, n);
    }
}

fn set_virtual_music_list(
    state: &Arc<AppState>,
    store: &gio::ListStore,
    songs: &Rc<RefCell<Arc<[MusicInfo]>>>,
    list_id: &Rc<RefCell<String>>,
    next: Arc<[MusicInfo]>,
    next_list_id: &str,
) {
    let new_n = next.len() as u32;
    *list_id.borrow_mut() = next_list_id.to_string();
    let stored = if next.is_empty() {
        next
    } else {
        state.player.stash_and_slim_arc(next)
    };
    *songs.borrow_mut() = stored;
    // Always rebuild index objects. Same-length searches reuse StringObject
    // identities under resize_index_store, and GTK ListView may skip rebind —
    // leaving the previous song titles on screen.
    reset_index_store(store, new_n);
    if new_n == 0 {
        crate::core::mem::trim_rss();
    }
}

fn set_online_songlists(
    store: &gio::ListStore,
    items: &Rc<RefCell<Arc<[OnlineSongList]>>>,
    next: Arc<[OnlineSongList]>,
) -> usize {
    let count = next.len();
    *items.borrow_mut() = next;
    reset_index_store(store, count as u32);
    count
}

fn bind_songlist_labels(root: &impl glib::object::IsA<gtk::Widget>, item: &OnlineSongList) {
    if let Some(title) = named_widget::<Label>(root, "title") {
        title.set_text(&item.name);
    }
    if let Some(sub) = named_widget::<Label>(root, "sub") {
        let sub_text = if item.total > 0 {
            format!("共 {} 首 · {}", item.total, item.author)
        } else if item.author.is_empty() {
            String::from("歌单")
        } else {
            item.author.clone()
        };
        sub.set_text(&sub_text);
    }
    if let Some(badge) = named_widget::<Label>(root, "badge") {
        let plays = if item.play_count.is_empty() {
            String::new()
        } else {
            item.play_count.clone()
        };
        if plays.is_empty() {
            badge.set_visible(false);
        } else {
            badge.set_visible(true);
            badge.set_text(&format!("▶ {}", plays));
        }
    }
    let widget: gtk::Widget = root.clone().upcast();
    if let Some(cover) = unsafe { widget.data::<CoverView>("lx-cover").map(|p| p.as_ref()) } {
        cover.set_seed(seed_of(&item.name));
    }
}

fn virtual_songlist_grid(
    state: &Arc<AppState>,
    return_to: Page,
) -> (GridView, gio::ListStore, Rc<RefCell<Arc<[OnlineSongList]>>>) {
    let items: Rc<RefCell<Arc<[OnlineSongList]>>> = Rc::new(RefCell::new(Arc::from([])));
    let store = gio::ListStore::new::<StringObject>();
    let factory = SignalListItemFactory::new();
    factory.connect_setup({
        let items = items.clone();
        let state = state.clone();
        move |_, obj| {
            let list_item = obj.downcast_ref::<ListItem>().expect("ListItem").clone();
            // Tile from mock-up 02: square abstract cover + play count chip + two text lines.
            // Plain box + click controller keeps the exact 167px geometry (a Button
            // adds its own padding and would push the tile to 191px).
            let card = GtkBox::new(Orientation::Vertical, 0);
            card.add_css_class("lx-card-tile");
            card.set_halign(Align::Center);
            card.set_size_request(167, 200);

            let cover = CoverView::new(165, 12);
            let badge = Label::new(None);
            badge.set_widget_name("badge");
            badge.add_css_class("lx-tile-badge");
            badge.set_halign(Align::Start);
            badge.set_valign(Align::Start);
            badge.set_margin_start(8);
            badge.set_margin_top(8);
            let overlay = gtk::Overlay::new();
            overlay.set_child(Some(cover.widget()));
            overlay.add_overlay(&badge);

            let footer = GtkBox::new(Orientation::Vertical, 3);
            footer.add_css_class("lx-tile-footer");
            // 143 + the footer's 12px padding on both sides = the 167px tile width.
            footer.set_size_request(141, -1);
            // Caps track the user's type size so the tile width stays 167px.
            let font_size = state.settings.read().font_size;
            let title = Label::new(None);
            title.set_widget_name("title");
            title.add_css_class("lx-tile-title");
            title.set_ellipsize(EllipsizeMode::End);
            title.set_max_width_chars(theme::char_cap(132.0, 13.0, font_size));
            title.set_halign(Align::Start);
            title.set_xalign(0.0);
            let sub = Label::new(None);
            sub.set_widget_name("sub");
            sub.add_css_class("lx-tile-sub");
            sub.set_ellipsize(EllipsizeMode::End);
            sub.set_max_width_chars(theme::char_cap(132.0, 11.0, font_size));
            sub.set_halign(Align::Start);
            sub.set_xalign(0.0);
            footer.append(&title);
            footer.append(&sub);

            let box_ = GtkBox::new(Orientation::Vertical, 0);
            box_.append(&overlay);
            box_.append(&footer);
            card.append(&box_);

            let items_c = items.clone();
            let state_c = state.clone();
            let li = list_item.downgrade();
            let click = gtk::GestureClick::new();
            click.set_button(1);
            click.connect_released(move |_, _, _, _| {
                let Some(li) = li.upgrade() else {
                    return;
                };
                let index = li.position() as usize;
                if let Some(item) = items_c.borrow().get(index).cloned() {
                    open_online_songlist(&state_c, item, return_to);
                }
            });
            card.add_controller(click);
            unsafe {
                card.set_data("lx-cover", cover);
            }
            list_item.set_child(Some(&card));
        }
    });
    factory.connect_bind({
        let items = items.clone();
        move |_, obj| {
            let item = obj.downcast_ref::<ListItem>().expect("ListItem");
            let index = item.position() as usize;
            let Some(list) = items.borrow().get(index).cloned() else {
                return;
            };
            let Some(card) = item.child() else {
                return;
            };
            bind_songlist_labels(&card, &list);
        }
    });
    let view = GridView::new(Some(NoSelection::new(Some(store.clone()))), Some(factory));
    view.set_max_columns(5);
    view.set_min_columns(2);
    view.set_vexpand(true);
    view.set_hexpand(true);
    {
        let items = items.clone();
        let state = state.clone();
        view.connect_activate(move |_, pos| {
            if let Some(item) = items.borrow().get(pos as usize).cloned() {
                open_online_songlist(&state, item, return_to);
            }
        });
    }
    (view, store, items)
}

/// Renders songlist tiles into a FlowBox using the mock-up 02 geometry
/// (167×200 tile, square abstract cover, play-count chip, two text lines).
fn render_songlist_tiles(
    flow: &gtk::FlowBox,
    state: &Arc<AppState>,
    lists: &[OnlineSongList],
    return_to: Page,
) {
    while let Some(child) = flow.first_child() {
        flow.remove(&child);
    }
    for item in lists {
        let card = GtkBox::new(Orientation::Vertical, 0);
        card.add_css_class("lx-card-tile");
        card.set_size_request(165, -1);
        card.set_halign(Align::Center);
        card.set_valign(Align::Start);

        let cover = CoverView::new(165, 12);
        let badge = Label::new(None);
        badge.set_widget_name("badge");
        badge.add_css_class("lx-tile-badge");
        badge.set_halign(Align::Start);
        badge.set_valign(Align::Start);
        badge.set_margin_start(8);
        badge.set_margin_top(8);
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(cover.widget()));
        overlay.add_overlay(&badge);

        let footer = GtkBox::new(Orientation::Vertical, 3);
        footer.add_css_class("lx-tile-footer");
        footer.set_size_request(141, -1);
        // Caps track the user's type size so the tile width stays 165px.
        let font_size = state.settings.read().font_size;
        let title = Label::new(None);
        title.set_widget_name("title");
        title.add_css_class("lx-tile-title");
        title.set_ellipsize(EllipsizeMode::End);
        title.set_max_width_chars(theme::char_cap(132.0, 13.0, font_size));
        title.set_halign(Align::Start);
        title.set_xalign(0.0);
        let sub = Label::new(None);
        sub.set_widget_name("sub");
        sub.add_css_class("lx-tile-sub");
        sub.set_ellipsize(EllipsizeMode::End);
        sub.set_max_width_chars(theme::char_cap(132.0, 11.0, font_size));
        sub.set_halign(Align::Start);
        sub.set_xalign(0.0);
        footer.append(&title);
        footer.append(&sub);

        card.append(&overlay);
        card.append(&footer);
        unsafe {
            card.set_data("lx-cover", cover);
        }
        bind_songlist_labels(&card, item);

        let click = gtk::GestureClick::new();
        click.set_button(1);
        let state_c = state.clone();
        let item_c = item.clone();
        click.connect_released(move |_, _, _, _| {
            open_online_songlist(&state_c, item_c.clone(), return_to);
        });
        card.add_controller(click);
        flow.append(&card);
    }
}

fn songlist_status_text(_source: Source, count: usize) -> String {
    if count == 0 {
        "暂无歌单数据，请稍后重试或切换平台。".into()
    } else {
        format!("共 {count} 个歌单")
    }
}

fn discovery_sources(_state: &Arc<AppState>) -> Vec<Source> {
    Source::all_online().to_vec()
}

fn build_songlist_page(state: &Arc<AppState>) -> GtkBox {
    let page = page_shell();
    let source_bar = GtkBox::new(Orientation::Horizontal, 0);
    source_bar.add_css_class("lx-segmented");
    source_bar.set_valign(Align::Center);
    source_bar.set_halign(Align::End);
    let mut source_leader: Option<ToggleButton> = None;
    for src in discovery_sources(state) {
        let btn = ToggleButton::with_label(src.short());
        if let Some(ref leader) = source_leader {
            btn.set_group(Some(leader));
        } else {
            source_leader = Some(btn.clone());
        }
        if state.navigation.songlist_source.lock().as_str() == src.id() {
            btn.set_active(true);
        }
        let state = state.clone();
        let id = src.id().to_string();
        btn.connect_toggled(move |b| {
            if b.is_active() {
                *state.navigation.songlist_source.lock() = id.clone();
                state.navigation.songlist_tag_id.lock().clear();
                bus::emit(UiWake::Data);
            }
        });
        source_bar.append(&btn);
    }
    // platform switch is placed on the tag row (mock-up 02 top-right)

    let sort_bar = GtkBox::new(Orientation::Horizontal, 0);
    sort_bar.add_css_class("lx-segmented");
    sort_bar.set_valign(Align::Center);
    let mut sort_leader: Option<ToggleButton> = None;
    for (id, name) in [("new", "最新"), ("hot", "最热"), ("recommend", "推荐")] {
        let btn = ToggleButton::with_label(name);

        if let Some(ref leader) = sort_leader {
            btn.set_group(Some(leader));
        } else {
            sort_leader = Some(btn.clone());
        }
        if state.navigation.songlist_sort.lock().as_str() == id {
            btn.set_active(true);
        }
        let state = state.clone();
        btn.connect_toggled(move |b| {
            if b.is_active() {
                *state.navigation.songlist_sort.lock() = id.to_string();
                bus::emit(UiWake::Data);
            }
        });
        sort_bar.append(&btn);
    }
    // sort chips live in the section header, not as a separate bar

    // Hot tags + 「更多分类」popover (desktop TagList).
    let tag_bar = GtkBox::new(Orientation::Horizontal, 6);
    tag_bar.add_css_class("lx-chip-bar");
    tag_bar.set_hexpand(true);
    let tag_chips = GtkBox::new(Orientation::Horizontal, 6);
    tag_chips.set_hexpand(false);
    // Tags scroll horizontally so a long category list can never widen the window.
    let tag_strip = ScrolledWindow::builder()
        .hscrollbar_policy(PolicyType::Automatic)
        .vscrollbar_policy(PolicyType::Never)
        .hexpand(true)
        .child(&tag_chips)
        .build();
    tag_strip.set_valign(Align::Center);
    tag_bar.append(&tag_strip);
    let more_btn = MenuButton::new();
    more_btn.set_label("更多分类");
    more_btn.add_css_class("lx-tab");
    more_btn.set_valign(Align::Center);
    let tag_popover = Popover::new();
    let tag_popover_box = GtkBox::new(Orientation::Vertical, 8);
    tag_popover_box.set_margin_top(8);
    tag_popover_box.set_margin_bottom(8);
    tag_popover_box.set_margin_start(10);
    tag_popover_box.set_margin_end(10);
    let tag_scroll = ScrolledWindow::builder()
        .hscrollbar_policy(PolicyType::Never)
        .vscrollbar_policy(PolicyType::Automatic)
        .min_content_height(280)
        .max_content_height(420)
        .min_content_width(360)
        .child(&tag_popover_box)
        .build();
    tag_popover.set_child(Some(&tag_scroll));
    more_btn.set_popover(Some(&tag_popover));
    tag_bar.append(&more_btn);
    let tag_spacer = GtkBox::new(Orientation::Horizontal, 0);
    tag_spacer.set_hexpand(true);
    tag_bar.append(&tag_spacer);
    tag_bar.append(&source_bar);
    page.append(&tag_bar);

    // ---- TODAY'S SPECIAL banner (mock-up 02)
    let banner = GtkBox::new(Orientation::Horizontal, 0);
    banner.add_css_class("lx-banner");
    let banner_text = GtkBox::new(Orientation::Vertical, 6);
    banner_text.set_valign(Align::Center);
    let kicker = Label::new(Some("TODAY'S SPECIAL"));
    kicker.add_css_class("lx-banner-kicker");
    kicker.set_halign(Align::Start);
    let banner_title = Label::new(Some("每日精选歌单，陪你度过今天"));
    banner_title.add_css_class("lx-banner-title");
    banner_title.set_halign(Align::Start);
    let banner_sub = Label::new(Some("精选各平台高热度歌单，一键开始播放"));
    banner_sub.add_css_class("lx-banner-sub");
    banner_sub.set_halign(Align::Start);
    banner_text.append(&kicker);
    banner_text.append(&banner_title);
    banner_text.append(&banner_sub);
    banner.append(&banner_text);
    let banner_spacer = GtkBox::new(Orientation::Horizontal, 0);
    banner_spacer.set_hexpand(true);
    banner.append(&banner_spacer);
    let banner_play = Button::with_label("立即播放");
    banner_play.add_css_class("lx-pill-primary");
    banner_play.set_valign(Align::Center);
    banner.append(&banner_play);
    page.append(&banner);

    let list_header = GtkBox::new(Orientation::Horizontal, 8);
    let list_title = Label::new(Some("热门推荐歌单"));
    list_title.add_css_class("lx-section-title");
    list_header.append(&list_title);
    let list_status = Label::new(Some("加载分类与歌单…"));
    list_status.add_css_class("lx-page-count");
    list_status.set_margin_start(12);
    list_status.set_valign(Align::End);
    list_status.set_margin_bottom(2);
    list_header.append(&list_status);
    let header_spacer = GtkBox::new(Orientation::Horizontal, 0);
    header_spacer.set_hexpand(true);
    list_header.append(&header_spacer);
    let refresh_grid = Button::from_icon_name("view-refresh-symbolic");
    refresh_grid.add_css_class("lx-icon-btn");
    refresh_grid.set_tooltip_text(Some("刷新歌单"));
    list_header.append(&refresh_grid);
    list_header.append(&sort_bar);

    // Five 167px tiles per row with 24px gutters: a FlowBox gives exact control,
    // where GtkGridView stretches items to the column width.
    let flow = gtk::FlowBox::new();
    flow.set_max_children_per_line(5);
    flow.set_min_children_per_line(1);
    flow.set_selection_mode(gtk::SelectionMode::None);
    flow.set_column_spacing(16);
    flow.set_row_spacing(20);
    flow.set_valign(Align::Start);
    flow.set_halign(Align::Fill);
    let flow_items: Rc<RefCell<Vec<OnlineSongList>>> = Rc::new(RefCell::new(Vec::new()));
    {
        let state_b = state.clone();
        let items_b = flow_items.clone();
        banner_play.connect_clicked(move |_| {
            if let Some(first) = items_b.borrow().first().cloned() {
                open_online_songlist(&state_b, first, Page::SongList);
            } else {
                state_b.toast("歌单还在加载中");
            }
        });
    }
    let state_g = state.clone();
    let flow_c = flow.clone();
    let flow_items_c = flow_items.clone();
    let list_status_c = list_status.clone();
    let fetched_songlist = Rc::new(RefCell::new(None::<(String, String, String, u64)>));
    let fetched_songlist_c = fetched_songlist.clone();
    let requested_songlist = Rc::new(RefCell::new(None::<(String, String, String, u64)>));
    let cached_tags: Rc<RefCell<Option<(String, SongListTags)>>> = Rc::new(RefCell::new(None));
    let last_tag_ui = Rc::new(RefCell::new((String::new(), String::new())));
    let tags_requested_for = Rc::new(RefCell::new(None::<String>));
    let tag_chips_c = tag_chips.clone();
    let tag_popover_box_c = tag_popover_box.clone();
    let tag_popover_c = tag_popover.clone();
    let grid_gen = Arc::new(AtomicU64::new(0));
    let grid_pending: Arc<
        SyncMutex<
            Option<(
                u64,
                (
                    (String, String, String, u64),
                    Source,
                    FetchResult<Vec<OnlineSongList>>,
                ),
            )>,
        >,
    > = Arc::new(SyncMutex::new(None));
    let tags_gen = Arc::new(AtomicU64::new(0));
    let tags_pending: Arc<SyncMutex<Option<(u64, (String, FetchResult<SongListTags>))>>> =
        Arc::new(SyncMutex::new(None));

    let select_tag: Rc<dyn Fn(String)> = Rc::new({
        let state = state.clone();
        move |id: String| {
            *state.navigation.songlist_tag_id.lock() = id;
            bus::emit(UiWake::Data);
        }
    });

    let rebuild_tag_ui: Rc<dyn Fn(&SongListTags, &str)> = Rc::new({
        let select_tag = select_tag.clone();
        let tag_chips = tag_chips_c.clone();
        let tag_popover_box = tag_popover_box_c.clone();
        let tag_popover = tag_popover_c.clone();
        move |tags: &SongListTags, selected: &str| {
            while let Some(c) = tag_chips.first_child() {
                tag_chips.remove(&c);
            }
            while let Some(c) = tag_popover_box.first_child() {
                tag_popover_box.remove(&c);
            }
            let mut leader: Option<ToggleButton> = None;
            let push_chip = |parent: &GtkBox,
                             leader: &mut Option<ToggleButton>,
                             tag: &SongListTag,
                             selected: &str,
                             select_tag: &Rc<dyn Fn(String)>| {
                let btn = ToggleButton::with_label(&tag.name);
                btn.add_css_class("lx-tab");
                if let Some(ref l) = leader {
                    btn.set_group(Some(l));
                } else {
                    *leader = Some(btn.clone());
                }
                if tag.id == selected {
                    btn.set_active(true);
                }
                let select_tag = select_tag.clone();
                let id = tag.id.clone();
                btn.connect_toggled(move |b| {
                    if b.is_active() {
                        select_tag(id.clone());
                    }
                });
                parent.append(&btn);
            };
            let default = SongListTag {
                id: String::new(),
                name: "默认".into(),
            };
            push_chip(&tag_chips, &mut leader, &default, selected, &select_tag);
            for tag in tags.hot.iter().take(10) {
                push_chip(&tag_chips, &mut leader, tag, selected, &select_tag);
            }

            let add_group = |title: &str, list: &[SongListTag]| {
                if list.is_empty() {
                    return;
                }
                let title_l = Label::new(Some(title));
                title_l.add_css_class("lx-section-title");
                title_l.set_halign(Align::Start);
                tag_popover_box.append(&title_l);
                let mut row = GtkBox::new(Orientation::Horizontal, 6);
                for (i, tag) in list.iter().enumerate() {
                    if i > 0 && i % 6 == 0 {
                        tag_popover_box.append(&row);
                        row = GtkBox::new(Orientation::Horizontal, 6);
                    }
                    let btn = Button::with_label(&tag.name);
                    btn.add_css_class("lx-tab");
                    let select_tag = select_tag.clone();
                    let id = tag.id.clone();
                    let popover = tag_popover.clone();
                    btn.connect_clicked(move |_| {
                        select_tag(id.clone());
                        popover.popdown();
                    });
                    row.append(&btn);
                }
                tag_popover_box.append(&row);
            };
            if !tags.hot.is_empty() {
                add_group("热门标签", &tags.hot);
            }
            for group in &tags.groups {
                add_group(&group.name, &group.tags);
            }
        }
    });

    let fetch_songlists: Rc<dyn Fn()> = Rc::new({
        let state_g = state_g.clone();
        let grid_gen = grid_gen.clone();
        let grid_pending = grid_pending.clone();
        let list_status_c = list_status_c.clone();
        let requested_songlist = requested_songlist.clone();
        move || {
            list_status_c.set_text("加载中…");
            let current = (
                state_g.navigation.songlist_source.lock().clone(),
                state_g.navigation.songlist_sort.lock().clone(),
                state_g.navigation.songlist_tag_id.lock().clone(),
                state_g.source_epoch.load(Ordering::Relaxed),
            );
            *requested_songlist.borrow_mut() = Some(current.clone());
            let my_gen = grid_gen.fetch_add(1, Ordering::Relaxed) + 1;
            let state_w = state_g.clone();
            spawn_fetch(
                "lx-songlists",
                &grid_gen,
                my_gen,
                &grid_pending,
                UiWake::Data,
                move || {
                    let source = Source::from_id(&current.0);
                    let lists = state_w
                        .sources
                        .song_lists(source, &current.1, &current.2)
                        .map_err(|error| error.to_string());
                    (current, source, lists)
                },
            );
        }
    });
    let fetch_tags: Rc<dyn Fn()> = Rc::new({
        let state_g = state_g.clone();
        let tags_gen = tags_gen.clone();
        let tags_pending = tags_pending.clone();
        let tags_requested_for = tags_requested_for.clone();
        move || {
            let source_id = state_g.navigation.songlist_source.lock().clone();
            *tags_requested_for.borrow_mut() = Some(source_id.clone());
            let my_gen = tags_gen.fetch_add(1, Ordering::Relaxed) + 1;
            let state_w = state_g.clone();
            spawn_fetch(
                "lx-songlist-tags",
                &tags_gen,
                my_gen,
                &tags_pending,
                UiWake::Data,
                move || {
                    let source = Source::from_id(&source_id);
                    let tags = state_w
                        .sources
                        .song_list_tags(source)
                        .map_err(|error| error.to_string());
                    (source_id, tags)
                },
            );
        }
    });
    refresh_grid.connect_clicked({
        let fetch = fetch_songlists.clone();
        let fetch_tags = fetch_tags.clone();
        let cached_tags = cached_tags.clone();
        let tags_requested_for = tags_requested_for.clone();
        let requested_songlist = requested_songlist.clone();
        let state = state.clone();
        move |_| {
            *cached_tags.borrow_mut() = None;
            *tags_requested_for.borrow_mut() = None;
            *requested_songlist.borrow_mut() = None;
            state.navigation.songlist_tag_id.lock().clear();
            fetch_tags();
            fetch();
        }
    });
    bind_page_refresh(&page, &[Page::SongList, Page::SongListDetail], {
        let fetch_songlists = fetch_songlists.clone();
        let fetch_tags = fetch_tags.clone();
        let rebuild_tag_ui = rebuild_tag_ui.clone();
        let cached_tags = cached_tags.clone();
        let last_tag_ui = last_tag_ui.clone();
        let tags_requested_for = tags_requested_for.clone();
        let requested_songlist = requested_songlist.clone();
        move || {
            if !matches!(
                *state_g.navigation.page.lock(),
                Page::SongList | Page::SongListDetail
            ) {
                return;
            }
            let source_id = state_g.navigation.songlist_source.lock().clone();
            let selected_tag = state_g.navigation.songlist_tag_id.lock().clone();
            if let Some((sid, tags)) =
                take_if_current(&tags_pending, &tags_gen).filter(|(sid, _)| sid == &source_id)
            {
                let tags = match tags {
                    Ok(tags) => tags,
                    Err(error) => {
                        state_g.toast(format!("标签加载失败: {error}"));
                        return;
                    }
                };
                let sel = if sid == source_id {
                    selected_tag.as_str()
                } else {
                    ""
                };
                rebuild_tag_ui(&tags, sel);
                *last_tag_ui.borrow_mut() = (sid.clone(), sel.to_string());
                *tags_requested_for.borrow_mut() = Some(sid.clone());
                *cached_tags.borrow_mut() = Some((sid, tags));
            } else {
                let need_tags = cached_tags
                    .borrow()
                    .as_ref()
                    .map(|(s, _)| s.as_str() != source_id)
                    .unwrap_or(true);
                if need_tags {
                    if tags_requested_for.borrow().as_deref() != Some(source_id.as_str()) {
                        *tags_requested_for.borrow_mut() = Some(source_id.clone());
                        fetch_tags();
                    }
                } else {
                    let want = (source_id.clone(), selected_tag.clone());
                    if *last_tag_ui.borrow() != want {
                        if let Some((_, tags)) = cached_tags.borrow().clone() {
                            rebuild_tag_ui(&tags, &selected_tag);
                            *last_tag_ui.borrow_mut() = want;
                        }
                    }
                }
            }
            let current = (
                state_g.navigation.songlist_source.lock().clone(),
                state_g.navigation.songlist_sort.lock().clone(),
                state_g.navigation.songlist_tag_id.lock().clone(),
                state_g.source_epoch.load(Ordering::Relaxed),
            );
            if let Some((key, source, lists)) =
                take_if_current(&grid_pending, &grid_gen).filter(|payload| payload.0 == current)
            {
                let lists = match lists {
                    Ok(lists) => lists,
                    Err(error) => {
                        list_status_c.set_text(&format!("歌单加载失败: {error}"));
                        return;
                    }
                };
                *flow_items_c.borrow_mut() = lists.clone();
                let count = lists.len();
                render_songlist_tiles(&flow_c, &state_g, &lists, Page::SongList);
                let tag_hint = if current.2.is_empty() {
                    String::new()
                } else {
                    " · 已按分类筛选".into()
                };
                list_status_c.set_text(&format!(
                    "{}{tag_hint}",
                    songlist_status_text(source, count)
                ));
                *fetched_songlist_c.borrow_mut() = Some(key.clone());
                *requested_songlist.borrow_mut() = Some(key);
            }
            if *fetched_songlist_c.borrow() != Some(current.clone()) {
                *flow_items_c.borrow_mut() = Vec::new();
                render_songlist_tiles(&flow_c, &state_g, &[], Page::SongList);
                if *requested_songlist.borrow() != Some(current.clone()) {
                    *requested_songlist.borrow_mut() = Some(current);
                    fetch_songlists();
                }
            }
        }
    });
    let scroll = ScrolledWindow::builder().vexpand(true).child(&flow).build();
    scroll.set_hexpand(true);

    // Detail songs stay in the ListView template; coming back only rebinds labels.
    let (detail, detail_store, detail_songs, detail_list_id) = virtual_music_view(state);
    let detail_header = GtkBox::new(Orientation::Horizontal, 8);
    let back = Button::with_label("← 返回");
    back.add_css_class("lx-pill-soft");
    back.add_css_class("lx-btn-back");
    let state_back = state.clone();
    let detail_store_back = detail_store.clone();
    let detail_songs_back = detail_songs.clone();
    let detail_list_id_back = detail_list_id.clone();
    let last_detail: Rc<RefCell<Option<(Option<(Source, String)>, u64, u32)>>> =
        Rc::new(RefCell::new(None));
    let last_detail_back = last_detail.clone();
    let detail_gen = Arc::new(AtomicU64::new(0));
    let detail_gen_back = detail_gen.clone();
    let detail_pending: Arc<
        SyncMutex<
            Option<(
                u64,
                (String, String, FetchResult<crate::core::models::MusicPage>),
            )>,
        >,
    > = Arc::new(SyncMutex::new(None));
    let detail_pending_back = detail_pending.clone();

    back.connect_clicked(move |_| {
        // Cancel in-flight detail load and drop stale tracks so the next open is clean.
        let _ = detail_gen_back.fetch_add(1, Ordering::Relaxed);
        let _ = detail_pending_back.lock().take();
        *last_detail_back.borrow_mut() = None;
        set_virtual_music_list(
            &state_back,
            &detail_store_back,
            &detail_songs_back,
            &detail_list_id_back,
            Arc::from([]),
            "",
        );
        *state_back.navigation.selected_songlist.lock() = None;
        let return_to = *state_back.navigation.songlist_return_page.lock();
        state_back.goto_page(return_to);
    });
    detail_header.append(&back);
    let detail_status = Label::new(None);
    detail_status.add_css_class("lx-status");
    detail_status.set_halign(Align::Start);
    detail_status.set_hexpand(true);
    detail_header.append(&detail_status);
    let detail_play = make_play_all_button(
        state.clone(),
        detail_songs.clone(),
        detail_list_id.clone(),
        detail_store.clone(),
    );
    detail_play.set_label("播放当前页");
    detail_header.append(&detail_play);
    let detail_pager = GtkBox::new(Orientation::Horizontal, 8);
    detail_pager.set_halign(Align::Center);
    let previous = Button::with_label("上一页");
    let next_page = Button::with_label("下一页");
    let page_label = Label::new(Some("第 1 页 · 每页最多 100 首"));
    for (button, forward) in [(&previous, false), (&next_page, true)] {
        let state = state.clone();
        button.connect_clicked(move |_| {
            let page = state.navigation.songlist_page.load(Ordering::Relaxed);
            state.navigation.songlist_page.store(
                if forward {
                    page.saturating_add(1).min(100_000)
                } else {
                    page.saturating_sub(1).max(1)
                },
                Ordering::Relaxed,
            );
            bus::emit(UiWake::Data);
        });
    }
    let retry = Button::with_label("重新加载");
    {
        let last = last_detail.clone();
        retry.connect_clicked(move |_| {
            *last.borrow_mut() = None;
            bus::emit(UiWake::Data);
        });
    }
    detail_pager.append(&previous);
    detail_pager.append(&page_label);
    detail_pager.append(&next_page);
    detail_pager.append(&retry);

    let detail_scroll = ScrolledWindow::builder()
        .vexpand(true)
        .child(&detail)
        .build();
    detail_scroll.set_hexpand(true);

    let body = Stack::new();
    body.set_vexpand(true);
    body.set_hexpand(true);
    let list_box = GtkBox::new(Orientation::Vertical, 8);
    list_box.append(&list_header);
    list_box.append(&scroll);
    body.add_named(&list_box, Some("list"));
    let detail_box = GtkBox::new(Orientation::Vertical, 8);
    detail_box.append(&detail_header);
    detail_box.append(&detail_scroll);
    detail_box.append(&detail_pager);
    body.add_named(&detail_box, Some("detail"));
    page.append(&body);
    let state_d = state.clone();
    let detail_store_c = detail_store.clone();
    let detail_songs_c = detail_songs.clone();
    let detail_list_id_c = detail_list_id.clone();
    let body_c = body.clone();
    let detail_status_c = detail_status.clone();
    let last_detail_c = last_detail.clone();
    bind_page_refresh(&page, &[Page::SongList, Page::SongListDetail], move || {
        if !matches!(
            *state_d.navigation.page.lock(),
            Page::SongList | Page::SongListDetail
        ) {
            return;
        }
        let on_detail = *state_d.navigation.page.lock() == Page::SongListDetail;
        let want = if on_detail { "detail" } else { "list" };
        if body_c.visible_child_name().as_deref() != Some(want) {
            body_c.set_visible_child_name(want);
        }
        let current = (
            state_d
                .navigation
                .selected_songlist
                .lock()
                .as_ref()
                .map(|list| (list.source, list.id.clone())),
            state_d.source_epoch.load(Ordering::Relaxed),
            state_d.navigation.songlist_page.load(Ordering::Relaxed),
        );
        if last_detail_c.borrow().as_ref() != Some(&current) {
            detail_gen.fetch_add(1, Ordering::Relaxed);
            detail_pending.lock().take();
        }
        if let Some((name, author, songs)) = take_if_current(&detail_pending, &detail_gen) {
            let songs = match songs {
                Ok(songs) => songs,
                Err(error) => {
                    detail_status_c.set_text(&format!("歌单加载失败: {error}"));
                    previous.set_sensitive(current.2 > 1);
                    retry.set_sensitive(true);
                    return;
                }
            };
            previous.set_sensitive(current.2 > 1);
            next_page.set_sensitive(songs.has_more && current.2 < 100_000);
            retry.set_sensitive(true);
            page_label.set_text(&format!("第 {} 页 · 每页最多 100 首", current.2));
            let songs: Arc<[MusicInfo]> = Arc::from(songs.songs);
            if songs.is_empty() {
                detail_status_c.set_text("本页没有可显示的歌曲。");
            } else {
                detail_status_c.set_text(&format!("{} · {} · {} 首", name, author, songs.len()));
            }
            set_virtual_music_list(
                &state_d,
                &detail_store_c,
                &detail_songs_c,
                &detail_list_id_c,
                songs,
                crate::core::models::LIST_TEMP,
            );
        }
        if !on_detail {
            return;
        }
        if *last_detail_c.borrow() == Some(current.clone()) {
            return;
        }
        let requested_page = current.2;
        *last_detail_c.borrow_mut() = Some(current);
        previous.set_sensitive(false);
        next_page.set_sensitive(false);
        retry.set_sensitive(false);
        page_label.set_text(&format!("正在加载第 {requested_page} 页…"));
        // Drop previous playlist immediately so the UI never shows the last songlist.
        set_virtual_music_list(
            &state_d,
            &detail_store_c,
            &detail_songs_c,
            &detail_list_id_c,
            Arc::from([]),
            "",
        );
        if let Some(list) = state_d.navigation.selected_songlist.lock().clone() {
            detail_status_c.set_text(&format!("加载中 · {} · {}", list.name, list.author));
            let my_gen = detail_gen.fetch_add(1, Ordering::Relaxed) + 1;
            let state_w = state_d.clone();
            spawn_fetch(
                "lx-songlist-detail",
                &detail_gen,
                my_gen,
                &detail_pending,
                UiWake::Data,
                move || {
                    let songs = state_w
                        .sources
                        .song_list_detail_page(&list, requested_page)
                        .map_err(|error| error.to_string());
                    (list.name, list.author, songs)
                },
            );
        } else {
            detail_status_c.set_text("请选择一个歌单");
        }
    });
    page
}

fn build_board_page(state: &Arc<AppState>) -> GtkBox {
    let page = page_frame();
    page.add_css_class("lx-list-page");
    page.set_spacing(0);
    state.navigation.selected_board_id.lock().clear();

    // ---- left card: board list (160 × 520 as in the mock-up)
    let card = GtkBox::new(Orientation::Vertical, 0);
    card.add_css_class("lx-playlist-card");
    card.set_size_request(160, 520);
    card.set_valign(Align::Start);
    card.set_halign(Align::Start);
    card.set_hexpand(false);

    let card_head = GtkBox::new(Orientation::Horizontal, 0);
    let card_title = Label::new(Some("官方榜单"));
    card_title.add_css_class("lx-card-title");
    card_title.set_margin_start(16);
    card_title.set_margin_top(14);
    card_title.set_margin_bottom(6);
    card_head.append(&card_title);
    let head_spacer = GtkBox::new(Orientation::Horizontal, 0);
    head_spacer.set_hexpand(true);
    card_head.append(&head_spacer);
    let card_menu = MenuButton::new();
    card_menu.set_icon_name("view-more-symbolic");
    card_menu.add_css_class("lx-card-menu");
    card_menu.set_margin_top(8);
    card_menu.set_margin_end(6);
    card_head.append(&card_menu);
    card.append(&card_head);

    let boards = GtkBox::new(Orientation::Vertical, 2);
    let board_scroll = ScrolledWindow::builder()
        .hscrollbar_policy(PolicyType::Never)
        .vscrollbar_policy(PolicyType::Automatic)
        .vexpand(true)
        .child(&boards)
        .build();
    card.append(&board_scroll);

    let board_hint = Label::new(Some("加载中…"));
    board_hint.add_css_class("lx-row-sub");
    board_hint.set_margin_start(14);
    board_hint.set_margin_top(8);
    board_hint.set_halign(Align::Start);
    card.append(&board_hint);

    // ---- right column
    let right = GtkBox::new(Orientation::Vertical, 0);
    right.set_hexpand(true);
    right.set_margin_start(60);
    right.set_margin_top(10);

    let head = GtkBox::new(Orientation::Horizontal, 0);
    let title = Label::new(Some("排行榜"));
    title.add_css_class("lx-list-title");
    title.set_valign(Align::End);
    let subtitle = Label::new(None);
    subtitle.add_css_class("lx-page-count");
    subtitle.set_margin_start(12);
    subtitle.set_margin_bottom(4);
    subtitle.set_valign(Align::End);
    head.append(&title);
    head.append(&subtitle);
    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    head.append(&spacer);

    let state_l = state.clone();
    let (songs, song_store, visible_songs, visible_list_id) =
        virtual_music_view_styled(&state_l, RowStyle::BOARD);
    let play_all = make_play_all_button(
        state.clone(),
        visible_songs.clone(),
        visible_list_id.clone(),
        song_store.clone(),
    );
    play_all.remove_css_class("lx-play-all");
    play_all.add_css_class("lx-pill-primary");
    head.append(&play_all);
    right.append(&head);

    let scroll = ScrolledWindow::builder()
        .hexpand(true)
        .vexpand(true)
        .margin_top(14)
        .child(&songs)
        .build();
    right.append(&scroll);

    let body = GtkBox::new(Orientation::Horizontal, 0);
    body.set_vexpand(true);
    body.append(&card);
    body.append(&right);
    page.append(&body);

    // ---- data
    let boards_c = boards.clone();
    let board_hint_c = board_hint.clone();
    let title_c = title.clone();
    let subtitle_c = subtitle.clone();
    let song_store_c = song_store.clone();
    let visible_songs_c = visible_songs.clone();
    let visible_list_id_c = visible_list_id.clone();
    let cached_boards: Rc<RefCell<Vec<Board>>> = Rc::new(RefCell::new(Vec::new()));
    let fetched_boards = Rc::new(RefCell::new(None::<(String, u64)>));

    let board_gen = Arc::new(AtomicU64::new(0));
    let board_pending: Arc<SyncMutex<Option<(u64, ((String, u64), FetchResult<Vec<Board>>))>>> =
        Arc::new(SyncMutex::new(None));
    let loading = Rc::new(std::cell::Cell::new(false));
    let state_b = state.clone();
    let fetch_boards: Rc<dyn Fn()> = Rc::new({
        let state_b = state_b.clone();
        let board_gen = board_gen.clone();
        let board_pending = board_pending.clone();
        let hint = board_hint_c.clone();
        let loading = loading.clone();
        move || {
            hint.set_text("加载中…");
            loading.set(true);
            let source_id = state_b.navigation.board_source.lock().clone();
            let epoch = state_b.source_epoch.load(Ordering::Relaxed);
            let my_gen = board_gen.fetch_add(1, Ordering::Relaxed) + 1;
            let state_w = state_b.clone();
            spawn_fetch(
                "lx-boards",
                &board_gen,
                my_gen,
                &board_pending,
                UiWake::Data,
                move || {
                    let source = Source::from_id(&source_id);
                    (
                        (source_id, epoch),
                        state_w
                            .sources
                            .boards(source)
                            .map_err(|error| error.to_string()),
                    )
                },
            );
        }
    });

    // Platform switcher + manual refresh live in the card's overflow menu.
    {
        let pop = Popover::new();
        pop.add_css_class("lx-menu-popover");
        let pop_box = GtkBox::new(Orientation::Vertical, 2);
        for src in discovery_sources(state) {
            let item = Button::with_label(src.short());
            item.add_css_class("lx-menu-item");
            item.set_halign(Align::Fill);
            let state_s = state.clone();
            let cached = cached_boards.clone();
            let fetched = fetched_boards.clone();
            let pop_c = pop.downgrade();
            let fetch = fetch_boards.clone();
            item.connect_clicked(move |_| {
                *state_s.navigation.board_source.lock() = src.id().to_string();
                state_s.navigation.selected_board_id.lock().clear();
                cached.borrow_mut().clear();
                *fetched.borrow_mut() = None;
                if let Some(pop) = pop_c.upgrade() {
                    pop.popdown();
                }
                fetch();
            });
            pop_box.append(&item);
        }
        let refresh_item = Button::with_label("刷新榜单");
        refresh_item.add_css_class("lx-menu-item");
        refresh_item.set_halign(Align::Fill);
        {
            let pop_c = pop.downgrade();
            let fetch = fetch_boards.clone();
            refresh_item.connect_clicked(move |_| {
                if let Some(pop) = pop_c.upgrade() {
                    pop.popdown();
                }
                fetch();
            });
        }
        pop_box.append(&refresh_item);
        pop.set_child(Some(&pop_box));
        card_menu.set_popover(Some(&pop));
    }

    let fetched_boards_c = fetched_boards.clone();
    let cached_boards_fetch = cached_boards.clone();
    let cached_boards_songs = cached_boards.clone();
    let songs_gen = Arc::new(AtomicU64::new(0));
    let songs_pending: Arc<SyncMutex<Option<(u64, (String, FetchResult<Vec<MusicInfo>>))>>> =
        Arc::new(SyncMutex::new(None));
    let last_board: Rc<RefCell<Option<(String, String, u64)>>> = Rc::new(RefCell::new(None));
    let last_board_c = last_board.clone();
    let state_l2 = state.clone();
    let fetch_boards_c = fetch_boards.clone();
    let boards_loading = loading.clone();
    bind_page_refresh(&page, &[Page::Leaderboard], move || {
        if *state_l2.navigation.page.lock() != Page::Leaderboard {
            return;
        }
        // First visit (or platform switch): pull the board index once.
        let epoch_now = (
            state_l2.navigation.board_source.lock().clone(),
            state_l2.source_epoch.load(Ordering::Relaxed),
        );
        let received = take_if_current(&board_pending, &board_gen);
        if received.is_some() {
            boards_loading.set(false);
        }
        if let Some((key, board_items)) = received.filter(|(key, _)| key == &epoch_now) {
            boards_loading.set(false);
            let board_items = match board_items {
                Ok(items) => items,
                Err(error) => {
                    *fetched_boards_c.borrow_mut() = Some(key);
                    board_hint_c.set_text(&format!("榜单加载失败: {error}"));
                    return;
                }
            };
            let selected = state_l2.navigation.selected_board_id.lock().clone();
            if !selected.is_empty() && !board_items.iter().any(|b| b.id == selected) {
                state_l2.navigation.selected_board_id.lock().clear();
            }
            let selected_id = state_l2.navigation.selected_board_id.lock().clone();
            while let Some(c) = boards_c.first_child() {
                boards_c.remove(&c);
            }
            let count = board_items.len();
            *cached_boards_fetch.borrow_mut() = board_items.clone();
            for (index, board) in board_items.into_iter().enumerate() {
                let item = GtkBox::new(Orientation::Horizontal, 0);
                let badge = Label::new(Some(&board_badge(&board.name)));
                badge.add_css_class("lx-board-badge");
                badge.add_css_class(board_badge_class(index));
                badge.set_valign(Align::Center);
                let name = Label::new(Some(&board.name));
                name.set_margin_start(10);
                name.set_halign(Align::Start);
                name.set_hexpand(true);
                name.set_ellipsize(EllipsizeMode::End);
                name.set_xalign(0.0);
                item.append(&badge);
                item.append(&name);
                let btn = Button::new();
                btn.set_child(Some(&item));
                btn.add_css_class("lx-playlist-item");
                btn.add_css_class("lx-board-item");
                btn.set_widget_name(&board.id);
                if selected_id == board.id {
                    btn.add_css_class("active");
                }
                let state_c = state_l2.clone();
                let id = board.id.clone();
                btn.connect_clicked(move |_| {
                    *state_c.navigation.selected_board_id.lock() = id.clone();
                    bus::emit(UiWake::Data);
                });
                boards_c.append(&btn);
            }
            board_hint_c.set_text(&format!("共 {count} 个榜单"));
            if state_l2.navigation.selected_board_id.lock().is_empty() {
                if let Some(first) = cached_boards_fetch.borrow().first() {
                    *state_l2.navigation.selected_board_id.lock() = first.id.clone();
                }
            }
            *fetched_boards_c.borrow_mut() = Some(key);
        }
        if *fetched_boards_c.borrow() != Some(epoch_now) && !boards_loading.get() {
            fetch_boards_c();
        }
        let selected_id = state_l2.navigation.selected_board_id.lock().clone();
        mark_active_list(&boards_c, &selected_id);

        // songs for the selected board
        let current = (
            state_l2.navigation.board_source.lock().clone(),
            state_l2.navigation.selected_board_id.lock().clone(),
            state_l2.source_epoch.load(Ordering::Relaxed),
        );
        if last_board_c.borrow().as_ref() != Some(&current) {
            songs_gen.fetch_add(1, Ordering::Relaxed);
            songs_pending.lock().take();
        }
        if let Some((name, list)) = take_if_current(&songs_pending, &songs_gen) {
            let list = match list {
                Ok(list) => list,
                Err(error) => {
                    subtitle_c.set_text(&format!("榜单歌曲加载失败: {error}"));
                    return;
                }
            };
            let list: Arc<[MusicInfo]> = Arc::from(list);
            title_c.set_text(&format!("{name} · Top 100"));
            subtitle_c.set_text(&format!("共 {} 首", list.len()));
            set_virtual_music_list(
                &state_l2,
                &song_store_c,
                &visible_songs_c,
                &visible_list_id_c,
                list,
                crate::core::models::LIST_TEMP,
            );
        }
        if *last_board_c.borrow() == Some(current.clone()) {
            return;
        }
        *last_board_c.borrow_mut() = Some(current.clone());
        set_virtual_music_list(
            &state_l2,
            &song_store_c,
            &visible_songs_c,
            &visible_list_id_c,
            Arc::from([]),
            "",
        );
        if current.1.is_empty() {
            set_virtual_music_list(
                &state_l2,
                &song_store_c,
                &visible_songs_c,
                &visible_list_id_c,
                Arc::from([]),
                "",
            );
            return;
        }
        let my_gen = songs_gen.fetch_add(1, Ordering::Relaxed) + 1;
        let state_w = state_l2.clone();
        let board = cached_boards_songs
            .borrow()
            .iter()
            .find(|b| b.id == current.1)
            .cloned();
        spawn_fetch(
            "lx-board-songs",
            &songs_gen,
            my_gen,
            &songs_pending,
            UiWake::Data,
            move || {
                if let Some(board) = board {
                    let name = board.name.clone();
                    let songs = state_w
                        .sources
                        .board_songs(&board)
                        .map_err(|error| error.to_string());
                    (name, songs)
                } else {
                    ("未找到该榜单".into(), Err("未找到该榜单".into()))
                }
            },
        );
    });
    page
}

/// Short label drawn inside the coloured board badge.
fn board_badge(name: &str) -> String {
    name.chars()
        .next()
        .map(|c| c.to_string())
        .unwrap_or_default()
}

fn board_badge_class(index: usize) -> &'static str {
    match index % 5 {
        0 => "badge-red",
        1 => "badge-blue",
        2 => "badge-orange",
        3 => "badge-pink",
        _ => "badge-purple",
    }
}

fn build_list_page(state: &Arc<AppState>, window: &ApplicationWindow) -> GtkBox {
    let page = page_frame();
    page.add_css_class("lx-list-page");
    page.set_spacing(0);

    // ---- left card: "自建歌单" (160 × 580 in the mock-up)
    let card = GtkBox::new(Orientation::Vertical, 0);
    card.add_css_class("lx-playlist-card");
    card.set_size_request(160, 580);
    card.set_valign(Align::Start);
    // Pin the card: box layout must not hand it any of the leftover width.
    card.set_halign(Align::Start);
    card.set_hexpand(false);
    let card_title = Label::new(Some("自建歌单"));
    card_title.add_css_class("lx-card-title");
    card_title.set_halign(Align::Start);
    card_title.set_margin_start(16);
    card_title.set_margin_top(14);
    card_title.set_margin_bottom(6);
    let lists = GtkBox::new(Orientation::Vertical, 2);
    card.append(&card_title);
    card.append(&lists);

    let add = Button::with_label("+ 新建歌单");
    add.add_css_class("lx-playlist-new");
    add.set_size_request(136, 36);
    add.set_margin_start(12);
    add.set_margin_top(10);
    let state_a = state.clone();
    add.connect_clicked(move |_| {
        let id = uuid::Uuid::new_v4().to_string();
        if let Err(error) = state_a.db.add_list(&crate::core::models::Playlist {
            id: id.clone(),
            name: "新建列表".into(),
            source: None,
            source_list_id: None,
            position: 50,
        }) {
            state_a.toast(format!("新建列表失败: {error}"));
            return;
        }
        *state_a.navigation.current_list_id.lock() = id;
        state_a.toast("已新建列表");
        bus::emit(UiWake::Data);
    });
    card.append(&add);

    // ---- right column: header, table head, rows (740px at the design width)
    let right = GtkBox::new(Orientation::Vertical, 0);
    right.set_hexpand(true);
    right.set_margin_start(60);
    right.set_margin_top(10);

    let head = GtkBox::new(Orientation::Horizontal, 0);
    let title = Label::new(Some("我喜欢的音乐"));
    title.add_css_class("lx-list-title");
    title.set_valign(Align::End);
    let count = Label::new(None);
    count.add_css_class("lx-page-count");
    count.set_margin_start(16);
    count.set_margin_bottom(4);
    count.set_valign(Align::End);
    head.append(&title);
    head.append(&count);

    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    head.append(&spacer);

    let state_l = state.clone();
    let (songs, song_store, visible_songs, visible_list_id) =
        virtual_music_view_styled(&state_l, RowStyle::PLAYLIST);
    let play_all = make_play_all_button(
        state.clone(),
        visible_songs.clone(),
        visible_list_id.clone(),
        song_store.clone(),
    );
    play_all.remove_css_class("lx-play-all");
    play_all.add_css_class("lx-pill-primary");
    head.append(&play_all);

    let import_btn = Button::with_label("导入歌曲");
    import_btn.add_css_class("lx-pill-white");
    import_btn.set_margin_start(10);
    let state_i = state.clone();
    let win = window.clone();
    import_btn.connect_clicked(move |_| {
        pick_local_files(&win, state_i.clone());
    });
    head.append(&import_btn);

    let batch = Button::with_label("批量");
    batch.add_css_class("lx-pill-white");
    batch.set_margin_start(10);
    {
        let state = state.clone();
        let songs = visible_songs.clone();
        let list = visible_list_id.clone();
        batch.connect_clicked(move |button| {
            library_actions::batch_menu(
                button,
                state.clone(),
                songs.borrow().clone(),
                list.borrow().clone(),
            );
        });
    }
    head.append(&batch);

    right.append(&head);
    let query = Rc::new(RefCell::new(String::new()));
    let query_page = Rc::new(Cell::new(1u32));
    let last_list_page = Rc::new(RefCell::new((String::new(), String::new(), 1u32, 0u64)));
    let search_row = GtkBox::new(Orientation::Horizontal, 6);
    search_row.set_margin_top(8);
    let search = Entry::new();
    search.set_widget_name("playlist-search");
    search.set_placeholder_text(Some("在此歌单查找歌名、歌手、专辑，按回车搜索"));
    search.set_max_length(256);
    search.set_hexpand(true);
    let clear_search = Button::with_label("清除搜索");
    let search_prev = Button::with_label("上一页");
    let search_next = Button::with_label("下一页");
    search_prev.set_sensitive(false);
    search_next.set_sensitive(false);
    {
        let query = query.clone();
        let query_page = query_page.clone();
        let last = last_list_page.clone();
        search.connect_activate(move |entry| {
            *query.borrow_mut() = entry.text().trim().to_string();
            query_page.set(1);
            last.borrow_mut().0.clear();
            bus::emit(UiWake::Data);
        });
    }
    {
        let search = search.downgrade();
        clear_search.connect_clicked(move |_| {
            if let Some(search) = search.upgrade() {
                search.set_text("");
                search.emit_activate();
            }
        });
    }
    for (button, forward) in [(&search_prev, false), (&search_next, true)] {
        let query_page = query_page.clone();
        button.connect_clicked(move |_| {
            query_page.set(if forward {
                query_page.get().saturating_add(1)
            } else {
                query_page.get().saturating_sub(1).max(1)
            });
            bus::emit(UiWake::Data);
        });
    }
    let keys = gtk::EventControllerKey::new();
    let search_weak = search.downgrade();
    keys.connect_key_pressed(move |_, key, _, modifiers| {
        if key == gdk4::Key::f && modifiers.contains(gdk4::ModifierType::CONTROL_MASK) {
            if let Some(search) = search_weak.upgrade() {
                search.grab_focus();
            }
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    page.add_controller(keys);
    search_row.append(&search);
    search_row.append(&clear_search);
    search_row.append(&search_prev);
    search_row.append(&search_next);
    right.append(&search_row);
    right.append(&playlist_table_head());

    let scroll = ScrolledWindow::builder()
        .hexpand(true)
        .vexpand(true)
        .child(&songs)
        .build();
    right.append(&scroll);

    let body = GtkBox::new(Orientation::Horizontal, 0);
    body.set_vexpand(true);
    body.append(&card);
    body.append(&right);
    page.append(&body);

    let lists_c = lists.clone();
    let title_c = title.clone();
    let count_c = count.clone();
    let song_store_c = song_store.clone();
    let visible_songs_c = visible_songs.clone();
    let visible_list_id_c = visible_list_id.clone();
    let search_list = RefCell::new(state.navigation.current_list_id.lock().clone());
    let last_list_epoch = Cell::new(0);
    let click_generation = Arc::new(AtomicU64::new(0));
    let last_sidebar_lists = Rc::new(RefCell::new(Vec::<(Playlist, usize)>::new()));
    let list_gen = Arc::new(AtomicU64::new(0));
    let list_pending: Arc<
        SyncMutex<
            Option<(
                u64,
                (
                    FetchResult<Vec<(Playlist, usize)>>,
                    String,
                    FetchResult<crate::core::models::MusicPage>,
                    u64,
                    String,
                    u32,
                ),
            )>,
        >,
    > = Arc::new(SyncMutex::new(None));
    let last_sidebar_lists_c = last_sidebar_lists.clone();
    bind_page_refresh(&page, &[Page::List], move || {
        if *state_l.navigation.page.lock() != Page::List {
            return;
        }
        let active_id = state_l.navigation.current_list_id.lock().clone();
        if *search_list.borrow() != active_id {
            *search_list.borrow_mut() = active_id;
            query.borrow_mut().clear();
            query_page.set(1);
            search.set_text("");
        }
        let epoch = state_l.source_epoch.load(Ordering::Relaxed);
        if last_list_epoch.replace(epoch) != epoch {
            *last_list_page.borrow_mut() = (String::new(), String::new(), 1, 0);
            list_gen.fetch_add(1, Ordering::Relaxed);
        }
        if let Some((all, current_list_id, musics, revision, requested_query, requested_page)) =
            take_if_current(&list_pending, &list_gen).filter(|(_, id, _, _, q, p)| {
                *id == *state_l.navigation.current_list_id.lock()
                    && *q == *query.borrow()
                    && *p == query_page.get()
            })
        {
            let (all, musics) = match (all, musics) {
                (Ok(all), Ok(musics)) => (all, musics),
                (Err(error), _) | (_, Err(error)) => {
                    state_l.toast(format!("读取音乐库失败: {error}；按回车重试"));
                    search_prev.set_sensitive(query_page.get() > 1);
                    return;
                }
            };
            let current_name = all
                .iter()
                .find(|(list, _)| list.id == current_list_id)
                .map(|(list, _)| list.name.clone())
                .unwrap_or_else(|| list_label(&current_list_id).into());
            let sidebar_changed = *last_sidebar_lists_c.borrow() != all;
            if sidebar_changed {
                while let Some(c) = lists_c.first_child() {
                    lists_c.remove(&c);
                }
                for (list, songs_count) in &all {
                    let name = if matches!(list.id.as_str(), LIST_DEFAULT | LIST_LOVE) {
                        list_label(&list.id).to_string()
                    } else {
                        list.name.clone()
                    };
                    let item = GtkBox::new(Orientation::Horizontal, 0);
                    let text = Label::new(Some(&name));
                    text.set_halign(Align::Start);
                    text.set_hexpand(true);
                    text.set_ellipsize(EllipsizeMode::End);
                    text.set_margin_start(14);
                    let badge = Label::new(Some(&songs_count.to_string()));
                    badge.set_margin_end(14);
                    item.append(&text);
                    item.append(&badge);
                    let btn = Button::new();
                    btn.set_child(Some(&item));
                    btn.add_css_class("lx-playlist-item");
                    btn.set_widget_name(&list.id);
                    if list.id == current_list_id {
                        btn.add_css_class("active");
                    }
                    let state = state_l.clone();
                    let id = list.id.clone();
                    let click_generation = click_generation.clone();
                    btn.connect_clicked(move |_| {
                        let request = click_generation.fetch_add(1, Ordering::Relaxed) + 1;
                        *state.navigation.current_list_id.lock() = id.clone();
                        bus::emit(UiWake::Data);
                        if state.settings.read().list_is_click_play_list {
                            let state_p = state.clone();
                            let id_p = id.clone();
                            let generation = click_generation.clone();
                            let ui_generation = UI_GENERATION.load(Ordering::Relaxed);
                            crate::core::worker::spawn_urgent(move || {
                                let musics = state_p.db.list_musics(&id_p);
                                let _ = glib::idle_add_once(move || {
                                    if generation.load(Ordering::Relaxed) != request
                                        || UI_GENERATION.load(Ordering::Relaxed) != ui_generation
                                        || *state_p.navigation.current_list_id.lock() != id_p
                                    {
                                        return;
                                    }
                                    match musics {
                                        Ok(musics) if !musics.is_empty() => {
                                            state_p.play_from_list(&id_p, Arc::from(musics), 0)
                                        }
                                        Err(error) => {
                                            state_p.toast(format!("读取播放列表失败: {error}"))
                                        }
                                        _ => {}
                                    }
                                });
                            });
                        }
                    });
                    if !matches!(
                        list.id.as_str(),
                        LIST_DEFAULT
                            | LIST_LOVE
                            | crate::core::models::LIST_TEMP
                            | crate::core::models::LIST_DOWNLOAD
                    ) {
                        attach_list_menu(&btn, state_l.clone(), list.id.clone(), list.name.clone());
                    }
                    lists_c.append(&btn);
                }
                *last_sidebar_lists_c.borrow_mut() = all;
            } else {
                mark_active_list(&lists_c, &current_list_id);
            }
            title_c.set_text(&current_name);
            search_prev.set_sensitive(requested_page > 1);
            search_next.set_sensitive(musics.has_more);
            count_c.set_text(&if requested_query.is_empty() {
                format!("共收藏 {} 首", musics.songs.len())
            } else {
                format!("搜索第 {requested_page} 页 · {} 首", musics.songs.len())
            });
            play_all.set_label(if requested_query.is_empty() {
                "播放全部"
            } else {
                "播放当前结果"
            });
            set_virtual_music_list(
                &state_l,
                &song_store_c,
                &visible_songs_c,
                &visible_list_id_c,
                Arc::from(musics.songs),
                &current_list_id,
            );
            *last_list_page.borrow_mut() =
                (current_list_id, requested_query, requested_page, revision);
        }
        let id = state_l.navigation.current_list_id.lock().clone();
        let revision = state_l.db.revision();
        let requested_query = query.borrow().clone();
        let requested_page = query_page.get();
        let request_key = (
            id.clone(),
            requested_query.clone(),
            requested_page,
            revision,
        );
        if *last_list_page.borrow() == request_key {
            mark_active_list(&lists_c, &id);
            refresh_music_list_store(&song_store_c);
            return;
        }
        *last_list_page.borrow_mut() = request_key;
        search_prev.set_sensitive(false);
        search_next.set_sensitive(false);
        count_c.set_text("加载中…");
        set_virtual_music_list(
            &state_l,
            &song_store_c,
            &visible_songs_c,
            &visible_list_id_c,
            Arc::from([]),
            &id,
        );
        let my_gen = list_gen.fetch_add(1, Ordering::Relaxed) + 1;
        let state_w = state_l.clone();
        spawn_fetch(
            "lx-list-page",
            &list_gen,
            my_gen,
            &list_pending,
            UiWake::Data,
            move || {
                let all = state_w
                    .db
                    .lists_with_counts()
                    .map_err(|error| error.to_string());
                let musics = if requested_query.is_empty() {
                    state_w
                        .db
                        .list_musics(&id)
                        .map(|songs| crate::core::models::MusicPage {
                            songs,
                            has_more: false,
                        })
                } else {
                    state_w
                        .db
                        .search_list_musics(&id, &requested_query, requested_page)
                }
                .map_err(|error| error.to_string());
                (all, id, musics, revision, requested_query, requested_page)
            },
        );
    });
    page
}

/// Column strip above the playlist rows (740px, four columns).
fn playlist_table_head() -> GtkBox {
    let head = GtkBox::new(Orientation::Horizontal, 0);
    head.add_css_class("lx-table-head");
    head.set_size_request(-1, 30);
    head.set_margin_top(16);
    head.set_margin_bottom(8);
    head.set_halign(Align::Start);

    let cover_head = Label::new(Some("歌曲名称"));
    cover_head.add_css_class("lx-col-head");
    cover_head.set_margin_start(40);
    head.append(&cell_wrap(&cover_head, 280));

    head.append(&head_cell("歌手", 160));
    head.append(&head_cell("时长", 96));
    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    head.append(&spacer);
    head
}

/// Marks the card row matching `active_id` as selected.
fn mark_active_list(lists: &GtkBox, active_id: &str) {
    let mut child = lists.first_child();
    while let Some(widget) = child {
        if widget.widget_name() == active_id {
            widget.add_css_class("active");
        } else {
            widget.remove_css_class("active");
        }
        child = widget.next_sibling();
    }
}

/// Secondary-click menu for user-created playlists (rename / delete).
fn attach_list_menu(btn: &Button, state: Arc<AppState>, id: String, name: String) {
    let pop = Popover::new();
    pop.set_has_arrow(true);
    let box_ = GtkBox::new(Orientation::Vertical, 2);
    let ren = Button::with_label("重命名");
    ren.add_css_class("flat");
    ren.set_halign(Align::Fill);
    let del = Button::with_label("删除列表");
    del.add_css_class("flat");
    del.set_halign(Align::Fill);
    box_.append(&ren);
    box_.append(&del);
    pop.set_child(Some(&box_));
    pop.set_parent(btn);

    let state_r = state.clone();
    let pop_r = pop.downgrade();
    let id_r = id.clone();
    let anchor = btn.downgrade();
    ren.connect_clicked(move |_| {
        if let Some(anchor) = anchor.upgrade() {
            library_actions::rename(&anchor, state_r.clone(), id_r.clone(), &name);
        }
        if let Some(pop) = pop_r.upgrade() {
            pop.popdown();
        }
    });

    let state_d = state;
    let pop_d = pop.downgrade();
    del.connect_clicked(move |_| {
        match state_d.db.remove_list(&id) {
            Ok(()) => {
                if *state_d.navigation.current_list_id.lock() == id {
                    *state_d.navigation.current_list_id.lock() = LIST_DEFAULT.into();
                }
                bus::emit(UiWake::Data);
            }
            Err(error) => state_d.toast(format!("删除列表失败: {error}")),
        }
        if let Some(pop) = pop_d.upgrade() {
            pop.popdown();
        }
    });

    let gesture = gtk::GestureClick::new();
    gesture.set_button(3);
    let pop_g = pop;
    gesture.connect_pressed(move |_, _, x, y| {
        pop_g.set_pointing_to(Some(&gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        pop_g.popup();
    });
    btn.add_controller(gesture);
}

fn build_download_page(state: &Arc<AppState>) -> GtkBox {
    let page = page_shell();
    page.set_spacing(0);

    // Title · count · 全部 / 正在下载 / 已完成
    let head = GtkBox::new(Orientation::Horizontal, 0);
    head.set_margin_bottom(18);
    let title = Label::new(Some("下载管理"));
    title.add_css_class("lx-page-title");
    title.set_valign(Align::End);
    let count = Label::new(None);
    count.add_css_class("lx-page-count");
    count.set_margin_start(12);
    count.set_margin_bottom(3);
    count.set_valign(Align::End);
    head.append(&title);
    head.append(&count);

    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    head.append(&spacer);

    let segmented = GtkBox::new(Orientation::Horizontal, 0);
    segmented.add_css_class("lx-segmented");
    segmented.set_valign(Align::Center);
    for (id, name) in [
        ("all", "全部"),
        ("run", "正在下载"),
        ("completed", "已完成"),
    ] {
        let btn = Button::with_label(name);
        if state.navigation.download_tab.lock().as_str() == id {
            btn.add_css_class("active");
        }
        let state_b = state.clone();
        let segmented_c = segmented.clone();
        btn.connect_clicked(move |clicked| {
            *state_b.navigation.download_tab.lock() = id.to_string();
            let mut child = segmented_c.first_child();
            while let Some(widget) = child {
                widget.remove_css_class("active");
                child = widget.next_sibling();
            }
            clicked.add_css_class("active");
            bus::emit(UiWake::Data);
        });
        segmented.append(&btn);
    }
    head.append(&segmented);
    page.append(&head);

    page.append(&download_table_head());

    let list = GtkBox::new(Orientation::Vertical, 0);
    list.set_hexpand(true);
    let scroll = ScrolledWindow::builder()
        .hexpand(true)
        .vexpand(true)
        .child(&list)
        .build();
    page.append(&scroll);

    let state_l = state.clone();
    let list_c = list.clone();
    let count_c = count.clone();
    let last_downloads = Rc::new(RefCell::new((String::new(), 0u64)));
    let last_download_epoch = Cell::new(0);
    let last_downloads_c = last_downloads.clone();
    let dl_gen = Arc::new(AtomicU64::new(0));
    let dl_pending: Arc<SyncMutex<Option<(u64, (String, u64, FetchResult<Vec<DownloadTask>>))>>> =
        Arc::new(SyncMutex::new(None));
    bind_page_refresh(&page, &[Page::Download], move || {
        if *state_l.navigation.page.lock() != Page::Download {
            return;
        }
        let epoch = state_l.source_epoch.load(Ordering::Relaxed);
        if last_download_epoch.replace(epoch) != epoch {
            *last_downloads_c.borrow_mut() = (String::new(), 0);
            dl_gen.fetch_add(1, Ordering::Relaxed);
        }
        if let Some((tab, revision, tasks)) = take_if_current(&dl_pending, &dl_gen)
            .filter(|(tab, _, _)| *tab == *state_l.navigation.download_tab.lock())
        {
            let tasks = match tasks {
                Ok(tasks) => tasks,
                Err(error) => {
                    state_l.toast(format!("读取下载列表失败: {error}；可点击刷新重试"));
                    return;
                }
            };
            while let Some(c) = list_c.first_child() {
                list_c.remove(&c);
            }
            let mut shown = 0usize;
            for task in tasks {
                let keep = match tab.as_str() {
                    "run" => matches!(
                        task.status,
                        crate::core::models::DownloadStatus::Run
                            | crate::core::models::DownloadStatus::Waiting
                    ),
                    "completed" => {
                        matches!(task.status, crate::core::models::DownloadStatus::Completed)
                    }
                    _ => true,
                };
                if !keep {
                    continue;
                }
                shown += 1;
                list_c.append(&download_row(&state_l, &task, shown));
            }
            count_c.set_text(&format!("共 {shown} 首"));
            *last_downloads_c.borrow_mut() = (tab, revision);
        }
        let tab = state_l.navigation.download_tab.lock().clone();
        let revision = state_l.db.download_revision();
        if *last_downloads_c.borrow() == (tab.clone(), revision) {
            return;
        }
        *last_downloads_c.borrow_mut() = (tab.clone(), revision);
        let my_gen = dl_gen.fetch_add(1, Ordering::Relaxed) + 1;
        let state_w = state_l.clone();
        spawn_fetch(
            "lx-downloads",
            &dl_gen,
            my_gen,
            &dl_pending,
            UiWake::Download,
            move || {
                (
                    tab,
                    revision,
                    state_w
                        .db
                        .try_downloads()
                        .map_err(|error| error.to_string()),
                )
            },
        );
    });
    page
}

/// Header strip of the download table (930px row metrics).
fn download_table_head() -> GtkBox {
    let head = GtkBox::new(Orientation::Horizontal, 0);
    head.add_css_class("lx-table-head");
    head.set_size_request(-1, 32);
    head.set_margin_bottom(8);

    let idx = Label::new(Some("#"));
    idx.add_css_class("lx-col-head");
    idx.set_margin_start(18);
    head.append(&cell_wrap(&idx, 48));

    let name = Label::new(Some("歌曲名称"));
    name.add_css_class("lx-col-head");
    name.set_margin_start(8);
    head.append(&cell_wrap(&name, 324));
    head.append(&head_cell("歌手", 200));
    head.append(&head_cell("大小", 110));
    head.append(&head_cell("状态", 80));

    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    head.append(&spacer);
    head.append(&head_cell("操作", 40));
    head
}

/// One download task row: number / artwork / title+sub / singer / size / status / play / more.
fn downloaded_music(task: &DownloadTask) -> anyhow::Result<MusicInfo> {
    anyhow::ensure!(
        matches!(task.status, crate::core::models::DownloadStatus::Completed),
        "下载尚未完成"
    );
    let metadata = std::fs::metadata(&task.save_path)?;
    anyhow::ensure!(
        metadata.is_file() && metadata.len() > 0,
        "下载文件为空或不是普通文件"
    );
    let mut music = task.music.clone();
    music.file_path = Some(task.save_path.clone());
    Ok(music)
}

fn download_row(state: &Arc<AppState>, task: &DownloadTask, index: usize) -> GtkBox {
    let row = GtkBox::new(Orientation::Horizontal, 0);
    row.add_css_class("lx-row");
    row.set_hexpand(true);

    let idx = Label::new(Some(&format!("{:02}", index)));
    idx.add_css_class("lx-row-index");
    idx.set_margin_start(18);
    idx.set_valign(Align::Center);
    row.append(&cell_wrap(&idx, 48));

    let cover = CoverView::new(44, 8);
    cover.set_music(&task.music);
    row.append(cover.widget());

    let meta = GtkBox::new(Orientation::Vertical, 1);
    meta.set_size_request(320, -1);
    meta.set_margin_start(8);
    meta.set_valign(Align::Center);
    let title = Label::new(Some(&task.music.name));
    title.add_css_class("lx-row-title");
    title.set_xalign(0.0);
    title.set_ellipsize(EllipsizeMode::End);
    title.set_max_width_chars(15);
    let sub = Label::new(Some(&row_subtitle(&task.music)));
    sub.add_css_class("lx-row-sub");
    sub.set_xalign(0.0);
    sub.set_ellipsize(EllipsizeMode::End);
    meta.append(&title);
    meta.append(&sub);
    row.append(&meta);

    let (artist_cell, _) = column_label(200, "lx-row-artist");
    if let Some(label) = artist_cell.first_child().and_downcast::<Label>() {
        label.set_text(&task.music.singer);
    }
    row.append(&artist_cell);

    let (size_cell, size) = column_label(110, "lx-row-album");
    size.set_text(&format_bytes(task.total));
    row.append(&size_cell);

    let status_cell = GtkBox::new(Orientation::Horizontal, 0);
    status_cell.set_size_request(80, -1);
    let badge = Label::new(Some(task.status.label()));
    badge.add_css_class("lx-status");
    match task.status {
        crate::core::models::DownloadStatus::Completed => badge.add_css_class("done"),
        crate::core::models::DownloadStatus::Error => badge.add_css_class("error"),
        crate::core::models::DownloadStatus::Pause => badge.add_css_class("paused"),
        _ => badge.add_css_class("running"),
    }
    badge.set_valign(Align::Center);
    status_cell.append(&badge);
    row.append(&status_cell);

    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    row.append(&spacer);

    let play = Button::new();
    play.add_css_class("lx-btn-play-pill");
    play.set_size_request(76, 32);
    play.set_child(Some(&{
        let content = GtkBox::new(Orientation::Horizontal, 4);
        content.set_halign(Align::Center);
        let icon = Image::from_icon_name("media-playback-start-symbolic");
        icon.set_pixel_size(11);
        content.append(&icon);
        content.append(&Label::new(Some("播放")));
        content
    }));
    {
        let state_p = state.clone();
        let task = task.clone();
        play.set_sensitive(matches!(
            task.status,
            crate::core::models::DownloadStatus::Completed
        ));
        play.connect_clicked(move |_| match downloaded_music(&task) {
            Ok(music) => state_p.player.play_music(music),
            Err(error) => state_p.toast(format!("无法播放下载文件: {error}")),
        });
    }
    row.append(&play);

    // Overflow menu: pause / resume / remove.
    let more = MenuButton::new();
    more.set_icon_name("view-more-symbolic");
    more.add_css_class("lx-row-more");
    more.set_valign(Align::Center);
    more.set_margin_start(8);
    more.set_margin_end(8);
    let pop = Popover::new();
    let pop_box = GtkBox::new(Orientation::Vertical, 2);
    let add_action = |text: &str| {
        let btn = Button::with_label(text);
        btn.add_css_class("lx-menu-item");
        btn.set_halign(Align::Fill);
        pop_box.append(&btn);
        btn
    };
    match task.status {
        crate::core::models::DownloadStatus::Run | crate::core::models::DownloadStatus::Waiting => {
            let pause = add_action("暂停");
            let state_p = state.clone();
            let id = task.id.clone();
            let pop_c = pop.downgrade();
            pause.connect_clicked(move |_| {
                if let Err(error) = state_p.downloads.pause(&id) {
                    state_p.toast(format!("暂停失败: {error}"));
                    return;
                }
                if let Some(pop) = pop_c.upgrade() {
                    pop.popdown();
                }
                state_p.toast("下载已暂停");
            });
        }
        crate::core::models::DownloadStatus::Pause | crate::core::models::DownloadStatus::Error => {
            let resume = add_action("继续");
            let state_r = state.clone();
            let id = task.id.clone();
            let pop_c = pop.downgrade();
            resume.connect_clicked(move |_| {
                if let Err(error) = state_r.downloads.resume(&id) {
                    state_r.toast(format!("继续失败: {error}"));
                    return;
                }
                if let Some(pop) = pop_c.upgrade() {
                    pop.popdown();
                }
                state_r.toast("下载已加入队列");
            });
        }
        _ => {}
    }
    let remove = add_action("移除");
    {
        let state_r = state.clone();
        let id = task.id.clone();
        let pop_c = pop.downgrade();
        remove.connect_clicked(move |_| {
            if let Err(error) = state_r.downloads.remove(&id) {
                state_r.toast(format!("移除失败: {error}"));
                return;
            }
            if let Some(pop) = pop_c.upgrade() {
                pop.popdown();
            }
            state_r.toast("已移除下载任务");
        });
    }
    pop.set_child(Some(&pop_box));
    more.set_popover(Some(&pop));
    row.append(&more);
    row
}

/// Human readable byte size ("8.4 MB").
fn format_bytes(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    if bytes == 0 {
        String::from("—")
    } else if bytes as f64 >= MB {
        format!("{:.1} MB", bytes as f64 / MB)
    } else {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    }
}

pub(crate) fn show_dislike_list(window: &ApplicationWindow, state: &Arc<AppState>) {
    let dialog = Window::builder()
        .transient_for(window)
        .modal(true)
        .title("不喜欢列表")
        .default_width(420)
        .default_height(480)
        .build();
    let root = GtkBox::new(Orientation::Vertical, 8);
    root.set_margin_top(12);
    root.set_margin_bottom(12);
    root.set_margin_start(12);
    root.set_margin_end(12);
    let list = ListBox::new();
    for rule in state.db.dislikes() {
        let row = GtkBox::new(Orientation::Horizontal, 8);
        row.append(&Label::new(Some(&rule)));
        let del = Button::with_label("删除");
        let state_d = state.clone();
        let rule_d = rule.clone();
        let dialog_d = dialog.downgrade();
        del.connect_clicked(move |_| {
            state_d.db.remove_dislike(&rule_d);
            state_d.toast("已删除规则");
            if let Some(dialog) = dialog_d.upgrade() {
                dialog.close();
            }
        });
        row.append(&del);
        list.append(&row);
    }
    let scroll = ScrolledWindow::builder().vexpand(true).child(&list).build();
    root.append(&scroll);
    let entry = Entry::new();
    entry.set_placeholder_text(Some("输入关键词（匹配歌名/歌手/专辑）"));
    let add = Button::with_label("添加");
    let state_a = state.clone();
    let entry_a = entry.clone();
    let dialog_a = dialog.downgrade();
    add.connect_clicked(move |_| {
        let text = entry_a.text().trim().to_string();
        if text.is_empty() {
            return;
        }
        state_a.db.add_dislike(&text);
        state_a.toast("已添加规则");
        if let Some(dialog) = dialog_a.upgrade() {
            dialog.close();
        }
    });
    let bottom = GtkBox::new(Orientation::Horizontal, 8);
    bottom.append(&entry);
    bottom.append(&add);
    root.append(&bottom);
    dialog.set_child(Some(&root));
    dialog.present();
}

fn playbar_status_line(state: &AppState, qlen: usize) -> String {
    format!(
        "{}  {} / {}  #{}/{}",
        state.player.status(),
        format_interval(state.player.position_ms()),
        format_interval(state.player.duration_ms()),
        state.player.index() + 1,
        qlen.max(1),
    )
}

fn playbar_lyric_line(state: &AppState) -> String {
    if !state.settings.read().status_bar_lyric {
        return String::new();
    }
    let prefer_lx = state.settings.read().is_play_lxlrc;
    let lines = state.player.lyric_lines(prefer_lx);
    if lines.is_empty() {
        return String::new();
    }
    let position = state.player.position_ms();
    let idx = crate::source::lyric::current_line(&lines, position);
    lines
        .get(idx)
        .filter(|line| line.time_ms <= position)
        .map(|l| l.text.clone())
        .filter(|t| !t.is_empty())
        .unwrap_or_default()
}

fn fetch_cover_bytes(http: &crate::core::http::HttpClient, url: &str) -> Option<Vec<u8>> {
    const MAX: u64 = 2 * 1024 * 1024;
    let client = http.client().ok()?;
    let resp = client.get(url).send().ok()?;
    if !resp.status().is_success() {
        return None;
    }
    if resp.content_length().is_some_and(|n| n > MAX) {
        return None;
    }
    use std::io::Read;
    let mut bytes = Vec::new();
    resp.take(MAX + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= MAX).then_some(bytes)
}

fn decode_cover_pixbuf(bytes: &[u8]) -> Option<gtk::gdk_pixbuf::Pixbuf> {
    let loader = gtk::gdk_pixbuf::PixbufLoader::new();
    let oversized = Rc::new(Cell::new(false));
    let invalid = oversized.clone();
    loader.connect_size_prepared(move |loader, width, height| {
        if width <= 0 || height <= 0 || i64::from(width) * i64::from(height) > 16_777_216 {
            invalid.set(true);
            loader.set_size(1, 1);
        } else {
            loader.set_size(96, 96);
        }
    });
    loader.write(bytes).ok()?;
    loader.close().ok()?;
    if oversized.get() {
        return None;
    }
    let pixbuf = loader.pixbuf()?;
    if pixbuf.width() > 128 || pixbuf.height() > 128 {
        pixbuf.scale_simple(96, 96, gtk::gdk_pixbuf::InterpType::Bilinear)
    } else {
        Some(pixbuf)
    }
}

/// Album-art tile used by every list, card and the dock. Draws the fetched cover
/// clipped to the mock-up radius, or the design's abstract colour disc when there
/// is no artwork.
#[derive(Clone)]
struct CoverView {
    area: gtk::DrawingArea,
    pixbuf: Rc<RefCell<Option<gtk::gdk_pixbuf::Pixbuf>>>,
    seed: Rc<RefCell<u32>>,
}

impl CoverView {
    fn new(size: i32, radius: i32) -> Self {
        let area = gtk::DrawingArea::new();
        area.set_size_request(size, size);
        area.set_content_width(size);
        area.set_content_height(size);
        let pixbuf: Rc<RefCell<Option<gtk::gdk_pixbuf::Pixbuf>>> = Rc::new(RefCell::new(None));
        let seed = Rc::new(RefCell::new(0u32));
        {
            let pb = pixbuf.clone();
            let seed = seed.clone();
            area.set_draw_func(move |_, cr, w, h| {
                rounded_rect(cr, w as f64, h as f64, radius as f64);
                cr.clip();
                let art = pb.borrow();
                if let Some(pixbuf) = art.as_ref() {
                    let pw = pixbuf.width().max(1) as f64;
                    let ph = pixbuf.height().max(1) as f64;
                    let scale = (w as f64 / pw).max(h as f64 / ph);
                    cr.save().ok();
                    cr.translate((w as f64 - pw * scale) / 2.0, (h as f64 - ph * scale) / 2.0);
                    cr.scale(scale, scale);
                    cr.set_source_pixbuf(pixbuf, 0.0, 0.0);
                    let _ = cr.paint();
                    cr.restore().ok();
                } else {
                    let (base, deep) = cover_palette(*seed.borrow());
                    cr.set_source_rgb(base.0, base.1, base.2);
                    let _ = cr.paint();
                    let cx = w as f64 / 2.0;
                    let cy = h as f64 / 2.0;
                    cr.set_source_rgb(deep.0, deep.1, deep.2);
                    cr.arc(cx, cy, w as f64 * 0.31, 0.0, std::f64::consts::TAU);
                    let _ = cr.fill();
                    cr.set_source_rgb(1.0, 1.0, 1.0);
                    cr.arc(cx, cy, w as f64 * 0.135, 0.0, std::f64::consts::TAU);
                    let _ = cr.fill();
                }
            });
        }
        Self { area, pixbuf, seed }
    }

    fn widget(&self) -> &gtk::DrawingArea {
        &self.area
    }

    fn set_pixbuf(&self, pb: Option<gtk::gdk_pixbuf::Pixbuf>) {
        *self.pixbuf.borrow_mut() = pb;
        self.area.queue_draw();
    }

    fn set_seed(&self, seed: u32) {
        *self.seed.borrow_mut() = seed;
        self.area.queue_draw();
    }

    fn set_music(&self, music: &MusicInfo) {
        self.set_seed(seed_of(&music.name));
        self.set_pixbuf(None);
    }
}

fn rounded_rect(cr: &gtk::cairo::Context, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.0).min(h / 2.0);
    let tau = std::f64::consts::TAU;
    cr.new_sub_path();
    cr.arc(w - r, r, r, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(w - r, h - r, r, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(
        r,
        h - r,
        r,
        std::f64::consts::FRAC_PI_2,
        std::f64::consts::PI,
    );
    cr.arc(r, r, r, std::f64::consts::PI, 1.5 * std::f64::consts::PI);
    let _ = tau;
    cr.close_path();
}

fn seed_of(text: &str) -> u32 {
    text.bytes()
        .fold(0u32, |acc, b| acc.wrapping_mul(31).wrapping_add(b as u32))
}

fn cover_palette(seed: u32) -> ((f64, f64, f64), (f64, f64, f64)) {
    const PALETTE: [((u32, u32, u32), (u32, u32, u32)); 6] = [
        ((0x38, 0xbd, 0xf8), (0x02, 0x84, 0xc7)),
        ((0xfb, 0x92, 0x3c), (0xea, 0x58, 0x0c)),
        ((0xa8, 0x55, 0xf7), (0x7e, 0x22, 0xce)),
        ((0xec, 0x48, 0x99), (0xbe, 0x18, 0x5d)),
        ((0x05, 0x96, 0x69), (0x04, 0x78, 0x57)),
        ((0x3b, 0x82, 0xf6), (0x1d, 0x4e, 0xd8)),
    ];
    let (a, b) = PALETTE[(seed as usize) % PALETTE.len()];
    (
        (a.0 as f64 / 255.0, a.1 as f64 / 255.0, a.2 as f64 / 255.0),
        (b.0 as f64 / 255.0, b.1 as f64 / 255.0, b.2 as f64 / 255.0),
    )
}

fn volume_icon_name(muted: bool, volume: f32) -> &'static str {
    if muted || volume <= 0.001 {
        "audio-volume-muted-symbolic"
    } else if volume < 0.34 {
        "audio-volume-low-symbolic"
    } else if volume < 0.67 {
        "audio-volume-medium-symbolic"
    } else {
        "audio-volume-high-symbolic"
    }
}

fn build_playbar(state: &Arc<AppState>, window: &ApplicationWindow) -> GtkBox {
    let ui_generation = UI_GENERATION.load(Ordering::Relaxed);
    let outer = GtkBox::new(Orientation::Vertical, 0);
    outer.add_css_class("lx-dock");
    outer.set_size_request(-1, 84);
    outer.set_valign(Align::End);
    outer.set_halign(Align::Fill);
    // The dock must never claim vertical slack: the page stack above owns it.
    outer.set_vexpand(false);

    let time_pos = Label::new(Some("00:00"));
    time_pos.add_css_class("lx-dock-time");
    time_pos.set_width_chars(5);
    time_pos.set_xalign(0.0);

    let progress = Scale::with_range(Orientation::Horizontal, 0.0, 1.0, 0.001);
    progress.set_draw_value(false);
    progress.set_hexpand(true);
    progress.set_valign(Align::Center);
    progress.set_size_request(120, 20);
    progress.add_css_class("lx-dock-progress");
    let seeking = Rc::new(RefCell::new(false));
    let state_seek = state.clone();
    let seeking_c = seeking.clone();
    let seek_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    let seek_generation = Arc::new(AtomicU64::new(0));
    progress.connect_change_value(move |scale, _scroll, value| {
        if !value.is_finite() {
            return glib::Propagation::Stop;
        }
        *seeking_c.borrow_mut() = true;
        scale.set_value(value.clamp(0.0, 1.0));
        if let Some(timer) = seek_timer.borrow_mut().take() {
            timer.remove();
        }
        let position = (value.clamp(0.0, 1.0) * state_seek.player.duration_ms() as f64) as u64;
        let music = state_seek.player.current();
        let player = state_seek.player.clone();
        let generation = seek_generation.clone();
        let request = generation.fetch_add(1, Ordering::Relaxed) + 1;
        let seeking_end = seeking_c.clone();
        let timer_slot = seek_timer.clone();
        let timer =
            glib::timeout_add_local_once(std::time::Duration::from_millis(150), move || {
                timer_slot.borrow_mut().take();
                *seeking_end.borrow_mut() = false;
                if UI_GENERATION.load(Ordering::Relaxed) != ui_generation {
                    return;
                }
                crate::core::worker::spawn_urgent(move || {
                    if UI_GENERATION.load(Ordering::Relaxed) != ui_generation
                        || generation.load(Ordering::Relaxed) != request
                    {
                        return;
                    }
                    if let Some(music) = music {
                        if player
                            .current()
                            .is_some_and(|current| Arc::ptr_eq(&current, &music))
                        {
                            player.set_position(&music.id, position);
                        }
                    }
                });
            });
        *seek_timer.borrow_mut() = Some(timer);
        glib::Propagation::Stop
    });

    let time_dur = Label::new(Some("00:00"));
    time_dur.add_css_class("lx-dock-time-sub");
    time_dur.set_width_chars(5);
    time_dur.set_xalign(0.0);

    let cover = CoverView::new(52, 10);

    // Title/status stay compact on the left; the scrubber takes every spare pixel.
    let info = GtkBox::new(Orientation::Vertical, 2);
    info.set_valign(Align::Center);
    info.set_size_request(220, -1);
    let title = Label::new(Some("未在播放"));
    title.add_css_class("lx-dock-title");
    title.set_halign(Align::Start);
    title.set_ellipsize(EllipsizeMode::End);
    title.set_max_width_chars(13);
    let status = Label::new(Some("空闲"));
    status.add_css_class("lx-dock-sub");
    status.set_halign(Align::Start);
    status.set_ellipsize(EllipsizeMode::End);
    status.set_max_width_chars(16);
    info.append(&title);
    info.append(&status);

    // Status-bar lyric shares the status slot instead of eating its own capsule.
    let lyric_line = Label::new(None);
    lyric_line.add_css_class("lx-dock-lyric");
    lyric_line.set_halign(Align::Start);
    lyric_line.set_valign(Align::Center);
    lyric_line.set_ellipsize(EllipsizeMode::End);
    lyric_line.set_xalign(0.0);
    lyric_line.set_max_width_chars(16);
    lyric_line.set_visible(false);
    info.append(&lyric_line);

    // Text label rather than `emblem-favorite-symbolic`: that icon is missing from
    // several icon themes and left the button looking empty.
    // Outline heart until the track is actually collected, then a filled red one.
    let add = Button::with_label("♡");
    add.add_css_class("lx-dock-fav");
    add.set_tooltip_text(Some("收藏到「我喜欢的音乐」"));
    let toggle_src = MenuButton::new();
    // A magnifier reads as "look for another source"; a second circular arrow would
    // be indistinguishable from the repeat-mode button right next to it.
    toggle_src.set_icon_name("system-search-symbolic");
    toggle_src.set_tooltip_text(Some("换源"));
    let vol_btn = MenuButton::new();
    vol_btn.set_icon_name(volume_icon_name(
        state.player.is_muted(),
        state.player.volume(),
    ));
    vol_btn.set_tooltip_text(Some("音量"));
    let vol_box = GtkBox::new(Orientation::Vertical, 6);
    vol_box.set_margin_top(10);
    vol_box.set_margin_bottom(10);
    vol_box.set_margin_start(8);
    vol_box.set_margin_end(8);
    vol_box.set_halign(Align::Center);
    let initial_vol = if state.player.is_muted() {
        0.0
    } else {
        state.player.volume() as f64
    };
    let vol_pct = Label::new(Some(&format!("{}%", (initial_vol * 100.0).round() as i32)));
    vol_pct.add_css_class("lx-sub");
    vol_pct.set_halign(Align::Center);
    // Vertical volume: inverted so the top is max and the bottom is mute.
    let volume = Scale::with_range(Orientation::Vertical, 0.0, 1.0, 0.01);
    volume.set_inverted(true);
    volume.set_draw_value(false);
    volume.set_value(initial_vol);
    volume.set_size_request(28, 120);
    volume.set_vexpand(true);
    volume.add_css_class("lx-volume");
    volume.set_tooltip_text(Some("拖到底部静音"));
    vol_box.append(&volume);
    vol_box.append(&vol_pct);
    let vol_pop = Popover::new();
    vol_pop.set_child(Some(&vol_box));
    vol_btn.set_popover(Some(&vol_pop));

    let mode = Button::from_icon_name("media-playlist-repeat-symbolic");
    mode.set_tooltip_text(Some("播放模式"));
    let prev = Button::from_icon_name("media-skip-backward-symbolic");
    prev.add_css_class("lx-dock-ctrl");
    let play = Button::from_icon_name("media-playback-start-symbolic");
    play.add_css_class("lx-dock-play");
    let next = Button::from_icon_name("media-skip-forward-symbolic");
    next.add_css_class("lx-dock-ctrl");

    let state_p = state.clone();
    prev.connect_clicked(move |_| state_p.player.prev());
    let state_n = state.clone();
    next.connect_clicked(move |_| state_n.player.next());
    let state_t = state.clone();
    play.connect_clicked(move |_| state_t.player.toggle());

    // Sync slider when the popover opens (hotkeys / other UI may have changed volume).
    {
        let state = state.clone();
        let volume = volume.clone();
        let vol_pct = vol_pct.clone();
        vol_pop.connect_show(move |_| {
            let muted = state.player.is_muted();
            let vol = state.player.volume();
            let shown = if muted { 0.0 } else { vol as f64 };
            if (volume.value() - shown).abs() > 0.001 {
                volume.set_value(shown);
            }
            vol_pct.set_text(&format!("{}%", (shown * 100.0).round() as i32));
        });
    }
    let state_v = state.clone();
    let vol_btn_c = vol_btn.clone();
    let vol_pct_c = vol_pct.clone();
    volume.connect_value_changed(move |scale| {
        let v = scale.value().clamp(0.0, 1.0) as f32;
        vol_pct_c.set_text(&format!("{}%", (v * 100.0).round() as i32));
        if v <= 0.001 {
            // Bottom = mute; keep the last non-zero level for restore.
            if !state_v.player.is_muted() {
                state_v.player.toggle_mute();
            }
        } else {
            if state_v.player.is_muted() {
                state_v.player.toggle_mute();
            }
            state_v.player.set_volume(v);
        }
        let muted = state_v.player.is_muted() || v <= 0.001;
        let level = state_v.player.volume();
        vol_btn_c.set_icon_name(volume_icon_name(muted, if muted { 0.0 } else { level }));
        state_v.persist();
    });
    let state_md = state.clone();
    mode.connect_clicked(move |mode_btn| {
        let m = state_md.player.cycle_mode();
        mode_btn.set_icon_name(m.icon());
        state_md.toast(m.label());
        state_md.persist();
    });
    let state_a = state.clone();
    add.connect_clicked(move |btn| {
        let Some(m) = state_a.player.current() else {
            return;
        };
        if let Some(loved) = toggle_favorite(&state_a, &m) {
            set_fav(btn, loved);
        }
    });

    // Lyric toggles live in the dock's "more" popover.
    let lyric_box = GtkBox::new(Orientation::Vertical, 4);
    {
        let status_chk = gtk::CheckButton::with_label("状态栏歌词");
        status_chk.set_active(state.settings.read().status_bar_lyric);
        let desk_chk = gtk::CheckButton::with_label("桌面歌词");
        desk_chk.set_active(state.settings.read().desktop_lyric_enable);
        let state_sb = state.clone();
        let lyric_line_chk = lyric_line.clone();
        status_chk.connect_toggled(move |b| {
            state_sb.update_settings(|s| s.status_bar_lyric = b.is_active());
            state_sb.persist();
            let text = playbar_lyric_line(&state_sb);
            lyric_line_chk.set_text(if b.is_active() { &text } else { "" });
            state_sb.toast(if b.is_active() {
                "已开启状态栏歌词"
            } else {
                "已关闭状态栏歌词"
            });
        });
        let state_dl = state.clone();
        desk_chk.connect_toggled(move |b| {
            state_dl.update_settings(|s| s.desktop_lyric_enable = b.is_active());
            state_dl.persist();
            bus::emit(UiWake::Lyric);
            state_dl.toast(if b.is_active() {
                "已开启桌面歌词"
            } else {
                "已关闭桌面歌词"
            });
        });
        lyric_box.append(&status_chk);
        lyric_box.append(&desk_chk);
    }

    // 换源：search other platforms for the current track, pick one to replace playback.
    let toggle_popover = Popover::new();
    let toggle_box = GtkBox::new(Orientation::Vertical, 6);
    toggle_box.set_margin_top(8);
    toggle_box.set_margin_bottom(8);
    toggle_box.set_margin_start(10);
    toggle_box.set_margin_end(10);
    toggle_box.set_hexpand(true);
    toggle_box.set_size_request(300, -1);
    let toggle_status = Label::new(Some("点击查找其他音源"));
    toggle_status.add_css_class("lx-sub");
    toggle_status.set_halign(Align::Start);
    toggle_box.append(&toggle_status);
    let toggle_list = GtkBox::new(Orientation::Vertical, 4);
    toggle_list.set_hexpand(true);
    toggle_box.append(&toggle_list);
    let toggle_scroll = ScrolledWindow::builder()
        .hscrollbar_policy(PolicyType::Never)
        .vscrollbar_policy(PolicyType::Automatic)
        .min_content_width(320)
        .min_content_height(220)
        .max_content_height(360)
        .child(&toggle_box)
        .build();
    toggle_popover.set_child(Some(&toggle_scroll));
    toggle_src.set_popover(Some(&toggle_popover));
    let toggle_gen = Arc::new(AtomicU64::new(0));
    {
        let state = state.clone();
        let toggle_list = toggle_list.clone();
        let toggle_status = toggle_status.clone();
        let toggle_popover = toggle_popover.clone();
        let toggle_gen_ui = toggle_gen.clone();
        TOGGLE_SRC_APPLY.with(|slot| {
            *slot.borrow_mut() = Some(Rc::new(move |gen: u64, found: Vec<MusicInfo>| {
                if toggle_gen_ui.load(Ordering::Relaxed) != gen {
                    return;
                }
                while let Some(child) = toggle_list.first_child() {
                    toggle_list.remove(&child);
                }
                if found.is_empty() {
                    toggle_status.set_text("未找到可换源的结果");
                    return;
                }
                toggle_status.set_text(&format!("找到 {} 个可用来源", found.len()));
                for alt in found {
                    let row = Button::new();
                    row.add_css_class("lx-secondary");
                    row.set_halign(Align::Fill);
                    row.set_hexpand(true);
                    let row_box = GtkBox::new(Orientation::Horizontal, 8);
                    let badge = Label::new(Some(alt.source.short()));
                    badge.add_css_class("lx-badge");
                    let meta = GtkBox::new(Orientation::Vertical, 0);
                    meta.set_hexpand(true);
                    let title = Label::new(Some(&alt.name));
                    title.set_halign(Align::Start);
                    title.set_ellipsize(EllipsizeMode::End);
                    title.set_max_width_chars(22);
                    let sub = Label::new(Some(&format!("{} · {}", alt.singer, alt.interval_or())));
                    sub.add_css_class("lx-sub");
                    sub.set_halign(Align::Start);
                    sub.set_ellipsize(EllipsizeMode::End);
                    sub.set_max_width_chars(24);
                    meta.append(&title);
                    meta.append(&sub);
                    row_box.append(&badge);
                    row_box.append(&meta);
                    row.set_child(Some(&row_box));
                    let state_c = state.clone();
                    let pop_c = toggle_popover.downgrade();
                    row.connect_clicked(move |_| {
                        state_c.toast(format!(
                            "已换源为 {} · {}",
                            alt.source.short(),
                            alt.display_title()
                        ));
                        state_c.player.replace_current(alt.clone());
                        if let Some(pop) = pop_c.upgrade() {
                            pop.popdown();
                        }
                    });
                    toggle_list.append(&row);
                }
            }) as Rc<dyn Fn(u64, Vec<MusicInfo>)>);
        });
    }
    {
        let state = state.clone();
        let toggle_list = toggle_list.clone();
        let toggle_status = toggle_status.clone();
        let toggle_gen = toggle_gen.clone();
        toggle_popover.connect_show(move |_| {
            while let Some(child) = toggle_list.first_child() {
                toggle_list.remove(&child);
            }
            let Some(music) = state.player.current().map(|m| (*m).clone()) else {
                toggle_status.set_text("当前没有正在播放的歌曲");
                return;
            };
            toggle_status.set_text("正在查找其他音源…");
            let my_gen = toggle_gen.fetch_add(1, Ordering::Relaxed) + 1;
            let state_w = state.clone();
            let gen_w = toggle_gen.clone();
            let _ = std::thread::Builder::new()
                .name("lx-toggle-src".into())
                .stack_size(crate::core::mem::WORKER_STACK)
                .spawn(move || {
                    let found = state_w.sources.find_other_sources(&music);
                    if gen_w.load(Ordering::Relaxed) != my_gen {
                        return;
                    }
                    let _ = glib::idle_add_once(move || {
                        if UI_GENERATION.load(Ordering::Relaxed) != ui_generation {
                            return;
                        }
                        TOGGLE_SRC_APPLY.with(|slot| {
                            if let Some(apply) = slot.borrow().clone() {
                                apply(my_gen, found);
                            }
                        });
                    });
                });
        });
    }

    // Only the lyric toggles stay tucked away; favourite / repeat / volume / source
    // switch are docked in the bar so they are one click away.
    let extras = MenuButton::new();
    extras.set_icon_name("view-list-symbolic");
    extras.add_css_class("lx-dock-ctrl");
    extras.add_css_class("lx-dock-ctrl-sm");
    extras.set_tooltip_text(Some("歌词"));
    let extras_box = GtkBox::new(Orientation::Vertical, 6);
    extras_box.set_margin_top(8);
    extras_box.set_margin_bottom(8);
    extras_box.set_margin_start(8);
    extras_box.set_margin_end(8);
    extras_box.set_size_request(220, -1);
    extras_box.append(&lyric_box);
    extras_box.append(&playback_tools::lyric_offset_controls(state));
    let extras_pop = Popover::new();
    extras_pop.set_child(Some(&extras_box));
    extras.set_popover(Some(&extras_pop));

    add.add_css_class("lx-dock-ctrl");
    add.add_css_class("lx-dock-ctrl-sm");
    mode.add_css_class("lx-dock-ctrl");
    mode.add_css_class("lx-dock-ctrl-sm");
    vol_btn.add_css_class("lx-dock-ctrl");
    vol_btn.add_css_class("lx-dock-ctrl-sm");
    toggle_src.add_css_class("lx-dock-ctrl");
    toggle_src.add_css_class("lx-dock-ctrl-sm");

    // One flexible row that spans the whole content column: art + title, transport,
    // then the scrubber soaking up the remaining width, actions pinned right.
    let row = GtkBox::new(Orientation::Horizontal, 18);
    row.add_css_class("lx-dock-row");
    row.set_margin_start(20);
    row.set_margin_end(20);
    row.set_margin_top(10);
    row.set_margin_bottom(10);
    row.set_valign(Align::Center);

    let now = GtkBox::new(Orientation::Horizontal, 12);
    now.set_valign(Align::Center);
    now.append(cover.widget());
    now.append(&info);
    row.append(&now);

    let transport = GtkBox::new(Orientation::Horizontal, 10);
    transport.set_valign(Align::Center);
    transport.append(&prev);
    transport.append(&play);
    transport.append(&next);
    row.append(&transport);

    let scrub = GtkBox::new(Orientation::Horizontal, 10);
    scrub.set_valign(Align::Center);
    scrub.set_hexpand(true);
    scrub.append(&time_pos);
    scrub.append(&progress);
    scrub.append(&time_dur);
    row.append(&scrub);

    let actions = GtkBox::new(Orientation::Horizontal, 6);
    actions.set_valign(Align::Center);
    actions.append(&add);
    actions.append(&mode);
    actions.append(&vol_btn);
    actions.append(&toggle_src);
    actions.append(&playback_tools::later_button(state));
    actions.append(&extras);
    row.append(&actions);

    outer.append(&row);

    let state_tick = state.clone();
    let title_c = title.clone();
    let lyric_line_c = lyric_line.clone();
    let status_c = status.clone();
    let progress_c = progress.clone();
    let time_pos_c = time_pos.clone();
    let time_dur_c = time_dur.clone();
    let play_c = play.clone();
    let vol_btn_c = vol_btn.clone();
    let cover_c = cover.clone();
    let mode_c = mode.clone();
    let seeking_tick = seeking.clone();
    let last_playbar_meta = Rc::new(RefCell::new(String::new()));
    let last_play_icon = Rc::new(RefCell::new(String::new()));
    let last_vol_icon = Rc::new(RefCell::new(String::new()));
    let last_time = Rc::new(RefCell::new(String::new()));
    // Progress Scale step is 0.001; skip set_value until the thumb moves a tick.
    let last_progress_milli = Rc::new(RefCell::new(-1i32));
    let last_music_id: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let cover_gen = Arc::new(AtomicU64::new(0));
    let cached_queue_len = Rc::new(RefCell::new(1usize));
    {
        let cover_c = cover_c.clone();
        let cover_gen_ui = cover_gen.clone();
        COVER_APPLY.with(|slot| {
            *slot.borrow_mut() = Some(Rc::new(move |gen: u64, bytes: Option<Vec<u8>>| {
                if cover_gen_ui.load(Ordering::Relaxed) != gen {
                    return;
                }
                cover_c.set_pixbuf(bytes.as_deref().and_then(decode_cover_pixbuf));
            }) as Rc<dyn Fn(u64, Option<Vec<u8>>)>);
        });
    }
    let paint_meta = {
        let state_tick = state_tick.clone();
        let title_c = title_c.clone();
        let lyric_line_c = lyric_line_c.clone();
        let status_c = status_c.clone();
        let play_c = play_c.clone();
        let vol_btn_c = vol_btn_c.clone();
        let cover_c = cover_c.clone();
        let mode_c = mode_c.clone();
        let add_c = add.clone();
        let last_fav = Rc::new(RefCell::new((String::new(), false)));
        let last_playbar_meta = last_playbar_meta.clone();
        let last_play_icon = last_play_icon.clone();
        let last_vol_icon = last_vol_icon.clone();
        let last_music_id = last_music_id.clone();
        let cover_gen = cover_gen.clone();
        let cached_queue_len = cached_queue_len.clone();
        Rc::new(move || {
            let playing = state_tick.player.is_playing();
            let muted = state_tick.player.is_muted();
            let vol = state_tick.player.volume();
            let mode_icon = state_tick.player.mode().icon();
            let mut title = String::new();
            let mut subtitle = String::from("空闲");
            // Keep the docked 收藏 heart in step with the current track.
            {
                let (track_id, loved) = match state_tick.player.current() {
                    Some(m) => (
                        m.id.clone(),
                        state_tick
                            .db
                            .try_has_in_list(LIST_LOVE, &m.id)
                            .unwrap_or(false),
                    ),
                    None => (String::new(), false),
                };
                let changed = {
                    let mut cache = last_fav.borrow_mut();
                    if cache.0 != track_id || cache.1 != loved {
                        *cache = (track_id, loved);
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    set_fav(&add_c, loved);
                }
            }
            if let Some(m) = state_tick.player.current() {
                title = m.name.clone();
                subtitle = if m.album.is_empty() {
                    m.singer.clone()
                } else {
                    format!("{} · {}", m.singer, m.album)
                };
                let id = m.id.clone();
                if last_music_id.borrow().as_deref() != Some(id.as_str()) {
                    cover_c.set_music(&m);
                    *last_music_id.borrow_mut() = Some(id.clone());
                    *cached_queue_len.borrow_mut() = state_tick.player.queue_len().max(1);
                    let my_gen = cover_gen.fetch_add(1, Ordering::Relaxed) + 1;
                    let state_w = state_tick.clone();
                    let music = (*m).clone();
                    let gen_w = cover_gen.clone();
                    crate::core::worker::spawn_work(move || {
                        let url = state_w.sources.pic(&music);
                        let bytes = url
                            .as_deref()
                            .and_then(|url| fetch_cover_bytes(state_w.sources.http(), url));
                        if gen_w.load(Ordering::Relaxed) != my_gen {
                            return;
                        }
                        let _ = glib::idle_add_once(move || {
                            if UI_GENERATION.load(Ordering::Relaxed) != ui_generation {
                                return;
                            }
                            COVER_APPLY.with(|slot| {
                                if let Some(apply) = slot.borrow().clone() {
                                    apply(my_gen, bytes);
                                }
                            });
                        });
                    });
                }
            } else if last_music_id.borrow().is_some() {
                cover_gen.fetch_add(1, Ordering::Relaxed);
                cover_c.set_pixbuf(None);
                *last_music_id.borrow_mut() = None;
                *cached_queue_len.borrow_mut() = 1;
            }
            let _ = *cached_queue_len.borrow();
            let status = if title.is_empty() {
                title = String::from("未在播放");
                String::from("空闲")
            } else {
                subtitle
            };
            let lyric_text = playbar_lyric_line(&state_tick);
            let play_icon = if playing {
                "media-playback-pause-symbolic"
            } else {
                "media-playback-start-symbolic"
            };
            let vol_icon = volume_icon_name(muted, if muted { 0.0 } else { vol });
            let meta = format!("{mode_icon}\n{title}\n{lyric_text}\n{status}");
            if *last_playbar_meta.borrow() != meta {
                mode_c.set_icon_name(mode_icon);
                title_c.set_text(&title);
                let show_lyric = state_tick.settings.read().status_bar_lyric;
                let lyric = if show_lyric { &lyric_text } else { "" };
                lyric_line_c.set_text(lyric);
                lyric_line_c.set_visible(!lyric.is_empty());
                status_c.set_text(&status);
                status_c.set_visible(lyric.is_empty());
                *last_playbar_meta.borrow_mut() = meta;
            }
            if *last_play_icon.borrow() != play_icon {
                play_c.set_icon_name(play_icon);
                *last_play_icon.borrow_mut() = play_icon.into();
            }
            if *last_vol_icon.borrow() != vol_icon {
                vol_btn_c.set_icon_name(vol_icon);
                *last_vol_icon.borrow_mut() = vol_icon.into();
            }
        }) as Rc<dyn Fn()>
    };
    let paint_progress = {
        let state_tick = state_tick.clone();
        let lyric_line_c = lyric_line_c.clone();
        let status_c = status_c.clone();
        let progress_c = progress_c.clone();
        let time_pos_c = time_pos_c.clone();
        let time_dur_c = time_dur_c.clone();
        let seeking_tick = seeking_tick.clone();
        let last_playbar_meta = last_playbar_meta.clone();
        let last_time = last_time.clone();
        let last_progress_milli = last_progress_milli.clone();
        let cached_queue_len = cached_queue_len.clone();
        let last_music_id = last_music_id.clone();
        Rc::new(move || {
            let pos_ms = state_tick.player.position_ms();
            let dur_ms = state_tick.player.duration_ms();
            let progress = state_tick.player.progress();
            if !*seeking_tick.borrow() {
                let milli = (progress * 1000.0).round() as i32;
                if *last_progress_milli.borrow() != milli {
                    progress_c.set_value(progress);
                    *last_progress_milli.borrow_mut() = milli;
                }
            }
            let time = format!("{}|{}", format_interval(pos_ms), format_interval(dur_ms));
            if *last_time.borrow() != time {
                let (pos, dur) = time.split_once('|').unwrap_or(("00:00", "00:00"));
                time_pos_c.set_text(pos);
                time_dur_c.set_text(dur);
                *last_time.borrow_mut() = time;
            }
            if last_music_id.borrow().is_none() {
                return;
            }
            let status = playbar_status_line(&state_tick, *cached_queue_len.borrow());
            let lyric_text = playbar_lyric_line(&state_tick);
            let mut meta = last_playbar_meta.borrow_mut();
            let lines: Vec<&str> = meta.lines().collect();
            let mode = lines.first().copied().unwrap_or("");
            let title = lines.get(1).copied().unwrap_or("");
            let next = format!("{mode}\n{title}\n{lyric_text}\n{status}");
            if *meta != next {
                let show_lyric = state_tick.settings.read().status_bar_lyric;
                let lyric = if show_lyric { &lyric_text } else { "" };
                lyric_line_c.set_text(lyric);
                lyric_line_c.set_visible(!lyric.is_empty());
                status_c.set_text(&status);
                status_c.set_visible(lyric.is_empty());
                *meta = next;
            }
        }) as Rc<dyn Fn()>
    };
    let paint = {
        let paint_meta = paint_meta.clone();
        let paint_progress = paint_progress.clone();
        Rc::new(move || {
            paint_meta();
            paint_progress();
        }) as Rc<dyn Fn()>
    };
    paint();
    let progress_src: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    let stop_progress = {
        let progress_src = progress_src.clone();
        Rc::new(move || {
            if let Some(id) = progress_src.borrow_mut().take() {
                id.remove();
            }
        }) as Rc<dyn Fn()>
    };
    let start_progress = {
        let progress_src = progress_src.clone();
        let paint_progress = paint_progress.clone();
        let paint_meta = paint_meta.clone();
        let state_tick = state_tick.clone();
        Rc::new(move || {
            if progress_src.borrow().is_some() {
                return;
            }
            let paint_progress = paint_progress.clone();
            let paint_meta = paint_meta.clone();
            let state_tick = state_tick.clone();
            let progress_src_c = progress_src.clone();
            let id = glib::timeout_add_local(std::time::Duration::from_millis(500), move || {
                paint_progress();
                if !state_tick.player.is_playing() {
                    *progress_src_c.borrow_mut() = None;
                    paint_meta();
                    return glib::ControlFlow::Break;
                }
                glib::ControlFlow::Continue
            });
            *progress_src.borrow_mut() = Some(id);
        }) as Rc<dyn Fn()>
    };
    let on_event = {
        let paint = paint.clone();
        let start_progress = start_progress.clone();
        let stop_progress = stop_progress.clone();
        Rc::new(move |ev: PlayerEvent| {
            match ev {
                PlayerEvent::Play => start_progress(),
                PlayerEvent::Pause | PlayerEvent::Stop => stop_progress(),
                PlayerEvent::TrackEnded | PlayerEvent::LoadFailed => {}
                // Auto-next, hotkeys, OpenAPI and MPRIS all emit TrackChange;
                // rebind visible lists so the active-row highlight follows.
                PlayerEvent::TrackChange(_) => {
                    crate::ui::bus::emit(crate::ui::bus::UiWake::Data);
                }
                _ => {}
            }
            paint();
        }) as Rc<dyn Fn(PlayerEvent)>
    };
    PLAYBAR_HOOK.with(|slot| *slot.borrow_mut() = Some(on_event));
    let events = state.player.subscribe();
    let (stop, stopped) = crossbeam_channel::bounded(1);
    let worker = std::thread::Builder::new()
        .name("lx-ui-events".into())
        .stack_size(crate::core::mem::WORKER_STACK)
        .spawn(move || loop {
            let first = crossbeam_channel::select_biased! {
                recv(stopped) -> _ => break,
                recv(events) -> event => match event { Ok(event) => event, Err(_) => break },
            };
            let mut batch = vec![first];
            while batch.len() < 128 {
                let Ok(more) = events.try_recv() else {
                    break;
                };
                batch.push(more);
            }
            let _ = glib::idle_add_once(move || {
                if UI_GENERATION.load(Ordering::Relaxed) != ui_generation {
                    return;
                }
                PLAYBAR_HOOK.with(|slot| {
                    if let Some(hook) = slot.borrow().clone() {
                        for ev in batch {
                            hook(ev);
                        }
                    }
                });
            });
        });
    let worker = match worker {
        Ok(worker) => Some(worker),
        Err(error) => {
            state.toast(format!("无法启动播放界面事件处理: {error}"));
            None
        }
    };
    if state.player.is_playing() {
        start_progress();
    }
    PLAYBAR_RUNTIME.with(|slot| {
        *slot.borrow_mut() = Some(PlaybarRuntime {
            stop,
            worker,
            progress: progress_src,
        })
    });
    let _ = window;
    outer
}

fn named_widget<T: glib::object::IsA<gtk::Widget>>(
    root: &impl glib::object::IsA<gtk::Widget>,
    name: &str,
) -> Option<T> {
    fn walk(widget: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
        if widget.widget_name().as_str() == name {
            return Some(widget.clone());
        }
        let mut child = widget.first_child();
        while let Some(cur) = child {
            if let Some(found) = walk(&cur, name) {
                return Some(found);
            }
            child = cur.next_sibling();
        }
        None
    }
    walk(root.upcast_ref::<gtk::Widget>(), name).and_then(|w| w.downcast().ok())
}

/// Song row from the mock-ups: number / artwork / title+subtitle / singer /
/// album / duration / download pill / more. Columns are pinned to the design's
/// x positions so every list lines up with the SVG.
/// Which marker the leading column shows.
#[derive(Clone, Copy, PartialEq)]
enum Lead {
    Number,
    Heart,
    Rank,
}

/// Column geometry for one list style, taken from the SVGs (x positions).
#[derive(Clone, Copy)]
struct RowStyle {
    lead_w: i32,
    lead_pad: i32,
    cover: i32,
    cover_r: i32,
    meta_x: i32,
    artist_x: i32,
    album_x: i32,
    dur_x: i32,
    dl_x: i32,
    tail_gap: i32,
    more_size: i32,
    tail_pad: i32,
    lead: Lead,
}

impl RowStyle {
    /// Search / detail lists (docs/ui-preview.html): # + title, no cover art.
    const WIDE: Self = Self {
        lead_w: 40,
        lead_pad: 12,
        cover: 0,
        cover_r: 0,
        meta_x: 48,
        artist_x: 380,
        album_x: 560,
        dur_x: 740,
        dl_x: 816,
        tail_gap: 2,
        more_size: 28,
        tail_pad: 8,
        lead: Lead::Number,
    };

    /// "我喜欢的音乐": heart lead + title, no cover art.
    const PLAYLIST: Self = Self {
        lead_w: 40,
        lead_pad: 12,
        cover: 0,
        cover_r: 0,
        meta_x: 48,
        artist_x: 340,
        album_x: 0,
        dur_x: 500,
        dl_x: 596,
        tail_gap: 14,
        more_size: 24,
        tail_pad: 12,
        lead: Lead::Heart,
    };

    /// Rankings: rank number + title, no cover art.
    const BOARD: Self = Self {
        lead_w: 48,
        lead_pad: 12,
        cover: 0,
        cover_r: 0,
        meta_x: 56,
        artist_x: 360,
        album_x: 0,
        dur_x: 520,
        dl_x: 630,
        tail_gap: 0,
        more_size: 26,
        tail_pad: 12,
        lead: Lead::Rank,
    };
}

/// Builds one row for the given list style.
fn setup_music_row(
    state: &Arc<AppState>,
    songs: Rc<RefCell<Arc<[MusicInfo]>>>,
    list_id: Rc<RefCell<String>>,
    store: gio::ListStore,
    list_item: ListItem,
    style: RowStyle,
) -> GtkBox {
    let list_item = list_item.downgrade();
    let row = GtkBox::new(Orientation::Horizontal, 0);
    row.add_css_class("lx-row");
    row.set_hexpand(true);

    // Leading column: track number / favourite heart / chart rank.
    let lead_cell = GtkBox::new(Orientation::Horizontal, 0);
    lead_cell.set_size_request(style.lead_w, -1);
    let lead_label = Label::new(None);
    lead_label.set_margin_start(style.lead_pad);
    lead_label.set_valign(Align::Center);
    lead_label.set_xalign(0.0);
    let eq = eq_indicator(style.lead_pad);
    match style.lead {
        Lead::Number => lead_label.add_css_class("lx-row-index"),
        Lead::Heart => lead_label.add_css_class("lx-row-heart"),
        Lead::Rank => lead_label.add_css_class("lx-rank"),
    }
    lead_cell.append(&lead_label);
    lead_cell.append(&eq);
    row.append(&lead_cell);

    // Preview rows have no per-song cover — only # / ♥ / rank, then the title.
    let cover = if style.cover > 0 {
        let cover = CoverView::new(style.cover, style.cover_r);
        row.append(cover.widget());
        Some(cover)
    } else {
        None
    };

    // Title + quality chip on one line (preview); optional subtitle only with cover.
    let meta = GtkBox::new(Orientation::Vertical, 1);
    // Let the title absorb width changes so the menu remains reachable at the
    // minimum window size; fixed design coordinates used to clip the last action.
    meta.set_size_request((style.artist_x - style.meta_x).min(200), -1);
    meta.set_hexpand(true);
    let meta_pad = if style.cover > 0 {
        style.meta_x - style.lead_w - style.cover
    } else {
        style.meta_x.saturating_sub(style.lead_w).max(8)
    };
    meta.set_margin_start(meta_pad);
    meta.set_valign(Align::Center);
    let title_row = GtkBox::new(Orientation::Horizontal, 6);
    title_row.set_halign(Align::Fill);
    let title = Label::new(None);
    title.add_css_class("lx-row-title");
    title.set_xalign(0.0);
    title.set_ellipsize(EllipsizeMode::End);
    title.set_max_width_chars(22);
    title.set_hexpand(true);
    let badge = Label::new(None);
    badge.add_css_class("lx-sq-badge");
    badge.set_valign(Align::Center);
    title_row.append(&title);
    title_row.append(&badge);
    meta.append(&title_row);
    let sub = Label::new(None);
    sub.add_css_class("lx-row-sub");
    sub.set_xalign(0.0);
    sub.set_ellipsize(EllipsizeMode::End);
    sub.set_max_width_chars(18);
    sub.set_visible(style.cover > 0);
    if style.cover > 0 {
        meta.append(&sub);
    }
    row.append(&meta);

    // Singer column (and album when the style has one).
    let artist_end = if style.album_x > 0 {
        style.album_x
    } else {
        style.dur_x
    };
    let (artist_cell, artist) = column_label(artist_end - style.artist_x, "lx-row-artist");
    row.append(&artist_cell);
    let album = if style.album_x > 0 {
        let (cell, label) = column_label(style.dur_x - style.album_x, "lx-row-album");
        row.append(&cell);
        Some(label)
    } else {
        None
    };

    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    row.append(&spacer);

    let (dur_cell, dur) = column_label(style.dl_x - style.dur_x, "lx-row-dur");
    row.append(&dur_cell);

    // Floating capsule cluster: 播放 / 收藏 / 极速下载 / 更多 (docs/ui-preview.html).
    let actions = GtkBox::new(Orientation::Horizontal, 0);
    actions.add_css_class("lx-row-actions");
    actions.set_valign(Align::Center);
    actions.set_halign(Align::End);
    actions.set_margin_end(style.tail_pad);

    let cluster = GtkBox::new(Orientation::Horizontal, 2);
    cluster.add_css_class("lx-action-capsule");
    cluster.set_valign(Align::Center);
    cluster.set_halign(Align::End);
    if style.tail_gap > 0 {
        cluster.set_margin_start(style.tail_gap.saturating_sub(8).max(0));
    }

    let play = Button::from_icon_name("media-playback-start-symbolic");
    play.set_widget_name("play");
    play.add_css_class("lx-row-play");
    play.set_valign(Align::Center);
    play.set_size_request(30, 30);
    play.set_tooltip_text(Some("立即播放"));
    if let Some(img) = play.child().and_downcast::<Image>() {
        img.set_pixel_size(14);
    }
    {
        let state = state.clone();
        let songs = songs.clone();
        let list_id = list_id.clone();
        let list_item = list_item.clone();
        let store = store.clone();
        play.connect_clicked(move |_| {
            let Some(list_item) = list_item.upgrade() else {
                return;
            };
            let index = list_item.position() as usize;
            let list = songs.borrow().clone();
            if index < list.len() {
                state.play_from_list(&list_id.borrow(), list, index);
                refresh_music_list_store(&store);
            }
        });
    }
    cluster.append(&play);

    let fav = Button::with_label("♡");
    fav.set_widget_name("fav");
    fav.add_css_class("lx-row-fav");
    fav.set_valign(Align::Center);
    fav.set_size_request(30, 30);
    fav.set_tooltip_text(Some("收藏到「我喜欢的音乐」"));
    {
        let state = state.clone();
        let songs = songs.clone();
        let list_item = list_item.clone();
        fav.connect_clicked(move |btn| {
            let Some(list_item) = list_item.upgrade() else {
                return;
            };
            let index = list_item.position() as usize;
            let Some(music) = songs.borrow().get(index).cloned() else {
                return;
            };
            if let Some(loved) = toggle_favorite(&state, &music) {
                set_fav(btn, loved);
            }
        });
    }
    cluster.append(&fav);

    let dl = Button::from_icon_name("go-down-symbolic");
    dl.set_widget_name("download");
    dl.add_css_class("lx-btn-download");
    dl.set_valign(Align::Center);
    dl.set_size_request(30, 30);
    dl.set_tooltip_text(Some("极速下载"));
    if let Some(img) = dl.child().and_downcast::<Image>() {
        img.set_pixel_size(14);
    }
    {
        let state = state.clone();
        let songs = songs.clone();
        let list_item = list_item.clone();
        dl.connect_clicked(move |_| {
            let Some(list_item) = list_item.upgrade() else {
                return;
            };
            let index = list_item.position() as usize;
            if let Some(music) = songs.borrow().get(index) {
                state.enqueue_download(music.clone());
            }
        });
    }
    cluster.append(&dl);

    let more = Button::from_icon_name("view-more-symbolic");
    more.set_widget_name("remove");
    more.add_css_class("lx-row-more");
    more.set_valign(Align::Center);
    more.set_size_request(30, 30);
    more.set_tooltip_text(Some("稍后播放、添加到歌单或移除"));
    if let Some(img) = more.child().and_downcast::<Image>() {
        img.set_pixel_size(14);
    }
    {
        let state = state.clone();
        let songs = songs.clone();
        let list_id = list_id.clone();
        let list_item = list_item.clone();
        more.connect_clicked(move |button| {
            let Some(item) = list_item.upgrade() else {
                return;
            };
            let Some(music) = songs.borrow().get(item.position() as usize).cloned() else {
                return;
            };
            let stored_list =
                (*state.navigation.page.lock() == Page::List).then(|| list_id.borrow().clone());
            library_actions::song_menu(button, state.clone(), music, stored_list);
        });
    }
    cluster.append(&more);
    actions.append(&cluster);
    row.append(&actions);

    // Double-click anywhere on the row plays it.
    //
    // Capture phase on purpose: `GtkListView` installs its own press gesture on the
    // row, and in the bubble phase that gesture won the first press of the pair, so
    // our gesture never reached `n_press == 2` and double-click silently did
    // nothing. Grabbing the presses first makes the row the single owner.
    {
        let state = state.clone();
        let songs = songs.clone();
        let list_id = list_id.clone();
        let list_item = list_item.clone();
        let store = store.clone();
        let click = gtk::GestureClick::new();
        click.set_button(1);
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        click.connect_pressed(move |_gesture, n_press, _x, _y| {
            if n_press != 2 {
                return;
            }
            let Some(list_item) = list_item.upgrade() else {
                return;
            };
            let index = list_item.position() as usize;
            let list = songs.borrow().clone();
            if index < list.len() {
                state.play_from_list(&list_id.borrow(), list, index);
                refresh_music_list_store(&store);
            }
            // No `set_state(Claimed)` here: grabbing the sequence in the capture
            // phase leaves GtkListView's own gesture unbalanced and the window
            // stops reacting to clicks. A repeat call is filtered in play_from_list.
        });
        row.add_controller(click);
    }

    unsafe {
        row.set_data(
            "lx-parts",
            MusicRowParts {
                index: lead_label,
                eq,
                cover,
                title,
                badge,
                sub,
                artist,
                album,
                dur,
                play,
                fav,
                download: dl,
                more,
                lead: style.lead,
                more_size: style.more_size,
            },
        );
    }
    row
}

/// Fixed-width text cell; returns the wrapper plus the label inside it.
fn column_label(width: i32, class: &str) -> (GtkBox, Label) {
    let cell = GtkBox::new(Orientation::Horizontal, 0);
    cell.set_size_request(width, -1);
    let label = Label::new(None);
    label.add_css_class(class);
    label.set_xalign(0.0);
    label.set_ellipsize(EllipsizeMode::End);
    label.set_valign(Align::Center);
    cell.append(&label);
    (cell, label)
}

/// Green playing dot in the # column (docs/ui-preview.html).
fn eq_indicator(margin_start: i32) -> GtkBox {
    let eq = GtkBox::new(Orientation::Horizontal, 0);
    eq.set_valign(Align::Center);
    eq.set_halign(Align::Start);
    eq.set_margin_start(margin_start);
    eq.set_visible(false);
    let dot = GtkBox::new(Orientation::Vertical, 0);
    dot.add_css_class("lx-playing-dot");
    dot.set_size_request(10, 10);
    dot.set_valign(Align::Center);
    eq.append(&dot);
    eq
}

/// "歌手 · 专辑", matching the mock-ups' two-line row meta.
fn row_subtitle(music: &MusicInfo) -> String {
    if music.album.is_empty() {
        music.singer.clone()
    } else {
        format!("{} · {}", music.singer, music.album)
    }
}

/// Quality tag shown next to the title, mirroring the mock-ups' SQ / Hi-Res chips.
fn quality_tag(music: &MusicInfo) -> Option<(&'static str, bool)> {
    let has = |q: &str| music.qualitys.iter().any(|item| item == q);
    if has("flac24bit") {
        Some(("Hi-Res", true))
    } else if has("flac") {
        Some(("SQ无损", true))
    } else if has("320k") {
        Some(("高品质", false))
    } else {
        None
    }
}

fn bind_music_row(row: &GtkBox, state: &Arc<AppState>, index: usize, music: &MusicInfo) {
    let show_actions = state.settings.read().list_action_buttons;
    let Some(parts) = (unsafe {
        row.data::<MusicRowParts>("lx-parts")
            .map(|ptr| ptr.as_ref())
    }) else {
        return;
    };
    let is_curr = state.player.current_id_eq(&music.id);
    if is_curr {
        row.add_css_class("active");
    } else {
        row.remove_css_class("active");
    }
    match parts.lead {
        Lead::Number => {
            parts.index.set_text(&format!("{:02}", index + 1));
            parts.index.set_visible(!is_curr);
            parts.eq.set_visible(is_curr);
        }
        Lead::Heart => {
            parts.index.set_text("♥");
        }
        Lead::Rank => {
            parts.index.set_text(&format!("{:02}", index + 1));
            for class in ["lx-rank-gold", "lx-rank-silver", "lx-rank-bronze"] {
                parts.index.remove_css_class(class);
            }
            match index {
                0 => parts.index.add_css_class("lx-rank-gold"),
                1 => parts.index.add_css_class("lx-rank-silver"),
                2 => parts.index.add_css_class("lx-rank-bronze"),
                _ => {}
            }
        }
    }
    if let Some(cover) = &parts.cover {
        cover.set_music(music);
    }
    parts.title.set_text(&music.name);
    if parts.cover.is_some() {
        parts.sub.set_text(&row_subtitle(music));
    }
    parts.artist.set_text(&music.singer);
    if let Some(album) = &parts.album {
        album.set_text(&music.album);
    }
    parts.dur.set_text(&music.interval_or());
    match quality_tag(music) {
        Some((text, lossless)) => {
            parts.badge.set_text(text);
            parts.badge.remove_css_class("lx-hq-badge");
            parts.badge.remove_css_class("lx-sq-badge");
            parts.badge.add_css_class(if lossless {
                "lx-sq-badge"
            } else {
                "lx-hq-badge"
            });
            parts.badge.set_visible(true);
        }
        None => parts.badge.set_visible(false),
    }
    // Download task ids are UUIDs; song rows must query by song id instead.
    let downloaded = state.db.has_completed_download(&music.id);
    if downloaded {
        parts.download.add_css_class("done");
    } else {
        parts.download.remove_css_class("done");
    }
    set_fav(&parts.fav, state.db.has_in_list(LIST_LOVE, &music.id));
    parts.play.set_visible(show_actions);
    parts.fav.set_visible(show_actions);
    parts.download.set_visible(show_actions);
    parts.more.set_visible(show_actions);
    let _ = parts.more_size;
}

/// 收藏 toggle: outline heart when not collected, filled red one when it is.
fn toggle_favorite(state: &AppState, music: &MusicInfo) -> Option<bool> {
    match state.library.toggle_favorite(music) {
        Ok(loved) => {
            state.toast(if loved {
                "已收藏到「我喜欢的音乐」"
            } else {
                "已取消收藏"
            });
            Some(loved)
        }
        Err(error) => {
            state.toast(format!("更新收藏失败: {error}"));
            None
        }
    }
}

fn set_fav(btn: &Button, loved: bool) {
    let label = if loved { "♥" } else { "♡" };
    if btn.label().as_deref() != Some(label) {
        btn.set_label(label);
    }
    if loved {
        btn.add_css_class("loved");
    } else {
        btn.remove_css_class("loved");
    }
    btn.set_tooltip_text(Some(if loved {
        "已收藏，点击取消"
    } else {
        "收藏到「我喜欢的音乐」"
    }));
}

#[derive(Clone)]
struct MusicRowParts {
    index: Label,
    eq: GtkBox,
    cover: Option<CoverView>,
    title: Label,
    badge: Label,
    sub: Label,
    artist: Label,
    album: Option<Label>,
    dur: Label,
    play: Button,
    fav: Button,
    download: Button,
    more: Button,
    lead: Lead,
    more_size: i32,
}

fn pick_local_files(window: &ApplicationWindow, state: Arc<AppState>) {
    let dialog = FileDialog::new();
    dialog.set_title("导入本地音乐");
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("音频文件"));
    for pattern in [
        "*.mp3", "*.flac", "*.wav", "*.ogg", "*.m4a", "*.aac", "*.opus", "*.wma",
    ] {
        filter.add_pattern(pattern);
    }
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    dialog.set_filters(Some(&filters));
    dialog.open_multiple(Some(window), None::<&gio::Cancellable>, move |res| {
        match res {
            Ok(files) => {
                let paths: Vec<_> = (0..files.n_items())
                    .filter_map(|i| {
                        files
                            .item(i)
                            .and_downcast::<gio::File>()
                            .and_then(|file| file.path())
                    })
                    .collect();
                crate::core::worker::spawn_work(move || {
                    let mut musics = Vec::new();
                    let mut failed = 0u32;
                    for path in paths {
                        match import_local_file(&path) {
                            Ok(m) => musics.push(m),
                            Err(_) => failed += 1,
                        }
                    }
                    if musics.is_empty() {
                        state.toast(if failed > 0 {
                            format!("未能导入音频（失败 {failed} 个）")
                        } else {
                            "未选择可导入的音频文件".into()
                        });
                        return;
                    }
                    let n = musics.len();
                    if let Err(error) = state.db.add_musics(LIST_DEFAULT, &musics, false) {
                        state.toast(format!("导入失败: {error}"));
                        return;
                    }
                    state.bump_settings_ui();
                    // The page wake is dispatched synchronously, so the target
                    // list must be set before goto_page reads it.
                    *state.navigation.current_list_id.lock() = LIST_DEFAULT.into();
                    state.goto_page(Page::List);
                    state.toast(format!("已导入 {n} 首到试听列表"));
                });
            }
            Err(e) => {
                if !e.matches(gio::IOErrorEnum::Cancelled) {
                    state.toast(format!("打开文件失败: {e}"));
                }
            }
        }
    });
}

fn pick_local_dir(window: &ApplicationWindow, state: Arc<AppState>) {
    let dialog = FileDialog::new();
    dialog.set_title("导入文件夹");
    let list_id = state.navigation.current_list_id.lock().clone();
    dialog.select_folder(
        Some(window),
        None::<&gio::Cancellable>,
        move |res| match res {
            Ok(file) => {
                if let Some(path) = file.path() {
                    crate::core::worker::spawn_work(move || {
                        let musics = import_local_dir(&path);
                        let n = musics.len();
                        if n == 0 {
                            state.toast("文件夹里没有可识别的音频文件");
                            return;
                        }
                        match state.db.add_musics(&list_id, &musics, false) {
                            Ok(()) => state.toast(format!("已导入 {n} 首")),
                            Err(error) => state.toast(format!("导入失败: {error}")),
                        }
                    });
                } else {
                    state.toast("无法读取所选文件夹路径");
                }
            }
            Err(e) => {
                if !e.matches(gio::IOErrorEnum::Cancelled) {
                    state.toast(format!("打开文件夹失败: {e}"));
                }
            }
        },
    );
}

/// Importing a script boots it, which can take seconds — keep it off the UI thread.
pub(crate) fn import_user_api_async(
    state: &Arc<AppState>,
    raw: String,
    filename: Option<String>,
    origin: &'static str,
) {
    if raw.trim().is_empty() {
        state.toast("内容为空");
        return;
    }
    state.toast(format!("正在从{origin}导入自定义源…"));
    let failure_state = state.clone();
    let state = state.clone();
    if let Err(error) = std::thread::Builder::new()
        .name("lx-import-api".into())
        .stack_size(crate::core::mem::JS_THREAD_STACK)
        .spawn(move || {
            match state.sources.import_user_api(&raw, filename.as_deref()) {
                Ok(info) if info.is_js() => {
                    state.toast(format!("已导入并启用 JS 源 {}", info.name));
                }
                Ok(info) => match state.set_custom_source(&info.endpoint) {
                    Ok(v) => state.toast(format!("已导入源 {} → {v}", info.name)),
                    Err(e) => state.toast(format!("导入后启用失败: {e}")),
                },
                Err(e) => state.toast(format!("导入失败: {e}")),
            }
            state.bump_source_epoch();
            state.bump_settings_ui();
        })
    {
        failure_state.toast(format!("无法启动导入任务: {error}"));
    }
}

pub(crate) fn activate_user_api_async(state: &Arc<AppState>, id: String) {
    state.toast("正在启动自定义源脚本…");
    let failure_state = state.clone();
    let state = state.clone();
    if let Err(error) = std::thread::Builder::new()
        .name("lx-activate-api".into())
        .stack_size(crate::core::mem::JS_THREAD_STACK)
        .spawn(move || {
            match state.sources.activate_user_api(&id) {
                Ok(()) => state.toast("自定义源脚本已就绪"),
                Err(e) => state.toast(format!("启动失败: {e}")),
            }
            state.bump_source_epoch();
            state.bump_settings_ui();
        })
    {
        failure_state.toast(format!("无法启动音源任务: {error}"));
    }
}

pub(crate) fn pick_custom_source_file(window: &ApplicationWindow, state: Arc<AppState>) {
    let dialog = FileDialog::new();
    dialog.set_title("导入自定义源文件");
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("源配置 / 脚本"));
    for pattern in ["*.json", "*.txt", "*.js", "*.mjs", "*.cjs"] {
        filter.add_pattern(pattern);
    }
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    dialog.set_filters(Some(&filters));
    dialog.open(
        Some(window),
        None::<&gio::Cancellable>,
        move |res| match res {
            Ok(file) => {
                let Some(path) = file.path() else {
                    state.toast("无法读取所选文件路径");
                    return;
                };
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
                crate::core::worker::spawn_work(move || {
                    use std::io::Read;
                    let read = (|| -> anyhow::Result<String> {
                        let mut raw = String::new();
                        std::fs::File::open(&path)?
                            .take(2 * 1024 * 1024 + 1)
                            .read_to_string(&mut raw)?;
                        if raw.len() > 2 * 1024 * 1024 {
                            anyhow::bail!("源文件超过 2 MiB");
                        }
                        Ok(raw)
                    })();
                    match read {
                        Ok(raw) => import_user_api_async(&state, raw, name, "文件"),
                        Err(e) => state.toast(format!("读取文件失败: {e}")),
                    }
                });
            }
            Err(e) => {
                if !e.matches(gio::IOErrorEnum::Cancelled) {
                    state.toast(format!("打开文件失败: {e}"));
                }
            }
        },
    );
}

fn show_pact(window: &ApplicationWindow, state: &Arc<AppState>) {
    let dialog = gtk::Window::builder()
        .transient_for(window)
        .modal(true)
        .title("用户协议")
        .default_width(520)
        .default_height(360)
        .build();
    let box_ = GtkBox::new(Orientation::Vertical, 10);
    box_.set_margin_top(16);
    box_.set_margin_bottom(16);
    box_.set_margin_start(16);
    box_.set_margin_end(16);
    box_.append(&Label::new(Some(
        "本软件为 LX Music 的技术复刻研究项目。在线音频来自你配置的自定义源或本地文件，软件不内置官方平台播放地址。使用过程中产生的版权数据请于 24 小时内清除，并遵守当地法律。",
    )));
    let ok = Button::with_label("同意并继续");
    let state = state.clone();
    let d = dialog.downgrade();
    ok.connect_clicked(move |_| {
        state.update_settings(|s| s.is_agree_pact = true);
        state.persist();
        if let Some(dialog) = d.upgrade() {
            dialog.close();
        }
    });
    box_.append(&ok);
    dialog.set_child(Some(&box_));
    dialog.present();
}

/// Release UI-owned event subscriptions and callbacks before a new application instance.
pub fn shutdown() {
    UI_GENERATION.fetch_add(1, Ordering::Relaxed);
    bus::clear_handler();
    PLAYBAR_RUNTIME.with(|slot| slot.borrow_mut().take());
    let ui = MAIN_UI.with(|slot| slot.borrow_mut().take());
    if let Some(ui) = ui {
        if let Some(window) = ui.lyric.borrow_mut().take() {
            window.destroy();
        }
    }
    PLAYBAR_HOOK.with(|slot| slot.borrow_mut().take());
    TOGGLE_SRC_APPLY.with(|slot| slot.borrow_mut().take());
    COVER_APPLY.with(|slot| slot.borrow_mut().take());
}

#[cfg(test)]
mod audit_tests {
    use super::*;
    use crate::core::models::{DownloadStatus, Quality};

    #[test]
    fn completed_download_uses_local_file_and_rejects_invalid_paths() {
        let path = std::env::temp_dir().join(format!("lx-ui-download-{}", uuid::Uuid::new_v4()));
        let mut task = DownloadTask {
            id: "download-test".into(),
            music: MusicInfo::local(
                "track".into(),
                "测试".into(),
                String::new(),
                String::new(),
                "unused.mp3".into(),
                1000,
            ),
            status: DownloadStatus::Completed,
            status_text: String::new(),
            downloaded: 3,
            total: 3,
            quality: Quality::default(),
            save_path: path.to_string_lossy().into_owned(),
        };
        task.music.file_path = None;
        assert!(downloaded_music(&task).is_err());
        std::fs::write(&path, []).unwrap();
        assert!(downloaded_music(&task).is_err());
        std::fs::write(&path, b"abc").unwrap();
        let music = downloaded_music(&task).unwrap();
        assert_eq!(music.file_path.as_deref(), Some(task.save_path.as_str()));
        assert_eq!(music.id, task.music.id);
        task.status = DownloadStatus::Run;
        assert!(downloaded_music(&task).is_err());
        std::fs::remove_file(path).unwrap();
        task.status = DownloadStatus::Completed;
        task.save_path = std::env::temp_dir().to_string_lossy().into_owned();
        assert!(downloaded_music(&task).is_err());
    }

    #[test]
    fn playbar_runtime_stops_and_joins_its_receiver() {
        let (stop, stopped) = crossbeam_channel::bounded(1);
        let (done, finished) = crossbeam_channel::bounded(1);
        let worker = std::thread::spawn(move || {
            stopped.recv().unwrap();
            done.send(()).unwrap();
        });
        drop(PlaybarRuntime {
            stop,
            worker: Some(worker),
            progress: Rc::new(RefCell::new(None)),
        });
        assert!(finished.try_recv().is_ok());
    }

    #[test]
    fn pending_fetch_discards_stale_result() {
        let generation = Arc::new(AtomicU64::new(2));
        let pending = Arc::new(SyncMutex::new(Some((1, "old"))));
        assert!(take_if_current(&pending, &generation).is_none());
        *pending.lock() = Some((2, "new"));
        assert_eq!(take_if_current(&pending, &generation), Some("new"));
    }
}
