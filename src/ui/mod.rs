pub mod bus;
mod components;
pub mod desktop_lyric;
pub mod hotkey;
pub mod icon;
pub(in crate::ui) mod library_actions;
mod pages;
pub(in crate::ui) mod playback_tools;
mod tools;

pub(in crate::ui) use components::{
    chrome::*, music_row::*, playbar::*, queue_drawer::build_queue_drawer, virtual_list::*,
};
pub(crate) use pages::download::{format_bytes, show_dislike_list};
pub(in crate::ui) use pages::{
    board::*, download::*, list::*, play_detail::build_play_detail_page, radio::build_radio_page,
    search::*, songlist::*,
};
pub mod settings;
pub mod theme;
pub mod tray;

#[cfg(target_os = "windows")]
mod native_window;
#[cfg(target_os = "windows")]
pub mod taskbar;

use crate::application::state::AppState;
use crate::core::models::{MusicInfo, OnlineSongList, Page, LIST_LOCAL};
use crate::player::{import_local_dir_report, import_local_file, PlayerEvent};
use bus::UiWake;
use gtk::prelude::*;
use gtk::{
    Align, Application, ApplicationWindow, Box as GtkBox, Button, Entry, FileDialog, Label,
    MenuButton, Orientation, Popover, Revealer, Stack, Window,
};
use parking_lot::Mutex as SyncMutex;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

pub(in crate::ui) type FetchResult<T> = Result<T, String>;

pub(in crate::ui) static UI_GENERATION: AtomicU64 = AtomicU64::new(0);

pub(in crate::ui) struct PlaybarRuntime {
    pub(in crate::ui) stop: crossbeam_channel::Sender<()>,
    pub(in crate::ui) worker: Option<std::thread::JoinHandle<()>>,
    pub(in crate::ui) progress: Rc<RefCell<Option<glib::SourceId>>>,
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

pub(in crate::ui) type FetchSlot<T> = Arc<SyncMutex<Option<(u64, T)>>>;
pub(in crate::ui) type CoverApplyHook = Rc<dyn Fn(u64, Option<Vec<u8>>)>;
type PlaybarHook = Rc<dyn Fn(PlayerEvent)>;
type ToggleSrcApply = Rc<dyn Fn(SourceCandidates)>;
type PageRefreshHook = (glib::WeakRef<gtk::Widget>, &'static [Page], Rc<dyn Fn()>);

struct MainUi {
    _data_events: crate::core::events::Subscription<crate::core::events::DataEvent>,
    _app_events: crate::core::events::Subscription<crate::application::state::AppEvent>,
    stack: Stack,
    window: ApplicationWindow,
    state: Arc<AppState>,
    nav_buttons: Rc<RefCell<Vec<(Page, Button)>>>,
    badge_loading: Cell<bool>,
    badge_revision: Cell<u64>,
    lightweight_btn: Button,
    toast: Label,
    /// Bumped per toast so an older hide timer cannot clear a newer message.
    toast_gen: Rc<Cell<u32>>,
    lyric: Rc<RefCell<Option<Window>>>,
    search_entry: Entry,
    search_refresh: RefCell<Option<Rc<dyn Fn()>>>,
    page_refresh: RefCell<Vec<PageRefreshHook>>,
    page_last_used: RefCell<std::collections::HashMap<&'static str, std::time::Instant>>,
    evict_timer: RefCell<Option<glib::SourceId>>,
}

struct SourceCandidates {
    request: u64,
    track_id: String,
    generation: u64,
    result: anyhow::Result<Vec<MusicInfo>>,
}

thread_local! {
    pub(in crate::ui) static PLAYBAR_RUNTIME: RefCell<Option<PlaybarRuntime>> = const { RefCell::new(None) };
    static MAIN_UI: RefCell<Option<Rc<MainUi>>> = const { RefCell::new(None) };
    pub(in crate::ui) static PLAYBAR_HOOK: RefCell<Option<PlaybarHook>> = const { RefCell::new(None) };
    pub(in crate::ui) static PLAYBAR_POLICY_HOOK: RefCell<Option<Rc<dyn Fn()>>> = const { RefCell::new(None) };
    static TOGGLE_SRC_APPLY: RefCell<Option<ToggleSrcApply>> =
        const { RefCell::new(None) };
    pub(in crate::ui) static COVER_APPLY: RefCell<Option<CoverApplyHook>> =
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
            UiWake::Page => {
                self.show_current_page();
                pages::play_detail::sync_if_visible();
            }
            UiWake::Data => {
                self.refresh_visible();
                pages::play_detail::sync_if_visible();
                components::queue_drawer::sync_if_open();
            }
            UiWake::Download => {
                self.refresh_download_badge();
                if *self.state.navigation.page.lock() == Page::Download {
                    self.refresh_visible();
                }
            }
            UiWake::DownloadProgress => {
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
            UiWake::Lyric => {
                self.sync_lyric();
                desktop_lyric::sync();
            }
            UiWake::Settings => {
                let policy = self.state.policy();
                theme::apply_from_policy(&self.state.settings.read(), &policy);
                if policy.lightweight {
                    self.window.add_css_class("lx-lightweight");
                    self.lightweight_btn.add_css_class("active");
                    self.lightweight_btn.set_label("轻量 · 开");
                } else {
                    self.window.remove_css_class("lx-lightweight");
                    self.lightweight_btn.remove_css_class("active");
                    self.lightweight_btn.set_label("轻量");
                }
                self.sync_lyric();
                desktop_lyric::sync();
                #[cfg(target_os = "windows")]
                crate::ui::taskbar::sync();
                PLAYBAR_POLICY_HOOK.with(|slot| {
                    if let Some(sync) = slot.borrow().clone() {
                        sync();
                    }
                });
                pages::play_detail::sync_if_visible();
                components::queue_drawer::sync_if_open();
                self.schedule_idle_eviction();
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
        let revision = self.state.db.download_revision();
        if self.badge_revision.get() == revision || self.badge_loading.replace(true) {
            return;
        }
        let state = self.state.clone();
        if !spawn_action(state.clone(), false, move || {
            let result = pending_download_count(&state);
            glib::idle_add_once(move || {
                let Some(ui) = MAIN_UI.with(|slot| slot.borrow().clone()) else {
                    return;
                };
                if !Arc::ptr_eq(&ui.state, &state) {
                    return;
                }
                ui.badge_loading.set(false);
                if revision != state.db.download_revision() {
                    ui.refresh_download_badge();
                    return;
                }
                match result {
                    Ok(count) => {
                        ui.badge_revision.set(revision);
                        ui.set_download_badge(&count.to_string());
                    }
                    Err(error) => {
                        ui.set_download_badge("?");
                        state.toast(format!("读取下载数量失败: {error}"));
                    }
                }
            });
        }) {
            self.badge_loading.set(false);
            self.set_download_badge("?");
        }
    }

    fn set_download_badge(&self, text: &str) {
        for (page, btn) in self.nav_buttons.borrow().iter() {
            if *page != Page::Download {
                continue;
            }
            if let Some(badge) = named_widget::<Label>(btn, "nav-badge") {
                badge.set_text(text);
            }
        }
    }

    fn refresh_visible(&self) {
        let current = *self.state.navigation.page.lock();
        sync_sidebar_nav(
            &self.nav_buttons,
            current,
            &self.state.navigation.current_list_id.lock(),
        );
        self.page_refresh
            .borrow_mut()
            .retain(|(widget, _, _)| widget.upgrade().is_some());
        let ticks: Vec<Rc<dyn Fn()>> = self
            .page_refresh
            .borrow()
            .iter()
            .filter(|(widget, pages, _)| widget.upgrade().is_some() && pages.contains(&current))
            .map(|(_, _, tick)| tick.clone())
            .collect();
        for tick in ticks {
            tick();
        }
    }

    fn schedule_idle_eviction(&self) {
        if let Some(id) = self.evict_timer.borrow_mut().take() {
            id.remove();
        }
        let Some(evict_secs) = self.state.policy().idle_page_evict_secs else {
            return;
        };
        let current = self.state.navigation.page.lock().name();
        let now = std::time::Instant::now();
        let mut next_wait: Option<std::time::Duration> = None;
        let mut child = self.stack.first_child();
        while let Some(widget) = child {
            let sibling = widget.next_sibling();
            if let Some(name) = self.stack.page(&widget).name() {
                if name.as_str() != current {
                    let age = self
                        .page_last_used
                        .borrow()
                        .get(name.as_str())
                        .map(|used| now.saturating_duration_since(*used))
                        .unwrap_or_default();
                    let threshold = std::time::Duration::from_secs(evict_secs);
                    let wait = threshold.saturating_sub(age);
                    next_wait = Some(match next_wait {
                        Some(best) => best.min(wait),
                        None => wait,
                    });
                }
            }
            child = sibling;
        }
        let Some(wait) = next_wait else {
            return;
        };
        let delay = wait.max(std::time::Duration::from_secs(1));
        let id = glib::timeout_add_local_once(delay, move || {
            MAIN_UI.with(|slot| {
                if let Some(ui) = slot.borrow().clone() {
                    ui.evict_timer.borrow_mut().take();
                    ui.evict_idle_pages();
                }
            });
        });
        *self.evict_timer.borrow_mut() = Some(id);
    }

    fn evict_idle_pages(&self) {
        let Some(evict_secs) = self.state.policy().idle_page_evict_secs else {
            return;
        };
        let current = self.state.navigation.page.lock().name();
        let threshold = std::time::Duration::from_secs(evict_secs);
        let mut to_remove: Vec<(gtk::Widget, String)> = Vec::new();
        let mut child = self.stack.first_child();
        while let Some(widget) = child {
            let sibling = widget.next_sibling();
            if let Some(name) = self.stack.page(&widget).name() {
                if name.as_str() != current {
                    let expired = self
                        .page_last_used
                        .borrow()
                        .get(name.as_str())
                        .is_some_and(|used| used.elapsed() >= threshold);
                    if expired {
                        to_remove.push((widget, name.to_string()));
                    }
                }
            }
            child = sibling;
        }
        for (widget, name) in to_remove {
            // Drop callbacks even when one of them retains the page itself.
            self.page_refresh
                .borrow_mut()
                .retain(|(page, _, _)| page.upgrade().is_some_and(|page| page != widget));
            self.stack.remove(&widget);
            self.page_last_used.borrow_mut().remove(name.as_str());
            if name == "Search" {
                *self.search_refresh.borrow_mut() = None;
            } else if name == "PlayDetail" {
                pages::play_detail::clear();
            } else if name == "Radio" {
                pages::radio::clear();
            }
        }
        self.page_refresh
            .borrow_mut()
            .retain(|(widget, _, _)| widget.upgrade().is_some());
        self.schedule_idle_eviction();
    }

    fn sync_lyric(&self) {
        let enable = self.state.policy().desktop_lyric;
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
        let now = std::time::Instant::now();
        if let Some(previous) = self.stack.visible_child_name() {
            if let Some(used) = self.page_last_used.borrow_mut().get_mut(previous.as_str()) {
                *used = now;
            }
        }
        self.page_last_used.borrow_mut().insert(name, now);
        if self.stack.visible_child_name().as_deref() != Some(name) {
            self.stack.set_visible_child_name(name);
        }
        self.sync_lyric();
        self.schedule_idle_eviction();
        self.refresh_visible();
        self.refresh_search();
    }
}

pub(crate) fn register_page_refresh(
    widget: &gtk::Widget,
    pages: &'static [Page],
    tick: Rc<dyn Fn()>,
) {
    let weak = widget.downgrade();
    MAIN_UI.with(|slot| {
        if let Some(ui) = slot.borrow().as_ref() {
            ui.page_refresh.borrow_mut().push((weak, pages, tick));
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
    let widget = widget.clone().upcast::<gtk::Widget>();
    register_page_refresh(&widget, pages, tick.clone());
    widget.connect_map(move |_| tick());
}

pub(in crate::ui) fn take_if_current<T>(
    pending: &Arc<SyncMutex<Option<(u64, T)>>>,
    gen: &Arc<AtomicU64>,
) -> Option<T> {
    match pending.lock().take() {
        Some((g, value)) if g == gen.load(Ordering::Relaxed) => Some(value),
        Some(_) | None => None,
    }
}

pub(in crate::ui) fn spawn_fetch<T: Send + 'static>(
    _name: &'static str,
    gen: &Arc<AtomicU64>,
    my_gen: u64,
    pending: &Arc<SyncMutex<Option<(u64, T)>>>,
    wake: UiWake,
    rejected: T,
    work: impl FnOnce() -> T + Send + 'static,
) {
    let rejected_gen = gen.clone();
    let gen = gen.clone();
    let pending = pending.clone();
    let rejected_pending = pending.clone();
    // Fetch pool (not the cover pool): page switches stay ahead of pic downloads.
    if !crate::core::worker::spawn_urgent(move || {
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
    }) {
        // Deliver through the normal result path so loading flags, buttons and
        // page messages are updated just as they are for an IO failure.
        let mut slot = rejected_pending.lock();
        if rejected_gen.load(Ordering::Relaxed) != my_gen {
            return;
        }
        *slot = Some((my_gen, rejected));
        drop(slot);
        bus::emit(wake);
    }
}

/// Schedule a user action and report when it could not be queued. Callers
/// that disable controls also use the result to restore those controls.
pub(in crate::ui) fn spawn_action(
    state: Arc<AppState>,
    urgent: bool,
    work: impl FnOnce() + Send + 'static,
) -> bool {
    let accepted = if urgent {
        crate::core::worker::spawn_urgent(work)
    } else {
        crate::core::worker::spawn_work(work)
    };
    if !accepted {
        state.toast("后台任务繁忙，请稍后重试");
    }
    accepted
}

#[cfg(test)]
#[path = "../../tests/common/worker_saturation.rs"]
mod worker_saturation;

#[cfg(test)]
#[test]
fn saturated_fetch_delivers_failure_and_discards_stale_requests() {
    worker_saturation::isolated(|| {
        let _saturated = worker_saturation::Saturation::new();
        let generation = Arc::new(AtomicU64::new(2));
        let pending = Arc::new(SyncMutex::new(None));
        spawn_fetch(
            "busy",
            &generation,
            2,
            &pending,
            UiWake::Data,
            Err::<(), _>("busy"),
            || panic!("rejected work ran"),
        );
        assert_eq!(take_if_current(&pending, &generation), Some(Err("busy")));
        *pending.lock() = Some((2, Ok(())));
        spawn_fetch(
            "stale",
            &generation,
            1,
            &pending,
            UiWake::Data,
            Err("stale"),
            || panic!("stale work ran"),
        );
        assert_eq!(take_if_current(&pending, &generation), Some(Ok(())));
    });
}

fn sync_window_hints(window: &ApplicationWindow, state: &Arc<AppState>) {
    let visible = window.is_visible();
    let minimized = window
        .surface()
        .and_then(|surface| surface.downcast::<gdk4::Toplevel>().ok())
        .is_some_and(|toplevel| toplevel.state().contains(gdk4::ToplevelState::MINIMIZED));
    let prev = state.hints();
    state.set_hints(crate::core::runtime_settings::RuntimeHints {
        window_visible: visible && !minimized,
        in_tray: !visible,
        force_lightweight: prev.force_lightweight,
    });
}

fn resize_player_window(window: &ApplicationWindow, width: i32, height: i32) {
    // GtkWindow's measure includes its previous default geometry. Measure the
    // contents so entering mini mode can actually shrink the existing surface.
    let Some(content) = window.child() else {
        return;
    };
    let (minimum_width, _, _, _) = content.measure(Orientation::Horizontal, -1);
    let compact = height <= 0;
    let width = width.max(minimum_width);
    let (minimum_height, natural_height, _, _) = content.measure(Orientation::Vertical, width);
    let height = height.max(if compact {
        natural_height
    } else {
        minimum_height
    });
    if window.default_size() == (width, height)
        && (window.width(), window.height()) != (width, height)
    {
        window.set_default_size(-1, -1);
    }
    window.set_default_size(width, height);
    #[cfg(target_os = "windows")]
    {
        let mini = window.has_css_class("lx-mini");
        // Allow a layout frame to publish the new minimum size to GDK/Win32
        // before requesting the surface size. An idle callback runs too early
        // and Win32 clamps the resize to the old normal-window constraints.
        let laid_out = Cell::new(false);
        window.add_tick_callback(move |window, _| {
            if window.has_css_class("lx-mini") != mini {
                return glib::ControlFlow::Break;
            }
            if !laid_out.replace(true) {
                return glib::ControlFlow::Continue;
            }
            if !window.is_maximized() && !window.is_fullscreen() {
                native_window::resize_client(window, width, height);
            }
            glib::ControlFlow::Break
        });
    }
}

pub fn build(app: &Application, state: Arc<AppState>) -> ApplicationWindow {
    shutdown();
    theme::apply_from_policy(&state.settings.read(), &state.policy());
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
    // The mock-ups draw their own chrome: no system frame.
    window.set_decorated(false);
    window.set_resizable(true);
    window.set_size_request(820, 540);
    if state.policy().lightweight {
        window.add_css_class("lx-lightweight");
    }
    install_window_resize(&window);
    icon::apply_to_window(&window);
    let remember_window =
        std::env::var_os("LX_SHOT_SIZE").is_none() && std::env::var_os("LX_SHOT").is_none();
    if state.settings.read().start_in_fullscreen {
        window.fullscreen();
    } else if remember_window && state.settings.read().window_maximized {
        window.maximize();
    }
    if state.policy().transparent_window {
        window.set_opacity(0.92);
    }

    let (search_capsule, search_entry) = build_toolbar(&state, &window);
    let (header, lightweight_btn, mini_btn) = build_header(&state, &window, &search_capsule);
    tools::install(&window, &state);

    let revealer = Revealer::new();
    revealer.set_transition_type(gtk::RevealerTransitionType::Crossfade);
    revealer.set_transition_duration(if state.policy().animations { 200 } else { 0 });
    revealer.set_reveal_child(false);

    let root = GtkBox::new(Orientation::Vertical, 0);
    root.add_css_class("lx-root");

    let body = GtkBox::new(Orientation::Horizontal, 0);
    body.add_css_class("lx-body");
    body.set_hexpand(true);
    body.set_vexpand(true);

    let (sidebar, nav_buttons) = build_sidebar(&state);
    set_compact_navigation(&window, &sidebar, win_w < 1040);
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
    // Inactive pages must not reserve their old size after a layout change.
    stack.set_hhomogeneous(false);
    stack.set_vhomogeneous(false);

    main.append(&stack);

    let queue_drawer = build_queue_drawer(&state);
    let queue_mini = queue_drawer.downgrade();
    window.connect_css_classes_notify(move |window| {
        if window.has_css_class("lx-mini") {
            if let Some(queue) = queue_mini.upgrade() {
                queue.set_reveal_child(false);
                queue.set_visible(false);
            }
        }
    });

    body.append(&sidebar);
    body.append(&main);
    let body_overlay = gtk::Overlay::new();
    body_overlay.set_child(Some(&body));
    queue_drawer.set_halign(Align::End);
    body_overlay.add_overlay(&queue_drawer);
    root.append(&header);
    root.append(&body_overlay);

    {
        let mini_mode = Rc::new(std::cell::Cell::new(false));
        let mini_gen = Rc::new(Cell::new(0u64));
        let saved_size = Rc::new(Cell::new((win_w, win_h, false, false)));
        let win_m = window.downgrade();
        let search_m = search_capsule.downgrade();
        let body_m = body.downgrade();
        mini_btn.connect_clicked(move |btn_m| {
            let (Some(win_m), Some(search_m), Some(body_m)) =
                (win_m.upgrade(), search_m.upgrade(), body_m.upgrade())
            else {
                return;
            };
            let gen = mini_gen.get().wrapping_add(1);
            mini_gen.set(gen);
            let next = !mini_mode.get();
            mini_mode.set(next);
            if next {
                let maximized = win_m.is_maximized();
                let fullscreen = win_m.is_fullscreen();
                let (w, h) = if maximized || fullscreen {
                    win_m.default_size()
                } else {
                    (win_m.width(), win_m.height())
                };
                saved_size.set((w.max(820), h.max(540), maximized, fullscreen));
                win_m.add_css_class("lx-mini");
                if fullscreen {
                    win_m.unfullscreen();
                }
                if maximized {
                    win_m.unmaximize();
                }
                search_m.set_visible(false);
                body_m.set_visible(false);
                win_m.set_resizable(true);
                win_m.set_size_request(480, -1);
                btn_m.add_css_class("active");
                btn_m.set_label("展开");
                btn_m.set_tooltip_text(Some("退出迷你播放器模式"));
                if maximized || fullscreen {
                    let frames = Cell::new(0u8);
                    let unmaximized_frames = Cell::new(0u8);
                    let mini_gen_cb = mini_gen.clone();
                    win_m.add_tick_callback(move |window, _| {
                        if mini_gen_cb.get() != gen || !window.has_css_class("lx-mini") {
                            return glib::ControlFlow::Break;
                        }
                        let count = frames.get();
                        if window.is_maximized() || window.is_fullscreen() {
                            if count == 10 {
                                if window.is_fullscreen() {
                                    window.unfullscreen();
                                }
                                if window.is_maximized() {
                                    window.unmaximize();
                                }
                            }
                            if count < 60 {
                                frames.set(count + 1);
                                return glib::ControlFlow::Continue;
                            }
                            resize_player_window(window, 560, 0);
                            return glib::ControlFlow::Break;
                        }
                        let unmax = unmaximized_frames.get();
                        if window.width() <= 640 && window.height() <= 220 {
                            return glib::ControlFlow::Break;
                        }
                        if unmax == 0 || unmax.is_multiple_of(5) {
                            resize_player_window(window, 560, 0);
                        }
                        if count >= 60 {
                            if !unmax.is_multiple_of(5) {
                                resize_player_window(window, 560, 0);
                            }
                            return glib::ControlFlow::Break;
                        }
                        frames.set(count + 1);
                        unmaximized_frames.set(unmax.saturating_add(1));
                        glib::ControlFlow::Continue
                    });
                } else {
                    resize_player_window(&win_m, 560, 0);
                }
            } else {
                let (w, h, maximized, fullscreen) = saved_size.get();
                win_m.remove_css_class("lx-mini");
                search_m.set_visible(true);
                body_m.set_visible(true);
                win_m.set_resizable(true);
                win_m.set_size_request(820, 540);
                resize_player_window(&win_m, w, h);
                if maximized {
                    win_m.maximize();
                }
                if fullscreen {
                    win_m.fullscreen();
                }
                btn_m.remove_css_class("active");
                btn_m.set_label("迷你");
                btn_m.set_tooltip_text(Some("切换迷你播放器模式"));
            }
        });
    }

    // The player card shares the sidebar and content cards' outer inset.
    let playbar = build_playbar(&state, &window);
    root.append(&playbar);

    let toast = Label::new(None);
    toast.add_css_class("lx-toast");
    toast.set_halign(Align::Center);
    toast.set_valign(Align::End);
    toast.set_margin_bottom(120);
    toast.set_max_width_chars(48);
    toast.set_ellipsize(pango::EllipsizeMode::End);
    toast.set_visible(false);
    let toast_weak = toast.downgrade();
    window.connect_css_classes_notify(move |window| {
        if let Some(toast) = toast_weak.upgrade() {
            let mini = window.has_css_class("lx-mini");
            toast.set_valign(if mini { Align::Start } else { Align::End });
            toast.set_margin_top(if mini { 12 } else { 0 });
            toast.set_margin_bottom(if mini { 0 } else { 120 });
            toast.set_max_width_chars(if mini { 20 } else { 48 });
        }
    });
    let ambient_canvas = gtk::DrawingArea::new();
    ambient_canvas.set_hexpand(true);
    ambient_canvas.set_vexpand(true);
    theme::register_ambient_surface(&ambient_canvas);
    if remember_window {
        let weak = window.downgrade();
        let state_size = state.clone();
        ambient_canvas.connect_resize(move |_, w, h| {
            let Some(win) = weak.upgrade() else { return };
            if !win.has_css_class("lx-mini")
                && !win.is_fullscreen()
                && !win.is_maximized()
                && w >= 820
                && h >= 540
            {
                state_size.remember_window(Some((w, h)), false);
            }
        });
        let state_max = state.clone();
        window.connect_maximized_notify(move |win| {
            if !win.has_css_class("lx-mini") && !win.is_fullscreen() {
                state_max.remember_window(None, win.is_maximized());
            }
        });
    }
    {
        let state_amb = state.clone();
        ambient_canvas.set_draw_func(move |_, cr, w, h| {
            let (wf, hf) = (w as f64, h as f64);
            let active = theme::active_theme();
            let base = theme::active_canvas_rgb();
            cr.set_source_rgb(base.0, base.1, base.2);
            let _ = cr.paint();
            if state_amb.policy().lightweight {
                return;
            }
            let extracted = theme::current_ambient_colors();
            let (c1, c2, alpha) = match extracted {
                Some((a, b)) => (a, b, if active.is_dark { 0.17 } else { 0.10 }),
                None => {
                    let p = (
                        active.primary.0 as f64 / 255.0,
                        active.primary.1 as f64 / 255.0,
                        active.primary.2 as f64 / 255.0,
                    );
                    (p, p, if active.is_dark { 0.09 } else { 0.055 })
                }
            };
            let r1 = wf.max(hf) * 0.62;
            let g1 = gtk::cairo::RadialGradient::new(
                wf * 0.14,
                hf * 0.12,
                0.0,
                wf * 0.14,
                hf * 0.12,
                r1,
            );
            g1.add_color_stop_rgba(0.0, c1.0, c1.1, c1.2, alpha);
            g1.add_color_stop_rgba(1.0, c1.0, c1.1, c1.2, 0.0);
            let _ = cr.set_source(&g1);
            let _ = cr.paint();

            let r2 = wf.max(hf) * 0.58;
            let g2 = gtk::cairo::RadialGradient::new(
                wf * 0.88,
                hf * 0.86,
                0.0,
                wf * 0.88,
                hf * 0.86,
                r2,
            );
            g2.add_color_stop_rgba(0.0, c2.0, c2.1, c2.2, alpha * 0.88);
            g2.add_color_stop_rgba(1.0, c2.0, c2.1, c2.2, 0.0);
            let _ = cr.set_source(&g2);
            let _ = cr.paint();
        });
    }
    let overlay = gtk::Overlay::new();
    let shell_window = window.downgrade();
    let shell_sidebar = sidebar.downgrade();
    let shell = components::adaptive_shell::AdaptiveShell::new(&root, move |compact| {
        if let (Some(window), Some(sidebar)) = (shell_window.upgrade(), shell_sidebar.upgrade()) {
            set_compact_navigation(&window, &sidebar, compact);
        }
    });
    overlay.set_child(Some(&ambient_canvas));
    overlay.add_overlay(&shell);
    overlay.set_measure_overlay(&shell, true);
    overlay.add_overlay(&toast);

    let lyric_win: Rc<RefCell<Option<Window>>> = Rc::new(RefCell::new(None));
    let ui = Rc::new(MainUi {
        badge_loading: Cell::new(false),
        badge_revision: Cell::new(0),
        _data_events: state.db.subscribe(|event| {
            bus::emit(match event {
                crate::core::events::DataEvent::LibraryChanged => UiWake::Data,
                crate::core::events::DataEvent::DownloadsChanged => UiWake::Download,
                crate::core::events::DataEvent::DownloadProgress { .. } => return,
            })
        }),
        _app_events: state.events.subscribe(|event| {
            bus::emit(match event {
                crate::application::state::AppEvent::NavigationChanged => UiWake::Page,
                crate::application::state::AppEvent::SearchRequested => UiWake::Search,
                crate::application::state::AppEvent::SourcesChanged => UiWake::Data,
                crate::application::state::AppEvent::SettingsChanged => UiWake::Settings,
                crate::application::state::AppEvent::Notification => UiWake::Toast,
                crate::application::state::AppEvent::RadioChanged => UiWake::Data,
            })
        }),
        stack: stack.clone(),
        window: window.clone(),
        state: state.clone(),
        nav_buttons,
        lightweight_btn,
        toast: toast.clone(),
        toast_gen: Rc::new(Cell::new(0)),
        lyric: lyric_win,
        search_entry,
        search_refresh: RefCell::new(None),
        page_refresh: RefCell::new(Vec::new()),
        page_last_used: RefCell::new(std::collections::HashMap::new()),
        evict_timer: RefCell::new(None),
    });
    MAIN_UI.with(|slot| *slot.borrow_mut() = Some(ui.clone()));
    bus::set_handler(wake_handler);
    ui.refresh_download_badge();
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

    let state_vis = state.clone();
    window.connect_visible_notify(move |win| sync_window_hints(win, &state_vis));
    let state_realize = state.clone();
    window.connect_realize(move |win| {
        sync_window_hints(win, &state_realize);
        if let Some(toplevel) = win
            .surface()
            .and_then(|surface| surface.downcast::<gdk4::Toplevel>().ok())
        {
            let win_weak = win.downgrade();
            let state_state = state_realize.clone();
            toplevel.connect_state_notify(move |_| {
                if let Some(win) = win_weak.upgrade() {
                    sync_window_hints(&win, &state_state);
                }
            });
        }
    });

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
            "detail" => Page::PlayDetail,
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
        Page::PlayDetail => build_play_detail_page(state),
        Page::Radio => build_radio_page(state, window),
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

pub(in crate::ui) fn page_shell() -> GtkBox {
    let shell = GtkBox::new(Orientation::Vertical, 10);
    shell.add_css_class("lx-page");
    shell.set_vexpand(true);
    shell.set_hexpand(true);
    shell
}

pub(in crate::ui) fn page_frame() -> GtkBox {
    let shell = GtkBox::new(Orientation::Vertical, 0);
    shell.add_css_class("lx-page");
    shell.set_vexpand(true);
    shell.set_hexpand(true);
    shell
}

fn sync_sidebar_nav(buttons: &Rc<RefCell<Vec<(Page, Button)>>>, page: Page, list: &str) {
    let nav_page = match page {
        Page::SongListDetail => Page::SongList,
        other => other,
    };
    for (p, btn) in buttons.borrow().iter() {
        let active = *p == nav_page
            && (*p != Page::List
                || if btn.has_css_class("lx-sidebar-library") {
                    list == LIST_LOCAL
                } else {
                    list == crate::core::models::LIST_LOVE
                });
        if btn.has_css_class("active") == active {
            continue;
        }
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

pub(in crate::ui) fn open_online_songlist(
    state: &Arc<AppState>,
    item: OnlineSongList,
    return_to: Page,
) {
    state.navigation.songlist_page.store(1, Ordering::Relaxed);
    *state.navigation.songlist_return_page.lock() = return_to;
    *state.navigation.selected_songlist.lock() = Some(item.clone());
    state.goto_page(Page::SongListDetail);
    state.toast(format!("打开歌单: {}", item.name));
}

fn resize_edge(x: f64, y: f64, w: i32, h: i32) -> Option<(gdk4::SurfaceEdge, &'static str)> {
    const BORDER: f64 = 6.0;
    if w <= 0 || h <= 0 {
        return None;
    }
    let wf = w as f64;
    let hf = h as f64;
    let left = x < BORDER;
    let right = x >= wf - BORDER;
    let top = y < BORDER;
    let bottom = y >= hf - BORDER;
    match (left, right, top, bottom) {
        (true, _, true, _) => Some((gdk4::SurfaceEdge::NorthWest, "nw-resize")),
        (_, true, true, _) => Some((gdk4::SurfaceEdge::NorthEast, "ne-resize")),
        (true, _, _, true) => Some((gdk4::SurfaceEdge::SouthWest, "sw-resize")),
        (_, true, _, true) => Some((gdk4::SurfaceEdge::SouthEast, "se-resize")),
        (true, _, _, _) => Some((gdk4::SurfaceEdge::West, "w-resize")),
        (_, true, _, _) => Some((gdk4::SurfaceEdge::East, "e-resize")),
        (_, _, true, _) => Some((gdk4::SurfaceEdge::North, "n-resize")),
        (_, _, _, true) => Some((gdk4::SurfaceEdge::South, "s-resize")),
        _ => None,
    }
}

fn install_window_resize(window: &impl IsA<Window>) {
    use gdk4::prelude::ToplevelExt;
    let window: &Window = window.as_ref();

    let last_cursor: Rc<Cell<Option<&'static str>>> = Rc::new(Cell::new(None));
    let motion = gtk::EventControllerMotion::new();
    {
        let win = window.downgrade();
        let last = last_cursor.clone();
        motion.connect_motion(move |_, x, y| {
            let Some(win) = win.upgrade() else {
                return;
            };
            let next = if !win.is_resizable() || win.is_maximized() || win.is_fullscreen() {
                None
            } else {
                resize_edge(x, y, win.width(), win.height()).map(|(_, cursor)| cursor)
            };
            if last.get() != next {
                last.set(next);
                win.set_cursor_from_name(next);
            }
        });
    }
    {
        let win = window.downgrade();
        let last = last_cursor;
        motion.connect_leave(move |_| {
            if last.replace(None).is_some() {
                if let Some(win) = win.upgrade() {
                    win.set_cursor_from_name(None);
                }
            }
        });
    }
    window.add_controller(motion);

    let click = gtk::GestureClick::new();
    click.set_button(1);
    click.set_propagation_phase(gtk::PropagationPhase::Capture);
    {
        let win = window.downgrade();
        click.connect_pressed(move |gesture, n_press, x, y| {
            if n_press != 1 {
                return;
            }
            let Some(win) = win.upgrade() else {
                return;
            };
            if !win.is_resizable() || win.is_maximized() || win.is_fullscreen() {
                return;
            }
            let Some((edge, _)) = resize_edge(x, y, win.width(), win.height()) else {
                return;
            };
            let Some(toplevel) = win
                .surface()
                .and_then(|surface| surface.downcast::<gdk4::Toplevel>().ok())
            else {
                return;
            };
            toplevel.begin_resize(
                edge,
                gesture.current_event_device().as_ref(),
                gesture.current_button() as i32,
                x,
                y,
                gesture.current_event_time(),
            );
            gesture.set_state(gtk::EventSequenceState::Claimed);
        });
    }
    window.add_controller(click);
}

fn import_list_id(page: Page, selected: &str) -> &str {
    use crate::core::models::{LIST_DEFAULT, LIST_DOWNLOAD, LIST_TEMP};
    match (page, selected) {
        (Page::List, "" | LIST_DEFAULT | LIST_DOWNLOAD | LIST_TEMP) => LIST_LOCAL,
        (Page::List, id) => id,
        _ => LIST_LOCAL,
    }
}

fn local_import_target(state: &AppState) -> String {
    let page = *state.navigation.page.lock();
    import_list_id(page, &state.navigation.current_list_id.lock()).to_owned()
}

pub fn local_audio_filter() -> gtk::FileFilter {
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("音频文件"));
    for suffix in crate::player::LOCAL_AUDIO_EXTENSIONS {
        filter.add_suffix(suffix);
    }
    filter
}

fn pick_local_files(window: &ApplicationWindow, state: Arc<AppState>) {
    let target = local_import_target(&state);
    let dialog = FileDialog::new();
    dialog.set_title("导入本地音乐");
    let filter = local_audio_filter();
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    dialog.set_filters(Some(&filters));
    dialog.open_multiple(
        Some(window),
        None::<&gio::Cancellable>,
        move |res| match res {
            Ok(files) => {
                let selected_count = files.n_items() as usize;
                let paths: Vec<_> = (0..files.n_items())
                    .filter_map(|i| {
                        files
                            .item(i)
                            .and_downcast::<gio::File>()
                            .and_then(|file| file.path())
                    })
                    .collect();
                let _ = crate::ui::spawn_action(state.clone(), false, move || {
                    let mut musics = Vec::new();
                    let mut failed = selected_count - paths.len();
                    for path in paths {
                        match import_local_file(&path) {
                            Ok(m) => musics.push(m),
                            Err(_) => failed += 1,
                        }
                    }
                    state.finish_local_import(&target, &musics, failed);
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

pub(in crate::ui) fn pick_local_dir(window: &ApplicationWindow, state: Arc<AppState>) {
    let dialog = FileDialog::new();
    dialog.set_title("导入文件夹（含子文件夹）");
    let target = local_import_target(&state);
    dialog.select_folder(
        Some(window),
        None::<&gio::Cancellable>,
        move |res| match res {
            Ok(file) => {
                if let Some(path) = file.path() {
                    let _ = crate::ui::spawn_action(state.clone(), false, move || {
                        let (tracks, skipped) = import_local_dir_report(&path);
                        state.finish_local_import(&target, &tracks, skipped);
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
                let _ = crate::ui::spawn_action(state.clone(), false, move || {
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
    let (dialog, box_) = components::dialog::build(Some(window.upcast_ref()), "用户协议", 520, 300);
    let message = Label::new(Some(
        "本软件为 LX Music 的技术复刻研究项目。在线音频来自你配置的自定义源或本地文件，软件不内置官方平台播放地址。使用过程中产生的版权数据请于 24 小时内清除，并遵守当地法律。",
    ));
    message.set_wrap(true);
    message.set_xalign(0.0);
    message.set_max_width_chars(44);
    message.set_vexpand(true);
    box_.append(&message);
    let ok = Button::with_label("同意并继续");
    ok.add_css_class("suggested-action");
    ok.set_halign(Align::End);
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
    dialog.present();
}

/// Release UI-owned event subscriptions and callbacks before a new application instance.
pub fn shutdown() {
    tools::clear();
    UI_GENERATION.fetch_add(1, Ordering::Relaxed);
    bus::clear_handler();
    PLAYBAR_RUNTIME.with(|slot| slot.borrow_mut().take());
    let ui = MAIN_UI.with(|slot| slot.borrow_mut().take());
    if let Some(ui) = ui {
        if let Some(id) = ui.evict_timer.borrow_mut().take() {
            id.remove();
        }
        if let Some(window) = ui.lyric.borrow_mut().take() {
            window.destroy();
        }
    }
    PLAYBAR_HOOK.with(|slot| slot.borrow_mut().take());
    PLAYBAR_POLICY_HOOK.with(|slot| slot.borrow_mut().take());
    desktop_lyric::clear_sync();
    pages::play_detail::clear();
    pages::radio::clear();
    components::queue_drawer::clear();
    TOGGLE_SRC_APPLY.with(|slot| slot.borrow_mut().take());
    COVER_APPLY.with(|slot| slot.borrow_mut().take());
}

#[cfg(test)]
mod audit_tests {
    use super::*;
    use crate::core::models::{DownloadStatus, DownloadTask, Quality};

    #[test]
    fn file_and_folder_import_target_the_open_playlist_or_local_library() {
        use crate::core::models::{LIST_DEFAULT, LIST_DOWNLOAD, LIST_LOVE, LIST_TEMP};
        for id in [LIST_DEFAULT, LIST_TEMP, LIST_DOWNLOAD, LIST_LOCAL, ""] {
            assert_eq!(import_list_id(Page::List, id), LIST_LOCAL);
        }
        assert_eq!(import_list_id(Page::List, "my-album"), "my-album");
        assert_eq!(import_list_id(Page::List, LIST_LOVE), LIST_LOVE);
        assert_eq!(import_list_id(Page::Search, "my-album"), LIST_LOCAL);
    }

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
