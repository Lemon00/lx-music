//! On-demand playback menus; no polling or retained queue snapshot while closed.
use super::*;

pub(super) fn later_button(state: &Arc<AppState>) -> MenuButton {
    let button = MenuButton::new();
    button.set_icon_name("media-playlist-consecutive-symbolic");
    button.add_css_class("lx-dock-ctrl");
    button.add_css_class("lx-dock-ctrl-sm");
    button.set_tooltip_text(Some("稍后播放队列"));
    button.set_widget_name("later-queue");
    let popover = Popover::new();
    let content = GtkBox::new(Orientation::Vertical, 6);
    content.set_margin_top(8);
    content.set_margin_bottom(8);
    content.set_margin_start(8);
    content.set_margin_end(8);
    let scroll = ScrolledWindow::builder()
        .min_content_width(300)
        .max_content_height(360)
        .propagate_natural_height(true)
        .child(&content)
        .build();
    popover.set_child(Some(&scroll));
    button.set_popover(Some(&popover));
    let state = state.clone();
    let content_closed = content.clone();
    popover.connect_show(move |popover| {
        while let Some(child) = content.first_child() {
            content.remove(&child);
        }
        let songs = state.player.later_queue();
        content.append(&Label::new(Some(&format!(
            "稍后播放 · {} / 128 首",
            songs.len()
        ))));
        if songs.is_empty() {
            content.append(&Label::new(Some("从歌曲菜单加入；播放完后接回原列表")));
            return;
        }
        let controls = GtkBox::new(Orientation::Horizontal, 6);
        for (label, clear) in [("立即播放下一首", false), ("清空待播", true)] {
            let action = Button::with_label(label);
            let state = state.clone();
            let popover = popover.downgrade();
            action.connect_clicked(move |_| {
                if clear {
                    state.player.clear_later();
                } else {
                    state.player.next();
                }
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
            });
            controls.append(&action);
        }
        content.append(&controls);
        for song in songs {
            let row = GtkBox::new(Orientation::Horizontal, 6);
            let title = Label::new(Some(&song.display_title()));
            title.set_ellipsize(EllipsizeMode::End);
            title.set_max_width_chars(30);
            title.set_hexpand(true);
            title.set_halign(Align::Start);
            row.append(&title);
            let remove = Button::with_label("移除");
            let state = state.clone();
            let popover = popover.downgrade();
            remove.connect_clicked(move |_| {
                state.player.remove_later(&song.id);
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
            });
            row.append(&remove);
            content.append(&row);
        }
    });
    popover.connect_closed(move |_| {
        while let Some(child) = content_closed.first_child() {
            content_closed.remove(&child);
        }
    });
    button
}

pub(super) fn lyric_offset_controls(state: &Arc<AppState>) -> GtkBox {
    let content = GtkBox::new(Orientation::Vertical, 6);
    content.append(&Label::new(Some("当前歌曲歌词微调")));
    for (label, delta) in [
        ("提前 100 毫秒", Some(-100)),
        ("延后 100 毫秒", Some(100)),
        ("恢复原始时间", None),
    ] {
        let button = Button::with_label(label);
        let state = state.clone();
        button.connect_clicked(move |_| {
            let Some(music) = state.player.current() else {
                state.toast("请先选择歌曲");
                return;
            };
            let state = state.clone();
            crate::core::worker::spawn_work(move || {
                match state.player.adjust_lyric_offset(&music.id, delta) {
                    Ok(offset) => state.toast(format!("歌词微调 {offset:+} 毫秒（正数为延后）")),
                    Err(error) => state.toast(format!("歌词微调失败: {error}")),
                }
            });
        });
        content.append(&button);
    }
    content
}
