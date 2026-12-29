use crate::application::state::{list_label, AppState};
use crate::core::models::{is_builtin_list, Page, Playlist, LIST_DEFAULT};
use crate::ui::bus::{self, UiWake};
use crate::ui::library_actions;
use crate::ui::*;
use gtk::prelude::*;
use gtk::{
    Align, ApplicationWindow, Box as GtkBox, Button, Entry, Label, Orientation, Popover,
    ScrolledWindow,
};
use pango::EllipsizeMode;
use parking_lot::Mutex as SyncMutex;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

pub(in crate::ui) fn build_list_page(state: &Arc<AppState>, window: &ApplicationWindow) -> GtkBox {
    let page = page_frame();
    page.add_css_class("lx-list-page");
    page.set_spacing(0);

    // ---- left playlist rail
    let card = GtkBox::new(Orientation::Vertical, 0);
    card.add_css_class("lx-playlist-card");
    card.set_valign(Align::Fill);
    card.set_vexpand(true);
    let card_title = Label::new(Some("我的歌单"));
    card_title.add_css_class("lx-card-title");
    card_title.set_halign(Align::Start);
    card_title.set_margin_start(12);
    card_title.set_margin_top(6);
    card_title.set_margin_bottom(6);
    let lists = GtkBox::new(Orientation::Vertical, 2);
    card.append(&card_title);
    let list_scroll = ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .vexpand(true)
        .child(&lists)
        .build();
    card.append(&list_scroll);

    let add = Button::with_label("+ 新建歌单");
    add.add_css_class("lx-playlist-new");
    add.set_size_request(-1, 34);
    add.set_margin_start(6);
    add.set_margin_end(6);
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
    right.set_margin_start(16);
    right.set_margin_end(16);
    right.set_margin_top(14);
    right.set_margin_bottom(8);

    let head = GtkBox::new(Orientation::Horizontal, 16);
    head.set_valign(Align::Center);
    let hero_art = Label::new(Some("♫"));
    hero_art.add_css_class("lx-playlist-hero-art");
    hero_art.set_size_request(64, 64);
    hero_art.set_halign(Align::Center);
    hero_art.set_valign(Align::Center);
    head.append(&hero_art);

    let head_meta = GtkBox::new(Orientation::Vertical, 8);
    head_meta.set_hexpand(true);
    let title_line = GtkBox::new(Orientation::Horizontal, 12);
    let title = Label::new(Some("我喜欢的音乐"));
    title.add_css_class("lx-list-title");
    title.set_ellipsize(EllipsizeMode::End);
    title.set_xalign(0.0);
    title.set_max_width_chars(1);
    title.set_hexpand(true);
    title.set_valign(Align::End);
    let count = Label::new(None);
    count.add_css_class("lx-page-count");
    count.set_margin_bottom(3);
    count.set_valign(Align::End);
    title_line.append(&title);
    title_line.append(&count);
    head_meta.append(&title_line);

    let action_bar = gtk::FlowBox::new();
    action_bar.add_css_class("lx-list-actions");
    action_bar.set_selection_mode(gtk::SelectionMode::None);
    // With a minimum of one, GTK 4.14 gives a start-aligned FlowBox
    // only its widest button's width, even when the full row fits.
    action_bar.set_min_children_per_line(2);
    action_bar.set_max_children_per_line(6);
    action_bar.set_column_spacing(8);
    action_bar.set_row_spacing(6);
    action_bar.set_halign(Align::Start);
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
    action_bar.append(&play_all);

    let import_btn = Button::with_label("导入歌曲");
    import_btn.add_css_class("lx-pill-white");
    let state_i = state.clone();
    let win = window.clone();
    import_btn.connect_clicked(move |_| {
        pick_local_files(&win, state_i.clone());
    });
    action_bar.append(&import_btn);
    let folder = Button::with_label("导入文件夹");
    folder.add_css_class("lx-import-folder");
    folder.set_tooltip_text(Some("导入文件夹（含子文件夹）"));
    folder.add_css_class("lx-pill-white");
    let state_dir = state.clone();
    let win = window.downgrade();
    folder.connect_clicked(move |_| {
        if let Some(window) = win.upgrade() {
            pick_local_dir(&window, state_dir.clone());
        }
    });
    action_bar.append(&folder);
    let update = Button::with_label("更新文件夹");
    update.add_css_class("lx-pill-white");
    let win = window.downgrade();
    let state_update = state.clone();
    update.connect_clicked(move |_| {
        use crate::application::commands::folders;
        if let Some(window) = win.upgrade() {
            crate::ui::tools::show(
                &window,
                &state_update,
                folders::view(folders::Request::Manage),
            );
        }
    });
    let update_cell = gtk::FlowBoxChild::new();
    update_cell.set_child(Some(&update));
    update_cell.set_visible(false);
    action_bar.append(&update_cell);

    let filter_btn = Button::with_label("筛选");
    filter_btn.add_css_class("lx-pill-white");
    action_bar.append(&filter_btn);

    let batch = Button::with_label("批量");
    batch.add_css_class("lx-pill-white");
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
    action_bar.append(&batch);
    head_meta.append(&action_bar);
    head.append(&head_meta);

    right.append(&head);
    let query = Rc::new(RefCell::new(String::new()));
    let query_page = Rc::new(Cell::new(1u32));
    let last_list_page = Rc::new(RefCell::new((String::new(), String::new(), 1u32, 0u64)));
    let search_row = GtkBox::new(Orientation::Horizontal, 6);
    search_row.set_margin_top(12);
    search_row.set_visible(false);
    let search = Entry::new();
    search.set_widget_name("playlist-search");
    search.add_css_class("lx-inline-search");
    search.set_placeholder_text(Some("在此歌单查找歌名、歌手、专辑，按回车搜索"));
    search.set_max_length(256);
    search.set_hexpand(true);
    let clear_search = Button::with_label("清除");
    let search_prev = Button::with_label("上一页");
    let search_next = Button::with_label("下一页");
    for button in [&clear_search, &search_prev, &search_next] {
        button.add_css_class("lx-pill-white");
        button.set_valign(Align::Center);
    }
    search_prev.set_visible(false);
    search_next.set_visible(false);
    search_prev.set_sensitive(false);
    search_next.set_sensitive(false);
    {
        let search_row_f = search_row.clone();
        let search_f = search.downgrade();
        filter_btn.connect_clicked(move |_| {
            let show = !search_row_f.is_visible();
            search_row_f.set_visible(show);
            if show {
                if let Some(entry) = search_f.upgrade() {
                    entry.grab_focus();
                }
            }
        });
    }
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
    let search_row_k = search_row.clone();
    keys.connect_key_pressed(move |_, key, _, modifiers| {
        if key == gdk4::Key::f && modifiers.contains(gdk4::ModifierType::CONTROL_MASK) {
            search_row_k.set_visible(true);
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
    let empty = components::page_state::PageState::new("audio-x-generic-symbolic");
    empty.show("正在读取歌单", "稍候即可浏览曲库中的音乐");
    let overlay = gtk::Overlay::new();
    overlay.set_vexpand(true);
    overlay.set_child(Some(&scroll));
    overlay.add_overlay(&empty.widget);
    right.append(&overlay);

    let body = components::library_split::build(&card, &right);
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
    type ListPending = (
        FetchResult<Vec<(Playlist, usize)>>,
        String,
        FetchResult<crate::core::models::MusicPage>,
        u64,
        String,
        u32,
    );
    let list_gen = Arc::new(AtomicU64::new(0));
    let list_pending: crate::ui::FetchSlot<ListPending> = Arc::new(SyncMutex::new(None));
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
                    count_c.set_text("读取失败");
                    state_l.toast(format!("读取音乐库失败: {error}；按回车重试"));
                    empty.show("音乐库读取失败", "按回车或点击顶栏刷新重试。");
                    search_prev.set_sensitive(query_page.get() > 1);
                    return;
                }
            };
            let current_name = all
                .iter()
                .find(|(list, _)| list.id == current_list_id)
                .filter(|(list, _)| !is_builtin_list(&list.id))
                .map(|(list, _)| list.name.clone())
                .unwrap_or_else(|| list_label(&current_list_id).into());
            let sidebar_changed = *last_sidebar_lists_c.borrow() != all;
            if sidebar_changed {
                while let Some(c) = lists_c.first_child() {
                    lists_c.remove(&c);
                }
                for (list, songs_count) in &all {
                    let name = if is_builtin_list(&list.id) {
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
                            let _ = crate::ui::spawn_action(state_p.clone(), true, move || {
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
                    if !is_builtin_list(&list.id) {
                        attach_list_menu(&btn, state_l.clone(), list.id.clone(), list.name.clone());
                    }
                    lists_c.append(&btn);
                }
                *last_sidebar_lists_c.borrow_mut() = all;
            } else {
                mark_active_list(&lists_c, &current_list_id);
            }
            update_cell.set_visible(current_list_id == LIST_LOCAL);
            title_c.set_text(&current_name);
            play_all.set_sensitive(!musics.songs.is_empty());
            if musics.songs.is_empty() {
                if requested_query.is_empty() && current_list_id == LIST_LOCAL {
                    empty.show(
                        "还没有本地歌曲",
                        "点击上方「导入歌曲」或「导入文件夹」，文件夹会连同子目录一起扫描。",
                    );
                } else if requested_query.is_empty() {
                    empty.show(
                        "歌单里还没有音乐",
                        "导入本地音乐，或从搜索结果中添加喜欢的歌曲。",
                    );
                } else {
                    empty.show(
                        "没有找到匹配歌曲",
                        "试试其他关键词，或清除筛选查看完整歌单。",
                    );
                }
            } else {
                empty.hide();
            }
            let show_pager = requested_page > 1 || musics.has_more;
            search_prev.set_visible(show_pager);
            search_next.set_visible(show_pager);
            search_prev.set_sensitive(requested_page > 1);
            search_next.set_sensitive(musics.has_more);
            count_c.set_text(&if requested_query.is_empty() {
                format!("共 {} 首", musics.songs.len())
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
        play_all.set_sensitive(false);
        empty.show("正在读取歌单", "稍候即可浏览曲库中的音乐");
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
            (
                Err("后台任务繁忙，请稍后重试".into()),
                id.clone(),
                Err("后台任务繁忙，请稍后重试".into()),
                revision,
                requested_query.clone(),
                requested_page,
            ),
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
pub(in crate::ui) fn playlist_table_head() -> GtkBox {
    let head = music_table_head(RowStyle::PLAYLIST);
    head.set_margin_top(16);
    head.set_margin_bottom(8);
    head
}

/// Marks the card row matching `active_id` as selected.
pub(in crate::ui) fn mark_active_list(lists: &GtkBox, active_id: &str) {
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
pub(in crate::ui) fn attach_list_menu(
    btn: &Button,
    state: Arc<AppState>,
    id: String,
    name: String,
) {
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
    pop.connect_closed(|pop| {
        if pop.parent().is_some() {
            pop.unparent();
        }
    });
    let pop_unrealize = pop.downgrade();
    btn.connect_unrealize(move |_| {
        if let Some(pop) = pop_unrealize.upgrade() {
            pop.popdown();
            if pop.parent().is_some() {
                pop.unparent();
            }
        }
    });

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
    let anchor = btn.downgrade();
    let pop_g = pop;
    gesture.connect_pressed(move |_, _, x, y| {
        let Some(anchor) = anchor.upgrade() else {
            return;
        };
        if pop_g.parent().is_none() {
            pop_g.set_parent(&anchor);
        }
        pop_g.set_pointing_to(Some(&gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        pop_g.popup();
    });
    btn.add_controller(gesture);
}
