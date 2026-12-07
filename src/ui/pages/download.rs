use crate::application::state::AppState;
use crate::core::models::{DownloadTask, MusicInfo, Page};
use crate::ui::bus::{self, UiWake};
use crate::ui::*;
use gtk::prelude::*;
use gtk::{
    Align, ApplicationWindow, Box as GtkBox, Button, Entry, Image, Label, ListBox, MenuButton,
    Orientation, Popover, ScrolledWindow,
};
use pango::EllipsizeMode;
use parking_lot::Mutex as SyncMutex;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

pub(in crate::ui) fn build_download_page(state: &Arc<AppState>) -> GtkBox {
    let page = page_shell();
    page.set_spacing(0);

    // Title · count · 全部 / 正在下载 / 已完成
    let head = GtkBox::new(Orientation::Horizontal, 0);
    head.set_margin_bottom(18);
    let title = Label::new(Some("下载管理"));
    title.add_css_class("lx-page-title");
    title.set_valign(Align::End);
    let count = Label::new(None);
    count.add_css_class("lx-page-count");
    count.set_margin_start(12);
    count.set_margin_bottom(3);
    count.set_valign(Align::End);
    head.append(&title);
    head.append(&count);

    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    head.append(&spacer);

    let segmented = GtkBox::new(Orientation::Horizontal, 0);
    segmented.add_css_class("lx-segmented");
    segmented.set_valign(Align::Center);
    for (id, name) in [
        ("all", "全部"),
        ("run", "正在下载"),
        ("completed", "已完成"),
    ] {
        let btn = Button::with_label(name);
        if state.navigation.download_tab.lock().as_str() == id {
            btn.add_css_class("active");
        }
        let state_b = state.clone();
        let segmented_c = segmented.clone();
        btn.connect_clicked(move |clicked| {
            *state_b.navigation.download_tab.lock() = id.to_string();
            let mut child = segmented_c.first_child();
            while let Some(widget) = child {
                widget.remove_css_class("active");
                child = widget.next_sibling();
            }
            clicked.add_css_class("active");
            bus::emit(UiWake::Data);
        });
        segmented.append(&btn);
    }
    head.append(&segmented);
    page.append(&head);

    page.append(&download_table_head());

    let list = GtkBox::new(Orientation::Vertical, 0);
    list.set_hexpand(true);
    let scroll = ScrolledWindow::builder()
        .hexpand(true)
        .vexpand(true)
        .child(&list)
        .build();
    page.append(&scroll);

    let state_l = state.clone();
    let list_c = list.clone();
    let count_c = count.clone();
    let last_downloads = Rc::new(RefCell::new((String::new(), 0u64)));
    let last_download_epoch = Cell::new(0);
    let last_downloads_c = last_downloads.clone();
    let dl_gen = Arc::new(AtomicU64::new(0));
    let dl_pending: Arc<SyncMutex<Option<(u64, (String, u64, FetchResult<Vec<DownloadTask>>))>>> =
        Arc::new(SyncMutex::new(None));
    bind_page_refresh(&page, &[Page::Download], move || {
        if *state_l.navigation.page.lock() != Page::Download {
            return;
        }
        let epoch = state_l.source_epoch.load(Ordering::Relaxed);
        if last_download_epoch.replace(epoch) != epoch {
            *last_downloads_c.borrow_mut() = (String::new(), 0);
            dl_gen.fetch_add(1, Ordering::Relaxed);
        }
        if let Some((tab, revision, tasks)) = take_if_current(&dl_pending, &dl_gen)
            .filter(|(tab, _, _)| *tab == *state_l.navigation.download_tab.lock())
        {
            let tasks = match tasks {
                Ok(tasks) => tasks,
                Err(error) => {
                    state_l.toast(format!("读取下载列表失败: {error}；可点击刷新重试"));
                    return;
                }
            };
            while let Some(c) = list_c.first_child() {
                list_c.remove(&c);
            }
            let mut shown = 0usize;
            for task in tasks {
                let keep = match tab.as_str() {
                    "run" => matches!(
                        task.status,
                        crate::core::models::DownloadStatus::Run
                            | crate::core::models::DownloadStatus::Waiting
                    ),
                    "completed" => {
                        matches!(task.status, crate::core::models::DownloadStatus::Completed)
                    }
                    _ => true,
                };
                if !keep {
                    continue;
                }
                shown += 1;
                list_c.append(&download_row(&state_l, &task, shown));
            }
            count_c.set_text(&format!("共 {shown} 首"));
            *last_downloads_c.borrow_mut() = (tab, revision);
        }
        let tab = state_l.navigation.download_tab.lock().clone();
        let revision = state_l.db.download_revision();
        if *last_downloads_c.borrow() == (tab.clone(), revision) {
            return;
        }
        *last_downloads_c.borrow_mut() = (tab.clone(), revision);
        let my_gen = dl_gen.fetch_add(1, Ordering::Relaxed) + 1;
        let state_w = state_l.clone();
        spawn_fetch(
            "lx-downloads",
            &dl_gen,
            my_gen,
            &dl_pending,
            UiWake::Download,
            move || {
                (
                    tab,
                    revision,
                    state_w
                        .db
                        .try_downloads()
                        .map_err(|error| error.to_string()),
                )
            },
        );
    });
    page
}

/// Header strip of the download table (930px row metrics).
pub(in crate::ui) fn download_table_head() -> GtkBox {
    let head = GtkBox::new(Orientation::Horizontal, 0);
    head.add_css_class("lx-table-head");
    head.set_size_request(-1, 32);
    head.set_margin_bottom(8);

    let idx = Label::new(Some("#"));
    idx.add_css_class("lx-col-head");
    idx.set_margin_start(18);
    head.append(&cell_wrap(&idx, 48));

    let name = Label::new(Some("歌曲名称"));
    name.add_css_class("lx-col-head");
    name.set_margin_start(8);
    head.append(&cell_wrap(&name, 324));
    head.append(&head_cell("歌手", 200));
    head.append(&head_cell("大小", 110));
    head.append(&head_cell("状态", 80));

    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    head.append(&spacer);
    head.append(&head_cell("操作", 40));
    head
}

/// One download task row: number / artwork / title+sub / singer / size / status / play / more.
pub(in crate::ui) fn downloaded_music(task: &DownloadTask) -> anyhow::Result<MusicInfo> {
    anyhow::ensure!(
        matches!(task.status, crate::core::models::DownloadStatus::Completed),
        "下载尚未完成"
    );
    let metadata = std::fs::metadata(&task.save_path)?;
    anyhow::ensure!(
        metadata.is_file() && metadata.len() > 0,
        "下载文件为空或不是普通文件"
    );
    let mut music = task.music.clone();
    music.file_path = Some(task.save_path.clone());
    Ok(music)
}

pub(in crate::ui) fn download_row(
    state: &Arc<AppState>,
    task: &DownloadTask,
    index: usize,
) -> GtkBox {
    let row = GtkBox::new(Orientation::Horizontal, 0);
    row.add_css_class("lx-row");
    row.set_hexpand(true);

    let idx = Label::new(Some(&format!("{:02}", index)));
    idx.add_css_class("lx-row-index");
    idx.set_margin_start(18);
    idx.set_valign(Align::Center);
    row.append(&cell_wrap(&idx, 48));

    let cover = CoverView::new(44, 8);
    cover.set_music(&task.music);
    row.append(cover.widget());

    let meta = GtkBox::new(Orientation::Vertical, 1);
    meta.set_size_request(320, -1);
    meta.set_margin_start(8);
    meta.set_valign(Align::Center);
    let title = Label::new(Some(&task.music.name));
    title.add_css_class("lx-row-title");
    title.set_xalign(0.0);
    title.set_ellipsize(EllipsizeMode::End);
    title.set_max_width_chars(15);
    let sub = Label::new(Some(&row_subtitle(&task.music)));
    sub.add_css_class("lx-row-sub");
    sub.set_xalign(0.0);
    sub.set_ellipsize(EllipsizeMode::End);
    meta.append(&title);
    meta.append(&sub);
    row.append(&meta);

    let (artist_cell, _) = column_label(200, "lx-row-artist");
    if let Some(label) = artist_cell.first_child().and_downcast::<Label>() {
        label.set_text(&task.music.singer);
    }
    row.append(&artist_cell);

    let (size_cell, size) = column_label(110, "lx-row-album");
    size.set_text(&format_bytes(task.total));
    row.append(&size_cell);

    let status_cell = GtkBox::new(Orientation::Horizontal, 0);
    status_cell.set_size_request(80, -1);
    let badge = Label::new(Some(task.status.label()));
    badge.add_css_class("lx-status");
    match task.status {
        crate::core::models::DownloadStatus::Completed => badge.add_css_class("done"),
        crate::core::models::DownloadStatus::Error => badge.add_css_class("error"),
        crate::core::models::DownloadStatus::Pause => badge.add_css_class("paused"),
        _ => badge.add_css_class("running"),
    }
    badge.set_valign(Align::Center);
    status_cell.append(&badge);
    row.append(&status_cell);

    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    row.append(&spacer);

    let play = Button::new();
    play.add_css_class("lx-btn-play-pill");
    play.set_size_request(76, 32);
    play.set_child(Some(&{
        let content = GtkBox::new(Orientation::Horizontal, 4);
        content.set_halign(Align::Center);
        let icon = Image::from_icon_name("media-playback-start-symbolic");
        icon.set_pixel_size(11);
        content.append(&icon);
        content.append(&Label::new(Some("播放")));
        content
    }));
    {
        let state_p = state.clone();
        let task = task.clone();
        play.set_sensitive(matches!(
            task.status,
            crate::core::models::DownloadStatus::Completed
        ));
        play.connect_clicked(move |_| match downloaded_music(&task) {
            Ok(music) => state_p.player.play_music(music),
            Err(error) => state_p.toast(format!("无法播放下载文件: {error}")),
        });
    }
    row.append(&play);

    // Overflow menu: pause / resume / remove.
    let more = MenuButton::new();
    more.set_icon_name("view-more-symbolic");
    more.add_css_class("lx-row-more");
    more.set_valign(Align::Center);
    more.set_margin_start(8);
    more.set_margin_end(8);
    let pop = Popover::new();
    let pop_box = GtkBox::new(Orientation::Vertical, 2);
    let add_action = |text: &str| {
        let btn = Button::with_label(text);
        btn.add_css_class("lx-menu-item");
        btn.set_halign(Align::Fill);
        pop_box.append(&btn);
        btn
    };
    match task.status {
        crate::core::models::DownloadStatus::Run | crate::core::models::DownloadStatus::Waiting => {
            let pause = add_action("暂停");
            let state_p = state.clone();
            let id = task.id.clone();
            let pop_c = pop.downgrade();
            pause.connect_clicked(move |_| {
                if let Err(error) = state_p.downloads.pause(&id) {
                    state_p.toast(format!("暂停失败: {error}"));
                    return;
                }
                if let Some(pop) = pop_c.upgrade() {
                    pop.popdown();
                }
                state_p.toast("下载已暂停");
            });
        }
        crate::core::models::DownloadStatus::Pause | crate::core::models::DownloadStatus::Error => {
            let resume = add_action("继续");
            let state_r = state.clone();
            let id = task.id.clone();
            let pop_c = pop.downgrade();
            resume.connect_clicked(move |_| {
                if let Err(error) = state_r.downloads.resume(&id) {
                    state_r.toast(format!("继续失败: {error}"));
                    return;
                }
                if let Some(pop) = pop_c.upgrade() {
                    pop.popdown();
                }
                state_r.toast("下载已加入队列");
            });
        }
        _ => {}
    }
    let remove = add_action("移除");
    {
        let state_r = state.clone();
        let id = task.id.clone();
        let pop_c = pop.downgrade();
        remove.connect_clicked(move |_| {
            if let Err(error) = state_r.downloads.remove(&id) {
                state_r.toast(format!("移除失败: {error}"));
                return;
            }
            if let Some(pop) = pop_c.upgrade() {
                pop.popdown();
            }
            state_r.toast("已移除下载任务");
        });
    }
    pop.set_child(Some(&pop_box));
    more.set_popover(Some(&pop));
    row.append(&more);
    row
}

/// Human readable byte size ("8.4 MB").
pub(crate) fn format_bytes(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    if bytes == 0 {
        String::from("—")
    } else if bytes as f64 >= MB {
        format!("{:.1} MB", bytes as f64 / MB)
    } else {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    }
}

pub(crate) fn show_dislike_list(window: &ApplicationWindow, state: &Arc<AppState>) {
    let (dialog, root) =
        crate::ui::components::dialog::build(Some(window.upcast_ref()), "不喜欢列表", 520, 480);
    let list = ListBox::new();
    list.add_css_class("lx-dialog-list");
    list.set_selection_mode(gtk::SelectionMode::None);
    for rule in state.db.dislikes() {
        let row = GtkBox::new(Orientation::Horizontal, 8);
        let label = Label::new(Some(&rule));
        label.set_xalign(0.0);
        label.set_hexpand(true);
        label.set_ellipsize(pango::EllipsizeMode::End);
        label.set_max_width_chars(32);
        label.set_tooltip_text(Some(&rule));
        row.append(&label);
        let del = Button::with_label("删除");
        del.add_css_class("destructive-action");
        let state_d = state.clone();
        let rule_d = rule.clone();
        let dialog_d = dialog.downgrade();
        del.connect_clicked(move |_| {
            state_d.db.remove_dislike(&rule_d);
            state_d.toast("已删除规则");
            if let Some(dialog) = dialog_d.upgrade() {
                dialog.close();
            }
        });
        row.append(&del);
        list.append(&row);
    }
    let scroll = ScrolledWindow::builder().vexpand(true).child(&list).build();
    root.append(&scroll);
    let entry = Entry::new();
    entry.set_hexpand(true);
    entry.set_placeholder_text(Some("输入关键词（匹配歌名/歌手/专辑）"));
    let add = Button::with_label("添加");
    add.add_css_class("suggested-action");
    let state_a = state.clone();
    let entry_a = entry.clone();
    let dialog_a = dialog.downgrade();
    add.connect_clicked(move |_| {
        let text = entry_a.text().trim().to_string();
        if text.is_empty() {
            return;
        }
        state_a.db.add_dislike(&text);
        state_a.toast("已添加规则");
        if let Some(dialog) = dialog_a.upgrade() {
            dialog.close();
        }
    });
    let bottom = GtkBox::new(Orientation::Horizontal, 8);
    bottom.append(&entry);
    bottom.append(&add);
    root.append(&bottom);
    dialog.present();
}
