use crate::application::state::AppState;
use crate::core::models::Page;
use crate::radio::models::{
    CustomStationInput, RadioCategory, RadioGroupSummary, RadioPage, RadioStation, SyncKind,
};
use crate::ui::bus::{self, UiWake};
use crate::ui::*;
use gtk::prelude::*;
use gtk::{
    Align, ApplicationWindow, Box as GtkBox, Button, Entry, Label, ListItem, ListView, MenuButton,
    NoSelection, Orientation, PolicyType, Popover, ProgressBar, ScrolledWindow,
    SignalListItemFactory, StringObject, ToggleButton,
};
use pango::EllipsizeMode;
use parking_lot::Mutex as SyncMutex;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

const PAGE_LIMIT: u32 = 50;
const FAVICON_CACHE_CAP: usize = 200;
const FAVICON_RETRY_AFTER: Duration = Duration::from_secs(60);

type PendingFavicons = SyncMutex<Vec<(String, Vec<u8>)>>;
type InflightFavicons = SyncMutex<HashSet<String>>;
type FailedFavicons = SyncMutex<HashMap<String, Instant>>;

fn favicon_pending() -> &'static PendingFavicons {
    static PENDING: OnceLock<PendingFavicons> = OnceLock::new();
    PENDING.get_or_init(|| SyncMutex::new(Vec::new()))
}

fn favicon_inflight() -> &'static InflightFavicons {
    static INFLIGHT: OnceLock<InflightFavicons> = OnceLock::new();
    INFLIGHT.get_or_init(|| SyncMutex::new(HashSet::new()))
}

fn favicon_failed() -> &'static FailedFavicons {
    static FAILED: OnceLock<FailedFavicons> = OnceLock::new();
    FAILED.get_or_init(|| SyncMutex::new(HashMap::new()))
}

fn remember_favicon_failure(failed: &mut HashMap<String, Instant>, url: String) {
    if failed.len() >= 256 {
        failed.clear();
    }
    failed.insert(url, Instant::now());
}

fn mark_favicon_failed(url: String) {
    remember_favicon_failure(&mut favicon_failed().lock(), url);
}

struct FaviconCache {
    order: VecDeque<String>,
    map: HashMap<String, gtk::gdk_pixbuf::Pixbuf>,
}

impl FaviconCache {
    fn new() -> Self {
        Self {
            order: VecDeque::new(),
            map: HashMap::new(),
        }
    }

    fn get(&self, url: &str) -> Option<gtk::gdk_pixbuf::Pixbuf> {
        self.map.get(url).cloned()
    }

    fn insert(&mut self, url: String, pb: gtk::gdk_pixbuf::Pixbuf) {
        if let Some(slot) = self.map.get_mut(&url) {
            *slot = pb;
            return;
        }
        while self.order.len() >= FAVICON_CACHE_CAP {
            if let Some(old) = self.order.pop_front() {
                self.map.remove(&old);
            }
        }
        self.order.push_back(url.clone());
        self.map.insert(url, pb);
    }
}

thread_local! {
    static RADIO_FAVICON_CACHE: RefCell<FaviconCache> = RefCell::new(FaviconCache::new());
}

pub(in crate::ui) fn clear() {
    favicon_pending().lock().clear();
    favicon_inflight().lock().clear();
    favicon_failed().lock().clear();
    RADIO_FAVICON_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        cache.order.clear();
        cache.map.clear();
    });
}

fn drain_pending_favicons() -> bool {
    let pending = {
        let mut guard = favicon_pending().lock();
        if guard.is_empty() {
            return false;
        }
        std::mem::take(&mut *guard)
    };
    let mut updated = false;
    let mut inflight = favicon_inflight().lock();
    let mut failed = favicon_failed().lock();
    RADIO_FAVICON_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        for (url, bytes) in pending {
            inflight.remove(&url);
            if let Some(pb) = decode_cover_pixbuf(&bytes) {
                failed.remove(&url);
                cache.insert(url, pb);
                updated = true;
            } else {
                remember_favicon_failure(&mut failed, url);
            }
        }
    });
    updated
}

fn show_add_station_dialog(window: &ApplicationWindow, state: &Arc<AppState>) {
    let (dialog, content) =
        components::dialog::build(Some(window.upcast_ref()), "添加自定义电台", 460, 340);

    let make_field = |label_text: &str, placeholder: &str| -> (GtkBox, Entry) {
        let row = GtkBox::new(Orientation::Vertical, 4);
        let label = Label::new(Some(label_text));
        label.set_halign(Align::Start);
        label.add_css_class("lx-sub");
        let entry = Entry::new();
        entry.set_placeholder_text(Some(placeholder));
        row.append(&label);
        row.append(&entry);
        (row, entry)
    };

    let (name_row, name_entry) = make_field("电台名称 *", "例如：四川交通广播 FM101.7");
    let (url_row, url_entry) = make_field(
        "流媒体地址 *",
        "http:// 或 https://（支持 mp3/aac/m3u8/pls）",
    );
    let (country_row, country_entry) = make_field("国家 / 地区", "China（用于省份自动归类）");
    let (tags_row, tags_entry) = make_field("标签（逗号分隔）", "news,traffic,pop");
    content.append(&name_row);
    content.append(&url_row);
    content.append(&country_row);
    content.append(&tags_row);

    let err_label = Label::new(None);
    err_label.add_css_class("lx-sub");
    err_label.set_halign(Align::Start);
    err_label.set_visible(false);
    content.append(&err_label);

    let actions = GtkBox::new(Orientation::Horizontal, 8);
    actions.set_halign(Align::End);
    let cancel = Button::with_label("取消");
    cancel.add_css_class("lx-pill-white");
    let save = Button::with_label("保存并加入收藏");
    save.add_css_class("lx-pill-primary");
    actions.append(&cancel);
    actions.append(&save);
    content.append(&actions);

    let dlg_c = dialog.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(d) = dlg_c.upgrade() {
            d.close();
        }
    });

    let state_s = state.clone();
    let dlg_s = dialog.downgrade();
    save.connect_clicked(move |_| {
        let input = CustomStationInput {
            name: name_entry.text().to_string(),
            url: url_entry.text().to_string(),
            country: country_entry.text().to_string(),
            tags: tags_entry.text().to_string(),
            favicon: String::new(),
        };
        match state_s.radio.add_custom_station(&input) {
            Ok(station) => {
                state_s.toast(format!("已添加自定义电台：{}", station.name));
                if let Some(d) = dlg_s.upgrade() {
                    d.close();
                }
            }
            Err(err) => {
                err_label.set_text(&err.to_string());
                err_label.set_visible(true);
            }
        }
    });

    dialog.present();
}

pub(in crate::ui) fn build_radio_page(state: &Arc<AppState>, window: &ApplicationWindow) -> GtkBox {
    let page = page_frame();
    page.add_css_class("lx-list-page");
    page.add_css_class("lx-radio-page");
    page.set_spacing(0);

    let heading = GtkBox::new(Orientation::Horizontal, 12);
    heading.add_css_class("lx-module-heading");
    let page_title = Label::new(Some("网络电台"));
    page_title.add_css_class("lx-page-title");
    page_title.set_hexpand(true);
    page_title.set_xalign(0.0);
    heading.append(&page_title);
    page.append(&heading);

    let card = GtkBox::new(Orientation::Vertical, 0);
    card.add_css_class("lx-playlist-card");
    card.set_valign(Align::Fill);
    card.set_vexpand(true);

    let rail_title = Label::new(Some("子分类"));
    rail_title.add_css_class("lx-card-title");
    rail_title.set_halign(Align::Start);
    rail_title.set_margin_start(14);
    rail_title.set_margin_top(12);
    rail_title.set_margin_bottom(6);
    card.append(&rail_title);

    let group_filter = Entry::new();
    group_filter.set_placeholder_text(Some("筛选分组…"));
    group_filter.set_margin_start(10);
    group_filter.set_margin_end(10);
    group_filter.set_margin_bottom(8);
    card.append(&group_filter);

    let groups_box = GtkBox::new(Orientation::Vertical, 2);
    let groups_scroll = ScrolledWindow::builder()
        .hscrollbar_policy(PolicyType::Never)
        .vscrollbar_policy(PolicyType::Automatic)
        .vexpand(true)
        .child(&groups_box)
        .build();
    card.append(&groups_scroll);

    // ---- Right station list pane
    let right = GtkBox::new(Orientation::Vertical, 0);
    right.set_hexpand(true);
    right.set_margin_start(18);
    right.set_margin_end(18);
    right.set_margin_top(14);
    right.set_margin_bottom(8);

    let head = GtkBox::new(Orientation::Horizontal, 10);
    head.set_valign(Align::Center);
    let count = Label::new(Some("0 个电台"));
    count.add_css_class("lx-page-count");
    count.set_valign(Align::End);
    count.set_margin_bottom(3);
    head.append(&count);

    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    head.append(&spacer);

    let actions = GtkBox::new(Orientation::Horizontal, 8);
    actions.set_valign(Align::Center);

    let cat_bar = gtk::FlowBox::new();
    cat_bar.add_css_class("lx-radio-tabs");
    cat_bar.set_selection_mode(gtk::SelectionMode::None);
    cat_bar.set_min_children_per_line(1);
    cat_bar.set_max_children_per_line(7);
    cat_bar.set_column_spacing(6);
    cat_bar.set_row_spacing(4);
    cat_bar.set_halign(Align::Start);
    cat_bar.set_margin_bottom(14);
    let mut cat_leader: Option<ToggleButton> = None;
    let mut cat_buttons: Vec<(RadioCategory, ToggleButton)> = Vec::new();
    for cat in RadioCategory::ALL {
        let btn = ToggleButton::with_label(cat.label());
        btn.add_css_class("lx-tab");
        btn.set_halign(Align::Fill);
        if let Some(label) = btn.child().and_then(|child| child.downcast::<Label>().ok()) {
            label.set_xalign(0.0);
        }
        if let Some(ref leader) = cat_leader {
            btn.set_group(Some(leader));
        } else {
            cat_leader = Some(btn.clone());
        }
        if *state.navigation.radio_category.lock() == cat {
            btn.set_active(true);
            btn.add_css_class("active");
        }
        btn.connect_toggled(move |b| {
            if b.is_active() {
                b.add_css_class("active");
            } else {
                b.remove_css_class("active");
            }
        });
        cat_bar.insert(&btn, -1);
        cat_buttons.push((cat, btn));
    }
    page.append(&cat_bar);

    let sync_btn = MenuButton::new();
    sync_btn.set_label("同步资料库");
    sync_btn.add_css_class("lx-pill-primary");
    let sync_pop = Popover::new();
    let sync_menu = GtkBox::new(Orientation::Vertical, 4);
    sync_menu.set_margin_top(8);
    sync_menu.set_margin_bottom(8);
    sync_menu.set_margin_start(8);
    sync_menu.set_margin_end(8);
    for (label, kind) in [
        ("全量同步全球电台", SyncKind::Full),
        ("仅更新国内电台 (CN)", SyncKind::Domestic),
        ("离线重建电台目录", SyncKind::Reclassify),
    ] {
        let b = Button::with_label(label);
        b.add_css_class("lx-secondary");
        b.set_halign(Align::Fill);
        let state_sy = state.clone();
        let pop_w = sync_pop.downgrade();
        b.connect_clicked(move |_| {
            if let Some(p) = pop_w.upgrade() {
                p.popdown();
            }
            let state_done = state_sy.clone();
            let started = state_sy.radio.start_sync(kind, move |res| match res {
                Ok(report) => state_done.toast(format!(
                    "电台同步完成：共 {} 台（国内 {} / 国外 {}）",
                    report.unique, report.domestic, report.foreign
                )),
                Err(err) => state_done.toast(format!("同步未完成：{err}")),
            });
            if !started {
                state_sy.toast("已有电台同步任务正在进行");
            }
        });
        sync_menu.append(&b);
    }
    sync_pop.set_child(Some(&sync_menu));
    sync_btn.set_popover(Some(&sync_pop));
    actions.append(&sync_btn);

    let add_btn = Button::with_label("+ 添加");
    add_btn.add_css_class("lx-pill-white");
    let state_add = state.clone();
    let win_add = window.clone();
    add_btn.connect_clicked(move |_| {
        show_add_station_dialog(&win_add, &state_add);
    });
    actions.append(&add_btn);
    right.append(&head);
    heading.append(&actions);

    // Search bar row
    let search_row = GtkBox::new(Orientation::Horizontal, 8);
    search_row.set_margin_top(10);
    let query_entry = Entry::new();
    query_entry.set_hexpand(true);
    query_entry.set_placeholder_text(Some("搜索当前分类或分组…"));
    query_entry.set_icon_from_icon_name(
        gtk::EntryIconPosition::Primary,
        Some("system-search-symbolic"),
    );
    query_entry.set_text(&state.navigation.radio_query.lock());
    let search_btn = Button::with_label("搜索");
    search_btn.add_css_class("lx-pill-soft");
    let clear_btn = Button::with_label("清除");
    clear_btn.add_css_class("lx-pill-white");
    search_row.append(&query_entry);
    search_row.append(&search_btn);
    search_row.append(&clear_btn);
    right.append(&search_row);

    // Sync progress bar (hidden when idle)
    let sync_bar = GtkBox::new(Orientation::Horizontal, 8);
    sync_bar.set_margin_top(8);
    sync_bar.set_visible(false);
    let sync_progress = ProgressBar::new();
    sync_progress.set_hexpand(true);
    sync_progress.set_show_text(true);
    let sync_cancel = Button::with_label("取消同步");
    sync_cancel.add_css_class("lx-pill-white");
    {
        let state_ca = state.clone();
        sync_cancel.connect_clicked(move |_| {
            state_ca.radio.cancel_sync();
            state_ca.toast("正在取消同步…");
        });
    }
    sync_bar.append(&sync_progress);
    sync_bar.append(&sync_cancel);
    right.append(&sync_bar);

    // Virtualized station list
    let list_view = ListView::default();
    list_view.add_css_class("lx-music-list");
    list_view.set_vexpand(true);
    let store = gio::ListStore::new::<StringObject>();
    let selection = NoSelection::new(Some(store.clone()));
    list_view.set_model(Some(&selection));

    let stations_data: Rc<RefCell<Arc<[RadioStation]>>> = Rc::new(RefCell::new(Arc::from([])));
    let factory = SignalListItemFactory::new();
    {
        let state_setup = state.clone();
        let stations_setup = stations_data.clone();
        let store_setup = store.clone();
        factory.connect_setup(move |_, obj| {
            let item = obj.downcast_ref::<ListItem>().expect("ListItem").clone();
            item.set_activatable(true);
            let row = build_station_row(
                &state_setup,
                stations_setup.clone(),
                store_setup.clone(),
                item.clone(),
            );
            item.set_child(Some(&row));
        });
    }
    {
        let state_bind = state.clone();
        let stations_bind = stations_data.clone();
        factory.connect_bind(move |_, obj| {
            let item = obj.downcast_ref::<ListItem>().expect("ListItem");
            let idx = item.position() as usize;
            let guard = stations_bind.borrow();
            let Some(station) = guard.get(idx) else {
                return;
            };
            let Some(row) = item.child().and_downcast::<GtkBox>() else {
                return;
            };
            bind_station_row(&row, &state_bind, station);
        });
    }
    list_view.set_factory(Some(&factory));

    {
        let state_act = state.clone();
        let stations_act = stations_data.clone();
        let store_act = store.clone();
        list_view.connect_activate(move |_, pos| {
            let idx = pos as usize;
            let list = stations_act.borrow().to_vec();
            if idx < list.len() {
                state_act.player.play_radio_index(list, idx);
                refresh_music_list_store(&store_act);
            }
        });
    }

    let hint_label = Label::new(Some("暂无电台数据：可点击上方「同步资料库」获取电台"));
    hint_label.add_css_class("lx-sub");
    hint_label.add_css_class("lx-inline-state");
    hint_label.set_wrap(true);
    hint_label.set_wrap_mode(pango::WrapMode::WordChar);
    hint_label.set_max_width_chars(40);
    hint_label.set_justify(gtk::Justification::Center);
    hint_label.set_margin_top(18);
    hint_label.set_visible(false);
    right.append(&hint_label);

    let scroll = ScrolledWindow::builder()
        .hexpand(true)
        .vexpand(true)
        .margin_top(10)
        .hscrollbar_policy(PolicyType::Never)
        .child(&list_view)
        .build();
    right.append(&scroll);

    // Pagination footer
    let pager = GtkBox::new(Orientation::Horizontal, 10);
    pager.add_css_class("lx-pager");
    pager.set_halign(Align::Center);
    pager.set_margin_top(8);
    let prev_page = Button::with_label("上一页");
    prev_page.add_css_class("lx-pill-white");
    let page_label = Label::new(Some("第 1 页"));
    page_label.add_css_class("lx-sub");
    let next_page = Button::with_label("下一页");
    next_page.add_css_class("lx-pill-white");
    pager.append(&prev_page);
    pager.append(&page_label);
    pager.append(&next_page);
    right.append(&pager);

    let split = components::library_split::build(&card, &right);
    card.set_visible(state.navigation.radio_category.lock().has_groups());
    page.append(&split);

    // ---- Async fetch orchestration
    let fetch_gen = Arc::new(AtomicU64::new(0));
    #[allow(clippy::type_complexity)]
    let pending: Arc<
        SyncMutex<
            Option<(
                u64,
                (
                    RadioCategory,
                    String,
                    Vec<RadioGroupSummary>,
                    RadioPage,
                    Option<String>,
                ),
            )>,
        >,
    > = Arc::new(SyncMutex::new(None));
    let loading = Rc::new(Cell::new(false));
    let last_rendered_sig = Rc::new(RefCell::new(String::new()));

    let trigger_fetch = {
        let state = state.clone();
        let fetch_gen = fetch_gen.clone();
        let pending = pending.clone();
        let loading = loading.clone();
        let group_filter = group_filter.clone();
        let hint_label = hint_label.clone();
        Rc::new(move || {
            let cat = *state.navigation.radio_category.lock();
            let group = state.navigation.radio_group.lock().clone();
            let query = state.navigation.radio_query.lock().clone();
            let page_num = state.navigation.radio_page.load(Ordering::Relaxed).max(1);
            let filter_text = group_filter.text().to_string();

            loading.set(true);
            hint_label.set_text("正在加载电台…");
            hint_label.set_visible(true);

            let my_gen = fetch_gen.fetch_add(1, Ordering::Relaxed) + 1;
            let state_w = state.clone();
            spawn_fetch(
                "lx-radio-load",
                &fetch_gen,
                my_gen,
                &pending,
                UiWake::Data,
                (
                    cat,
                    group.clone(),
                    Vec::new(),
                    RadioPage::default(),
                    Some("后台任务繁忙，请稍后重试".into()),
                ),
                move || {
                    if !query.trim().is_empty() && !cat.has_groups() {
                        match state_w
                            .radio
                            .stations_in_group(cat, "", &query, page_num, PAGE_LIMIT)
                        {
                            Ok(rpage) => (cat, String::new(), Vec::new(), rpage, None),
                            Err(e) => (
                                cat,
                                String::new(),
                                Vec::new(),
                                RadioPage::default(),
                                Some(e.to_string()),
                            ),
                        }
                    } else {
                        let groups = if cat.has_groups() {
                            match state_w.radio.group_summaries(cat, &filter_text) {
                                Ok(groups) => groups,
                                Err(error) => {
                                    return (
                                        cat,
                                        group,
                                        Vec::new(),
                                        RadioPage::default(),
                                        Some(error.to_string()),
                                    )
                                }
                            }
                        } else {
                            Vec::new()
                        };
                        let active_group = if !cat.has_groups() {
                            String::new()
                        } else if groups.iter().any(|g| g.name == group) {
                            group
                        } else {
                            groups
                                .iter()
                                .find(|group| group.count > 0)
                                .or_else(|| groups.first())
                                .map(|group| group.name.clone())
                                .unwrap_or_default()
                        };
                        if cat.has_groups() && active_group.is_empty() {
                            (cat, active_group, groups, RadioPage::default(), None)
                        } else {
                            match state_w.radio.stations_in_group(
                                cat,
                                &active_group,
                                &query,
                                page_num,
                                PAGE_LIMIT,
                            ) {
                                Ok(rpage) => (cat, active_group, groups, rpage, None),
                                Err(e) => (
                                    cat,
                                    active_group,
                                    groups,
                                    RadioPage::default(),
                                    Some(e.to_string()),
                                ),
                            }
                        }
                    }
                },
            );
        })
    };

    // Wire search, filter, and paging controls
    for (category, button) in &cat_buttons {
        let category = *category;
        let state_c = state.clone();
        let group_filter_c = group_filter.clone();
        let trigger_c = trigger_fetch.clone();
        button.connect_clicked(move |button| {
            button.set_active(true);
            *state_c.navigation.radio_category.lock() = category;
            state_c.navigation.radio_group.lock().clear();
            state_c.navigation.radio_page.store(1, Ordering::Relaxed);
            group_filter_c.set_text("");
            trigger_c();
        });
    }
    {
        let state_s = state.clone();
        let query_c = query_entry.clone();
        let run_search = {
            let state_s = state_s.clone();
            let query_c = query_c.clone();
            let trigger_s = trigger_fetch.clone();
            Rc::new(move || {
                *state_s.navigation.radio_query.lock() = query_c.text().to_string();
                state_s.navigation.radio_page.store(1, Ordering::Relaxed);
                trigger_s();
            })
        };
        let run_enter = run_search.clone();
        query_entry.connect_activate(move |_| run_enter());
        let run_btn = run_search.clone();
        search_btn.connect_clicked(move |_| run_btn());
        let state_clr = state.clone();
        let query_clr = query_entry.clone();
        let trigger_clr = trigger_fetch.clone();
        clear_btn.connect_clicked(move |_| {
            query_clr.set_text("");
            state_clr.navigation.radio_query.lock().clear();
            state_clr.navigation.radio_page.store(1, Ordering::Relaxed);
            trigger_clr();
        });
    }
    {
        let trigger_f = trigger_fetch.clone();
        let state_f = state.clone();
        group_filter.connect_changed(move |_| {
            state_f.navigation.radio_page.store(1, Ordering::Relaxed);
            trigger_f();
        });
    }
    {
        let state_p = state.clone();
        let trigger_p = trigger_fetch.clone();
        prev_page.connect_clicked(move |_| {
            let cur = state_p.navigation.radio_page.load(Ordering::Relaxed);
            if cur > 1 {
                state_p
                    .navigation
                    .radio_page
                    .store(cur - 1, Ordering::Relaxed);
                trigger_p();
            }
        });
        let state_n = state.clone();
        let trigger_n = trigger_fetch.clone();
        next_page.connect_clicked(move |_| {
            let cur = state_n.navigation.radio_page.load(Ordering::Relaxed);
            state_n
                .navigation
                .radio_page
                .store(cur + 1, Ordering::Relaxed);
            trigger_n();
        });
    }

    // Bind page refresh
    {
        let state_r = state.clone();
        let trigger_r = trigger_fetch.clone();
        let pending_r = pending.clone();
        let gen_r = fetch_gen.clone();
        let loading_r = loading.clone();
        let group_filter_r = group_filter.clone();
        let groups_scroll_r = groups_scroll.clone();
        let rail_title_r = rail_title.clone();
        let groups_box_r = groups_box.clone();
        let card_r = card.clone();
        let count_r = count.clone();
        let hint_r = hint_label.clone();
        let store_r = store.clone();
        let stations_r = stations_data.clone();
        let pager_r = pager.clone();
        let prev_r = prev_page.clone();
        let next_r = next_page.clone();
        let page_lbl_r = page_label.clone();
        let sync_bar_r = sync_bar.clone();
        let sync_prog_r = sync_progress.clone();
        let last_sig_r = last_rendered_sig.clone();

        bind_page_refresh(&page, &[Page::Radio], move || {
            let active_category = *state_r.navigation.radio_category.lock();
            for (category, button) in &cat_buttons {
                if *category == active_category && !button.is_active() {
                    button.set_active(true);
                }
            }
            let fav_updated = drain_pending_favicons();
            let sp = state_r.radio.sync_progress();
            sync_bar_r.set_visible(sp.active);
            if sp.active {
                sync_prog_r.set_text(Some(&sp.message));
                if sp.total > 0 {
                    sync_prog_r.set_fraction((sp.current as f64 / sp.total as f64).clamp(0.0, 1.0));
                } else {
                    sync_prog_r.pulse();
                }
            }

            if let Some((cat, active_group, groups, rpage, err)) =
                take_if_current(&pending_r, &gen_r)
            {
                loading_r.set(false);
                let show_rail = cat.has_groups();
                card_r.set_visible(show_rail);
                *state_r.navigation.radio_group.lock() = active_group.clone();
                rail_title_r.set_visible(show_rail);
                group_filter_r.set_visible(show_rail);
                groups_scroll_r.set_visible(show_rail);
                rail_title_r.set_text(match cat {
                    RadioCategory::Comprehensive => "内容分类",
                    RadioCategory::Domestic => "机构 / 地区",
                    RadioCategory::Foreign => "国家 / 地区",
                    RadioCategory::Genres => "流派",
                    _ => "子分类",
                });
                while let Some(child) = groups_box_r.first_child() {
                    groups_box_r.remove(&child);
                }
                for grp in &groups {
                    let btn = Button::with_label(&format!("{} ({})", grp.name, grp.count));
                    btn.add_css_class("lx-playlist-item");
                    btn.set_tooltip_text(Some(&format!("{} · {} 个电台", grp.name, grp.count)));
                    if let Some(label) = btn.child().and_downcast::<Label>() {
                        label.set_ellipsize(EllipsizeMode::End);
                        label.set_max_width_chars(1);
                        label.set_xalign(0.0);
                        label.set_hexpand(true);
                    }
                    btn.set_margin_start(12);
                    btn.set_halign(Align::Fill);
                    if grp.name == active_group {
                        btn.add_css_class("active");
                    }
                    let state_g = state_r.clone();
                    let grp_name = grp.name.clone();
                    let trigger_g = trigger_r.clone();
                    btn.connect_clicked(move |_| {
                        *state_g.navigation.radio_group.lock() = grp_name.clone();
                        state_g.navigation.radio_page.store(1, Ordering::Relaxed);
                        trigger_g();
                    });
                    groups_box_r.append(&btn);
                }

                count_r.set_text(&format!("{} 个电台", rpage.total));

                if let Some(err) = err {
                    hint_r.set_text(&format!("加载失败：{err}"));
                    hint_r.set_visible(true);
                } else if rpage.stations.is_empty() {
                    hint_r.set_text(match cat {
                        RadioCategory::Recommended => {
                            "暂无推荐电台，可从国内电台、精选综合或我的收藏开始收听"
                        }
                        RadioCategory::Favorites => "还没有收藏的电台，点击任意电台右侧 ♡ 即可收藏",
                        RadioCategory::Recent => "暂无收听记录",
                        _ => {
                            "当前条件下暂无电台，可尝试其他关键词、切换分组或点击上方「同步资料库」"
                        }
                    });
                    hint_r.set_visible(true);
                } else {
                    hint_r.set_visible(false);
                }

                let cur_page = state_r.navigation.radio_page.load(Ordering::Relaxed).max(1);
                pager_r.set_visible(cur_page > 1 || rpage.has_more);
                prev_r.set_sensitive(cur_page > 1);
                next_r.set_sensitive(rpage.has_more);
                page_lbl_r.set_text(&format!("第 {cur_page} 页"));

                *stations_r.borrow_mut() = Arc::from(rpage.stations);
                let len = stations_r.borrow().len() as u32;
                reset_index_store(&store_r, len);
            } else {
                // Re-fetch when navigation/sync state changed or on first visit.
                let cat = *state_r.navigation.radio_category.lock();
                let group = state_r.navigation.radio_group.lock().clone();
                let query = state_r.navigation.radio_query.lock().clone();
                let page_num = state_r.navigation.radio_page.load(Ordering::Relaxed).max(1);
                let active_id = state_r
                    .player
                    .current_radio()
                    .map(|s| s.uuid.clone())
                    .unwrap_or_default();
                let rev = state_r.radio.revision();
                let sig = format!(
                    "{:?}|{}|{}|{}|{}|{}",
                    cat, group, query, page_num, sp.active, rev
                );
                if *last_sig_r.borrow() != sig && !loading_r.get() {
                    *last_sig_r.borrow_mut() = sig;
                    trigger_r();
                } else {
                    let _ = (active_id, fav_updated);
                    refresh_music_list_store(&store_r);
                }
            }
        });
    }

    page
}

fn build_station_row(
    state: &Arc<AppState>,
    stations: Rc<RefCell<Arc<[RadioStation]>>>,
    store: gio::ListStore,
    list_item: ListItem,
) -> GtkBox {
    let row = GtkBox::new(Orientation::Horizontal, 12);
    row.add_css_class("lx-row");
    row.add_css_class("lx-radio-row");
    row.set_margin_top(2);
    row.set_margin_bottom(2);

    let cover = CoverView::new(40, 8);
    cover.widget().set_widget_name("radio-cover");
    row.append(cover.widget());

    let meta = GtkBox::new(Orientation::Vertical, 2);
    meta.set_hexpand(true);
    meta.set_valign(Align::Center);
    let name = Label::new(None);
    name.add_css_class("lx-row-title");
    name.set_widget_name("radio-name");
    name.set_halign(Align::Fill);
    name.set_xalign(0.0);
    name.set_ellipsize(EllipsizeMode::End);
    name.set_max_width_chars(1);
    let sub = Label::new(None);
    sub.add_css_class("lx-row-sub");
    sub.set_widget_name("radio-sub");
    sub.set_halign(Align::Fill);
    sub.set_xalign(0.0);
    sub.set_ellipsize(EllipsizeMode::End);
    sub.set_max_width_chars(1);
    meta.append(&name);
    meta.append(&sub);
    row.append(&meta);

    let badge = Label::new(None);
    badge.add_css_class("lx-badge");
    badge.set_widget_name("radio-badge");
    badge.set_valign(Align::Center);
    row.append(&badge);

    let fav = Button::with_label("♡");
    fav.add_css_class("lx-dock-fav");
    fav.set_widget_name("radio-fav");
    fav.set_valign(Align::Center);
    {
        let state_f = state.clone();
        let stations_f = stations.clone();
        let item_f = list_item.clone();
        fav.connect_clicked(move |btn| {
            let idx = item_f.position() as usize;
            let guard = stations_f.borrow();
            if let Some(station) = guard.get(idx) {
                if let Ok(loved) = state_f.radio.toggle_favorite(station) {
                    set_fav(btn, loved);
                }
            }
        });
    }
    row.append(&fav);

    let play = Button::from_icon_name("media-playback-start-symbolic");
    play.add_css_class("lx-icon-btn");
    play.set_tooltip_text(Some("收听电台"));
    play.set_valign(Align::Center);
    let state_play = state.clone();
    let stations_play = stations.clone();
    let item_play = list_item.clone();
    play.connect_clicked(move |_| {
        state_play.player.play_radio_index(
            stations_play.borrow().to_vec(),
            item_play.position() as usize,
        );
    });
    row.append(&play);

    let del = Button::from_icon_name("user-trash-symbolic");
    del.add_css_class("lx-icon-btn");
    del.set_widget_name("radio-del");
    del.set_tooltip_text(Some("删除自定义电台"));
    del.set_valign(Align::Center);
    del.set_visible(false);
    {
        let state_d = state.clone();
        let stations_d = stations.clone();
        let item_d = list_item;
        let store_d = store;
        del.connect_clicked(move |_| {
            let idx = item_d.position() as usize;
            let uuid = stations_d.borrow().get(idx).map(|s| s.uuid.clone());
            if let Some(uuid) = uuid {
                if state_d.radio.remove_custom_station(&uuid).is_ok() {
                    state_d.toast("已删除自定义电台");
                    refresh_music_list_store(&store_d);
                }
            }
        });
    }
    row.append(&del);

    row
}

fn bind_station_row(row: &GtkBox, state: &Arc<AppState>, station: &RadioStation) {
    let playing = state
        .player
        .current_radio()
        .is_some_and(|cur| cur.uuid == station.uuid);
    if playing {
        row.add_css_class("active");
    } else {
        row.remove_css_class("active");
    }

    if let Some(name) = named_widget::<Label>(row, "radio-name") {
        name.set_text(&station.name);
    }
    if let Some(sub) = named_widget::<Label>(row, "radio-sub") {
        let mut s = station.subtitle();
        if !station.tags.trim().is_empty() {
            let tags_preview: String = station
                .tags
                .split(',')
                .take(3)
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
            if !tags_preview.is_empty() {
                s = format!("{s} · {tags_preview}");
            }
        }
        sub.set_text(&s);
    }
    if let Some(badge) = named_widget::<Label>(row, "radio-badge") {
        badge.set_text(&station.stream_badge());
    }
    if let Some(fav) = named_widget::<Button>(row, "radio-fav") {
        set_fav(&fav, state.radio.is_favorite(&station.uuid));
    }
    if let Some(del) = named_widget::<Button>(row, "radio-del") {
        del.set_visible(station.is_custom);
    }

    if let Some(area) = named_widget::<gtk::DrawingArea>(row, "radio-cover") {
        let fav_url = station.favicon.trim().to_string();
        let cached = if !state.policy().lightweight && !fav_url.is_empty() {
            RADIO_FAVICON_CACHE.with(|cache| cache.borrow().get(&fav_url))
        } else {
            None
        };
        let has_cached = cached.is_some();
        let seed = seed_of(&station.name);
        let radius = 8.0;
        area.set_draw_func(move |_, cr, w, h| {
            rounded_rect(cr, w as f64, h as f64, radius);
            cr.clip();
            if let Some(pb) = cached.as_ref() {
                let pw = pb.width().max(1) as f64;
                let ph = pb.height().max(1) as f64;
                let scale = (w as f64 / pw).max(h as f64 / ph);
                cr.save().ok();
                cr.translate((w as f64 - pw * scale) / 2.0, (h as f64 - ph * scale) / 2.0);
                cr.scale(scale, scale);
                cr.set_source_pixbuf(pb, 0.0, 0.0);
                let _ = cr.paint();
                cr.restore().ok();
            } else {
                let (start, end, disc) = cover_palette(seed);
                let wf = w as f64;
                let hf = h as f64;
                let grad = gtk::cairo::LinearGradient::new(0.0, 0.0, wf, hf);
                grad.add_color_stop_rgb(0.0, start.0, start.1, start.2);
                grad.add_color_stop_rgb(1.0, end.0, end.1, end.2);
                let _ = cr.set_source(&grad);
                let _ = cr.paint();
                cr.set_source_rgba(disc.0, disc.1, disc.2, 0.78);
                cr.arc(wf / 2.0, hf / 2.0, wf * 0.31, 0.0, std::f64::consts::TAU);
                let _ = cr.fill();
            }
        });
        area.queue_draw();

        if !has_cached && !state.policy().lightweight && !fav_url.is_empty() {
            let recently_failed = favicon_failed()
                .lock()
                .get(&fav_url)
                .is_some_and(|failed_at| failed_at.elapsed() < FAVICON_RETRY_AFTER);
            let should_fetch = !recently_failed && {
                let mut inflight = favicon_inflight().lock();
                inflight.len() < 64 && inflight.insert(fav_url.clone())
            };
            if should_fetch {
                let http = state.sources.http().clone();
                let ui_gen = UI_GENERATION.load(Ordering::Relaxed);
                let fav_worker = fav_url.clone();
                let spawned = crate::core::worker::spawn_work(move || {
                    let bytes = fetch_cover_bytes(&http, &fav_worker);
                    if UI_GENERATION.load(Ordering::Relaxed) != ui_gen {
                        favicon_inflight().lock().remove(&fav_worker);
                        return;
                    }
                    let Some(bytes) = bytes else {
                        favicon_inflight().lock().remove(&fav_worker);
                        mark_favicon_failed(fav_worker);
                        return;
                    };
                    let pushed = {
                        let mut guard = favicon_pending().lock();
                        if guard.len() < 64 {
                            guard.push((fav_worker.clone(), bytes));
                            true
                        } else {
                            false
                        }
                    };
                    if pushed {
                        bus::emit(UiWake::Data);
                    } else {
                        favicon_inflight().lock().remove(&fav_worker);
                    }
                });
                if !spawned {
                    favicon_inflight().lock().remove(&fav_url);
                    mark_favicon_failed(fav_url);
                }
            }
        }
    }
}
