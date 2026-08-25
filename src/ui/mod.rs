pub mod bus;
pub mod desktop_lyric;
pub mod hotkey;
pub mod icon;
pub mod settings;
pub mod theme;
pub mod tray;

#[cfg(target_os = "windows")]
pub mod taskbar;

use crate::core::models::{
    format_interval, Board, DownloadTask, MusicInfo, OnlineSongList, Page, Playlist, SearchType,
    Source, LIST_DEFAULT, LIST_LOVE,
};
use crate::player::{import_local_dir, import_local_file, PlayerEvent};
use crate::core::state::{list_label, AppState};
use bus::UiWake;
use gtk::prelude::*;
use gtk::{
    Align, Application, ApplicationWindow, Box as GtkBox, Button, Entry, FileDialog, GridView,
    HeaderBar, Label, ListBox, ListBoxRow, ListItem, ListView, NoSelection, Orientation,
    PolicyType, Revealer, Scale, ScrolledWindow, SignalListItemFactory, SingleSelection, Stack,
    StringObject, ToggleButton, Window,
};
use pango::EllipsizeMode;
use parking_lot::Mutex as SyncMutex;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

struct MainUi {
    stack: Stack,
    window: ApplicationWindow,
    state: Arc<AppState>,
    nav_buttons: Rc<RefCell<Vec<(Page, Button)>>>,
    toast: Label,
    lyric: Rc<RefCell<Option<Window>>>,
    search_entry: Entry,
    search_refresh: RefCell<Option<Rc<dyn Fn()>>>,
    page_refresh: RefCell<Vec<(&'static [Page], Rc<dyn Fn()>)>>,
}

thread_local! {
    static MAIN_UI: RefCell<Option<Rc<MainUi>>> = const { RefCell::new(None) };
    static PLAYBAR_HOOK: RefCell<Option<Rc<dyn Fn(PlayerEvent)>>> = const { RefCell::new(None) };
}

fn sync_search_text_from_toolbar(state: &AppState) {
    MAIN_UI.with(|slot| {
        if let Some(ui) = slot.borrow().as_ref() {
            *state.search_text.lock() = ui.search_entry.text().to_string();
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
            UiWake::Toast => {
                let msg = self.state.toast.lock().clone();
                self.toast.set_text(&msg);
            }
            UiWake::Search => self.refresh_search(),
            UiWake::Lyric => self.sync_lyric(),
            UiWake::Settings => self.refresh_visible(),
        }
    }

    fn refresh_search(&self) {
        if *self.state.page.lock() != Page::Search {
            return;
        }
        if let Some(refresh) = self.search_refresh.borrow().clone() {
            refresh();
        }
    }

    fn refresh_visible(&self) {
        let current = *self.state.page.lock();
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
        let enable = self.state.settings.lock().desktop_lyric_enable;
        if enable && self.lyric.borrow().is_none() {
            *self.lyric.borrow_mut() = Some(crate::ui::desktop_lyric::open(&self.state));
        }
        if !enable {
            if let Some(w) = self.lyric.borrow_mut().take() {
                w.close();
            }
        }
    }

    fn show_current_page(&self) {
        let page = *self.state.page.lock();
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
    name: &'static str,
    gen: &Arc<AtomicU64>,
    my_gen: u64,
    pending: &Arc<SyncMutex<Option<(u64, T)>>>,
    wake: UiWake,
    work: impl FnOnce() -> T + Send + 'static,
) {
    let gen = gen.clone();
    let pending = pending.clone();
    let _ = std::thread::Builder::new()
        .name(name.into())
        .stack_size(crate::core::mem::WORKER_STACK)
        .spawn(move || {
            let data = work();
            if gen.load(Ordering::Relaxed) != my_gen {
                return;
            }
            *pending.lock() = Some((my_gen, data));
            bus::emit(wake);
        });
}

pub fn build(app: &Application, state: Arc<AppState>) -> ApplicationWindow {
    theme::apply_from_settings(&state.settings.lock());
    install_app_actions(app, &state);
    {
        let player = state.player.clone();
        state.player.set_on_end(Arc::new(move || {
            let _ = player.index();
        }));
    }

    // A corrupted config could store a zero/negative size, which creates a window
    // that never becomes visible.
    let (win_w, win_h) = {
        let s = state.settings.lock();
        (s.window_width.clamp(640, 8000), s.window_height.clamp(480, 8000))
    };
    let window = ApplicationWindow::builder()
        .application(app)
        .title("LX Music")
        .default_width(win_w)
        .default_height(win_h)
        .build();
    icon::apply_to_window(&window);
    if state.settings.lock().start_in_fullscreen {
        window.fullscreen();
    }
    if state.settings.lock().transparent_window {
        window.set_opacity(0.92);
    }

    let header = HeaderBar::new();
    header.pack_start(&icon::header_logo());
    let header_title = Label::new(Some("LX Music"));
    header_title.add_css_class("lx-header-title");
    header.set_title_widget(Some(&header_title));
    window.set_titlebar(Some(&header));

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
    let main = GtkBox::new(Orientation::Vertical, 0);
    main.add_css_class("lx-main");
    main.set_hexpand(true);
    main.set_vexpand(true);

    let (toolbar, search_entry) = build_toolbar(&state, &window);
    let stack = Stack::new();
    stack.set_hexpand(true);
    stack.set_vexpand(true);
    stack.add_css_class("lx-content");
    // GSK cairo composites a full-page Crossfade on the CPU. Sidebar switches
    // should just show the already-built child.
    stack.set_transition_type(gtk::StackTransitionType::None);

    main.append(&toolbar);
    main.append(&stack);

    body.append(&sidebar);
    body.append(&main);
    root.append(&body);

    let playbar = build_playbar(&state, &window);
    root.append(&playbar);

    let toast = Label::new(None);
    toast.add_css_class("lx-toast");
    toast.set_halign(Align::Start);
    toast.set_margin_start(16);
    toast.set_margin_bottom(4);
    root.append(&toast);

    let lyric_win: Rc<RefCell<Option<Window>>> = Rc::new(RefCell::new(None));
    let ui = Rc::new(MainUi {
        stack: stack.clone(),
        window: window.clone(),
        state: state.clone(),
        nav_buttons,
        toast: toast.clone(),
        lyric: lyric_win,
        search_entry,
        search_refresh: RefCell::new(None),
        page_refresh: RefCell::new(Vec::new()),
    });
    MAIN_UI.with(|slot| *slot.borrow_mut() = Some(ui.clone()));
    bus::set_handler(wake_handler);
    ui.show_current_page();

    revealer.set_child(Some(&root));
    window.set_child(Some(&revealer));
    window.present();
    glib::idle_add_local_once({
        let revealer = revealer.clone();
        move || revealer.set_reveal_child(true)
    });

    // Run startup side effects after the first frame so the window always shows.
    let state_start = state.clone();
    let window_start = window.clone();
    glib::idle_add_local_once(move || {
        if state_start.settings.lock().startup_auto_play {
            let list_id = state_start.current_list_id.lock().clone();
            let state = state_start.clone();
            let _ = std::thread::Builder::new()
                .name("lx-autoplay".into())
                .stack_size(crate::core::mem::WORKER_STACK)
                .spawn(move || {
                    let musics = state.db.list_musics(&list_id).unwrap_or_default();
                    if musics.is_empty() {
                        return;
                    }
                    let _ = glib::idle_add_once(move || {
                        state.play_from_list(&list_id, Arc::from(musics), 0);
                    });
                });
        }
        if !state_start.settings.lock().is_agree_pact {
            show_pact(&window_start, &state_start);
        }
        if !state_start.sources.active_api_id().is_empty() {
            let sources = state_start.sources.clone();
            let _ = std::thread::Builder::new()
                .name("lx-user-api-init".into())
                .stack_size(crate::core::mem::JS_THREAD_STACK)
                .spawn(move || sources.init_user_api());
        }
        crate::core::mem::trim_rss();
    });
    window
}

/// Adds a page to the stack on first visit and keeps it for later switches.
fn ensure_page(
    stack: &Stack,
    page: Page,
    state: &Arc<AppState>,
    window: &ApplicationWindow,
) {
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
    app.set_accels_for_action("app.play-toggle", &["space", "<Control>p"]);

    let next = gio::SimpleAction::new("play-next", None);
    let state_c = state.clone();
    next.connect_activate(move |_, _| state_c.player.next());
    app.add_action(&next);
    app.set_accels_for_action("app.play-next", &["<Control>Right"]);

    let prev = gio::SimpleAction::new("play-prev", None);
    let state_c = state.clone();
    prev.connect_activate(move |_, _| state_c.player.prev());
    app.add_action(&prev);
    app.set_accels_for_action("app.play-prev", &["<Control>Left"]);

    let mute = gio::SimpleAction::new("play-mute", None);
    let state_c = state.clone();
    mute.connect_activate(move |_, _| state_c.player.toggle_mute());
    app.add_action(&mute);
    app.set_accels_for_action("app.play-mute", &["<Control>m"]);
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
    for (p, btn) in buttons.borrow().iter() {
        if *p == page {
            btn.add_css_class("active");
        } else {
            btn.remove_css_class("active");
        }
    }
}

fn build_sidebar(state: &Arc<AppState>) -> (GtkBox, Rc<RefCell<Vec<(Page, Button)>>>) {
    let bar = GtkBox::new(Orientation::Vertical, 0);
    bar.add_css_class("lx-sidebar");
    let logo = Label::new(Some("LX"));
    logo.add_css_class("lx-logo");
    bar.append(&logo);

    let nav = GtkBox::new(Orientation::Vertical, 4);
    nav.add_css_class("lx-nav");
    let buttons = Rc::new(RefCell::new(Vec::new()));
    let items = [
        (Page::Search, "搜索"),
        (Page::SongList, "歌单"),
        (Page::Leaderboard, "排行榜"),
        (Page::List, "我的列表"),
        (Page::Download, "下载"),
        (Page::Setting, "设置"),
    ];
    for (page, label) in items {
        let btn = Button::with_label(label);
        btn.set_halign(Align::Fill);
        if *state.page.lock() == page {
            btn.add_css_class("active");
        }
        let state = state.clone();
        btn.connect_clicked(move |_| {
            state.goto_page(page);
        });
        nav.append(&btn);
        buttons.borrow_mut().push((page, btn));
    }
    bar.append(&nav);
    (bar, buttons)
}

fn build_toolbar(state: &Arc<AppState>, window: &ApplicationWindow) -> (GtkBox, Entry) {
    let bar = GtkBox::new(Orientation::Horizontal, 8);
    bar.add_css_class("lx-toolbar");
    let search = Entry::new();
    search.set_placeholder_text(Some("搜索歌曲 / 歌单"));
    search.add_css_class("lx-search");
    search.set_hexpand(true);
    search.set_text(&state.search_text.lock());

    let go = Button::with_label("搜索");
    go.add_css_class("suggested-action");
    let state_s = state.clone();
    let search_c = search.clone();
    go.connect_clicked(move |_| {
        *state_s.search_text.lock() = search_c.text().to_string();
        if *state_s.page.lock() == Page::SongList {
            *state_s.search_type.lock() = "songlist".into();
        }
        state_s.request_search();
    });
    search.connect_activate({
        let state = state.clone();
        let search = search.clone();
        move |_| {
            *state.search_text.lock() = search.text().to_string();
            if *state.page.lock() == Page::SongList {
                *state.search_type.lock() = "songlist".into();
            }
            state.request_search();
        }
    });

    let import = Button::with_label("导入本地");
    let state_i = state.clone();
    let win = window.clone();
    import.connect_clicked(move |_| {
        pick_local_files(&win, state_i.clone());
    });

    bar.append(&search);
    bar.append(&go);
    bar.append(&import);
    (bar, search)
}

fn build_search_page(state: &Arc<AppState>) -> GtkBox {
    let page = page_shell();
    let tabs = GtkBox::new(Orientation::Horizontal, 6);
    tabs.add_css_class("lx-chip-bar");
    let mut group_leader: Option<ToggleButton> = None;
    for (id, name) in [
        ("all", "聚合"),
        ("kw", "酷我"),
        ("kg", "酷狗"),
        ("tx", "企鹅"),
        ("wy", "网易"),
        ("mg", "咪咕"),
        ("custom", "自定义"),
    ] {
        let btn = ToggleButton::with_label(name);
        btn.add_css_class("lx-tab");
        if let Some(ref leader) = group_leader {
            btn.set_group(Some(leader));
        } else {
            group_leader = Some(btn.clone());
        }
        if *state.search_source.lock() == id {
            btn.set_active(true);
        }
        let state = state.clone();
        btn.connect_toggled(move |b| {
            if b.is_active() {
                *state.search_source.lock() = id.to_string();
                bus::emit(UiWake::Search);
            }
        });
        tabs.append(&btn);
    }
    page.append(&tabs);

    let type_bar = GtkBox::new(Orientation::Horizontal, 6);
    type_bar.add_css_class("lx-chip-bar");
    let mut type_leader: Option<ToggleButton> = None;
    for (id, name) in [("music", "歌曲"), ("songlist", "歌单")] {
        let btn = ToggleButton::with_label(name);
        btn.add_css_class("lx-tab");
        if let Some(ref leader) = type_leader {
            btn.set_group(Some(leader));
        } else {
            type_leader = Some(btn.clone());
        }
        if state.search_type.lock().as_str() == id {
            btn.set_active(true);
        }
        let state = state.clone();
        btn.connect_toggled(move |b| {
            if b.is_active() {
                *state.search_type.lock() = id.to_string();
                bus::emit(UiWake::Search);
            }
        });
        type_bar.append(&btn);
    }
    page.append(&type_bar);

    let settings = state.settings.lock().clone();
    if settings.search_show_hot || settings.search_show_history {
        let blank = GtkBox::new(Orientation::Vertical, 4);
        blank.set_margin_top(4);
        blank.set_margin_bottom(2);
        let title = Label::new(Some(if settings.search_show_hot {
            "热搜 / 历史"
        } else {
            "搜索历史"
        }));
        title.add_css_class("lx-section-title");
        title.set_halign(Align::Start);
        blank.append(&title);
        let words = GtkBox::new(Orientation::Horizontal, 6);
        words.add_css_class("lx-chip-bar");
        let search_words = if settings.search_show_hot {
            state.sources.hot_words()
        } else {
            state.db.history(12)
        };
        for w in search_words {
            let btn = Button::with_label(&w);
            btn.add_css_class("lx-tab");
            let state = state.clone();
            btn.connect_clicked(move |_| {
                *state.search_text.lock() = w.clone();
                state.request_search();
            });
            words.append(&btn);
        }
        blank.append(&words);
        page.append(&blank);
    }

    let (list_view, store, songs, list_id) = virtual_music_view(state);
    *list_id.borrow_mut() = LIST_DEFAULT.into();
    let (songlist_view, songlist_store, songlist_items) = virtual_songlist_rows(state);

    let status = Label::new(None);
    status.add_css_class("lx-status");
    status.set_halign(Align::Start);
    status.set_margin_start(4);

    let music_scroll = ScrolledWindow::builder()
        .hscrollbar_policy(PolicyType::Never)
        .vexpand(true)
        .child(&list_view)
        .build();
    let songlist_scroll = ScrolledWindow::builder()
        .hscrollbar_policy(PolicyType::Never)
        .vexpand(true)
        .child(&songlist_view)
        .build();
    let results = Stack::new();
    results.set_vexpand(true);
    results.add_named(&music_scroll, Some("music"));
    results.add_named(&songlist_scroll, Some("songlists"));

    let store_c = store.clone();
    let songs_c = songs.clone();
    let list_id_c = list_id.clone();
    let status_c = status.clone();
    let results_c = results.clone();
    let songlist_store_c = songlist_store.clone();
    let songlist_items_c = songlist_items.clone();
    let state_r = state.clone();
    let search_gen = Arc::new(AtomicU64::new(0));
    let search_pending: Arc<SyncMutex<Option<(u64, SearchPayload)>>> = Arc::new(SyncMutex::new(None));
    let last_search = Rc::new(RefCell::new(None::<(String, String, SearchType, u64)>));
    let refresh: Rc<dyn Fn()> = Rc::new(move || {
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
        );
    });
    MAIN_UI.with(|slot| {
        if let Some(ui) = slot.borrow().as_ref() {
            *ui.search_refresh.borrow_mut() = Some(refresh.clone());
        }
    });
    refresh();

    page.append(&status);
    page.append(&results);
    page
}

enum SearchPayload {
    Music {
        list: Vec<MusicInfo>,
        err: Option<String>,
        source: String,
    },
    SongLists(Vec<OnlineSongList>),
}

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
    last_key: &Rc<RefCell<Option<(String, String, SearchType, u64)>>>,
) {
    sync_search_text_from_toolbar(state);

    if let Some(payload) = take_if_current(pending, gen) {
        match payload {
            SearchPayload::SongLists(lists) => {
                *state.search_results.lock() = Arc::from([]);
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
            } => {
                if results.visible_child_name().as_deref() != Some("music") {
                    results.set_visible_child_name("music");
                }
                if list.is_empty() {
                    *state.search_results.lock() = Arc::from([]);
                    set_virtual_music_list(&state, store, songs, list_id, Arc::from([]), LIST_DEFAULT);
                    let tip = if let Some(err) = err {
                        format!("搜索失败（{source}）：{err}")
                    } else {
                        format!("没有搜索结果（{source}）")
                    };
                    status.set_text(&tip);
                } else {
                    let count = list.len();
                    let next = state.player.stash_and_slim(&list);
                    *state.search_results.lock() = next.clone();
                    status.set_text(&format!("{count} 条结果"));
                    set_virtual_music_list(&state, store, songs, list_id, next, LIST_DEFAULT);
                }
            }
        }
        return;
    }

    let keyword = state.search_text.lock().clone();
    if keyword.is_empty() {
        *last_key.borrow_mut() = None;
        let _ = gen.fetch_add(1, Ordering::Relaxed);
        let _ = pending.lock().take();
        *state.search_results.lock() = Arc::from([]);
        set_virtual_music_list(&state, store, songs, list_id, Arc::from([]), LIST_DEFAULT);
        set_online_songlists(songlist_store, songlist_items, Arc::from([]));
        if results.visible_child_name().as_deref() != Some("music") {
            results.set_visible_child_name("music");
        }
        status.set_text("输入关键词开始搜索。发现层内置酷我、酷狗、企鹅、网易、咪咕；聚合搜索会同时查询五个平台。");
        return;
    }
    let source = state.search_source.lock().clone();
    let search_type = match state.search_type.lock().as_str() {
        "songlist" => SearchType::SongList,
        _ => SearchType::Music,
    };
    let nonce = state.search_nonce.load(Ordering::Relaxed);
    let key = (keyword.clone(), source.clone(), search_type, nonce);
    if *last_key.borrow() == Some(key.clone()) {
        return;
    }
    *last_key.borrow_mut() = Some(key);
    let my_gen = gen.fetch_add(1, Ordering::Relaxed) + 1;
    if search_type == SearchType::SongList {
        set_online_songlists(songlist_store, songlist_items, Arc::from([]));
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
                SearchPayload::SongLists(state_w.sources.search_songlists(&keyword, &source, 1))
            } else {
                let result = state_w.sources.search(&keyword, &source, 1);
                SearchPayload::Music {
                    list: result.list,
                    err: state_w.sources.take_last_search_error(),
                    source,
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
    let view = ListView::default();
    view.set_vexpand(true);
    let store = gio::ListStore::new::<StringObject>();
    let selection = SingleSelection::new(Some(store.clone()));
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
        let row = setup_music_row(
            &state_setup,
            songs_setup.clone(),
            list_id_setup.clone(),
            store_setup.clone(),
            list_item.clone(),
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

fn resize_index_store(store: &gio::ListStore, new_n: u32) {
    let old_n = store.n_items();
    if new_n == old_n {
        if new_n > 0 {
            store.items_changed(0, new_n, new_n);
        }
        return;
    }
    if new_n > old_n {
        let extra: Vec<StringObject> = (old_n..new_n)
            .map(|i| StringObject::new(&i.to_string()))
            .collect();
        store.splice(old_n, 0, &extra);
        if old_n > 0 {
            store.items_changed(0, old_n, old_n);
        }
        return;
    }
    let none: &[StringObject] = &[];
    store.splice(new_n, old_n - new_n, none);
    if new_n > 0 {
        store.items_changed(0, new_n, new_n);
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
        state.player.stash_and_slim(next.as_ref())
    };
    *songs.borrow_mut() = stored;
    resize_index_store(store, new_n);
    if new_n == 0 {
        crate::core::mem::trim_rss();
    } else if new_n >= 100 {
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
        sub.set_text(&format!("{} · {}", item.author, item.play_count));
    }
}

fn virtual_songlist_grid(
    state: &Arc<AppState>,
) -> (
    GridView,
    gio::ListStore,
    Rc<RefCell<Arc<[OnlineSongList]>>>,
) {
    let items: Rc<RefCell<Arc<[OnlineSongList]>>> = Rc::new(RefCell::new(Arc::from([])));
    let store = gio::ListStore::new::<StringObject>();
    let factory = SignalListItemFactory::new();
    factory.connect_setup({
        let items = items.clone();
        let state = state.clone();
        move |_, obj| {
            let list_item = obj.downcast_ref::<ListItem>().expect("ListItem").clone();
            let card = Button::new();
            card.add_css_class("lx-card");
            card.set_hexpand(true);
            let box_ = GtkBox::new(Orientation::Vertical, 4);
            let title = Label::new(None);
            title.set_widget_name("title");
            title.add_css_class("lx-row-title");
            title.set_ellipsize(EllipsizeMode::End);
            title.set_max_width_chars(18);
            title.set_halign(Align::Start);
            let sub = Label::new(None);
            sub.set_widget_name("sub");
            sub.add_css_class("lx-sub");
            sub.set_ellipsize(EllipsizeMode::End);
            sub.set_halign(Align::Start);
            box_.append(&title);
            box_.append(&sub);
            card.set_child(Some(&box_));
            let items_c = items.clone();
            let state_c = state.clone();
            let li = list_item.clone();
            card.connect_clicked(move |_| {
                let index = li.position() as usize;
                if let Some(item) = items_c.borrow().get(index).cloned() {
                    *state_c.selected_songlist.lock() = Some(item.clone());
                    state_c.goto_page(Page::SongListDetail);
                    state_c.toast(format!("打开歌单: {}", item.name));
                }
            });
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
    view.set_max_columns(4);
    view.set_min_columns(2);
    view.set_vexpand(true);
    view.set_hexpand(true);
    (view, store, items)
}

fn virtual_songlist_rows(
    state: &Arc<AppState>,
) -> (
    ListView,
    gio::ListStore,
    Rc<RefCell<Arc<[OnlineSongList]>>>,
) {
    let items: Rc<RefCell<Arc<[OnlineSongList]>>> = Rc::new(RefCell::new(Arc::from([])));
    let store = gio::ListStore::new::<StringObject>();
    let factory = SignalListItemFactory::new();
    factory.connect_setup({
        let items = items.clone();
        let state = state.clone();
        move |_, obj| {
            let list_item = obj.downcast_ref::<ListItem>().expect("ListItem").clone();
            let row = GtkBox::new(Orientation::Horizontal, 12);
            row.add_css_class("lx-row");
            row.set_hexpand(true);
            let meta = GtkBox::new(Orientation::Vertical, 2);
            meta.set_hexpand(true);
            let title = Label::new(None);
            title.set_widget_name("title");
            title.add_css_class("lx-row-title");
            title.set_halign(Align::Start);
            title.set_ellipsize(EllipsizeMode::End);
            let sub = Label::new(None);
            sub.set_widget_name("sub");
            sub.add_css_class("lx-sub");
            sub.set_halign(Align::Start);
            meta.append(&title);
            meta.append(&sub);
            row.append(&meta);
            let open = Button::with_label("打开");
            let items_c = items.clone();
            let state_c = state.clone();
            let li = list_item.clone();
            open.connect_clicked(move |_| {
                let index = li.position() as usize;
                if let Some(item) = items_c.borrow().get(index).cloned() {
                    *state_c.selected_songlist.lock() = Some(item.clone());
                    state_c.goto_page(Page::SongListDetail);
                    state_c.toast(format!("打开歌单: {}", item.name));
                }
            });
            row.append(&open);
            list_item.set_child(Some(&row));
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
            let Some(row) = item.child() else {
                return;
            };
            bind_songlist_labels(&row, &list);
        }
    });
    let view = ListView::new(Some(NoSelection::new(Some(store.clone()))), Some(factory));
    view.set_vexpand(true);
    (view, store, items)
}

fn apply_songlist_grid(
    store: &gio::ListStore,
    items: &Rc<RefCell<Arc<[OnlineSongList]>>>,
    lists: Vec<OnlineSongList>,
) -> usize {
    set_online_songlists(store, items, Arc::from(lists))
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
    let bar = GtkBox::new(Orientation::Horizontal, 6);
    bar.add_css_class("lx-chip-bar");
    let mut source_leader: Option<ToggleButton> = None;
    for src in discovery_sources(state) {
        let btn = ToggleButton::with_label(src.short());
        btn.add_css_class("lx-tab");
        if let Some(ref leader) = source_leader {
            btn.set_group(Some(leader));
        } else {
            source_leader = Some(btn.clone());
        }
        if state.songlist_source.lock().as_str() == src.id() {
            btn.set_active(true);
        }
        let state = state.clone();
        let id = src.id().to_string();
        btn.connect_toggled(move |b| {
            if b.is_active() {
                *state.songlist_source.lock() = id.clone();
                bus::emit(UiWake::Data);
            }
        });
        bar.append(&btn);
    }
    let mut sort_leader: Option<ToggleButton> = None;
    for (id, name) in [("new", "最新"), ("hot", "最热"), ("recommend", "推荐")] {
        let btn = ToggleButton::with_label(name);
        btn.add_css_class("lx-tab");
        if let Some(ref leader) = sort_leader {
            btn.set_group(Some(leader));
        } else {
            sort_leader = Some(btn.clone());
        }
        if state.songlist_sort.lock().as_str() == id {
            btn.set_active(true);
        }
        let state = state.clone();
        btn.connect_toggled(move |b| {
            if b.is_active() {
                *state.songlist_sort.lock() = id.to_string();
                bus::emit(UiWake::Data);
            }
        });
        bar.append(&btn);
    }
    page.append(&bar);

    let list_header = GtkBox::new(Orientation::Horizontal, 8);
    let list_status = Label::new(Some("点击刷新加载歌单"));
    list_status.add_css_class("lx-status");
    list_status.set_halign(Align::Start);
    list_status.set_hexpand(true);
    list_header.append(&list_status);
    let refresh_grid = Button::with_label("刷新");
    list_header.append(&refresh_grid);

    let (grid, grid_store, grid_items) = virtual_songlist_grid(state);
    let state_g = state.clone();
    let grid_store_c = grid_store.clone();
    let grid_items_c = grid_items.clone();
    let list_status_c = list_status.clone();
    let fetched_songlist = Rc::new(RefCell::new(None::<(String, String, u64)>));
    let fetched_songlist_c = fetched_songlist.clone();
    let grid_gen = Arc::new(AtomicU64::new(0));
    let grid_pending: Arc<SyncMutex<Option<(u64, (Source, Vec<OnlineSongList>))>>> =
        Arc::new(SyncMutex::new(None));
    let fetch_songlists: Rc<dyn Fn()> = Rc::new({
        let state_g = state_g.clone();
        let grid_gen = grid_gen.clone();
        let grid_pending = grid_pending.clone();
        let list_status_c = list_status_c.clone();
        move || {
            list_status_c.set_text("加载中…");
            let current = (
                state_g.songlist_source.lock().clone(),
                state_g.songlist_sort.lock().clone(),
                state_g.source_epoch.load(Ordering::Relaxed),
            );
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
                    let lists = state_w.sources.song_lists(source, &current.1);
                    (source, lists)
                },
            );
        }
    });
    refresh_grid.connect_clicked({
        let fetch = fetch_songlists.clone();
        move |_| fetch()
    });
    bind_page_refresh(&page, &[Page::SongList, Page::SongListDetail], move || {
        if !matches!(*state_g.page.lock(), Page::SongList | Page::SongListDetail) {
            return;
        }
        let current = (
            state_g.songlist_source.lock().clone(),
            state_g.songlist_sort.lock().clone(),
            state_g.source_epoch.load(Ordering::Relaxed),
        );
        if let Some((source, lists)) = take_if_current(&grid_pending, &grid_gen) {
            let count = apply_songlist_grid(&grid_store_c, &grid_items_c, lists);
            list_status_c.set_text(&songlist_status_text(source, count));
            *fetched_songlist_c.borrow_mut() = Some(current.clone());
        }
        if *fetched_songlist_c.borrow() != Some(current) {
            apply_songlist_grid(&grid_store_c, &grid_items_c, Vec::new());
            list_status_c.set_text(if fetched_songlist_c.borrow().is_none() {
                "点击刷新加载歌单"
            } else {
                "已切换筛选，点击刷新"
            });
        }
    });
    let scroll = ScrolledWindow::builder()
        .vexpand(true)
        .child(&grid)
        .build();
    scroll.set_hexpand(true);

    // Detail songs stay in the ListView template; coming back only rebinds labels.
    let (detail, detail_store, detail_songs, detail_list_id) = virtual_music_view(state);
    let detail_header = GtkBox::new(Orientation::Horizontal, 8);
    let back = Button::with_label("← 返回歌单列表");
    let state_back = state.clone();
    back.connect_clicked(move |_| {
        state_back.goto_page(Page::SongList);
        *state_back.selected_songlist.lock() = None;
    });
    detail_header.append(&back);
    let detail_status = Label::new(None);
    detail_status.add_css_class("lx-status");
    detail_status.set_halign(Align::Start);
    detail_status.set_hexpand(true);
    detail_header.append(&detail_status);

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
    body.add_named(&detail_box, Some("detail"));
    page.append(&body);
    let state_d = state.clone();
    let detail_store_c = detail_store.clone();
    let detail_songs_c = detail_songs.clone();
    let detail_list_id_c = detail_list_id.clone();
    let body_c = body.clone();
    let detail_status_c = detail_status.clone();
    let last_detail: Rc<RefCell<Option<(Option<String>, u64)>>> = Rc::new(RefCell::new(None));
    let last_detail_c = last_detail.clone();
    let detail_gen = Arc::new(AtomicU64::new(0));
    let detail_pending: Arc<SyncMutex<Option<(u64, (String, String, Vec<MusicInfo>))>>> =
        Arc::new(SyncMutex::new(None));
    bind_page_refresh(&page, &[Page::SongList, Page::SongListDetail], move || {
        if !matches!(*state_d.page.lock(), Page::SongList | Page::SongListDetail) {
            return;
        }
        let on_detail = *state_d.page.lock() == Page::SongListDetail;
        let want = if on_detail { "detail" } else { "list" };
        if body_c.visible_child_name().as_deref() != Some(want) {
            body_c.set_visible_child_name(want);
        }
        if let Some((name, author, songs)) = take_if_current(&detail_pending, &detail_gen) {
            let songs: Arc<[MusicInfo]> = Arc::from(songs);
            if songs.is_empty() {
                detail_status_c.set_text("歌单为空或加载失败，请确认网络后重试。");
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
        let current = (
            state_d.selected_songlist.lock().as_ref().map(|list| list.id.clone()),
            state_d.source_epoch.load(Ordering::Relaxed),
        );
        if *last_detail_c.borrow() == Some(current.clone()) {
            return;
        }
        *last_detail_c.borrow_mut() = Some(current);
        if let Some(list) = state_d.selected_songlist.lock().clone() {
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
                    let songs = state_w.sources.song_list_detail(&list);
                    (list.name, list.author, songs)
                },
            );
        } else {
            detail_status_c.set_text("请选择一个歌单");
            set_virtual_music_list(
                &state_d,
                &detail_store_c,
                &detail_songs_c,
                &detail_list_id_c,
                Arc::from([]),
                "",
            );
        }
    });
    page
}

fn build_board_page(state: &Arc<AppState>) -> GtkBox {
    let page = page_shell();
    state.selected_board_id.lock().clear();

    let bar = GtkBox::new(Orientation::Horizontal, 6);
    bar.add_css_class("lx-chip-bar");
    let mut source_leader: Option<ToggleButton> = None;
    let source_buttons = Rc::new(RefCell::new(Vec::new()));
    let cached_boards: Rc<RefCell<Vec<Board>>> = Rc::new(RefCell::new(Vec::new()));
    for src in discovery_sources(state) {
        let btn = ToggleButton::with_label(src.short());
        btn.add_css_class("lx-tab");
        if let Some(ref leader) = source_leader {
            btn.set_group(Some(leader));
        } else {
            source_leader = Some(btn.clone());
        }
        if state.board_source.lock().as_str() == src.id() {
            btn.set_active(true);
        }
        let state = state.clone();
        let cached_boards = cached_boards.clone();
        let id = src.id().to_string();
        btn.connect_toggled(move |b| {
            if b.is_active() {
                *state.board_source.lock() = id.clone();
                state.selected_board_id.lock().clear();
                cached_boards.borrow_mut().clear();
                bus::emit(UiWake::Data);
            }
        });
        bar.append(&btn);
        source_buttons.borrow_mut().push((src.id().to_string(), btn));
    }
    let refresh_boards = Button::with_label("刷新");
    refresh_boards.set_halign(Align::End);
    bar.append(&refresh_boards);
    page.append(&bar);

    let split = GtkBox::new(Orientation::Horizontal, 0);
    split.set_vexpand(true);
    split.set_hexpand(true);

    let left = GtkBox::new(Orientation::Vertical, 8);
    left.add_css_class("lx-subnav");
    left.add_css_class("lx-board-nav");
    left.set_width_request(240);
    left.set_vexpand(true);
    left.set_hexpand(false);
    let board_hint = Label::new(Some("点击刷新加载榜单"));
    board_hint.add_css_class("lx-status");
    board_hint.set_halign(Align::Start);
    board_hint.set_wrap(true);
    board_hint.set_xalign(0.0);
    left.append(&board_hint);

    let boards = ListBox::new();
    boards.add_css_class("lx-list");
    boards.add_css_class("lx-board-list");
    boards.set_selection_mode(gtk::SelectionMode::None);
    let board_scroll = ScrolledWindow::builder()
        .hscrollbar_policy(PolicyType::Never)
        .vscrollbar_policy(PolicyType::Automatic)
        .vexpand(true)
        .hexpand(false)
        .child(&boards)
        .build();
    board_scroll.add_css_class("lx-board-scroll");
    board_scroll.set_has_frame(false);

    let state_b = state.clone();
    let boards_c = boards.clone();
    let source_buttons_c = source_buttons.clone();
    let fetched_boards = Rc::new(RefCell::new(None::<(String, u64)>));
    let fetched_boards_c = fetched_boards.clone();
    let cached_boards_fetch = cached_boards.clone();
    let cached_boards_songs = cached_boards.clone();
    let board_gen = Arc::new(AtomicU64::new(0));
    let board_pending: Arc<SyncMutex<Option<(u64, (String, Vec<Board>))>>> =
        Arc::new(SyncMutex::new(None));
    let board_hint_c = board_hint.clone();
    let fetch_boards: Rc<dyn Fn()> = Rc::new({
        let state_b = state_b.clone();
        let board_gen = board_gen.clone();
        let board_pending = board_pending.clone();
        let board_hint_c = board_hint_c.clone();
        move || {
            board_hint_c.set_text("加载中…");
            let source_id = state_b.board_source.lock().clone();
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
                    (source_id, state_w.sources.boards(source))
                },
            );
        }
    });
    refresh_boards.connect_clicked({
        let fetch = fetch_boards.clone();
        move |_| fetch()
    });
    bind_page_refresh(&page, &[Page::Leaderboard], move || {
        if *state_b.page.lock() != Page::Leaderboard {
            return;
        }
        let source_id = state_b.board_source.lock().clone();
        let epoch = state_b.source_epoch.load(Ordering::Relaxed);
        let current = (source_id.clone(), epoch);
        if let Some((_src, board_items)) = take_if_current(&board_pending, &board_gen) {
            let selected = state_b.selected_board_id.lock().clone();
            if !selected.is_empty() && !board_items.iter().any(|b| b.id == selected) {
                state_b.selected_board_id.lock().clear();
            }
            let selected_id = state_b.selected_board_id.lock().clone();
            while let Some(c) = boards_c.first_child() {
                boards_c.remove(&c);
            }
            let count = board_items.len();
            *cached_boards_fetch.borrow_mut() = board_items.clone();
            for (index, board) in board_items.into_iter().enumerate() {
                let row = ListBoxRow::new();
                row.add_css_class("lx-board-row");
                row.set_widget_name(&board.id);
                if selected_id == board.id {
                    row.add_css_class("active");
                }
                let line = GtkBox::new(Orientation::Horizontal, 8);
                let idx = Label::new(Some(&format!("{:02}", index + 1)));
                idx.add_css_class("lx-board-index");
                idx.set_halign(Align::Start);
                idx.set_valign(Align::Center);
                let name = Label::new(Some(&board.name));
                name.add_css_class("lx-board-name");
                name.set_halign(Align::Start);
                name.set_hexpand(true);
                name.set_xalign(0.0);
                name.set_ellipsize(EllipsizeMode::End);
                name.set_single_line_mode(true);
                name.set_tooltip_text(Some(&board.name));
                line.append(&idx);
                line.append(&name);
                row.set_child(Some(&line));
                let state = state_b.clone();
                let id = board.id.clone();
                let click = gtk::GestureClick::new();
                click.connect_released(move |_, _, _, _| {
                    *state.selected_board_id.lock() = id.clone();
                    bus::emit(UiWake::Data);
                });
                row.add_controller(click);
                boards_c.append(&row);
            }
            board_hint_c.set_text(&format!("共 {count} 个榜单，点选查看"));
            *fetched_boards_c.borrow_mut() = Some(current.clone());
        }
        for (id, btn) in source_buttons_c.borrow().iter() {
            btn.set_active(id == &source_id);
        }
        let selected_id = state_b.selected_board_id.lock().clone();
        let mut child = boards_c.first_child();
        while let Some(row) = child {
            if let Some(list_row) = row.downcast_ref::<ListBoxRow>() {
                if list_row.widget_name().as_str() == selected_id {
                    list_row.add_css_class("active");
                } else {
                    list_row.remove_css_class("active");
                }
            }
            child = row.next_sibling();
        }
        if *fetched_boards_c.borrow() != Some(current) {
            while let Some(c) = boards_c.first_child() {
                boards_c.remove(&c);
            }
            state_b.selected_board_id.lock().clear();
            board_hint_c.set_text(if fetched_boards_c.borrow().is_none() {
                "点击刷新加载榜单"
            } else {
                "已切换平台，点击刷新"
            });
        }
    });
    left.append(&board_scroll);
    split.append(&left);

    // Songs appear only after the user clicks a board on the left.
    let (right, right_store, right_songs, right_list_id) = virtual_music_view(state);
    let right_status = Label::new(Some("请选择左侧榜单"));
    right_status.add_css_class("lx-status");
    right_status.set_halign(Align::Start);
    right_status.set_margin_start(12);
    right_status.set_margin_top(8);
    let state_r = state.clone();
    let right_store_c = right_store.clone();
    let right_songs_c = right_songs.clone();
    let right_list_id_c = right_list_id.clone();
    let right_status_c = right_status.clone();
    let last_board: Rc<RefCell<Option<(String, String, u64)>>> = Rc::new(RefCell::new(None));
    let last_board_c = last_board.clone();
    let songs_gen = Arc::new(AtomicU64::new(0));
    let songs_pending: Arc<SyncMutex<Option<(u64, (String, Vec<MusicInfo>))>>> =
        Arc::new(SyncMutex::new(None));
    bind_page_refresh(&page, &[Page::Leaderboard], move || {
        if *state_r.page.lock() != Page::Leaderboard {
            return;
        }
        if let Some((name, songs)) = take_if_current(&songs_pending, &songs_gen) {
            let songs: Arc<[MusicInfo]> = Arc::from(songs);
            if songs.is_empty() {
                right_status_c.set_text(&format!("「{name}」暂无歌曲或加载失败，请检查网络。"));
            } else {
                right_status_c.set_text(&format!("{} · {} 首", name, songs.len()));
            }
            set_virtual_music_list(
                &state_r,
                &right_store_c,
                &right_songs_c,
                &right_list_id_c,
                songs,
                crate::core::models::LIST_TEMP,
            );
        }
        let current = (
            state_r.board_source.lock().clone(),
            state_r.selected_board_id.lock().clone(),
            state_r.source_epoch.load(Ordering::Relaxed),
        );
        if *last_board_c.borrow() == Some(current.clone()) {
            return;
        }
        *last_board_c.borrow_mut() = Some(current.clone());
        if current.1.is_empty() {
            right_status_c.set_text("请选择左侧榜单");
            set_virtual_music_list(
                &state_r,
                &right_store_c,
                &right_songs_c,
                &right_list_id_c,
                Arc::from([]),
                "",
            );
            return;
        }
        right_status_c.set_text("加载中…");
        let my_gen = songs_gen.fetch_add(1, Ordering::Relaxed) + 1;
        let state_w = state_r.clone();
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
                    let songs = state_w.sources.board_songs(&board);
                    (name, songs)
                } else {
                    ("未找到该榜单".into(), Vec::new())
                }
            },
        );
    });
    let right_box = GtkBox::new(Orientation::Vertical, 0);
    right_box.set_hexpand(true);
    right_box.set_vexpand(true);
    right_box.append(&right_status);
    let scroll = ScrolledWindow::builder()
        .hexpand(true)
        .vexpand(true)
        .child(&right)
        .build();
    right_box.append(&scroll);
    split.append(&right_box);
    page.append(&split);
    page
}

fn build_list_page(state: &Arc<AppState>, window: &ApplicationWindow) -> GtkBox {
    let page = page_frame();
    let split = GtkBox::new(Orientation::Horizontal, 0);
    split.set_vexpand(true);
    split.set_hexpand(true);

    let left = GtkBox::new(Orientation::Vertical, 8);
    left.add_css_class("lx-subnav");
    left.set_width_request(200);
    let add = Button::with_label("新建列表");
    add.add_css_class("suggested-action");
    add.set_halign(Align::Fill);
    let state_a = state.clone();
    add.connect_clicked(move |_| {
        let id = uuid::Uuid::new_v4().to_string();
        let _ = state_a.db.add_list(&crate::core::models::Playlist {
            id: id.clone(),
            name: "新建列表".into(),
            source: None,
            source_list_id: None,
            position: 50,
        });
        *state_a.current_list_id.lock() = id;
        state_a.toast("已新建列表");
    });
    left.append(&add);

    let state_l = state.clone();
    let lists = ListBox::new();
    lists.add_css_class("lx-list");
    left.append(&lists);

    let right = GtkBox::new(Orientation::Vertical, 10);
    right.set_hexpand(true);
    right.set_vexpand(true);
    right.set_margin_start(12);
    let actions = GtkBox::new(Orientation::Horizontal, 6);
    let import = Button::with_label("导入文件夹");
    import.add_css_class("suggested-action");
    let state_i = state.clone();
    let win = window.clone();
    import.connect_clicked(move |_| {
        pick_local_dir(&win, state_i.clone());
    });
    actions.append(&import);
    right.append(&actions);

    let (songs, song_store, visible_songs, visible_list_id) = virtual_music_view(&state_l);
    let scroll = ScrolledWindow::builder()
        .hexpand(true)
        .vexpand(true)
        .child(&songs)
        .build();
    right.append(&scroll);

    let lists_c = lists.clone();
    let song_store_c = song_store.clone();
    let visible_songs_c = visible_songs.clone();
    let visible_list_id_c = visible_list_id.clone();
    let last_list_page = Rc::new(RefCell::new((String::new(), 0u64)));
    let last_sidebar_lists = Rc::new(RefCell::new(Vec::<Playlist>::new()));
    let list_gen = Arc::new(AtomicU64::new(0));
    let list_pending: Arc<SyncMutex<Option<(u64, (Vec<Playlist>, String, Vec<MusicInfo>, u64))>>> =
        Arc::new(SyncMutex::new(None));
    let last_sidebar_lists_c = last_sidebar_lists.clone();
    bind_page_refresh(&page, &[Page::List], move || {
        if *state_l.page.lock() != Page::List {
            return;
        }
        if let Some((all, current_list_id, musics, revision)) =
            take_if_current(&list_pending, &list_gen)
        {
            let sidebar_changed = *last_sidebar_lists_c.borrow() != all;
            if sidebar_changed {
                while let Some(c) = lists_c.first_child() {
                    lists_c.remove(&c);
                }
                for list in &all {
                    let row = ListBoxRow::new();
                    let box_ = GtkBox::new(Orientation::Horizontal, 6);
                    let name = if matches!(list.id.as_str(), LIST_DEFAULT | LIST_LOVE) {
                        list_label(&list.id).to_string()
                    } else {
                        list.name.clone()
                    };
                    let btn = Button::with_label(&name);
                    btn.set_halign(Align::Fill);
                    btn.set_widget_name(&list.id);
                    if list.id == current_list_id {
                        btn.add_css_class("active");
                    }
                    let state = state_l.clone();
                    let id = list.id.clone();
                    btn.connect_clicked(move |_| {
                        *state.current_list_id.lock() = id.clone();
                        bus::emit(UiWake::Data);
                        if state.settings.lock().list_is_click_play_list {
                            let state_p = state.clone();
                            let id_p = id.clone();
                            let _ = std::thread::Builder::new()
                                .name("lx-list-play".into())
                                .stack_size(crate::core::mem::WORKER_STACK)
                                .spawn(move || {
                                    let musics = state_p.db.list_musics(&id_p).unwrap_or_default();
                                    if musics.is_empty() {
                                        return;
                                    }
                                    let _ = glib::idle_add_once(move || {
                                        state_p.play_from_list(&id_p, Arc::from(musics), 0);
                                    });
                                });
                        }
                    });
                    box_.append(&btn);
                    if !matches!(
                        list.id.as_str(),
                        LIST_DEFAULT | LIST_LOVE | crate::core::models::LIST_TEMP | crate::core::models::LIST_DOWNLOAD
                    ) {
                        let ren = Button::with_label("改");
                        let state_r = state_l.clone();
                        let id_r = list.id.clone();
                        let name_r = list.name.clone();
                        ren.connect_clicked(move |_| {
                            let next = format!("{name_r}+");
                            let _ = state_r.db.rename_list(&id_r, &next);
                            state_r.toast(format!("已重命名为 {next}"));
                        });
                        box_.append(&ren);
                        let del = Button::with_label("删");
                        let state = state_l.clone();
                        let id = list.id.clone();
                        del.connect_clicked(move |_| {
                            let _ = state.db.remove_list(&id);
                            *state.current_list_id.lock() = LIST_DEFAULT.into();
                        });
                        box_.append(&del);
                    }
                    row.set_child(Some(&box_));
                    lists_c.append(&row);
                }
                *last_sidebar_lists_c.borrow_mut() = all;
            } else {
                let mut child = lists_c.first_child();
                while let Some(row) = child {
                    if let Some(list_row) = row.downcast_ref::<ListBoxRow>() {
                        if let Some(box_) = list_row.child().and_downcast::<GtkBox>() {
                            if let Some(btn) = box_.first_child().and_downcast::<Button>() {
                                if btn.widget_name().as_str() == current_list_id {
                                    btn.add_css_class("active");
                                } else {
                                    btn.remove_css_class("active");
                                }
                            }
                        }
                    }
                    child = row.next_sibling();
                }
            }
            set_virtual_music_list(
                &state_l,
                &song_store_c,
                &visible_songs_c,
                &visible_list_id_c,
                Arc::from(musics),
                &current_list_id,
            );
            *last_list_page.borrow_mut() = (current_list_id, revision);
        }
        let id = state_l.current_list_id.lock().clone();
        let revision = state_l.db.revision();
        if *last_list_page.borrow() == (id.clone(), revision) {
            let mut child = lists_c.first_child();
            while let Some(row) = child {
                if let Some(list_row) = row.downcast_ref::<ListBoxRow>() {
                    if let Some(box_) = list_row.child().and_downcast::<GtkBox>() {
                        if let Some(btn) = box_.first_child().and_downcast::<Button>() {
                            if btn.widget_name().as_str() == id {
                                btn.add_css_class("active");
                            } else {
                                btn.remove_css_class("active");
                            }
                        }
                    }
                }
                child = row.next_sibling();
            }
            return;
        }
        *last_list_page.borrow_mut() = (id.clone(), revision);
        let my_gen = list_gen.fetch_add(1, Ordering::Relaxed) + 1;
        let state_w = state_l.clone();
        spawn_fetch(
            "lx-list-page",
            &list_gen,
            my_gen,
            &list_pending,
            UiWake::Data,
            move || {
                let all = state_w.db.lists().unwrap_or_default();
                let musics = state_w.db.list_musics(&id).unwrap_or_default();
                (all, id, musics, revision)
            },
        );
    });
    split.append(&left);
    split.append(&right);
    page.append(&split);
    page
}

fn build_download_page(state: &Arc<AppState>) -> GtkBox {
    let page = page_shell();
    let tabs = GtkBox::new(Orientation::Horizontal, 6);
    tabs.add_css_class("lx-chip-bar");
    let mut tab_leader: Option<ToggleButton> = None;
    for (id, name) in [
        ("all", "全部"),
        ("run", "进行中"),
        ("completed", "已完成"),
    ] {
        let btn = ToggleButton::with_label(name);
        btn.add_css_class("lx-tab");
        if let Some(ref leader) = tab_leader {
            btn.set_group(Some(leader));
        } else {
            tab_leader = Some(btn.clone());
        }
        if state.download_tab.lock().as_str() == id {
            btn.set_active(true);
        }
        let state = state.clone();
        btn.connect_toggled(move |b| {
            if b.is_active() {
                *state.download_tab.lock() = id.to_string();
                bus::emit(UiWake::Data);
            }
        });
        tabs.append(&btn);
    }
    page.append(&tabs);
    let list = ListBox::new();
    list.add_css_class("lx-list");
    let state_l = state.clone();
    let list_c = list.clone();
    let last_downloads = Rc::new(RefCell::new((String::new(), 0u64)));
    let last_downloads_c = last_downloads.clone();
    let dl_gen = Arc::new(AtomicU64::new(0));
    let dl_pending: Arc<SyncMutex<Option<(u64, (String, u64, Vec<DownloadTask>))>>> =
        Arc::new(SyncMutex::new(None));
    bind_page_refresh(&page, &[Page::Download], move || {
        if *state_l.page.lock() != Page::Download {
            return;
        }
        if let Some((tab, revision, tasks)) = take_if_current(&dl_pending, &dl_gen) {
        while let Some(c) = list_c.first_child() {
            list_c.remove(&c);
        }
        for task in tasks {
            let keep = match tab.as_str() {
                "run" => matches!(task.status, crate::core::models::DownloadStatus::Run | crate::core::models::DownloadStatus::Waiting),
                "completed" => matches!(task.status, crate::core::models::DownloadStatus::Completed),
                _ => true,
            };
            if !keep {
                continue;
            }
            let row = GtkBox::new(Orientation::Horizontal, 12);
            row.add_css_class("lx-row");
            row.set_hexpand(true);
            let meta = GtkBox::new(Orientation::Vertical, 2);
            meta.set_hexpand(true);
            let title = Label::new(Some(&task.music.display_title()));
            title.add_css_class("lx-row-title");
            title.set_halign(Align::Start);
            title.set_ellipsize(EllipsizeMode::End);
            let sub = Label::new(Some(&format!("{} · {}", task.status.label(), task.save_path)));
            sub.add_css_class("lx-sub");
            sub.set_halign(Align::Start);
            sub.set_ellipsize(EllipsizeMode::End);
            meta.append(&title);
            meta.append(&sub);
            row.append(&meta);
            let actions = GtkBox::new(Orientation::Horizontal, 6);
            actions.add_css_class("lx-row-actions");
            actions.set_valign(Align::Center);
            let play = Button::with_label("播放");
            let state = state_l.clone();
            let music = task.music.clone();
            play.connect_clicked(move |_| state.player.play_music(music.clone()));
            actions.append(&play);
            if matches!(task.status, crate::core::models::DownloadStatus::Waiting | crate::core::models::DownloadStatus::Run) {
                let pause = Button::with_label("暂停");
                let state_p = state_l.clone();
                let id = task.id.clone();
                pause.connect_clicked(move |_| {
                    state_p.db.set_download_status(
                        &id,
                        crate::core::models::DownloadStatus::Pause,
                        "已暂停",
                    );
                    state_p.toast("下载已暂停");
                });
                actions.append(&pause);
            } else if matches!(task.status, crate::core::models::DownloadStatus::Pause | crate::core::models::DownloadStatus::Error) {
                let retry = Button::with_label("继续");
                let state_r = state_l.clone();
                let id = task.id.clone();
                retry.connect_clicked(move |_| {
                    state_r.db.set_download_status(
                        &id,
                        crate::core::models::DownloadStatus::Waiting,
                        "等待下载",
                    );
                    state_r.toast("下载已加入队列");
                });
                actions.append(&retry);
            }
            let rm = Button::with_label("移除");
            let state_rm = state_l.clone();
            let tid = task.id.clone();
            rm.connect_clicked(move |_| {
                state_rm.db.remove_download(&tid);
                state_rm.toast("已移除下载任务");
            });
            actions.append(&rm);
            row.append(&actions);
            list_c.append(&row);
        }
        *last_downloads_c.borrow_mut() = (tab, revision);
        }
        let tab = state_l.download_tab.lock().clone();
        let revision = state_l.db.revision();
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
            UiWake::Data,
            move || (tab, revision, state_w.db.downloads()),
        );
    });
    let scroll = ScrolledWindow::builder().vexpand(true).child(&list).build();
    page.append(&scroll);
    page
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
        let dialog_d = dialog.clone();
        del.connect_clicked(move |_| {
            state_d.db.remove_dislike(&rule_d);
            state_d.toast("已删除规则");
            dialog_d.close();
        });
        row.append(&del);
        list.append(&row);
    }
    let scroll = ScrolledWindow::builder()
        .vexpand(true)
        .child(&list)
        .build();
    root.append(&scroll);
    let entry = Entry::new();
    entry.set_placeholder_text(Some("输入关键词（匹配歌名/歌手/专辑）"));
    let add = Button::with_label("添加");
    let state_a = state.clone();
    let entry_a = entry.clone();
    let dialog_a = dialog.clone();
    add.connect_clicked(move |_| {
        let text = entry_a.text().trim().to_string();
        if text.is_empty() {
            return;
        }
        state_a.db.add_dislike(&text);
        state_a.toast("已添加规则");
        dialog_a.close();
    });
    let bottom = GtkBox::new(Orientation::Horizontal, 8);
    bottom.append(&entry);
    bottom.append(&add);
    root.append(&bottom);
    dialog.set_child(Some(&root));
    dialog.present();
}

fn build_playbar(state: &Arc<AppState>, window: &ApplicationWindow) -> GtkBox {
    let outer = GtkBox::new(Orientation::Vertical, 6);
    outer.add_css_class("lx-playbar");

    let progress = Scale::with_range(Orientation::Horizontal, 0.0, 1.0, 0.001);
    progress.set_draw_value(false);
    progress.set_hexpand(true);
    progress.add_css_class("lx-progress");
    let seeking = Rc::new(RefCell::new(false));
    let state_seek = state.clone();
    let seeking_c = seeking.clone();
    progress.connect_change_value(move |_, _scroll, value| {
        *seeking_c.borrow_mut() = true;
        let dur = state_seek.player.duration_ms();
        if dur > 0 {
            let pos = (value * dur as f64) as u64;
            state_seek.player.seek(pos);
        }
        let seeking_end = seeking_c.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(250), move || {
            *seeking_end.borrow_mut() = false;
        });
        glib::Propagation::Stop
    });
    outer.append(&progress);

    let bar = GtkBox::new(Orientation::Horizontal, 12);
    bar.add_css_class("lx-playbar-controls");
    bar.set_hexpand(true);

    let cover = Label::new(Some("LX"));
    cover.add_css_class("lx-cover");
    cover.set_halign(Align::Center);
    cover.set_valign(Align::Center);
    bar.append(&cover);

    let info = GtkBox::new(Orientation::Vertical, 2);
    info.set_hexpand(true);
    info.set_valign(Align::Center);
    let title = Label::new(Some("未在播放"));
    title.add_css_class("lx-title");
    title.set_halign(Align::Start);
    title.set_ellipsize(EllipsizeMode::End);
    let status = Label::new(Some("空闲"));
    status.add_css_class("lx-sub");
    status.set_halign(Align::Start);
    info.append(&title);
    info.append(&status);
    bar.append(&info);

    let controls = GtkBox::new(Orientation::Horizontal, 6);
    controls.set_valign(Align::Center);
    controls.add_css_class("lx-play-controls");

    let add = Button::from_icon_name("list-add-symbolic");
    add.add_css_class("lx-play-ctrl");
    let lyric = Button::from_icon_name("view-paged-symbolic");
    lyric.add_css_class("lx-play-ctrl");
    let mute = Button::from_icon_name("audio-volume-high-symbolic");
    mute.add_css_class("lx-play-ctrl");
    let mode = Button::from_icon_name("media-playlist-repeat-symbolic");
    mode.add_css_class("lx-play-ctrl");
    let prev = Button::from_icon_name("media-skip-backward-symbolic");
    prev.add_css_class("lx-play-ctrl");
    let play = Button::from_icon_name("media-playback-start-symbolic");
    play.add_css_class("lx-play-main");
    let next = Button::from_icon_name("media-skip-forward-symbolic");
    next.add_css_class("lx-play-ctrl");

    let state_p = state.clone();
    prev.connect_clicked(move |_| state_p.player.prev());
    let state_n = state.clone();
    next.connect_clicked(move |_| state_n.player.next());
    let state_t = state.clone();
    play.connect_clicked(move |_| state_t.player.toggle());
    let state_m = state.clone();
    mute.connect_clicked(move |_| state_m.player.toggle_mute());
    let state_md = state.clone();
    let mode_btn = mode.clone();
    mode.connect_clicked(move |_| {
        let m = state_md.player.cycle_mode();
        mode_btn.set_icon_name(m.icon());
        state_md.toast(m.label());
        state_md.persist();
    });
    let state_l = state.clone();
    lyric.connect_clicked(move |_| {
        let on = !state_l.settings.lock().desktop_lyric_enable;
        state_l.settings.lock().desktop_lyric_enable = on;
        state_l.persist();
        bus::emit(UiWake::Lyric);
    });
    let state_a = state.clone();
    add.connect_clicked(move |_| {
        if let Some(m) = state_a.player.current() {
            state_a.add_to_list(LIST_LOVE, &m);
        }
    });

    controls.append(&add);
    controls.append(&lyric);
    controls.append(&mute);
    controls.append(&mode);
    controls.append(&prev);
    controls.append(&play);
    controls.append(&next);
    bar.append(&controls);
    outer.append(&bar);

    let state_tick = state.clone();
    let title_c = title.clone();
    let status_c = status.clone();
    let progress_c = progress.clone();
    let play_c = play.clone();
    let cover_c = cover.clone();
    let mode_c = mode.clone();
    let seeking_tick = seeking.clone();
    let last_playbar = Rc::new(RefCell::new(String::new()));
    let last_music_id: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let cached_cover: Rc<RefCell<String>> = Rc::new(RefCell::new("LX".into()));
    let paint = {
        let state_tick = state_tick.clone();
        let title_c = title_c.clone();
        let status_c = status_c.clone();
        let progress_c = progress_c.clone();
        let play_c = play_c.clone();
        let cover_c = cover_c.clone();
        let mode_c = mode_c.clone();
        let seeking_tick = seeking_tick.clone();
        let last_playbar = last_playbar.clone();
        let last_music_id = last_music_id.clone();
        let cached_cover = cached_cover.clone();
        Rc::new(move || {
            let playing = state_tick.player.is_playing();
            let mode_icon = state_tick.player.mode().icon();
            let mut title = String::new();
            let cover = if let Some(m) = state_tick.player.current() {
                title = m.display_title();
                let id = m.id.clone();
                if last_music_id.borrow().as_deref() != Some(id.as_str()) {
                    let next = if let Some(pic) = state_tick.sources.pic(&m) {
                        let short = pic.chars().take(8).collect::<String>();
                        format!("♪{short}")
                    } else if let Some(p) = m.pic_url.as_deref() {
                        if p.is_empty() { "LX".into() } else { "封面".into() }
                    } else {
                        "LX".into()
                    };
                    *cached_cover.borrow_mut() = next.clone();
                    *last_music_id.borrow_mut() = Some(id);
                    next
                } else {
                    cached_cover.borrow().clone()
                }
            } else {
                if last_music_id.borrow().is_some() {
                    *cached_cover.borrow_mut() = "LX".into();
                    *last_music_id.borrow_mut() = None;
                }
                cached_cover.borrow().clone()
            };
            let status = format!(
                "{}  {} / {}  #{}/{}",
                state_tick.player.status(),
                format_interval(state_tick.player.position_ms()),
                format_interval(state_tick.player.duration_ms()),
                state_tick.player.index() + 1,
                state_tick.player.queue().len().max(1),
            );
            let progress = state_tick.player.progress();
            let play_icon = if playing {
                "media-playback-pause-symbolic"
            } else {
                "media-playback-start-symbolic"
            };
            let signature = format!("{mode_icon}\n{title}\n{cover}\n{status}\n{progress:.4}\n{play_icon}");
            if *last_playbar.borrow() != signature {
                mode_c.set_icon_name(mode_icon);
                title_c.set_text(&title);
                cover_c.set_text(&cover);
                status_c.set_text(&status);
                if !*seeking_tick.borrow() {
                    progress_c.set_value(progress);
                }
                play_c.set_icon_name(play_icon);
                *last_playbar.borrow_mut() = signature;
            }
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
        let paint = paint.clone();
        let state_tick = state_tick.clone();
        Rc::new(move || {
            if progress_src.borrow().is_some() {
                return;
            }
            let paint = paint.clone();
            let state_tick = state_tick.clone();
            let progress_src_c = progress_src.clone();
            let id = glib::timeout_add_local(std::time::Duration::from_millis(400), move || {
                state_tick.player.maybe_auto_next();
                let timeout = state_tick.settings.lock().play_timeout_minutes;
                if timeout > 0
                    && state_tick.player.is_playing()
                    && state_tick.player.position_ms() >= timeout as u64 * 60_000
                {
                    state_tick.player.stop();
                    state_tick.toast("播放已按超时设置停止");
                    *progress_src_c.borrow_mut() = None;
                    paint();
                    return glib::ControlFlow::Break;
                }
                paint();
                if !state_tick.player.is_playing() {
                    *progress_src_c.borrow_mut() = None;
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
        let state_tick = state_tick.clone();
        Rc::new(move |ev: PlayerEvent| {
            match ev {
                PlayerEvent::Play => start_progress(),
                PlayerEvent::Pause | PlayerEvent::Stop => stop_progress(),
                PlayerEvent::TrackEnded => state_tick.player.maybe_auto_next(),
                _ => {}
            }
            paint();
        }) as Rc<dyn Fn(PlayerEvent)>
    };
    PLAYBAR_HOOK.with(|slot| *slot.borrow_mut() = Some(on_event));
    let events = state.player.subscribe();
    let _ = std::thread::Builder::new()
        .name("lx-ui-events".into())
        .stack_size(crate::core::mem::WORKER_STACK)
        .spawn(move || {
            while let Ok(first) = events.recv() {
                let mut batch = vec![first];
                while let Ok(more) = events.try_recv() {
                    batch.push(more);
                }
                let _ = glib::idle_add_once(move || {
                    PLAYBAR_HOOK.with(|slot| {
                        if let Some(hook) = slot.borrow().clone() {
                            for ev in batch {
                                hook(ev);
                            }
                        }
                    });
                });
            }
        });
    let _ = window;
    outer
}

fn named_widget<T: glib::object::IsA<gtk::Widget>>(root: &impl glib::object::IsA<gtk::Widget>, name: &str) -> Option<T> {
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

fn setup_music_row(
    state: &Arc<AppState>,
    songs: Rc<RefCell<Arc<[MusicInfo]>>>,
    list_id: Rc<RefCell<String>>,
    store: gio::ListStore,
    list_item: ListItem,
) -> GtkBox {
    let row = GtkBox::new(Orientation::Horizontal, 12);
    row.add_css_class("lx-row");
    row.set_hexpand(true);

    let idx = Label::new(None);
    idx.set_widget_name("idx");
    idx.add_css_class("lx-row-index");
    idx.set_valign(Align::Center);
    row.append(&idx);

    let meta = GtkBox::new(Orientation::Vertical, 2);
    meta.set_hexpand(true);
    meta.set_halign(Align::Fill);
    let title = Label::new(None);
    title.set_widget_name("title");
    title.add_css_class("lx-row-title");
    title.set_halign(Align::Start);
    title.set_ellipsize(EllipsizeMode::End);
    title.set_max_width_chars(48);
    let singer = Label::new(None);
    singer.set_widget_name("singer");
    singer.add_css_class("lx-sub");
    singer.set_halign(Align::Start);
    singer.set_ellipsize(EllipsizeMode::End);
    singer.set_max_width_chars(40);
    meta.append(&title);
    meta.append(&singer);
    row.append(&meta);

    let badge = Label::new(None);
    badge.set_widget_name("badge");
    badge.add_css_class("lx-badge");
    badge.set_valign(Align::Center);
    row.append(&badge);

    let dur = Label::new(None);
    dur.set_widget_name("dur");
    dur.add_css_class("lx-row-dur");
    dur.set_halign(Align::End);
    dur.set_valign(Align::Center);
    row.append(&dur);

    let actions = GtkBox::new(Orientation::Horizontal, 6);
    actions.set_widget_name("actions");
    actions.add_css_class("lx-row-actions");
    actions.set_valign(Align::Center);

    let play = Button::with_label("播放");
    {
        let state = state.clone();
        let songs = songs.clone();
        let list_id = list_id.clone();
        let list_item = list_item.clone();
        let store = store.clone();
        play.connect_clicked(move |_| {
            let index = list_item.position() as usize;
            let list = songs.borrow().clone();
            if index < list.len() {
                state.play_from_list(&list_id.borrow(), list, index);
                refresh_music_list_store(&store);
            }
        });
    }
    let love = Button::with_label("收藏");
    love.set_widget_name("love");
    {
        let state = state.clone();
        let songs = songs.clone();
        let list_item = list_item.clone();
        love.connect_clicked(move |_| {
            let index = list_item.position() as usize;
            if let Some(music) = songs.borrow().get(index) {
                state.add_to_list(LIST_LOVE, music);
            }
        });
    }
    let dl = Button::with_label("下载");
    {
        let state = state.clone();
        let songs = songs.clone();
        let list_item = list_item.clone();
        dl.connect_clicked(move |_| {
            let index = list_item.position() as usize;
            if let Some(music) = songs.borrow().get(index) {
                state.enqueue_download(music.clone());
            }
        });
    }
    let rm = Button::with_label("移除");
    {
        let state = state.clone();
        let songs = songs.clone();
        let list_id = list_id.clone();
        rm.connect_clicked(move |_| {
            let index = list_item.position() as usize;
            let id = songs
                .borrow()
                .get(index)
                .map(|music| music.id.clone());
            if let Some(id) = id {
                let _ = state.db.remove_musics(&list_id.borrow(), &[id]);
                state.toast("已从列表移除");
            }
        });
    }
    actions.append(&play);
    actions.append(&love);
    actions.append(&dl);
    actions.append(&rm);
    row.append(&actions);
    row
}

fn bind_music_row(row: &GtkBox, state: &Arc<AppState>, index: usize, music: &MusicInfo) {
    if let Some(idx) = named_widget::<Label>(row, "idx") {
        idx.set_text(&format!("{:02}", index + 1));
    }
    if let Some(title) = named_widget::<Label>(row, "title") {
        title.set_text(&music.name);
    }
    if let Some(singer) = named_widget::<Label>(row, "singer") {
        singer.set_text(&music.singer);
    }
    if let Some(badge) = named_widget::<Label>(row, "badge") {
        badge.set_text(music.source.short());
        badge.set_visible(state.settings.lock().list_is_show_source);
    }
    if let Some(dur) = named_widget::<Label>(row, "dur") {
        dur.set_text(&music.interval_or());
    }
    if state.player.current_id_eq(&music.id) {
        row.add_css_class("active");
    } else {
        row.remove_css_class("active");
    }
    if let Some(love) = named_widget::<Button>(row, "love") {
        love.set_label(if state.db.is_loved(&music.id) {
            "已收藏"
        } else {
            "收藏"
        });
    }
    if let Some(actions) = named_widget::<GtkBox>(row, "actions") {
        // Play is always visible; love / download / remove follow list_action_buttons.
        let show = state.settings.lock().list_action_buttons;
        let mut child = actions.first_child().and_then(|play| play.next_sibling());
        while let Some(cur) = child {
            let next = cur.next_sibling();
            cur.set_visible(show);
            child = next;
        }
    }
}

fn pick_local_files(window: &ApplicationWindow, state: Arc<AppState>) {
    let dialog = FileDialog::new();
    dialog.set_title("导入本地音乐");
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("音频文件"));
    for pattern in ["*.mp3", "*.flac", "*.wav", "*.ogg", "*.m4a", "*.aac", "*.opus", "*.wma"] {
        filter.add_pattern(pattern);
    }
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    dialog.set_filters(Some(&filters));
    dialog.open_multiple(Some(window), None::<&gio::Cancellable>, move |res| {
        match res {
            Ok(files) => {
                let mut musics = Vec::new();
                let mut failed = 0u32;
                for i in 0..files.n_items() {
                    if let Some(f) = files.item(i).and_downcast::<gio::File>() {
                        if let Some(path) = f.path() {
                            match import_local_file(&path) {
                                Ok(m) => musics.push(m),
                                Err(_) => failed += 1,
                            }
                        }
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
                let _ = state.db.add_musics(LIST_DEFAULT, &musics, false);
                state.bump_settings_ui();
                state.goto_page(Page::List);
                *state.current_list_id.lock() = LIST_DEFAULT.into();
                state.toast(format!("已导入 {n} 首到试听列表"));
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
    let list_id = state.current_list_id.lock().clone();
    dialog.select_folder(Some(window), None::<&gio::Cancellable>, move |res| {
        match res {
            Ok(file) => {
                if let Some(path) = file.path() {
                    let musics = import_local_dir(&path);
                    let n = musics.len();
                    if n == 0 {
                        state.toast("文件夹里没有可识别的音频文件");
                        return;
                    }
                    let _ = state.db.add_musics(&list_id, &musics, false);
                    state.toast(format!("已导入 {n} 首"));
                } else {
                    state.toast("无法读取所选文件夹路径");
                }
            }
            Err(e) => {
                if !e.matches(gio::IOErrorEnum::Cancelled) {
                    state.toast(format!("打开文件夹失败: {e}"));
                }
            }
        }
    });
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
    let state = state.clone();
    std::thread::Builder::new()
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
    .ok();
}

pub(crate) fn activate_user_api_async(state: &Arc<AppState>, id: String) {
    state.toast("正在启动自定义源脚本…");
    let state = state.clone();
    std::thread::Builder::new()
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
    .ok();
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
    dialog.open(Some(window), None::<&gio::Cancellable>, move |res| {
        match res {
            Ok(file) => {
                let Some(path) = file.path() else {
                    state.toast("无法读取所选文件路径");
                    return;
                };
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned());
                match std::fs::read_to_string(&path) {
                    Ok(raw) => import_user_api_async(&state, raw, name, "文件"),
                    Err(e) => state.toast(format!("读取文件失败: {e}")),
                }
            }
            Err(e) => {
                if !e.matches(gio::IOErrorEnum::Cancelled) {
                    state.toast(format!("打开文件失败: {e}"));
                }
            }
        }
    });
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
    let d = dialog.clone();
    ok.connect_clicked(move |_| {
        state.settings.lock().is_agree_pact = true;
        state.persist();
        d.close();
    });
    box_.append(&ok);
    dialog.set_child(Some(&box_));
    dialog.present();
}
