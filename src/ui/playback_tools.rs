//! On-demand playback menus; no polling or retained queue snapshot while closed.
use super::*;

pub(super) fn lyric_offset_controls(state: &Arc<AppState>) -> GtkBox {
    let content = GtkBox::new(Orientation::Vertical, 10);
    content.add_css_class("lx-lyric-offset");
    let title = Label::new(Some("歌词时间微调"));
    title.add_css_class("lx-dialog-title");
    title.set_xalign(0.0);
    content.append(&title);
    let hint = Label::new(Some("每次调整 0.1 秒，仅对当前歌曲生效"));
    hint.add_css_class("lx-sub");
    hint.set_xalign(0.0);
    content.append(&hint);
    let steps = GtkBox::new(Orientation::Horizontal, 8);
    steps.set_homogeneous(true);
    content.append(&steps);
    for (label, delta) in [
        ("提前 100 毫秒", Some(-100)),
        ("延后 100 毫秒", Some(100)),
        ("恢复原始时间", None),
    ] {
        let button = Button::with_label(label);
        button.add_css_class(if delta.is_some() {
            "lx-secondary"
        } else {
            "lx-menu-item"
        });
        button.set_hexpand(true);
        let state = state.clone();
        button.connect_clicked(move |_| {
            let Some(music) = state.player.current() else {
                state.toast("请先选择歌曲");
                return;
            };
            let state = state.clone();
            let _ = crate::ui::spawn_action(state.clone(), false, move || {
                match state.player.adjust_lyric_offset(&music.id, delta) {
                    Ok(offset) => state.toast(format!("歌词微调 {offset:+} 毫秒（正数为延后）")),
                    Err(error) => state.toast(format!("歌词微调失败: {error}")),
                }
            });
        });
        if delta.is_some() {
            steps.append(&button);
        } else {
            content.append(&button);
        }
    }
    content
}

pub(in crate::ui) fn sleep_timer_button(state: &Arc<AppState>) -> MenuButton {
    let button = MenuButton::new();
    button.set_icon_name("alarm-symbolic");
    button.add_css_class("lx-dock-ctrl");
    button.add_css_class("lx-dock-ctrl-sm");
    button.set_tooltip_text(Some("睡眠定时与播完本首停止"));
    let popover = Popover::new();
    let content = GtkBox::new(Orientation::Vertical, 6);
    content.set_margin_top(10);
    content.set_margin_bottom(10);
    content.set_margin_start(10);
    content.set_margin_end(10);
    content.set_size_request(220, -1);
    popover.set_child(Some(&content));
    button.set_popover(Some(&popover));

    let state_show = state.clone();
    let content_closed = content.clone();
    popover.connect_show(move |popover| {
        while let Some(child) = content.first_child() {
            content.remove(&child);
        }
        let mut status_text = match state_show.player.sleep_timer_remaining_secs() {
            Some(secs) => {
                let mins = secs / 60;
                let rem = secs % 60;
                format!("睡眠定时 · 剩余 {mins:02}:{rem:02}")
            }
            None => {
                let configured = state_show.settings.read().play_timeout_minutes;
                if configured > 0 {
                    format!("睡眠定时 · 已设 {configured} 分钟（未播放）")
                } else {
                    String::from("睡眠定时 · 未开启")
                }
            }
        };
        if state_show.player.stop_after_current() {
            status_text.push_str("（播完本首后停止）");
        }
        let header = Label::new(Some(&status_text));
        header.add_css_class("lx-sub");
        header.set_halign(Align::Start);
        header.set_wrap(true);
        content.append(&header);

        for (label, mins) in [
            ("关闭定时", 0),
            ("15 分钟", 15),
            ("30 分钟", 30),
            ("45 分钟", 45),
            ("60 分钟", 60),
            ("90 分钟", 90),
        ] {
            let item = Button::with_label(label);
            item.add_css_class("lx-secondary");
            item.set_halign(Align::Fill);
            let state = state_show.clone();
            let pop = popover.downgrade();
            item.connect_clicked(move |_| {
                state.update_settings(|s| s.play_timeout_minutes = mins);
                state.player.set_sleep_timer_minutes(mins);
                state.toast(if mins == 0 {
                    String::from("已关闭睡眠定时")
                } else {
                    format!("已设置 {mins} 分钟后停止播放")
                });
                if let Some(pop) = pop.upgrade() {
                    pop.popdown();
                }
            });
            content.append(&item);
        }

        let active_stop = state_show.player.stop_after_current();
        let stop_btn = Button::with_label(if active_stop {
            "取消「播完本首后停止」"
        } else {
            "播完本首后停止"
        });
        stop_btn.add_css_class("lx-secondary");
        stop_btn.set_halign(Align::Fill);
        let state = state_show.clone();
        let pop = popover.downgrade();
        stop_btn.connect_clicked(move |_| {
            let next = !state.player.stop_after_current();
            state.player.set_stop_after_current(next);
            state.toast(if next {
                "将在本首播放结束后停止"
            } else {
                "已取消播完本首后停止"
            });
            if let Some(pop) = pop.upgrade() {
                pop.popdown();
            }
        });
        content.append(&stop_btn);
    });
    popover.connect_closed(move |_| {
        while let Some(child) = content_closed.first_child() {
            content_closed.remove(&child);
        }
    });
    button
}
