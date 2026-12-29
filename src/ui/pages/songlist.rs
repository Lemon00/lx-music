use crate::application::state::AppState;
use crate::core::models::{MusicInfo, OnlineSongList, Page, SongListTag, SongListTags, Source};
use crate::ui::bus::{self, UiWake};
use crate::ui::*;
use gtk::prelude::*;
use gtk::{
    Align, Box as GtkBox, Button, Label, MenuButton, Orientation, PolicyType, Popover,
    ScrolledWindow, Stack, ToggleButton,
};
use parking_lot::Mutex as SyncMutex;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

pub(in crate::ui) fn build_songlist_page(state: &Arc<AppState>) -> GtkBox {
    let page = page_shell();
    let heading = GtkBox::new(Orientation::Horizontal, 12);
    heading.add_css_class("lx-songlist-heading");
    let page_title = Label::new(Some("歌单精选"));
    page_title.add_css_class("lx-page-title");
    page_title.set_halign(Align::Start);
    page_title.set_hexpand(true);
    heading.append(&page_title);
    page.append(&heading);
    page.append(&super::playback_hint(state));
    let source_bar = GtkBox::new(Orientation::Horizontal, 0);
    source_bar.add_css_class("lx-segmented");
    source_bar.add_css_class("lx-source-selector");
    let source_buttons = Rc::new(RefCell::new(Vec::<(Source, ToggleButton)>::new()));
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
        btn.set_tooltip_text(Some(&format!("浏览{}歌单", src.short())));
        source_buttons.borrow_mut().push((src, btn.clone()));
        source_bar.append(&btn);
    }
    heading.append(&source_bar);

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

    page.append(&tag_bar);

    let list_header = GtkBox::new(Orientation::Horizontal, 8);
    let list_title = Label::new(Some("浏览歌单"));
    list_title.add_css_class("lx-section-title");
    list_header.append(&list_title);
    let list_status = Label::new(Some("加载分类与歌单…"));
    let discovery_state = components::page_state::PageState::new("view-grid-symbolic");
    discovery_state.show(
        "正在发现精选歌单",
        "选择音乐平台和分类，找到适合此刻的音乐。",
    );
    list_status.add_css_class("lx-page-count");
    list_status.set_margin_start(8);
    list_status.set_ellipsize(pango::EllipsizeMode::End);
    list_status.set_max_width_chars(1);
    list_status.set_hexpand(true);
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

    // A FlowBox keeps the tiles compact without stretching their artwork.
    let featured = crate::ui::components::playlist_feature::PlaylistFeature::new(state);
    let featured_refresh = featured.clone();
    let discovery_state_refresh = discovery_state.clone();
    let flow = gtk::FlowBox::new();
    flow.set_max_children_per_line(5);
    flow.set_min_children_per_line(1);
    flow.set_selection_mode(gtk::SelectionMode::None);
    flow.set_column_spacing(12);
    flow.set_row_spacing(12);
    flow.set_valign(Align::Start);
    flow.set_halign(Align::Fill);
    let state_g = state.clone();
    let flow_c = flow.clone();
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
    type GridPending = (
        (String, String, String, u64),
        Source,
        FetchResult<Vec<OnlineSongList>>,
    );
    let grid_gen = Arc::new(AtomicU64::new(0));
    let grid_pending: crate::ui::FetchSlot<GridPending> = Arc::new(SyncMutex::new(None));
    let tags_gen = Arc::new(AtomicU64::new(0));
    let tags_pending: crate::ui::FetchSlot<(String, FetchResult<SongListTags>)> =
        Arc::new(SyncMutex::new(None));

    let select_tag: Rc<dyn Fn(String)> = Rc::new({
        let state = state.clone();
        move |id: String| {
            *state.navigation.songlist_tag_id.lock() = id;
            bus::emit(UiWake::Data);
        }
    });

    type RebuildTagUi = Rc<dyn Fn(&SongListTags, &str)>;
    let rebuild_tag_ui: RebuildTagUi = Rc::new({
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
                (
                    current.clone(),
                    Source::from_id(&current.0),
                    Err("后台任务繁忙，请稍后重试".into()),
                ),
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
                (source_id.clone(), Err("后台任务繁忙，请稍后重试".into())),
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
            // The provider is part of every request key; tags from another source
            // must disappear immediately, including while the new request loads.
            for (source, button) in source_buttons.borrow().iter() {
                let active = source.id() == source_id;
                if button.is_active() != active {
                    button.set_active(active);
                }
            }
            if last_tag_ui.borrow().0 != source_id {
                rebuild_tag_ui(
                    &SongListTags {
                        hot: vec![],
                        groups: vec![],
                    },
                    "",
                );
                *last_tag_ui.borrow_mut() = (source_id.clone(), String::new());
            }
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
                        discovery_state_refresh
                            .show("歌单加载失败", "请切换音乐平台，或点击刷新重试。");
                        return;
                    }
                };
                let count = lists.len();
                if count == 0 {
                    discovery_state_refresh.show("这个分类还没有歌单", "试试其他分类或音乐平台。");
                } else {
                    discovery_state_refresh.hide();
                }
                featured_refresh.set(lists.first());
                render_songlist_tiles(
                    &flow_c,
                    &state_g,
                    lists.get(1..).unwrap_or(&[]),
                    Page::SongList,
                );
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
                featured_refresh.set(None);
                render_songlist_tiles(&flow_c, &state_g, &[], Page::SongList);
                if *requested_songlist.borrow() != Some(current.clone()) {
                    discovery_state_refresh.show("正在发现精选歌单", "正在获取当前分类的歌单…");
                    *requested_songlist.borrow_mut() = Some(current);
                    fetch_songlists();
                }
            }
        }
    });
    let discovery = GtkBox::new(Orientation::Vertical, 10);
    discovery.append(&featured.widget);
    discovery.append(&list_header);
    discovery.append(&discovery_state.widget);
    discovery.append(&flow);
    let scroll = ScrolledWindow::builder()
        .hscrollbar_policy(PolicyType::Never)
        .vexpand(true)
        .child(&discovery)
        .build();
    scroll.set_hexpand(true);
    let weak_flow = flow.downgrade();
    scroll.vadjustment().connect_page_size_notify(move |adj| {
        featured.adapt_to_height(adj.page_size());
        if let Some(flow) = weak_flow.upgrade() {
            size_songlist_covers(&flow, adj.page_size());
        }
    });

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
    type LastDetail = Rc<RefCell<Option<(Option<(Source, String)>, u64, u32)>>>;
    let last_detail: LastDetail = Rc::new(RefCell::new(None));
    let last_detail_back = last_detail.clone();
    let detail_gen = Arc::new(AtomicU64::new(0));
    let detail_gen_back = detail_gen.clone();
    let detail_pending: crate::ui::FetchSlot<(
        String,
        String,
        FetchResult<crate::core::models::MusicPage>,
    )> = Arc::new(SyncMutex::new(None));
    let detail_pending_back = detail_pending.clone();
    let cache = Rc::new(RefCell::new(Arc::new(
        crate::source::detail::DetailCache::default(),
    )));
    let loaded = Rc::new(RefCell::new(crate::source::detail::LoadedPages::default()));
    let cache_back = cache.clone();
    let loaded_back = loaded.clone();

    back.connect_clicked(move |_| {
        // Cancel in-flight detail load and drop stale tracks so the next open is clean.
        let _ = detail_gen_back.fetch_add(1, Ordering::Relaxed);
        let _ = detail_pending_back.lock().take();
        *last_detail_back.borrow_mut() = None;
        *cache_back.borrow_mut() = Default::default();
        *loaded_back.borrow_mut() = Default::default();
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
    detail_status.set_ellipsize(pango::EllipsizeMode::End);
    detail_status.set_max_width_chars(1);
    detail_header.append(&detail_status);
    let detail_play = make_play_all_button(
        state.clone(),
        detail_songs.clone(),
        detail_list_id.clone(),
        detail_store.clone(),
    );
    detail_play.set_label("播放当前页");
    detail_header.append(&detail_play);
    let more = Button::with_label("继续加载");
    more.add_css_class("lx-pill-white");
    more.set_tooltip_text(Some("保留当前页，最多追加至 5 页 / 500 首，不预取音频"));
    let play_loaded = Button::with_label("播放已加载");
    play_loaded.add_css_class("lx-pill-white");
    detail_header.append(&play_loaded);
    {
        let loaded = loaded.clone();
        let state = state.clone();
        play_loaded.connect_clicked(move |_| {
            let songs = loaded.borrow().songs();
            if !songs.is_empty() {
                state.play_from_list("online_loaded", songs, 0);
            }
        });
    }
    let detail_pager = GtkBox::new(Orientation::Horizontal, 8);
    detail_pager.set_halign(Align::Center);
    let previous = Button::with_label("上一页");
    let next_page = Button::with_label("下一页");
    let page_label = Label::new(Some("第 1 页 · 每页最多 100 首"));
    page_label.add_css_class("lx-page-count");
    for (button, forward) in [(&previous, false), (&next_page, true)] {
        button.add_css_class("lx-pill-white");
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
    retry.add_css_class("lx-pill-white");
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
    detail_pager.append(&more);
    let extra: crate::ui::FetchSlot<(u32, FetchResult<crate::core::models::MusicPage>)> =
        Arc::new(SyncMutex::new(None));
    {
        let loaded = loaded.clone();
        let state = state.clone();
        let generation = detail_gen.clone();
        let slot = extra.clone();
        let cache = cache.clone();
        let label = detail_status.clone();
        more.connect_clicked(move |button| {
            let Some(page) = loaded.borrow().next() else {
                return;
            };
            let Some(list) = state.navigation.selected_songlist.lock().clone() else {
                return;
            };
            button.set_sensitive(false);
            label.set_text(&format!("正在追加第 {page} 页…"));
            let sources = state.sources.clone();
            let cache = cache.borrow().clone();
            let id = generation.fetch_add(1, Ordering::Relaxed) + 1;
            spawn_fetch(
                "lx-songlist-append",
                &generation,
                id,
                &slot,
                UiWake::Data,
                (page, Err("后台任务繁忙".into())),
                move || {
                    (
                        page,
                        sources
                            .detail_page(&list, page, &cache)
                            .map_err(|_| "追加失败，请重试".to_string()),
                    )
                },
            );
        });
    }

    let detail_scroll = ScrolledWindow::builder()
        .vexpand(true)
        .hscrollbar_policy(PolicyType::Never)
        .child(&detail)
        .build();
    detail_scroll.set_hexpand(true);
    let detail_state = components::page_state::PageState::new("audio-x-generic-symbolic");
    let detail_overlay = gtk::Overlay::new();
    detail_overlay.set_vexpand(true);
    detail_overlay.set_child(Some(&detail_scroll));
    detail_overlay.add_overlay(&detail_state.widget);

    let body = Stack::new();
    body.set_vexpand(true);
    body.set_hexpand(true);
    let list_box = GtkBox::new(Orientation::Vertical, 8);
    list_box.append(&scroll);
    body.add_named(&list_box, Some("list"));
    let detail_box = GtkBox::new(Orientation::Vertical, 8);
    detail_box.append(&detail_header);
    let detail_heading = GtkBox::new(Orientation::Horizontal, 20);
    detail_heading.add_css_class("lx-detail-heading");
    let detail_cover = CoverView::new(108, 12);
    detail_heading.append(detail_cover.widget());
    let detail_meta = GtkBox::new(Orientation::Vertical, 8);
    detail_meta.set_valign(Align::Center);
    detail_meta.set_hexpand(true);
    let detail_source = Label::new(None);
    detail_source.add_css_class("lx-badge");
    detail_source.set_halign(Align::Start);
    let detail_name = Label::new(None);
    detail_name.add_css_class("lx-list-title");
    detail_name.set_xalign(0.0);
    detail_name.set_ellipsize(pango::EllipsizeMode::End);
    detail_name.set_max_width_chars(1);
    let detail_author = Label::new(None);
    detail_author.add_css_class("lx-sub");
    detail_author.set_xalign(0.0);
    detail_author.set_ellipsize(pango::EllipsizeMode::End);
    detail_author.set_max_width_chars(1);
    detail_meta.append(&detail_source);
    detail_meta.append(&detail_name);
    detail_meta.append(&detail_author);
    detail_heading.append(&detail_meta);
    detail_box.append(&detail_heading);
    detail_box.append(&music_table_head(RowStyle::WIDE));
    detail_box.append(&detail_overlay);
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
        heading.set_visible(!on_detail);
        tag_bar.set_visible(!on_detail);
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
            extra.lock().take();
            if !last_detail_c
                .borrow()
                .as_ref()
                .is_some_and(|last| last.0 == current.0 && last.1 == current.1)
            {
                *cache.borrow_mut() = Default::default();
            }
        }
        let sync_loaded = |pages: &crate::source::detail::LoadedPages| {
            let count = pages.count();
            more.set_sensitive(pages.next().is_some());
            play_loaded.set_sensitive(count > 0);
            play_loaded.set_label(&format!("播放已加载 ({count})"));
        };
        if let Some((number, result)) = take_if_current(&extra, &detail_gen) {
            let mut pages = loaded.borrow_mut();
            let result = result.and_then(|songs| {
                pages.append(number, songs).map_err(|e| {
                    // A cached duplicate/empty page cannot succeed on retry.
                    *cache.borrow_mut() = Default::default();
                    e.to_string()
                })
            });
            match result {
                Ok(()) => detail_status_c
                    .set_text(&format!("已加载 {} 首 · 表格仍显示当前页", pages.count())),
                Err(error) => detail_status_c.set_text(&error),
            }
            sync_loaded(&pages);
        }
        if let Some((_name, author, songs)) = take_if_current(&detail_pending, &detail_gen) {
            let songs = match songs {
                Ok(songs) => songs,
                Err(error) => {
                    detail_status_c.set_text(&format!("歌单加载失败: {error}"));
                    detail_state.show("歌单加载失败", "点击下方「重新加载」重试。");
                    detail_play.set_sensitive(false);
                    previous.set_sensitive(current.2 > 1);
                    retry.set_sensitive(true);
                    return;
                }
            };
            previous.set_sensitive(current.2 > 1);
            next_page.set_sensitive(songs.has_more && current.2 < 100_000);
            retry.set_sensitive(true);
            page_label.set_text(&format!("第 {} 页 · 每页最多 100 首", current.2));
            let has_more = songs.has_more;
            let songs: Arc<[MusicInfo]> = Arc::from(songs.songs);
            *loaded.borrow_mut() =
                crate::source::detail::LoadedPages::start(current.2, songs.clone(), has_more);
            sync_loaded(&loaded.borrow());
            detail_play.set_sensitive(!songs.is_empty());
            if songs.is_empty() {
                detail_state.show("本页没有可显示的歌曲", "试试上一页，或返回选择其他歌单。");
                detail_status_c.set_text("本页没有可显示的歌曲。");
            } else {
                detail_state.hide();
                detail_status_c.set_text(&format!("{} 首 · {}", songs.len(), author));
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
        *loaded.borrow_mut() = Default::default();
        more.set_sensitive(false);
        play_loaded.set_sensitive(false);
        previous.set_sensitive(false);
        next_page.set_sensitive(false);
        retry.set_sensitive(false);
        detail_play.set_sensitive(false);
        detail_state.show("正在加载歌单", "正在获取当前页的歌曲…");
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
            detail_source.set_text(&format!("{} · 歌单", list.source.short()));
            detail_name.set_text(&list.name);
            detail_name.set_tooltip_text(Some(&list.name));
            detail_author.set_text(&format!("{} · {} 首", list.author, list.total));
            detail_cover.set_seed(seed_of(&list.name));
            detail_status_c.set_text(&format!("{} · 加载中…", list.source.short()));
            let my_gen = detail_gen.fetch_add(1, Ordering::Relaxed) + 1;
            let state_w = state_d.clone();
            let cache = cache.borrow().clone();
            spawn_fetch(
                "lx-songlist-detail",
                &detail_gen,
                my_gen,
                &detail_pending,
                UiWake::Data,
                (
                    list.name.clone(),
                    list.author.clone(),
                    Err("后台任务繁忙，请稍后重试".into()),
                ),
                move || {
                    let songs = state_w
                        .sources
                        .detail_page(&list, requested_page, &cache)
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
