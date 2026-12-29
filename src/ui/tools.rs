//! On-demand command palette and library tools. No polling sources.
use super::*;
use crate::application::{
    commands::{self, Command, CommandOutcome, ToolJobs, ToolPage, ToolRequest},
    relink::Cancellation,
};
use crate::core::db::HistoryOrder;
use commands::folders;

thread_local! { static PANEL: RefCell<Option<Rc<ToolPanel>>> = const { RefCell::new(None) }; }
static NEXT_PANEL: AtomicU64 = AtomicU64::new(1);

pub(in crate::ui) fn clear() {
    let panel = PANEL.with(|slot| slot.borrow_mut().take());
    if let Some(panel) = panel {
        panel.jobs.cancel();
        panel.cancel.cancel();
        panel.window.destroy();
    }
}

struct ToolPanel {
    id: u64,
    window: Window,
    state: Arc<AppState>,
    jobs: Arc<ToolJobs>,
    generation: Cell<u64>,
    request: RefCell<ToolRequest>,
    result: RefCell<ToolPage>,
    offset: Cell<usize>,
    search: Entry,
    syncing_search: Cell<bool>,
    folder: Entry,
    title: Label,
    tabs: Vec<Button>,
    list: gtk::ListBox,
    content: Stack,
    empty: Label,
    prev: Button,
    next: Button,
    pending: RefCell<Option<Command>>,
    confirmation: GtkBox,
    confirm_text: Label,
    confirm: Button,
    busy: Cell<bool>,
    cancel: Cancellation,
}

pub(in crate::ui) fn install(window: &ApplicationWindow, state: &Arc<AppState>) {
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = window.downgrade();
    let state = state.clone();
    keys.connect_key_pressed(move |_, key, _, modifiers| {
        if key == gdk4::Key::k && modifiers.contains(gdk4::ModifierType::CONTROL_MASK) {
            if let Some(window) = weak.upgrade() {
                show(&window, &state, ToolRequest::Palette(String::new()));
            }
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    window.add_controller(keys);
}

pub(in crate::ui) fn show(parent: &ApplicationWindow, state: &Arc<AppState>, request: ToolRequest) {
    if let Some(panel) = PANEL.with(|slot| slot.borrow().clone()) {
        panel.load(request);
        panel.window.present();
        return;
    }
    let (window, root) =
        components::dialog::build(Some(parent.upcast_ref()), "命令与曲库工具", 720, 600);
    window.add_css_class("lx-command-window");
    let search = Entry::builder()
        .placeholder_text("搜索命令、本地歌曲或歌单…")
        .max_length(256)
        .hexpand(true)
        .build();
    search.add_css_class("lx-command-search");
    search.set_icon_from_icon_name(
        gtk::EntryIconPosition::Primary,
        Some("system-search-symbolic"),
    );
    search.set_icon_from_icon_name(
        gtk::EntryIconPosition::Secondary,
        Some("edit-clear-symbolic"),
    );
    search.set_icon_tooltip_text(gtk::EntryIconPosition::Secondary, Some("清空搜索"));
    search.connect_icon_release(|entry, position| {
        if position == gtk::EntryIconPosition::Secondary {
            entry.set_text("");
            entry.grab_focus();
        }
    });
    root.append(&search);
    let nav = GtkBox::new(Orientation::Horizontal, 4);
    nav.add_css_class("lx-command-tabs");
    let requests = [
        ("全部命令", ToolRequest::Palette(String::new())),
        ("最近播放", ToolRequest::History(HistoryOrder::Recent, 1)),
        (
            "播放次数",
            ToolRequest::History(HistoryOrder::MostPlayed, 1),
        ),
        ("音源状态", ToolRequest::Health),
        ("失效文件", ToolRequest::Files(None)),
        ("更新文件夹", folders::view(folders::Request::Manage)),
    ];
    let tabs: Vec<_> = requests
        .iter()
        .map(|(label, _)| {
            let button = Button::with_label(label);
            button.add_css_class("lx-command-tab");
            nav.append(&button);
            button
        })
        .collect();
    let nav_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .child(&nav)
        .build();
    let folder = Entry::builder()
        .placeholder_text("输入新目录，按 Enter 查找文件")
        .max_length(4096)
        .build();
    folder.add_css_class("lx-folder-input");
    folder.set_icon_from_icon_name(gtk::EntryIconPosition::Primary, Some("folder-symbolic"));
    folder.set_icon_from_icon_name(
        gtk::EntryIconPosition::Secondary,
        Some("document-open-symbolic"),
    );
    folder.set_icon_tooltip_text(gtk::EntryIconPosition::Secondary, Some("选择目录"));
    root.append(&nav_scroll);
    root.append(&folder);
    let title = Label::new(None);
    title.add_css_class("lx-command-caption");
    title.set_xalign(0.0);
    title.set_ellipsize(pango::EllipsizeMode::End);
    title.set_max_width_chars(1);
    root.append(&title);
    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::Single);
    list.add_css_class("lx-command-results");
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .hexpand(true)
        .child(&list)
        .build();
    let content = Stack::new();
    content.set_vexpand(true);
    content.add_named(&scroll, Some("results"));
    let empty_box = GtkBox::new(Orientation::Vertical, 12);
    empty_box.set_halign(Align::Center);
    empty_box.set_valign(Align::Center);
    let empty_icon = gtk::Image::from_icon_name("system-search-symbolic");
    empty_icon.set_pixel_size(32);
    empty_icon.add_css_class("lx-command-empty-icon");
    empty_box.append(&empty_icon);
    let empty = Label::new(None);
    empty.add_css_class("lx-command-empty");
    empty.set_wrap(true);
    empty_box.append(&empty);
    content.add_named(&empty_box, Some("empty"));
    root.append(&content);

    let confirmation = GtkBox::new(Orientation::Vertical, 10);
    confirmation.add_css_class("lx-command-confirmation");
    confirmation.set_visible(false);
    let confirm_text = Label::new(None);
    confirm_text.set_xalign(0.0);
    confirm_text.set_wrap(true);
    confirm_text.set_wrap_mode(pango::WrapMode::WordChar);
    confirm_text.set_max_width_chars(50);
    confirmation.append(&confirm_text);
    let actions = GtkBox::new(Orientation::Horizontal, 8);
    actions.set_halign(Align::End);
    let cancel_confirm = Button::with_label("取消");
    cancel_confirm.add_css_class("lx-command-cancel");
    let confirm = Button::with_label("确认执行");
    confirm.add_css_class("suggested-action");
    actions.append(&cancel_confirm);
    actions.append(&confirm);
    confirmation.append(&actions);
    root.append(&confirmation);

    let footer = GtkBox::new(Orientation::Horizontal, 6);
    footer.add_css_class("lx-command-footer");
    let hint = Label::new(Some("↑ ↓ 选择    Enter 执行    Esc 关闭"));
    hint.add_css_class("lx-command-hint");
    hint.set_hexpand(true);
    hint.set_xalign(0.0);
    hint.set_ellipsize(pango::EllipsizeMode::End);
    let prev = Button::from_icon_name("go-previous-symbolic");
    prev.set_tooltip_text(Some("上一页"));
    let next = Button::from_icon_name("go-next-symbolic");
    next.set_tooltip_text(Some("下一页"));
    let refresh = Button::from_icon_name("view-refresh-symbolic");
    refresh.set_tooltip_text(Some("刷新当前内容"));
    for button in [&prev, &next, &refresh] {
        button.add_css_class("lx-command-footer-button");
    }
    footer.append(&hint);
    footer.append(&prev);
    footer.append(&next);
    footer.append(&refresh);
    root.append(&footer);
    let panel = Rc::new(ToolPanel {
        id: NEXT_PANEL.fetch_add(1, Ordering::Relaxed),
        window,
        state: state.clone(),
        jobs: state.tool_jobs.clone(),
        generation: Cell::new(0),
        request: RefCell::new(request.clone()),
        result: RefCell::new(ToolPage::default()),
        offset: Cell::new(0),
        search,
        syncing_search: Cell::new(false),
        folder,
        title,
        tabs,
        list,
        content,
        empty,
        prev,
        next,
        pending: RefCell::new(None),
        confirmation,
        confirm_text,
        confirm,
        busy: Cell::new(false),
        cancel: Cancellation::default(),
    });
    for (button, (_, request)) in panel.tabs.iter().zip(requests) {
        let weak = Rc::downgrade(&panel);
        button.connect_clicked(move |_| {
            if let Some(panel) = weak.upgrade() {
                panel.load(request.clone());
            }
        });
    }
    let weak = Rc::downgrade(&panel);
    panel.search.connect_changed(move |entry| {
        if let Some(panel) = weak.upgrade() {
            if !panel.syncing_search.get() {
                panel.load(ToolRequest::Palette(entry.text().to_string()));
            }
        }
    });
    let weak = Rc::downgrade(&panel);
    panel.search.connect_activate(move |_| {
        if let Some(panel) = weak.upgrade() {
            panel.activate(
                panel
                    .list
                    .selected_row()
                    .map(|row| row.index().max(0) as usize)
                    .unwrap_or(0),
            );
        }
    });
    let weak = Rc::downgrade(&panel);
    panel.folder.connect_activate(move |entry| {
        if let Some(panel) = weak.upgrade() {
            let text = entry.text();
            if !text.trim().is_empty() {
                let next = folders::with_path(&panel.request.borrow(), text.trim().into());
                panel.load(next);
            }
        }
    });
    let weak = Rc::downgrade(&panel);
    panel.folder.connect_icon_release(move |_, position| {
        if position != gtk::EntryIconPosition::Secondary {
            return;
        }
        let Some(panel) = weak.upgrade() else {
            return;
        };
        let weak = Rc::downgrade(&panel);
        let generation = panel.generation.get();
        gtk::FileDialog::new().select_folder(
            Some(&panel.window),
            None::<&gio::Cancellable>,
            move |result| {
                if let (Some(panel), Ok(file)) = (weak.upgrade(), result) {
                    if panel.generation.get() != generation {
                        return;
                    }
                    if let Some(path) = file.path() {
                        let next = folders::with_path(&panel.request.borrow(), path);
                        panel.load(next);
                    }
                }
            },
        );
    });
    let weak = Rc::downgrade(&panel);
    panel.list.connect_row_selected(move |_, _| {
        if let Some(panel) = weak.upgrade() {
            panel.pending.borrow_mut().take();
            panel.confirmation.set_visible(false);
        }
    });
    let weak = Rc::downgrade(&panel);
    panel.list.connect_row_activated(move |_, row| {
        if let Some(panel) = weak.upgrade() {
            panel.activate(row.index().max(0) as usize);
        }
    });
    for (button, forward) in [(&panel.prev, false), (&panel.next, true)] {
        let weak = Rc::downgrade(&panel);
        button.connect_clicked(move |_| {
            if let Some(panel) = weak.upgrade() {
                panel.page(forward);
            }
        });
    }
    let weak = Rc::downgrade(&panel);
    refresh.connect_clicked(move |_| {
        if let Some(panel) = weak.upgrade() {
            let request = panel.request.borrow().clone();
            panel.load(request);
        }
    });
    let weak = Rc::downgrade(&panel);
    cancel_confirm.connect_clicked(move |_| {
        if let Some(panel) = weak.upgrade() {
            panel.pending.borrow_mut().take();
            panel.confirmation.set_visible(false);
        }
    });
    let weak = Rc::downgrade(&panel);
    panel.confirm.connect_clicked(move |_| {
        if let Some(panel) = weak.upgrade() {
            let command = panel.pending.borrow_mut().take();
            if let Some(command) = command {
                panel.execute(command);
            }
        }
    });
    let id = panel.id;
    panel.window.connect_destroy(move |_| {
        let removed = PANEL.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot.as_ref().is_some_and(|p| p.id == id) {
                slot.take()
            } else {
                None
            }
        });
        if let Some(panel) = removed {
            panel.jobs.cancel();
            panel.cancel.cancel();
        }
    });
    panel.window.connect_close_request(move |_| {
        let removed = PANEL.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot.as_ref().is_some_and(|p| p.id == id) {
                slot.take()
            } else {
                None
            }
        });
        if let Some(panel) = removed {
            panel.jobs.cancel();
            panel.cancel.cancel();
        }
        glib::Propagation::Proceed
    });
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = Rc::downgrade(&panel);
    keys.connect_key_pressed(move |_, key, _, modifiers| {
        if key == gdk4::Key::Escape {
            if let Some(panel) = weak.upgrade() {
                panel.window.close();
            }
            glib::Propagation::Stop
        } else if key == gdk4::Key::Down || key == gdk4::Key::Up {
            if let Some(panel) = weak.upgrade() {
                if panel.search.has_focus()
                    || panel
                        .search
                        .delegate()
                        .and_downcast::<gtk::Text>()
                        .is_some_and(|text| text.has_focus())
                {
                    let current = panel
                        .list
                        .selected_row()
                        .map(|row| row.index())
                        .unwrap_or(0);
                    if let Some(row) = panel.list.row_at_index(current) {
                        panel.list.select_row(Some(&row));
                        row.grab_focus();
                    }
                    return glib::Propagation::Stop;
                }
            }
            glib::Propagation::Proceed
        } else if key == gdk4::Key::k && modifiers.contains(gdk4::ModifierType::CONTROL_MASK) {
            if let Some(panel) = weak.upgrade() {
                panel.load(ToolRequest::Palette(String::new()));
                panel.search.grab_focus();
            }
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    panel.window.add_controller(keys);
    PANEL.with(|slot| *slot.borrow_mut() = Some(panel.clone()));
    panel.load(request);
    panel.window.present();
    panel.search.grab_focus();
}

impl ToolPanel {
    fn load(&self, request: ToolRequest) {
        if self.busy.get() {
            return;
        }
        self.generation.set(self.generation.get().wrapping_add(1));
        let generation = self.generation.get();
        let id = self.id;
        *self.request.borrow_mut() = request.clone();
        self.offset.set(0);
        self.pending.borrow_mut().take();
        self.confirmation.set_visible(false);
        let (active, query) = match &request {
            ToolRequest::Palette(text) => (0, text.as_str()),
            ToolRequest::History(HistoryOrder::Recent, _) => (1, ""),
            ToolRequest::History(HistoryOrder::MostPlayed, _) => (2, ""),
            ToolRequest::Health | ToolRequest::Candidates(..) => (3, ""),
            ToolRequest::QuickFiles | ToolRequest::Files(_) => (4, ""),
            ToolRequest::Folders(_) => (5, ""),
            ToolRequest::Feature(_) => (0, ""),
        };
        self.syncing_search.set(true);
        if self.search.text().as_str() != query {
            self.search.set_text(query);
        }
        self.syncing_search.set(false);
        for (index, tab) in self.tabs.iter().enumerate() {
            if index == active {
                tab.add_css_class("active");
            } else {
                tab.remove_css_class("active");
            }
        }
        let prompt = folders::input_prompt(&request);
        self.folder.set_text("");
        self.folder.set_placeholder_text(prompt);
        self.folder.set_visible(prompt.is_some());
        *self.result.borrow_mut() = ToolPage::default();
        self.render();
        self.title.set_text("正在加载…");
        self.empty.set_text("正在加载…");
        self.jobs
            .submit(Arc::downgrade(&self.state), request, move |result| {
                glib::idle_add_once(move || {
                    let panel = PANEL.with(|slot| slot.borrow().clone());
                    if let Some(panel) =
                        panel.filter(|p| p.id == id && p.generation.get() == generation)
                    {
                        match result {
                            Ok(result) => {
                                *panel.result.borrow_mut() = result;
                                panel.render();
                            }
                            Err(error) => {
                                panel.title.set_text("暂时无法加载");
                                panel.empty.set_text(&error.to_string());
                            }
                        }
                    }
                });
            });
    }
    fn render(&self) {
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        let result = self.result.borrow();
        self.title.set_text(&result.title);
        self.title.set_tooltip_text(Some(&result.title));
        self.content
            .set_visible_child_name(if result.rows.is_empty() {
                "empty"
            } else {
                "results"
            });
        self.empty.set_text(match &*self.request.borrow() {
            ToolRequest::Files(_) => "没有发现需要重新定位的文件",
            ToolRequest::Candidates(..) => "暂时没有找到合适的候选歌曲",
            _ => "没有匹配结果\n试试歌名、歌单名，或“播放”“轻量”等命令",
        });
        let (previous, next) = match *self.request.borrow() {
            ToolRequest::History(_, number) => (number > 1, result.has_more),
            _ => (
                self.offset.get() > 0,
                self.offset.get() + 50 < result.rows.len(),
            ),
        };
        self.prev.set_visible(previous || next);
        self.next.set_visible(previous || next);
        self.prev.set_sensitive(previous);
        self.next.set_sensitive(next);
        let limit = if matches!(*self.request.borrow(), ToolRequest::History(..)) {
            51
        } else {
            50
        };
        for item in result.rows.iter().skip(self.offset.get()).take(limit) {
            let row = gtk::ListBoxRow::new();
            row.set_activatable(item.command.is_some());
            row.set_selectable(item.command.is_some());
            row.add_css_class("lx-command-row");
            let body = GtkBox::new(Orientation::Horizontal, 12);
            let (icon, description, badge) = presentation(item.command.as_ref());
            let icon = gtk::Image::from_icon_name(icon);
            icon.set_pixel_size(18);
            icon.add_css_class("lx-command-icon");
            icon.set_valign(Align::Center);
            body.append(&icon);
            let text = GtkBox::new(Orientation::Vertical, 3);
            text.set_hexpand(true);
            let (primary, secondary) = match item.command.as_ref() {
                Some(Command::Play(music)) => {
                    let name = music.display_title();
                    let detail = item
                        .label
                        .strip_prefix(&name)
                        .map(|s| s.trim_start_matches(" · ").to_string())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "播放这首歌曲".into());
                    (name, detail)
                }
                Some(Command::Replace { music, .. }) => (
                    music.display_title(),
                    format!("{} · 选用这个播放来源", music.source.alias()),
                ),
                None => item
                    .label
                    .split_once(" · ")
                    .map(|(title, detail)| (title.to_string(), detail.to_string()))
                    .unwrap_or((item.label.clone(), description.into())),
                _ => (item.label.clone(), description.into()),
            };
            let label = Label::new(Some(&primary));
            label.add_css_class("lx-command-row-title");
            label.set_xalign(0.0);
            label.set_ellipsize(pango::EllipsizeMode::End);
            label.set_max_width_chars(1);
            text.append(&label);
            let detail = Label::new(Some(&secondary));
            detail.add_css_class("lx-command-row-detail");
            detail.set_xalign(0.0);
            detail.set_ellipsize(pango::EllipsizeMode::End);
            detail.set_max_width_chars(1);
            text.append(&detail);
            body.append(&text);
            if !badge.is_empty() {
                let badge = Label::new(Some(badge));
                badge.add_css_class("lx-command-badge");
                badge.set_valign(Align::Center);
                body.append(&badge);
            }
            row.set_tooltip_text(Some(&item.label));
            row.set_child(Some(&body));
            self.list.append(&row);
        }
        let first = (0..limit)
            .filter_map(|index| self.list.row_at_index(index as i32))
            .find(|row| row.is_selectable());
        if let Some(row) = first {
            self.list.select_row(Some(&row));
        }
    }
    fn page(&self, forward: bool) {
        if self.busy.get() {
            return;
        }
        let request = self.request.borrow().clone();
        if let ToolRequest::History(order, number) = request {
            if forward && self.result.borrow().has_more {
                self.load(ToolRequest::History(order, number + 1));
            } else if !forward && number > 1 {
                self.load(ToolRequest::History(order, number - 1));
            }
        } else {
            let offset = self.offset.get();
            let len = self.result.borrow().rows.len();
            if forward && offset + 50 < len {
                self.offset.set(offset + 50);
            } else if !forward {
                self.offset.set(offset.saturating_sub(50));
            }
            self.render();
        }
    }
    fn activate(&self, index: usize) {
        if self.busy.get() {
            return;
        }
        let command = self
            .result
            .borrow()
            .rows
            .get(self.offset.get() + index)
            .and_then(|row| row.command.clone());
        let Some(command) = command else {
            return;
        };
        if command.needs_confirmation() {
            let label = self.result.borrow().rows[self.offset.get() + index]
                .label
                .clone();
            *self.pending.borrow_mut() = Some(command);
            self.confirmation.set_visible(true);
            self.confirm_text.set_text(&format!("确认执行“{label}”？"));
        } else {
            self.execute(command);
        }
    }
    fn execute(&self, command: Command) {
        if self.busy.replace(true) {
            return;
        }
        self.set_inputs_sensitive(false);
        self.jobs.cancel();
        self.generation.set(self.generation.get().wrapping_add(1));
        self.confirmation.set_visible(false);
        let id = self.id;
        let state = self.state.clone();
        let cancel = self.cancel.clone();
        self.title.set_text("正在执行…");
        if !crate::core::worker::spawn_work(move || {
            let result = commands::execute(&state, command, &cancel);
            glib::idle_add_once(move || {
                if let Some(panel) = PANEL
                    .with(|slot| slot.borrow().clone())
                    .filter(|p| p.id == id)
                {
                    panel.busy.set(false);
                    panel.set_inputs_sensitive(true);
                    match result {
                        Ok(CommandOutcome::View(request)) => panel.load(request),
                        Ok(CommandOutcome::Navigate(_)) => panel.window.close(),
                        Ok(CommandOutcome::Done(message)) => {
                            panel.state.toast(&message);
                            panel.title.set_text(&message);
                        }
                        Err(error) => panel.title.set_text(&error.to_string()),
                    }
                }
            });
        }) {
            self.busy.set(false);
            self.set_inputs_sensitive(true);
            self.title.set_text("后台任务繁忙，请稍后重试");
        }
    }

    fn set_inputs_sensitive(&self, sensitive: bool) {
        self.search.set_sensitive(sensitive);
        self.folder.set_sensitive(sensitive);
        for tab in &self.tabs {
            tab.set_sensitive(sensitive);
        }
    }
}

fn presentation(command: Option<&Command>) -> (&'static str, &'static str, &'static str) {
    match command {
        Some(Command::Folder(_) | Command::View(ToolRequest::Folders(_))) => {
            ("folder-symbolic", "更新或迁移本地文件夹", "曲库")
        }
        Some(Command::Feature(_)) => ("preferences-system-symbolic", "执行当前工具操作", "工具"),
        Some(Command::Toggle) => (
            "media-playback-start-symbolic",
            "控制当前歌曲的播放状态",
            "播放",
        ),
        Some(Command::Next) => ("media-skip-forward-symbolic", "播放队列中的下一首", "播放"),
        Some(Command::Previous) => ("media-skip-backward-symbolic", "返回上一首歌曲", "播放"),
        Some(Command::Lightweight) => (
            "power-profile-power-saver-symbolic",
            "切换轻量界面与视觉效果",
            "偏好",
        ),
        Some(Command::Theme(_)) => ("weather-clear-night-symbolic", "更新应用的主题外观", "外观"),
        Some(Command::Page(_)) => ("go-jump-symbolic", "跳转到应用页面", "导航"),
        Some(Command::Playlist(_)) => ("view-list-symbolic", "打开并浏览这个歌单", "歌单"),
        Some(Command::Play(_)) => ("audio-x-generic-symbolic", "播放这首歌曲", "歌曲"),
        Some(Command::Radio(_)) => (
            "network-wireless-symbolic",
            "连接并播放这个网络电台",
            "电台",
        ),
        Some(Command::Retry) => (
            "view-refresh-symbolic",
            "解除冷却，重新解析当前歌曲",
            "音源",
        ),
        Some(Command::Replace { .. }) => (
            "audio-x-generic-symbolic",
            "使用这个候选播放当前歌曲",
            "换源",
        ),
        Some(Command::ClearHistory) => (
            "edit-clear-all-symbolic",
            "清空保存在本机的收听记录 · 需要确认",
            "管理",
        ),
        Some(Command::Relink(_)) => (
            "folder-symbolic",
            "更新文件路径，保留歌单关系 · 需要确认",
            "定位",
        ),
        Some(Command::SaveQueue(..)) => ("document-save-symbolic", "将队列保存为新的歌单", "歌单"),
        Some(Command::View(ToolRequest::History(HistoryOrder::Recent, _))) => (
            "document-open-recent-symbolic",
            "找回最近听过的音乐",
            "记录",
        ),
        Some(Command::View(ToolRequest::History(HistoryOrder::MostPlayed, _))) => (
            "view-sort-descending-symbolic",
            "查看常听歌曲和累计收听时间",
            "统计",
        ),
        Some(Command::View(ToolRequest::QuickFiles)) => (
            "folder-symbolic",
            "仅检查文件是否存在，不读取音频内容",
            "曲库",
        ),
        Some(Command::View(ToolRequest::Files(_))) => {
            ("folder-symbolic", "检查本地文件并预览新的位置", "曲库")
        }
        Some(Command::View(ToolRequest::Candidates(..))) => {
            ("edit-find-symbolic", "为当前歌曲查找其他播放来源", "音源")
        }
        Some(Command::View(ToolRequest::Feature(_))) => {
            ("preferences-system-symbolic", "打开工具", "工具")
        }
        Some(Command::View(_)) => (
            "network-workgroup-symbolic",
            "查看解析耗时、失败记录和重试入口",
            "音源",
        ),
        None => ("dialog-information-symbolic", "详细状态", ""),
    }
}
