use crate::application::state::AppState;
use crate::player::queue::{QueueKey, QueueSection};
use gtk::prelude::*;
use gtk::{
    Align, Box as GtkBox, Button, Label, Orientation, PolicyType, Revealer, RevealerTransitionType,
    ScrolledWindow,
};
use pango::EllipsizeMode;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone, Copy)]
enum QueueDrawerCmd {
    Toggle,
    SyncIfOpen,
}

type QueueDrawerHook = Rc<dyn Fn(QueueDrawerCmd)>;

thread_local! {
    static QUEUE_DRAWER_HOOK: RefCell<Option<QueueDrawerHook>> = const { RefCell::new(None) };
}

pub(in crate::ui) fn toggle() {
    QUEUE_DRAWER_HOOK.with(|slot| {
        if let Some(cb) = slot.borrow().clone() {
            cb(QueueDrawerCmd::Toggle);
        }
    });
}

pub(in crate::ui) fn sync_if_open() {
    QUEUE_DRAWER_HOOK.with(|slot| {
        if let Some(cb) = slot.borrow().clone() {
            cb(QueueDrawerCmd::SyncIfOpen);
        }
    });
}

pub(in crate::ui) fn clear() {
    QUEUE_DRAWER_HOOK.with(|slot| slot.borrow_mut().take());
}

pub(in crate::ui) fn build_queue_drawer(state: &Arc<AppState>) -> Revealer {
    let revealer = Revealer::new();
    revealer.set_transition_type(RevealerTransitionType::SlideLeft);
    revealer.set_transition_duration(if state.policy().animations { 180 } else { 0 });
    revealer.set_reveal_child(false);
    revealer.set_visible(false);
    revealer.set_hexpand(false);
    revealer.set_vexpand(true);
    revealer.connect_child_revealed_notify(|r| {
        if !r.reveals_child() && !r.is_child_revealed() {
            r.set_visible(false);
        }
    });

    let panel = GtkBox::new(Orientation::Vertical, 8);
    panel.add_css_class("lx-queue-drawer");
    panel.set_size_request(340, -1);
    panel.set_vexpand(true);

    let header = GtkBox::new(Orientation::Horizontal, 8);
    let heading = Label::new(Some("播放队列"));
    heading.add_css_class("lx-section-title");
    heading.set_halign(Align::Start);
    heading.set_hexpand(true);
    let close_btn = Button::with_label("关闭");
    close_btn.add_css_class("lx-secondary");
    close_btn.connect_clicked(move |_| toggle());
    header.append(&heading);
    header.append(&close_btn);
    panel.append(&header);
    let save_row = GtkBox::new(Orientation::Horizontal, 4);
    let name = gtk::Entry::builder()
        .placeholder_text("保存为新歌单")
        .width_chars(8)
        .max_width_chars(16)
        .max_length(128)
        .hexpand(true)
        .build();
    let section = gtk::DropDown::from_strings(&["当前列表", "稍后播放"]);
    let save = Button::with_label("保存");
    save.add_css_class("lx-secondary");
    let state_save = state.clone();
    let name_weak = name.downgrade();
    let section_weak = section.downgrade();
    save.connect_clicked(move |save_button| {
        let (Some(name), Some(section)) = (name_weak.upgrade(), section_weak.upgrade()) else {
            return;
        };
        let name = name.text().to_string();
        let section = if section.selected() == 0 {
            QueueSection::Playlist
        } else {
            QueueSection::Later
        };
        let state = state_save.clone();
        save_button.set_sensitive(false);
        let button: glib::SendWeakRef<Button> = save_button.downgrade().into();
        if !crate::core::worker::spawn_work(move || {
            match state.player.save_queue_as_playlist(&name, section) {
                Ok((_, count, merged)) => {
                    state.toast(format!("已保存 {count} 首，合并 {merged} 个重复项"))
                }
                Err(error) => state.toast(error.to_string()),
            }
            glib::idle_add_once(move || {
                if let Some(button) = button.upgrade() {
                    button.set_sensitive(true);
                }
            });
        }) {
            save_button.set_sensitive(true);
            state_save.toast("后台任务繁忙，请稍后重试");
        }
    });
    save_row.append(&name);
    save_row.append(&section);
    save_row.append(&save);
    panel.append(&save_row);

    let body = GtkBox::new(Orientation::Vertical, 6);
    body.set_hexpand(true);
    let scroll = ScrolledWindow::builder()
        .hscrollbar_policy(PolicyType::Never)
        .vscrollbar_policy(PolicyType::Automatic)
        .hexpand(true)
        .vexpand(true)
        .child(&body)
        .build();
    scroll.set_has_frame(false);
    panel.append(&scroll);
    revealer.set_child(Some(&panel));

    let clear_body = {
        let body = body.clone();
        Rc::new(move || {
            while let Some(child) = body.first_child() {
                body.remove(&child);
            }
        })
    };

    let populate = {
        let state = state.clone();
        let body = body.clone();
        let clear_body = clear_body.clone();
        Rc::new(move || {
            clear_body();

            // Section 1: Later queue (up to 128 items).
            let snapshot = state.player.queue_snapshot();
            let later = &snapshot.later;
            let later_hdr = GtkBox::new(Orientation::Horizontal, 6);
            let later_title = Label::new(Some(&format!("稍后播放 · {} / 128", later.len())));
            later_title.add_css_class("lx-sub");
            later_title.set_halign(Align::Start);
            later_title.set_hexpand(true);
            later_hdr.append(&later_title);
            if !later.is_empty() {
                let next_btn = Button::with_label("播下一首");
                next_btn.add_css_class("lx-secondary");
                let state_n = state.clone();
                next_btn.connect_clicked(move |_| {
                    state_n.player.next();
                });
                let clear_btn = Button::with_label("清空");
                clear_btn.add_css_class("lx-secondary");
                let state_c = state.clone();
                clear_btn.connect_clicked(move |_| {
                    state_c.player.clear_later();
                    sync_if_open();
                });
                later_hdr.append(&next_btn);
                later_hdr.append(&clear_btn);
            }
            body.append(&later_hdr);

            if later.is_empty() {
                let hint = Label::new(Some("从歌曲菜单加入；播完后接回原列表"));
                hint.add_css_class("lx-sub");
                hint.set_halign(Align::Start);
                body.append(&hint);
            } else {
                for (idx, song) in later.iter().enumerate() {
                    let row = GtkBox::new(Orientation::Horizontal, 6);
                    row.add_css_class("lx-queue-row");
                    let title = Label::new(Some(&song.display_title()));
                    title.set_ellipsize(EllipsizeMode::End);
                    title.set_max_width_chars(1);
                    title.set_halign(Align::Fill);
                    title.set_xalign(0.0);
                    title.set_tooltip_text(Some(&song.display_title()));
                    title.set_hexpand(true);
                    row.append(&title);
                    let key = snapshot.key(QueueSection::Later, idx);
                    row.append(&controls(&state, key, later.len(), false));
                    enable_drag(&row, &state, key);
                    body.append(&row);
                }
            }

            // Section 2: Current playlist queue (bounded 200-row window around current track).
            let queue = &snapshot.songs;
            let total = queue.len();
            let current_idx = snapshot.index;
            let queue_hdr = Label::new(Some(&format!("当前播放列表 · {total} 首")));
            queue_hdr.add_css_class("lx-sub");
            queue_hdr.set_halign(Align::Start);
            queue_hdr.set_margin_top(8);
            body.append(&queue_hdr);

            if queue.is_empty() {
                let empty = Label::new(Some("当前播放列表为空"));
                empty.add_css_class("lx-sub");
                empty.set_halign(Align::Start);
                body.append(&empty);
                return;
            }

            let start = current_idx.saturating_sub(100);
            let end = (start + 200).min(total);
            for idx in start..end {
                let song = &queue[idx];
                let btn = Button::new();
                btn.add_css_class("lx-queue-row");
                btn.set_has_frame(false);
                btn.set_halign(Align::Fill);
                btn.set_hexpand(true);
                if idx == current_idx {
                    btn.add_css_class("active");
                }
                let lbl = Label::new(Some(&format!("{}. {}", idx + 1, song.display_title())));
                lbl.set_ellipsize(EllipsizeMode::End);
                lbl.set_max_width_chars(1);
                lbl.set_halign(Align::Fill);
                lbl.set_hexpand(true);
                lbl.set_tooltip_text(Some(&song.display_title()));
                lbl.set_xalign(0.0);
                btn.set_child(Some(&lbl));
                let state_p = state.clone();
                let key = snapshot.key(QueueSection::Playlist, idx);
                btn.connect_clicked(move |_| {
                    let state = state_p.clone();
                    let _ = crate::ui::spawn_action(state.clone(), false, move || {
                        if let Err(error) = state.player.play_queue_item(key) {
                            state.toast(error.to_string());
                        }
                    });
                });
                let row = GtkBox::new(Orientation::Horizontal, 4);
                row.add_css_class("lx-queue-item");
                row.append(&btn);
                row.append(&controls(&state, key, total, idx == current_idx));
                enable_drag(&row, &state, key);
                body.append(&row);
            }
        })
    };

    {
        let revealer = revealer.clone();
        let state = state.clone();
        let populate = populate.clone();
        let clear_body = clear_body.clone();
        QUEUE_DRAWER_HOOK.with(|slot| {
            *slot.borrow_mut() = Some(Rc::new(move |cmd: QueueDrawerCmd| {
                let animations = state.policy().animations;
                revealer.set_transition_duration(if animations { 180 } else { 0 });
                match cmd {
                    QueueDrawerCmd::Toggle => {
                        let next = !revealer.reveals_child();
                        if next {
                            revealer.set_visible(true);
                            populate();
                            revealer.set_reveal_child(true);
                        } else {
                            revealer.set_reveal_child(false);
                            clear_body();
                            if !animations {
                                revealer.set_visible(false);
                            }
                        }
                    }
                    QueueDrawerCmd::SyncIfOpen => {
                        if revealer.reveals_child() {
                            populate();
                        } else {
                            revealer.set_visible(false);
                        }
                    }
                }
            }) as Rc<dyn Fn(QueueDrawerCmd)>)
        });
    }

    revealer
}

fn controls(state: &Arc<AppState>, key: QueueKey, len: usize, current: bool) -> GtkBox {
    let row = GtkBox::new(Orientation::Horizontal, 3);
    row.set_valign(Align::Center);
    for (icon, label, action, enabled) in [
        ("go-up-symbolic", "上移", 0, key.index > 0),
        ("go-down-symbolic", "下移", 1, key.index + 1 < len),
        ("media-skip-forward-symbolic", "下一首播放", 2, true),
        ("window-close-symbolic", "从队列移除", 3, !current),
    ] {
        let button = Button::from_icon_name(icon);
        button.add_css_class("lx-queue-action");
        button.set_tooltip_text(Some(label));
        button.set_sensitive(enabled);
        let state = state.clone();
        button.connect_clicked(move |_| {
            let state = state.clone();
            let _ = crate::ui::spawn_action(state.clone(), false, move || {
                let result = match action {
                    0 => state
                        .player
                        .move_queue_item(key, key.index.saturating_sub(1)),
                    1 => state.player.move_queue_item(key, key.index + 1),
                    2 => state.player.queue_item_next(key),
                    _ => state.player.remove_queue_item(key),
                };
                if let Err(error) = result {
                    state.toast(error.to_string());
                }
            });
        });
        row.append(&button);
    }
    row
}

fn enable_drag(widget: &GtkBox, state: &Arc<AppState>, key: QueueKey) {
    let source = gtk::DragSource::new();
    source.set_actions(gdk4::DragAction::MOVE);
    let token = format!(
        "{}:{}:{}",
        key.revision,
        if key.section == QueueSection::Later {
            1
        } else {
            0
        },
        key.index
    );
    source
        .connect_prepare(move |_, _, _| Some(gdk4::ContentProvider::for_value(&token.to_value())));
    widget.add_controller(source);
    let target = gtk::DropTarget::new(String::static_type(), gdk4::DragAction::MOVE);
    let state = state.clone();
    target.connect_drop(move |_, value, _, _| {
        let Ok(text) = value.get::<String>() else {
            return false;
        };
        let fields = text.split(':').collect::<Vec<_>>();
        if fields.len() != 3 {
            return false;
        }
        let (Ok(revision), Ok(section), Ok(index)) = (
            fields[0].parse::<u64>(),
            fields[1].parse::<u8>(),
            fields[2].parse::<usize>(),
        ) else {
            return false;
        };
        let section = match section {
            0 => QueueSection::Playlist,
            1 => QueueSection::Later,
            _ => return false,
        };
        if section != key.section || revision != key.revision {
            return false;
        }
        let state = state.clone();
        let _ = crate::ui::spawn_action(state.clone(), false, move || {
            if let Err(error) = state.player.move_queue_item(
                QueueKey {
                    revision,
                    section,
                    index,
                },
                key.index,
            ) {
                state.toast(error.to_string());
            }
        });
        true
    });
    widget.add_controller(target);
}
