use crate::application::state::AppState;
use crate::core::models::{MusicInfo, Page, LIST_LOVE};
use crate::ui::library_actions;
use crate::ui::*;
use gtk::prelude::*;
use gtk::{Align, Box as GtkBox, Button, Image, Label, ListItem, Orientation};
use pango::EllipsizeMode;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

pub(in crate::ui) fn named_widget<T: glib::object::IsA<gtk::Widget>>(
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

/// Which marker the leading column shows.
#[derive(Clone, Copy, PartialEq)]
pub(in crate::ui) enum Lead {
    Number,
    Heart,
    Rank,
}

/// Shared geometry for song rows and their headings. Only the title expands.
#[derive(Clone, Copy)]
pub(in crate::ui) struct RowStyle {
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
    fn title_width(self) -> i32 {
        (self.artist_x - self.meta_x).min(200)
    }

    fn title_padding(self) -> i32 {
        if self.cover > 0 {
            self.meta_x - self.lead_w - self.cover
        } else {
            self.meta_x.saturating_sub(self.lead_w).max(8)
        }
    }

    fn artist_width(self) -> i32 {
        let end = if self.album_x > 0 {
            self.album_x
        } else {
            self.dur_x
        };
        end - self.artist_x
    }

    fn action_gap(self) -> i32 {
        self.tail_gap.saturating_sub(8).max(0)
    }

    fn action_width(self) -> i32 {
        4 * 30 + 3 * 2 + self.action_gap()
    }

    /// Search / detail lists (docs/ui-preview.html): # + title, no cover art.
    pub(in crate::ui) const WIDE: Self = Self {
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
    pub(in crate::ui) const PLAYLIST: Self = Self {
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
    pub(in crate::ui) const BOARD: Self = Self {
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

pub(in crate::ui) fn music_table_head(style: RowStyle) -> GtkBox {
    let head = GtkBox::new(Orientation::Horizontal, 0);
    head.add_css_class("lx-table-head");
    head.add_css_class("lx-music-table-head");
    head.set_hexpand(true);

    let (lead, marker) = column_label(style.lead_w, "lx-col-head");
    marker.set_margin_start(style.lead_pad);
    marker.set_margin_end(0);
    marker.set_text(if style.lead == Lead::Heart { "" } else { "#" });
    head.append(&lead);
    if style.cover > 0 {
        head.append(&GtkBox::builder().width_request(style.cover).build());
    }

    let (title, label) = column_label(style.title_width(), "lx-col-head");
    label.set_text("歌曲名称");
    label.add_css_class("lx-head-title");
    title.set_margin_start(style.title_padding());
    title.set_margin_end(12);
    title.set_hexpand(true);
    head.append(&title);

    let (artist, label) = column_label(style.artist_width(), "lx-col-head");
    label.set_text("歌手");
    label.add_css_class("lx-head-artist");
    head.append(&artist);
    if style.album_x > 0 {
        let (album, label) = column_label(style.dur_x - style.album_x, "lx-col-head");
        label.set_text("专辑");
        label.add_css_class("lx-head-album");
        head.append(&album);
    }

    let (duration, label) = column_label(style.dl_x - style.dur_x, "lx-col-head");
    label.set_text("时长");
    label.add_css_class("lx-head-dur");
    head.append(&duration);
    let (actions, label) = column_label(style.action_width(), "lx-col-head");
    label.set_text("操作");
    actions.set_margin_end(style.tail_pad);
    head.append(&actions);
    head
}

/// Builds one row for the given list style.
pub(in crate::ui) fn setup_music_row(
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
    lead_cell.set_hexpand(false);
    let lead_label = Label::new(None);
    lead_label.set_margin_start(style.lead_pad);
    lead_label.set_valign(Align::Center);
    lead_label.set_xalign(0.0);
    lead_label.set_ellipsize(EllipsizeMode::End);
    lead_label.set_max_width_chars(1);
    lead_label.set_hexpand(true);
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
    meta.set_size_request(style.title_width(), -1);
    meta.set_hexpand(true);
    meta.set_margin_start(style.title_padding());
    meta.set_margin_end(12);
    meta.set_valign(Align::Center);
    let title_row = GtkBox::new(Orientation::Horizontal, 6);
    title_row.set_halign(Align::Fill);
    let title = Label::new(None);
    title.add_css_class("lx-row-title");
    title.set_xalign(0.0);
    title.set_ellipsize(EllipsizeMode::End);
    title.set_max_width_chars(1);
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
    sub.set_max_width_chars(1);
    sub.set_visible(style.cover > 0);
    if style.cover > 0 {
        meta.append(&sub);
    }
    row.append(&meta);

    // Singer column (and album when the style has one).
    let (artist_cell, artist) = column_label(style.artist_width(), "lx-row-artist");
    row.append(&artist_cell);
    let album = if style.album_x > 0 {
        let (cell, label) = column_label(style.dur_x - style.album_x, "lx-row-album");
        row.append(&cell);
        Some(label)
    } else {
        None
    };

    let (dur_cell, dur) = column_label(style.dl_x - style.dur_x, "lx-row-dur");
    row.append(&dur_cell);

    // Floating capsule cluster: 播放 / 收藏 / 极速下载 / 更多 (docs/ui-preview.html).
    let actions = GtkBox::new(Orientation::Horizontal, 0);
    actions.add_css_class("lx-row-actions");
    actions.set_valign(Align::Center);
    actions.set_halign(Align::End);
    actions.set_size_request(style.action_width(), -1);
    actions.set_margin_end(style.tail_pad);

    let cluster = GtkBox::new(Orientation::Horizontal, 2);
    cluster.add_css_class("lx-action-capsule");
    cluster.set_valign(Align::Center);
    cluster.set_halign(Align::End);
    cluster.set_margin_start(style.action_gap());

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
pub(in crate::ui) fn column_label(width: i32, class: &str) -> (GtkBox, Label) {
    let cell = GtkBox::new(Orientation::Horizontal, 0);
    cell.set_size_request(width, -1);
    cell.set_hexpand(false);
    let label = Label::new(None);
    label.add_css_class(class);
    label.set_xalign(0.0);
    label.set_ellipsize(EllipsizeMode::End);
    // Constrain the natural width too: size_request alone is only a minimum,
    // so long metadata would otherwise move every subsequent column.
    label.set_max_width_chars(1);
    label.set_hexpand(true);
    label.set_margin_end(12);
    label.set_valign(Align::Center);
    cell.append(&label);
    (cell, label)
}

/// Green playing dot in the # column (docs/ui-preview.html).
pub(in crate::ui) fn eq_indicator(margin_start: i32) -> GtkBox {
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
pub(in crate::ui) fn row_subtitle(music: &MusicInfo) -> String {
    if music.album.is_empty() {
        music.singer.clone()
    } else {
        format!("{} · {}", music.singer, music.album)
    }
}

/// Quality tag shown next to the title, mirroring the mock-ups' SQ / Hi-Res chips.
pub(in crate::ui) fn quality_tag(music: &MusicInfo) -> Option<(&'static str, bool)> {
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

pub(in crate::ui) fn bind_music_row(
    row: &GtkBox,
    state: &Arc<AppState>,
    index: usize,
    music: &MusicInfo,
) {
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
pub(in crate::ui) fn toggle_favorite(state: &AppState, music: &MusicInfo) -> Option<bool> {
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

pub(in crate::ui) fn set_fav(btn: &Button, loved: bool) {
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
pub(in crate::ui) struct MusicRowParts {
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
