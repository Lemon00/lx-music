use crate::application::state::AppState;
use crate::core::models::{Board, MusicInfo, Page, Source};
use crate::ui::bus::{self, UiWake};
use crate::ui::*;
use gtk::prelude::*;
use gtk::{
    Align, Box as GtkBox, Button, Label, MenuButton, Orientation, PolicyType, Popover,
    ScrolledWindow,
};
use pango::EllipsizeMode;
use parking_lot::Mutex as SyncMutex;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

pub(in crate::ui) fn build_board_page(state: &Arc<AppState>) -> GtkBox {
    let page = page_frame();
    page.add_css_class("lx-list-page");
    page.set_spacing(0);

    // ---- left rail: official leaderboards
    let card = GtkBox::new(Orientation::Vertical, 0);
    card.add_css_class("lx-playlist-card");
    card.set_valign(Align::Fill);
    card.set_vexpand(true);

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
    board_hint.set_margin_end(14);
    board_hint.set_margin_top(8);
    board_hint.set_halign(Align::Fill);
    board_hint.set_xalign(0.0);
    board_hint.set_wrap(true);
    board_hint.set_wrap_mode(pango::WrapMode::WordChar);
    board_hint.set_max_width_chars(18);
    card.append(&board_hint);

    // ---- right column
    let right = GtkBox::new(Orientation::Vertical, 0);
    right.set_hexpand(true);
    right.set_margin_start(18);
    right.set_margin_end(18);
    right.set_margin_top(14);
    right.set_margin_bottom(8);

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

    let body = components::library_split::build(&card, &right);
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
pub(in crate::ui) fn board_badge(name: &str) -> String {
    name.chars()
        .next()
        .map(|c| c.to_string())
        .unwrap_or_default()
}

pub(in crate::ui) fn board_badge_class(index: usize) -> &'static str {
    match index % 5 {
        0 => "badge-red",
        1 => "badge-blue",
        2 => "badge-orange",
        3 => "badge-pink",
        _ => "badge-purple",
    }
}
