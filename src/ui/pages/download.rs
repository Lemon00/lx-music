use crate::application::state::AppState;
use crate::core::db::DownloadList;
use crate::core::events::DataEvent;
use crate::core::models::{DownloadStatus, DownloadTask, MusicInfo, Page};
use crate::ui::bus::{self, UiWake};
use crate::ui::*;
use gtk::prelude::*;
use gtk::{
    Align, ApplicationWindow, Box as GtkBox, Button, Entry, Label, ListBox, MenuButton,
    Orientation, PolicyType, Popover, ProgressBar, ScrolledWindow,
};
use pango::EllipsizeMode;
use parking_lot::Mutex as SyncMutex;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

pub(in crate::ui) fn build_download_page(state: &Arc<AppState>) -> GtkBox {
    let page = page_shell();
    page.add_css_class("lx-download-page");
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
    let open_folder = Button::with_label("打开下载目录");
    open_folder.add_css_class("lx-pill-white");
    let state_open = state.clone();
    open_folder.connect_clicked(move |_| {
        let path = state_open.settings.read().download_save_path.clone();
        if let Err(error) = open::that(path) {
            state_open.toast(format!("无法打开下载目录：{error}"));
        }
    });
    head.append(&open_folder);
    page.append(&head);
    segmented.set_halign(Align::Start);
    segmented.set_margin_bottom(14);
    page.append(&segmented);

    let table = GtkBox::new(Orientation::Vertical, 0);
    table.add_css_class("lx-table-surface");
    table.set_vexpand(true);
    table.append(&download_table_head());

    let list = gtk::ListView::default();
    list.add_css_class("lx-music-list");
    let store = gio::ListStore::new::<gtk::StringObject>();
    list.set_model(Some(&gtk::NoSelection::new(Some(store.clone()))));
    let factory = gtk::SignalListItemFactory::new();
    let rows = Rc::new(RefCell::new(Vec::<DownloadTask>::new()));
    let bound = Rc::new(RefCell::new(HashMap::new()));
    let rows_bind = rows.clone();
    let bound_bind = bound.clone();
    let state_bind = state.clone();
    factory.connect_bind(move |_, obj| {
        let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
        let rows = rows_bind.borrow();
        let Some(task) = rows.get(item.position() as usize) else {
            return;
        };
        let (row, progress, size) = download_row(&state_bind, task);
        if task.status == DownloadStatus::Run {
            bound_bind
                .borrow_mut()
                .insert(task.id.clone(), (progress.downgrade(), size.downgrade()));
        }
        item.set_child(Some(&row));
    });
    factory.connect_unbind(|_, obj| {
        obj.downcast_ref::<gtk::ListItem>()
            .unwrap()
            .set_child(gtk::Widget::NONE);
    });
    list.set_factory(Some(&factory));
    list.set_hexpand(true);
    let scroll = ScrolledWindow::builder()
        .hexpand(true)
        .vexpand(true)
        .hscrollbar_policy(PolicyType::Never)
        .child(&list)
        .build();
    let empty = components::page_state::PageState::new("folder-download-symbolic");
    empty.show("正在读取下载任务", "已保存的音乐和下载进度会显示在这里");
    let overlay = gtk::Overlay::new();
    overlay.set_vexpand(true);
    overlay.set_child(Some(&scroll));
    overlay.add_overlay(&empty.widget);
    table.append(&overlay);
    page.append(&table);

    let state_l = state.clone();
    let running_indices = RefCell::new(HashMap::<String, usize>::new());
    let progress = Arc::new(SyncMutex::new(HashMap::new()));
    let count_c = count.clone();
    let last_downloads = Rc::new(RefCell::new((String::new(), 0u64)));
    let last_download_epoch = Cell::new(0);
    let last_downloads_c = last_downloads.clone();
    let dl_gen = Arc::new(AtomicU64::new(0));
    let subscription = Rc::new(RefCell::new(None));
    let mapped = subscription.clone();
    let incoming = progress.clone();
    let db = state.db.clone();
    let poll_timer = Rc::new(RefCell::new(None));
    let mapped_timer = poll_timer.clone();
    let weak = Arc::downgrade(state);
    page.connect_map(move |_| {
        if let Some(state) = weak.upgrade() {
            state.poll_visible_downloads();
        }
        let weak = weak.clone();
        *mapped_timer.borrow_mut() = Some(glib::timeout_add_local(
            std::time::Duration::from_secs(2),
            move || {
                if let Some(state) = weak.upgrade() {
                    if *state.navigation.page.lock() == Page::Download {
                        state.poll_visible_downloads();
                    }
                }
                glib::ControlFlow::Continue
            },
        ));
        let incoming = incoming.clone();
        *mapped.borrow_mut() = Some(db.subscribe(move |event| {
            if let DataEvent::DownloadProgress {
                id,
                downloaded,
                total,
            } = event
            {
                incoming.lock().insert(id, (downloaded, total));
                bus::emit(UiWake::DownloadProgress);
            }
        }));
    });
    let unmap_gen = dl_gen.clone();
    page.connect_unmap(move |_| {
        if let Some(timer) = poll_timer.borrow_mut().take() {
            timer.remove();
        }
        subscription.borrow_mut().take();
        unmap_gen.fetch_add(1, Ordering::Relaxed);
        *last_downloads.borrow_mut() = (String::new(), 0);
    });
    let dl_pending: Arc<SyncMutex<Option<(u64, (String, u64, FetchResult<DownloadList>))>>> =
        Arc::new(SyncMutex::new(None));
    let loading = Cell::new(false);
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
            loading.set(false);
            let mut tasks = match tasks {
                Ok(tasks) => tasks,
                Err(error) => {
                    empty.show("下载列表读取失败", &format!("{error}；点击顶栏刷新重试"));
                    return;
                }
            };
            tasks.tasks.retain(|task| match tab.as_str() {
                "run" => matches!(
                    task.status,
                    crate::core::models::DownloadStatus::Run
                        | crate::core::models::DownloadStatus::Waiting
                ),
                "completed" => {
                    matches!(task.status, crate::core::models::DownloadStatus::Completed)
                }
                _ => true,
            });
            let shown = tasks.tasks.len();
            bound.borrow_mut().clear();
            *running_indices.borrow_mut() = tasks
                .tasks
                .iter()
                .enumerate()
                .filter(|(_, t)| t.status == DownloadStatus::Run)
                .map(|(i, t)| (t.id.clone(), i))
                .collect();
            *rows.borrow_mut() = tasks.tasks;
            reset_index_store(&store, shown as u32);
            let skipped = if tasks.skipped == 0 {
                String::new()
            } else {
                format!("，跳过 {} 条损坏记录", tasks.skipped)
            };
            count_c.set_text(&format!("共 {shown} 首{skipped}"));
            if shown == 0 {
                empty.show(
                    match tab.as_str() {
                        "completed" => "还没有已完成的下载",
                        "run" => "当前没有正在下载的任务",
                        _ => "还没有下载任务",
                    },
                    "在歌曲的更多菜单中选择下载，保存喜欢的音乐。",
                );
            } else {
                empty.hide();
            }
            *last_downloads_c.borrow_mut() = (tab, revision);
        }
        let tab = state_l.navigation.download_tab.lock().clone();
        let revision = state_l.db.download_revision();
        if *last_downloads_c.borrow() == (tab.clone(), revision) {
            // Keep deltas received during a query until its snapshot is installed.
            if !loading.get() {
                let updates = std::mem::take(&mut *progress.lock());
                for (id, (downloaded, total)) in updates {
                    let Some(&index) = running_indices.borrow().get(&id) else {
                        continue;
                    };
                    let mut rows = rows.borrow_mut();
                    let task = &mut rows[index];
                    task.downloaded = downloaded;
                    task.total = total;
                    if let Some((bar, label)) = bound.borrow().get(&id) {
                        if let (Some(bar), Some(label)) = (bar.upgrade(), label.upgrade()) {
                            update_progress(task, &bar, &label);
                        }
                    }
                }
            }
            return;
        }
        loading.set(true);
        progress.lock().clear();
        *last_downloads_c.borrow_mut() = (tab.clone(), revision);
        let my_gen = dl_gen.fetch_add(1, Ordering::Relaxed) + 1;
        let state_w = state_l.clone();
        spawn_fetch(
            "lx-downloads",
            &dl_gen,
            my_gen,
            &dl_pending,
            UiWake::Download,
            (
                tab.clone(),
                revision,
                Err("后台任务繁忙，请稍后重试".into()),
            ),
            move || {
                (
                    tab,
                    revision,
                    state_w
                        .db
                        .download_list()
                        .map_err(|error| error.to_string()),
                )
            },
        );
    });
    page
}

/// Flexible title and fixed progress/status/action columns, shared with task rows.
pub(in crate::ui) fn download_table_head() -> GtkBox {
    let head = GtkBox::new(Orientation::Horizontal, 0);
    head.add_css_class("lx-table-head");
    head.add_css_class("lx-download-head");
    head.set_size_request(-1, 32);
    let name = Label::new(Some("歌曲名称"));
    name.add_css_class("lx-col-head");
    name.set_xalign(0.0);
    name.set_hexpand(true);
    head.append(&name);
    head.append(&head_cell("下载进度", 160));
    head.append(&head_cell("状态", 80));
    head.append(&head_cell("操作", 72));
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

fn download_row(state: &Arc<AppState>, task: &DownloadTask) -> (GtkBox, ProgressBar, Label) {
    let row = GtkBox::new(Orientation::Horizontal, 0);
    row.add_css_class("lx-row");
    row.add_css_class("lx-download-row");
    row.set_hexpand(true);

    let cover = CoverView::new(44, 8);
    cover.set_music(&task.music);
    row.append(cover.widget());

    let meta = GtkBox::new(Orientation::Vertical, 1);
    meta.set_hexpand(true);
    meta.set_size_request(70, -1);
    meta.set_margin_start(8);
    meta.set_margin_end(12);
    meta.set_valign(Align::Center);
    let title = Label::new(Some(&task.music.name));
    title.add_css_class("lx-row-title");
    title.set_xalign(0.0);
    title.set_ellipsize(EllipsizeMode::End);
    title.set_max_width_chars(1);
    title.set_tooltip_text(Some(&task.music.name));
    let sub = Label::new(Some(&row_subtitle(&task.music)));
    sub.add_css_class("lx-row-sub");
    sub.set_xalign(0.0);
    sub.set_ellipsize(EllipsizeMode::End);
    sub.set_max_width_chars(1);
    meta.append(&title);
    meta.append(&sub);
    row.append(&meta);

    let progress_box = GtkBox::new(Orientation::Vertical, 6);
    progress_box.set_size_request(160, -1);
    progress_box.set_valign(Align::Center);
    let progress = ProgressBar::new();
    progress.add_css_class("lx-download-progress");
    progress.set_margin_end(16);
    let completed = matches!(task.status, crate::core::models::DownloadStatus::Completed);
    let size = Label::new(None);
    update_progress(task, &progress, &size);
    size.add_css_class("lx-row-sub");
    size.set_xalign(0.0);
    size.set_max_width_chars(1);
    size.set_ellipsize(EllipsizeMode::End);
    progress_box.append(&progress);
    progress_box.append(&size);
    row.append(&progress_box);

    let status_cell = GtkBox::new(Orientation::Horizontal, 0);
    status_cell.set_size_request(80, -1);
    let badge = Label::new(Some(task.status.label()));
    if completed && task.status_text.contains("歌词失败") {
        badge.set_text("歌词失败");
    }
    badge.add_css_class("lx-status");
    match task.status {
        crate::core::models::DownloadStatus::Completed => badge.add_css_class("done"),
        crate::core::models::DownloadStatus::Error => badge.add_css_class("error"),
        crate::core::models::DownloadStatus::Pause => badge.add_css_class("paused"),
        _ => badge.add_css_class("running"),
    }
    badge.set_valign(Align::Center);
    badge.set_tooltip_text(Some(&task.status_text));
    status_cell.append(&badge);
    row.append(&status_cell);

    let play = Button::from_icon_name("media-playback-start-symbolic");
    play.add_css_class("lx-icon-btn");
    play.set_valign(Align::Center);
    play.set_tooltip_text(Some("播放已下载的音乐"));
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
    let actions = GtkBox::new(Orientation::Horizontal, 4);
    actions.add_css_class("lx-download-actions");
    actions.set_size_request(72, -1);
    actions.set_valign(Align::Center);
    actions.append(&play);

    // Overflow menu: pause / resume / remove.
    let more = MenuButton::new();
    more.set_icon_name("view-more-symbolic");
    more.add_css_class("lx-row-more");
    more.set_valign(Align::Center);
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
                let state = state_p.clone();
                let id = id.clone();
                if !spawn_action(state.clone(), false, move || {
                    if let Err(error) = state.downloads.pause(&id) {
                        state.toast(format!("暂停失败: {error}"));
                    }
                }) {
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
                let state = state_r.clone();
                let id = id.clone();
                if !spawn_action(state.clone(), false, move || {
                    if let Err(error) = state.downloads.resume(&id) {
                        state.toast(format!("继续失败: {error}"));
                    }
                }) {
                    return;
                }
                if let Some(pop) = pop_c.upgrade() {
                    pop.popdown();
                }
                state_r.toast("下载已加入队列");
            });
        }
        crate::core::models::DownloadStatus::Completed => {
            let retry = add_action("重试歌词");
            let state = state.clone();
            let id = task.id.clone();
            retry.connect_clicked(move |_| {
                let worker_state = state.clone();
                let id = id.clone();
                crate::ui::spawn_action(state.clone(), false, move || {
                    match worker_state.downloads.retry_sidecars(&id) {
                        Ok(()) => worker_state.toast("歌词已保存"),
                        Err(error) => worker_state.toast(format!("歌词重试失败: {error}")),
                    }
                });
            });
        }
    }
    let remove = add_action("移除");
    {
        let state_r = state.clone();
        let id = task.id.clone();
        let pop_c = pop.downgrade();
        remove.connect_clicked(move |_| {
            let state = state_r.clone();
            let id = id.clone();
            if !spawn_action(state.clone(), false, move || {
                if let Err(error) = state.downloads.remove(&id) {
                    state.toast(format!("移除失败: {error}"));
                }
            }) {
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
    actions.append(&more);
    row.append(&actions);
    (row, progress, size)
}

fn update_progress(task: &DownloadTask, progress: &ProgressBar, size: &Label) {
    let fraction = if task.status == DownloadStatus::Completed {
        1.0
    } else if task.total > 0 {
        (task.downloaded as f64 / task.total as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };
    progress.set_fraction(fraction);
    let text = if task.total > 0 {
        format!(
            "{} / {} · {:.0}%",
            format_bytes(task.downloaded),
            format_bytes(task.total),
            fraction * 100.0
        )
    } else {
        format!("{} · 大小未知", format_bytes(task.downloaded))
    };
    size.set_text(&text);
    size.set_tooltip_text(Some(&text));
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
    let rules = match state.db.read_dislikes() {
        Ok(rules) => rules,
        Err(error) => {
            state.toast(format!("读取不喜欢规则失败: {error}"));
            return;
        }
    };
    for rule in rules {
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
            if let Err(error) = state_d.db.remove_dislike(&rule_d) {
                state_d.toast(format!("删除规则失败: {error}"));
                return;
            }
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
        if let Err(error) = state_a.db.try_add_dislike(&text) {
            state_a.toast(format!("添加规则失败: {error}"));
            return;
        }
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
