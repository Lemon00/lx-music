//! Playlist commands use captured song/list identities so recycled rows and
//! later navigation cannot change the target of an open menu or confirmation.
use crate::application::downloads::EnqueueResult;
use crate::application::state::AppState;
use crate::core::models::{MusicInfo, LIST_LOVE};
use gtk::prelude::*;
use gtk::{
    gio, Align, Box as GtkBox, Button, Entry, FileDialog, Label, Orientation, Popover, Window,
};
use std::sync::Arc;

fn dialog(anchor: &Button, title: &str) -> (Window, GtkBox) {
    let parent = anchor.root().and_downcast::<Window>();
    super::components::dialog::build(parent.as_ref(), title, 420, -1)
}

fn cancel_button(window: &Window) -> Button {
    let cancel = Button::with_label("取消");
    let weak = window.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(window) = weak.upgrade() {
            window.close();
        }
    });
    cancel
}

pub(super) fn rename(anchor: &Button, state: Arc<AppState>, id: String, name: &str) {
    let (window, content) = dialog(anchor, "重命名歌单");
    let entry = Entry::builder().text(name).activates_default(true).build();
    entry.select_region(0, -1);
    content.append(&entry);
    let error = Label::new(None);
    error.set_wrap(true);
    content.append(&error);
    let buttons = GtkBox::new(Orientation::Horizontal, 8);
    buttons.set_halign(Align::End);
    buttons.append(&cancel_button(&window));
    let save = Button::with_label("保存");
    save.add_css_class("suggested-action");
    save.set_sensitive(!name.trim().is_empty());
    let weak_save = save.downgrade();
    entry.connect_changed(move |entry| {
        if let Some(save) = weak_save.upgrade() {
            save.set_sensitive(!entry.text().trim().is_empty());
        }
    });
    let weak = window.downgrade();
    let input = entry.clone();
    save.connect_clicked(move |_| {
        let name = input.text();
        match state.db.rename_list(&id, &name) {
            Ok(()) => {
                state.toast(format!("已重命名为 {}", name.trim()));
                if let Some(window) = weak.upgrade() {
                    window.close();
                }
            }
            Err(problem) => error.set_text(&format!("重命名失败: {problem}")),
        }
    });
    buttons.append(&save);
    content.append(&buttons);
    window.set_default_widget(Some(&save));
    window.present();
    entry.grab_focus();
}

fn menu(anchor: &Button) -> (Popover, GtkBox) {
    let pop = Popover::new();
    let items = GtkBox::new(Orientation::Vertical, 2);
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .min_content_width(200)
        .max_content_height(400)
        .propagate_natural_height(true)
        .child(&items)
        .build();
    pop.set_child(Some(&scroll));
    pop.set_parent(anchor);
    pop.connect_closed(|pop| pop.unparent());
    (pop, items)
}

fn action(items: &GtkBox, pop: &Popover, label: &str, run: impl Fn(&Button) + 'static) {
    let button = Button::with_label(label);
    button.add_css_class("flat");
    let weak = pop.downgrade();
    button.connect_clicked(move |button| {
        run(button);
        if let Some(pop) = weak.upgrade() {
            pop.popdown();
        }
    });
    items.append(&button);
}

pub(super) fn song_menu(
    anchor: &Button,
    state: Arc<AppState>,
    music: MusicInfo,
    list_id: Option<String>,
    play: impl Fn() + 'static,
) {
    let lists = match state.db.lists() {
        Ok(lists) => lists,
        Err(error) => {
            state.toast(format!("读取歌单失败: {error}"));
            return;
        }
    };
    let (pop, items) = menu(anchor);
    action(&items, &pop, "播放歌曲", move |_| play());
    {
        let state = state.clone();
        let music = music.clone();
        action(&items, &pop, "下载歌曲", move |_| {
            let group = state.navigation.current_list_id.lock().clone();
            let music = music.clone();
            let worker = state.clone();
            crate::ui::spawn_action(state.clone(), false, move || {
                worker.enqueue_download_in_group(music, &group);
            });
        });
    }
    for (label, next) in [("下一首播放", true), ("加入稍后播放", false)] {
        let state = state.clone();
        let music = music.clone();
        action(&items, &pop, label, move |_| {
            match state.player.enqueue_later(music.clone(), next) {
                Ok(()) => state.toast("已加入稍后播放，可在播放条的队列菜单查看"),
                Err(error) => state.toast(error.to_string()),
            }
        });
    }
    for list in lists {
        if list_id.as_deref() == Some(&list.id)
            || (list.id == crate::core::models::LIST_LOCAL && !music.has_local_file_path())
            || matches!(
                list.id.as_str(),
                crate::core::models::LIST_TEMP | crate::core::models::LIST_DOWNLOAD
            )
        {
            continue;
        }
        let state = state.clone();
        let music = music.clone();
        action(
            &items,
            &pop,
            &format!("添加到「{}」", list.name),
            move |_| {
                state.add_to_list(&list.id, &music);
            },
        );
    }
    if let Some(id) = list_id {
        for (label, dir) in [
            ("移到顶部", crate::core::db::MoveDirection::Top),
            ("上移一位", crate::core::db::MoveDirection::Up),
            ("下移一位", crate::core::db::MoveDirection::Down),
        ] {
            let state = state.clone();
            let id = id.clone();
            let music_id = music.id.clone();
            action(&items, &pop, label, move |_| {
                let state = state.clone();
                let id = id.clone();
                let music_id = music_id.clone();
                let _ = crate::ui::spawn_action(state.clone(), true, move || {
                    if let Err(error) = state.library.move_music(&id, &music_id, dir) {
                        state.toast(format!("调整顺序失败: {error}"));
                    }
                });
            });
        }
        action(&items, &pop, "从此歌单移除", move |_| {
            match state.db.remove_musics(&id, std::slice::from_ref(&music.id)) {
                Ok(()) => state.toast("已从歌单移除"),
                Err(error) => state.toast(format!("移除失败: {error}")),
            }
        });
    }
    pop.popup();
}

pub(super) fn batch_menu(
    anchor: &Button,
    state: Arc<AppState>,
    songs: Arc<[MusicInfo]>,
    list: String,
) {
    let (pop, items) = menu(anchor);
    if !songs.is_empty() {
        let add_state = state.clone();
        let add_songs = songs.clone();
        action(
            &items,
            &pop,
            "当前显示歌曲加入我喜欢",
            move |_| {
                let state = add_state.clone();
                let songs = add_songs.clone();
                let _ = crate::ui::spawn_action(state.clone(), true, move || {
                    match state.library.add_many(LIST_LOVE, &songs) {
                        Ok(()) => state.toast("已将歌单歌曲加入我喜欢"),
                        Err(error) => state.toast(format!("批量收藏失败: {error}")),
                    }
                });
            },
        );
        let download_state = state.clone();
        let download_songs = songs.clone();
        let download_list = list.clone();
        action(&items, &pop, "下载当前显示歌曲", move |_| {
            if !download_state.settings.read().download_enable {
                download_state.toast("下载未启用，请先在设置里打开");
                return;
            }
            let state = download_state.clone();
            let songs = download_songs.clone();
            let list = download_list.clone();
            let _ = crate::ui::spawn_action(state.clone(), true, move || {
                let (mut added, mut skipped, mut failed) = (0, 0, 0);
                let mut last_error = String::new();
                for song in songs.iter() {
                    match state.downloads.enqueue(song.clone(), &list) {
                        Ok(EnqueueResult::Added) => added += 1,
                        Ok(_) => skipped += 1,
                        Err(error) => {
                            failed += 1;
                            last_error = error.to_string();
                        }
                    }
                }
                state.toast(format!(
                    "下载入队 {added} 首，跳过 {skipped} 首，失败 {failed} 首{}",
                    if failed == 0 {
                        String::new()
                    } else {
                        format!("：{last_error}")
                    }
                ));
            });
        });
        let anchor_rm = anchor.downgrade();
        let state_rm = state.clone();
        let songs_rm = songs.clone();
        let list_rm = list.clone();
        action(
            &items,
            &pop,
            "从歌单移除当前显示歌曲…",
            move |_| {
                let Some(anchor) = anchor_rm.upgrade() else {
                    return;
                };
                let (window, content) = dialog(&anchor, "移除歌单歌曲");
                let message = Label::new(Some(&format!(
                    "将从此歌单移除当前显示的 {} 首歌曲，保留本地文件。",
                    songs_rm.len()
                )));
                message.set_wrap(true);
                content.append(&message);
                let buttons = GtkBox::new(Orientation::Horizontal, 8);
                buttons.set_halign(Align::End);
                buttons.append(&cancel_button(&window));
                let remove = Button::with_label("移除");
                remove.add_css_class("destructive-action");
                let weak = window.downgrade();
                let state = state_rm.clone();
                let list = list_rm.clone();
                let ids: Vec<_> = songs_rm.iter().map(|song| song.id.clone()).collect();
                remove.connect_clicked(move |_| {
                    let state = state.clone();
                    let list = list.clone();
                    let ids = ids.clone();
                    let _ = crate::ui::spawn_action(state.clone(), true, move || {
                        match state.db.remove_musics(&list, &ids) {
                            Ok(()) => state.toast("已从歌单移除歌曲"),
                            Err(error) => state.toast(format!("移除失败: {error}")),
                        }
                    });
                    if let Some(window) = weak.upgrade() {
                        window.close();
                    }
                });
                buttons.append(&remove);
                content.append(&buttons);
                window.present();
            },
        );
    }

    let anchor_imp = anchor.downgrade();
    let state_imp = state.clone();
    let list_imp = list.clone();
    action(&items, &pop, "导入 M3U / M3U8 歌单…", move |_| {
        let Some(anchor) = anchor_imp.upgrade() else {
            return;
        };
        let dialog = FileDialog::new();
        dialog.set_title("导入 M3U / M3U8 歌单");
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("M3U 歌单 (*.m3u, *.m3u8)"));
        filter.add_pattern("*.m3u");
        filter.add_pattern("*.m3u8");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        dialog.set_filters(Some(&filters));
        let parent = anchor.root().and_downcast::<Window>();
        let state = state_imp.clone();
        let list = list_imp.clone();
        dialog.open(parent.as_ref(), None::<&gio::Cancellable>, move |res| {
            if let Ok(file) = res {
                if let Some(path) = file.path() {
                    let _ = crate::ui::spawn_action(state.clone(), false, move || {
                        match state.import_playlist_m3u(&list, &path) {
                            Ok(report) => state.toast(format!(
                                "已导入 {} 首（缺失 {} 首，无效 {} 条）",
                                report.tracks.len(),
                                report.skipped_missing,
                                report.skipped_invalid
                            )),
                            Err(error) => state.toast(format!("导入 M3U 失败: {error}")),
                        }
                    });
                }
            }
        });
    });

    if !songs.is_empty() {
        let anchor_exp = anchor.downgrade();
        let state_exp = state.clone();
        let list_exp = list.clone();
        action(&items, &pop, "导出歌单为 M3U8…", move |_| {
            let Some(anchor) = anchor_exp.upgrade() else {
                return;
            };
            let dialog = FileDialog::new();
            dialog.set_title("导出歌单为 M3U8");
            dialog.set_initial_name(Some("playlist.m3u8"));
            let parent = anchor.root().and_downcast::<Window>();
            let state = state_exp.clone();
            let list = list_exp.clone();
            dialog.save(parent.as_ref(), None::<&gio::Cancellable>, move |res| {
                if let Ok(file) = res {
                    if let Some(path) = file.path() {
                        let _ = crate::ui::spawn_action(state.clone(), false, move || match state
                            .export_playlist_m3u(&list, &path)
                        {
                            Ok(report) => state.toast(format!(
                                "已导出 {} 首本地歌曲（跳过 {} 首在线歌曲）",
                                report.exported_tracks, report.skipped_online
                            )),
                            Err(error) => state.toast(format!("导出 M3U8 失败: {error}")),
                        });
                    }
                }
            });
        });
    }
    pop.popup();
}
