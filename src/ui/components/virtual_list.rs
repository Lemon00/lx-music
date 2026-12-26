use crate::application::state::AppState;
use crate::core::models::{MusicInfo, OnlineSongList, Page, Source};
use crate::ui::theme;
use crate::ui::*;
use gtk::prelude::*;
use gtk::{
    Align, Box as GtkBox, Button, GridView, Label, ListItem, ListView, NoSelection, Orientation,
    SignalListItemFactory, StringObject,
};
use pango::EllipsizeMode;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

pub(in crate::ui) type VirtualMusicView = (
    ListView,
    gio::ListStore,
    Rc<RefCell<Arc<[MusicInfo]>>>,
    Rc<RefCell<String>>,
);

/// A reusable virtualized music list. Only rows near the viewport allocate GTK
/// widgets; the backing `Arc` keeps one shared copy of the song metadata.
pub(in crate::ui) fn virtual_music_view(state: &Arc<AppState>) -> VirtualMusicView {
    virtual_music_view_styled(state, RowStyle::WIDE)
}

pub(in crate::ui) fn virtual_music_view_styled(
    state: &Arc<AppState>,
    style: RowStyle,
) -> VirtualMusicView {
    let view = ListView::default();
    view.add_css_class("lx-music-list");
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

pub(in crate::ui) fn play_all_from_virtual(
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

pub(in crate::ui) fn make_play_all_button(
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

pub(in crate::ui) fn reset_index_store(store: &gio::ListStore, new_n: u32) {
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

pub(in crate::ui) fn refresh_music_list_store(store: &gio::ListStore) {
    let n = store.n_items();
    if n > 0 {
        store.items_changed(0, n, n);
    }
}

pub(in crate::ui) fn set_virtual_music_list(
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

pub(in crate::ui) fn set_online_songlists(
    store: &gio::ListStore,
    items: &Rc<RefCell<Arc<[OnlineSongList]>>>,
    next: Arc<[OnlineSongList]>,
) -> usize {
    let count = next.len();
    *items.borrow_mut() = next;
    reset_index_store(store, count as u32);
    count
}

pub(in crate::ui) fn bind_songlist_labels(
    root: &impl glib::object::IsA<gtk::Widget>,
    item: &OnlineSongList,
) {
    if let Some(title) = named_widget::<Label>(root, "title") {
        title.set_text(&item.name);
        title.set_tooltip_text(Some(&item.name));
    }
    if let Some(sub) = named_widget::<Label>(root, "sub") {
        let sub_text = if item.total > 0 {
            format!("共 {} 首 · {}", item.total, item.author)
        } else if item.author.is_empty() {
            String::from("歌单")
        } else {
            item.author.clone()
        };
        let text = format!("{} · {sub_text}", item.source.short());
        sub.set_text(&text);
        sub.set_tooltip_text(Some(&text));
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

pub(in crate::ui) fn virtual_songlist_grid(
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

/// Measure the first row relative to the content, independent of scroll position.
/// The header and both caption lines grow with the user's font size.
pub(in crate::ui) fn size_songlist_covers(flow: &gtk::FlowBox, height: f64) {
    let Some(first) = flow.first_child() else {
        return;
    };
    let Some(cover) = named_widget::<gtk::DrawingArea>(&first, "playlist-cover") else {
        return;
    };
    let Some(bounds) = flow
        .parent()
        .and_then(|parent| flow.compute_bounds(&parent))
    else {
        return;
    };
    let overhead = first.measure(Orientation::Vertical, -1).0 - cover.content_height();
    let size = (height as i32 - bounds.y().ceil() as i32 - overhead).clamp(64, 165);
    let mut child = flow.first_child();
    while let Some(tile) = child {
        child = tile.next_sibling();
        if let Some(badge) = named_widget::<Label>(&tile, "badge") {
            if badge.is_visible() {
                badge.set_opacity(if badge.measure(Orientation::Horizontal, -1).1 <= size {
                    1.0
                } else {
                    0.0
                });
            }
        }
        if let Some(area) = named_widget::<gtk::DrawingArea>(&tile, "playlist-cover") {
            if area.content_width() != size {
                area.set_content_width(size);
                area.set_content_height(size);
                area.set_size_request(size, size);
            }
        }
    }
}

pub(in crate::ui) fn render_songlist_tiles(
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
        card.set_halign(Align::Center);
        card.set_valign(Align::Start);

        let cover = CoverView::new(165, 10);
        cover.widget().set_widget_name("playlist-cover");
        let cover_wrap = GtkBox::new(Orientation::Vertical, 0);
        cover_wrap.add_css_class("lx-tile-cover-wrap");
        cover_wrap.append(cover.widget());
        let badge = Label::new(None);
        badge.set_widget_name("badge");
        badge.add_css_class("lx-tile-badge");
        badge.set_halign(Align::Start);
        badge.set_valign(Align::Start);
        badge.set_margin_start(8);
        badge.set_margin_top(8);
        let play_badge = GtkBox::new(Orientation::Horizontal, 0);
        play_badge.add_css_class("lx-tile-play-badge");
        play_badge.set_halign(Align::End);
        play_badge.set_valign(Align::End);
        play_badge.set_margin_end(8);
        play_badge.set_margin_bottom(8);
        play_badge.set_can_target(false);
        let play_icon = gtk::Image::from_icon_name("media-playback-start-symbolic");
        play_icon.set_pixel_size(15);
        play_icon.set_halign(Align::Center);
        play_icon.set_valign(Align::Center);
        play_icon.set_hexpand(true);
        play_icon.set_vexpand(true);
        play_badge.append(&play_icon);
        let overlay = gtk::Overlay::new();
        overlay.set_halign(Align::Center);
        if !item.play_count.is_empty() {
            overlay.set_tooltip_text(Some(&format!("播放量 {}", item.play_count)));
        }
        overlay.set_child(Some(&cover_wrap));
        overlay.add_overlay(&badge);
        overlay.add_overlay(&play_badge);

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

pub(in crate::ui) fn songlist_status_text(source: Source, count: usize) -> String {
    if count == 0 {
        "暂无歌单数据，请稍后重试或切换平台。".into()
    } else {
        format!("{} · {count} 个歌单", source.short())
    }
}

pub(in crate::ui) fn discovery_sources(_state: &Arc<AppState>) -> Vec<Source> {
    Source::all_online().to_vec()
}
