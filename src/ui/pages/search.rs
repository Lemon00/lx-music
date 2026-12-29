use crate::application::state::AppState;
use crate::core::models::{MusicInfo, OnlineSongList, Page, SearchType, LIST_DEFAULT};
use crate::ui::bus::{self, UiWake};
use crate::ui::*;
use gtk::prelude::*;
use gtk::{
    Align, Box as GtkBox, Button, Label, MenuButton, Orientation, PolicyType, Popover,
    ScrolledWindow, Stack,
};
use pango::EllipsizeMode;
use parking_lot::Mutex as SyncMutex;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

pub(in crate::ui) fn build_search_page(state: &Arc<AppState>) -> GtkBox {
    let page = page_shell();
    page.set_spacing(0);

    // Title · result count · platform segmented control, all on one line.
    let head = GtkBox::new(Orientation::Horizontal, 0);
    head.set_margin_bottom(20);
    head.set_valign(Align::Center);

    let title = Label::new(Some("搜索音乐"));
    title.add_css_class("lx-page-title");
    title.set_ellipsize(EllipsizeMode::End);
    title.set_max_width_chars(22);
    title.set_valign(Align::End);
    let status = Label::new(Some("输入关键词开始搜索"));
    status.add_css_class("lx-page-count");
    status.set_margin_start(12);
    status.set_margin_bottom(3);
    status.set_valign(Align::End);
    status.set_ellipsize(EllipsizeMode::End);
    status.set_max_width_chars(1);
    status.set_hexpand(true);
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
    let filters = GtkBox::new(Orientation::Horizontal, 10);
    filters.set_margin_bottom(12);
    filters.append(&kinds);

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

    let filter_gap = GtkBox::new(Orientation::Horizontal, 0);
    filter_gap.set_hexpand(true);
    filters.append(&filter_gap);
    filters.append(&segmented);
    page.append(&head);
    page.append(&filters);
    let hint = GtkBox::new(Orientation::Horizontal, 0);
    hint.append(&super::playback_hint(state));
    page.append(&hint);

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
    let empty = components::page_state::PageState::new("system-search-symbolic");
    let overlay = gtk::Overlay::new();
    overlay.set_vexpand(true);
    overlay.set_child(Some(&results));
    overlay.add_overlay(&empty.widget);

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
        hint.set_visible(*state_r.navigation.search_source.lock() != "local");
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
            &empty,
        );
    });
    MAIN_UI.with(|slot| {
        if let Some(ui) = slot.borrow().as_ref() {
            *ui.search_refresh.borrow_mut() = Some(refresh.clone());
        }
    });
    refresh();

    page.append(&overlay);
    page.append(&pager);
    page
}

/// Rebuilds the pagination strip: ‹ 1 2 3 4 ›, five numbers around the active page.
pub(in crate::ui) fn rebuild_search_pager(
    pager: &GtkBox,
    state: &Arc<AppState>,
    pages: u32,
    page: u32,
) {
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
pub(in crate::ui) fn song_table_head() -> GtkBox {
    music_table_head(RowStyle::WIDE)
}

pub(in crate::ui) fn head_cell(text: &str, width: i32) -> GtkBox {
    let label = Label::new(Some(text));
    label.add_css_class("lx-col-head");
    cell_wrap(&label, width)
}

pub(in crate::ui) fn cell_wrap<T: IsA<gtk::Widget>>(child: &T, width: i32) -> GtkBox {
    let cell = GtkBox::new(Orientation::Horizontal, 0);
    cell.set_size_request(width, -1);
    cell.append(child);
    cell
}

pub(in crate::ui) enum SearchPayload {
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

#[allow(clippy::too_many_arguments)]
pub(in crate::ui) fn refresh_search_view(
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
    empty: &components::page_state::PageState,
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
                        empty.show("歌单搜索失败", "请切换平台或调整关键词后重试。");
                        return;
                    }
                };
                rebuild_search_pager(pager, state, 0, 1);
                if results.visible_child_name().as_deref() != Some("songlists") {
                    results.set_visible_child_name("songlists");
                }
                if lists.is_empty() {
                    empty.show("没有找到匹配的歌单", "换个关键词，或试试其他音乐平台。");
                    status.set_text(
                        "没有歌单结果。可切换平台或检查网络；也可在设置中配置 HTTP 源扩展搜索。",
                    );
                } else {
                    empty.hide();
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
                        state,
                        store,
                        songs,
                        list_id,
                        Arc::from([]),
                        LIST_DEFAULT,
                    );
                    rebuild_search_pager(pager, state, pages, page);
                    let tip = if let Some(err) = err {
                        format!("搜索失败（{source}）：{err}")
                    } else {
                        format!("没有搜索结果（{source}）")
                    };
                    status.set_text(&tip);
                    empty.show(&tip, "换个关键词，或切换音乐平台后重试。");
                } else {
                    empty.hide();
                    let next = state.player.stash_and_slim(&list);
                    if total > 0 {
                        status.set_text(&format!("找到 {total} 首单曲"));
                    } else {
                        status.set_text(&format!("找到 {} 首单曲", list.len()));
                    }
                    set_virtual_music_list(state, store, songs, list_id, next, LIST_DEFAULT);
                    rebuild_search_pager(pager, state, pages, page);
                }
            }
        }
        // Fall through: a newer keyword/nonce may already be waiting.
    }

    if keyword.is_empty() {
        *last_key.borrow_mut() = None;
        let _ = gen.fetch_add(1, Ordering::Relaxed);
        let _ = pending.lock().take();
        set_virtual_music_list(state, store, songs, list_id, Arc::from([]), LIST_DEFAULT);
        set_online_songlists(songlist_store, songlist_items, Arc::from([]));
        if results.visible_child_name().as_deref() != Some("music") {
            results.set_visible_child_name("music");
        }
        status.set_text("输入关键词开始搜索");
        empty.show(
            "发现下一首喜欢的音乐",
            "在顶栏输入歌名、歌手或专辑，按 Enter 开始搜索。",
        );
        rebuild_search_pager(pager, state, 0, 1);
        return;
    }
    if *last_key.borrow() == Some(key.clone()) {
        return;
    }
    *last_key.borrow_mut() = Some(key);
    let my_gen = gen.fetch_add(1, Ordering::Relaxed) + 1;
    // Drop previous hits immediately so a same-length new search cannot leave stale rows.
    set_virtual_music_list(state, store, songs, list_id, Arc::from([]), LIST_DEFAULT);
    set_online_songlists(songlist_store, songlist_items, Arc::from([]));
    if search_type == SearchType::SongList {
        if results.visible_child_name().as_deref() != Some("songlists") {
            results.set_visible_child_name("songlists");
        }
    } else if results.visible_child_name().as_deref() != Some("music") {
        results.set_visible_child_name("music");
    }
    status.set_text("搜索中…");
    empty.show("正在搜索", "正在获取当前平台的搜索结果…");
    let state_w = state.clone();
    spawn_fetch(
        "lx-search",
        gen,
        my_gen,
        pending,
        UiWake::Search,
        if search_type == SearchType::SongList {
            SearchPayload::SongLists(Err("后台任务繁忙，请稍后重试".into()))
        } else {
            SearchPayload::Music {
                list: Vec::new(),
                err: Some("后台任务繁忙，请稍后重试".into()),
                source: source.clone(),
                total: 0,
                page,
                pages: 0,
            }
        },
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
