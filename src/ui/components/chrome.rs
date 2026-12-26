use crate::application::state::AppState;
use crate::core::models::Page;
use crate::ui::*;
use gtk::prelude::*;
use gtk::{
    Align, ApplicationWindow, Box as GtkBox, Button, Entry, Image, Label, MenuButton, Orientation,
    Popover,
};
use pango::EllipsizeMode;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::Arc;

fn is_dark_setting(s: &crate::core::settings::Settings) -> bool {
    let id = if s.theme_id == "auto" {
        let prefer_dark = gtk::Settings::default()
            .map(|gs| gs.is_gtk_application_prefer_dark_theme())
            .unwrap_or(false);
        if prefer_dark {
            &s.theme_dark_id
        } else {
            &s.theme_light_id
        }
    } else {
        &s.theme_id
    };
    crate::ui::theme::Theme::by_id(id).is_dark
}

/// Unified header bar: brand emblem, centred search capsule, quick theme & mode pills,
/// utilities and subtle right-side window controls.
pub(in crate::ui) fn build_header(
    state: &Arc<AppState>,
    window: &ApplicationWindow,
    search: &GtkBox,
) -> (gtk::WindowHandle, Button, Button) {
    let left = GtkBox::new(Orientation::Horizontal, 0);
    left.add_css_class("lx-brand");
    left.set_size_request(208, -1);
    left.set_valign(Align::Fill);
    left.set_vexpand(true);

    let mark = Label::new(Some("♪"));
    mark.add_css_class("lx-brand-mark");
    mark.set_margin_start(6);
    mark.set_valign(Align::Center);
    mark.set_halign(Align::Center);

    let title = Label::new(Some("LX Music"));
    title.add_css_class("lx-app-title");
    title.set_margin_start(8);
    title.set_valign(Align::Center);

    left.append(&mark);
    left.append(&title);

    let right = GtkBox::new(Orientation::Horizontal, 4);
    right.set_margin_end(2);
    right.set_valign(Align::Center);

    let lightweight_btn = Button::with_label(if state.policy().lightweight {
        "轻量 · 开"
    } else {
        "轻量"
    });
    lightweight_btn.add_css_class("lx-more-menu-item");
    lightweight_btn.add_css_class("lx-lightweight-toggle");
    lightweight_btn.set_halign(Align::Fill);
    if let Some(label) = lightweight_btn.child().and_downcast::<Label>() {
        label.set_xalign(0.0);
    }
    if state.policy().lightweight {
        lightweight_btn.add_css_class("active");
    }
    lightweight_btn.set_tooltip_text(Some(
        "轻量模式：减少动效、频谱与背景绘制，保留页面布局和播放操作",
    ));

    let more_menu = MenuButton::new();
    more_menu.set_icon_name("open-menu-symbolic");
    more_menu.add_css_class("lx-icon-btn");
    more_menu.set_tooltip_text(Some("更多功能与本地导入"));
    let menu_box = GtkBox::new(Orientation::Vertical, 2);
    menu_box.set_size_request(192, -1);
    menu_box.set_margin_top(6);
    menu_box.set_margin_bottom(6);
    menu_box.set_margin_start(6);
    menu_box.set_margin_end(6);
    let menu_pop = Popover::new();
    menu_pop.add_css_class("lx-more-menu-pop");
    menu_pop.set_has_arrow(false);
    menu_pop.set_child(Some(&menu_box));
    more_menu.set_popover(Some(&menu_pop));

    let tools_btn = Button::with_label("命令面板  ·  Ctrl+K");
    tools_btn.add_css_class("lx-tools-button");
    tools_btn.add_css_class("lx-more-menu-item");
    tools_btn.set_halign(Align::Fill);
    if let Some(label) = tools_btn.child().and_downcast::<Label>() {
        label.set_xalign(0.0);
    }
    tools_btn.set_tooltip_text(Some("命令面板、最近播放、音源状态与文件巡检 · Ctrl+K"));
    {
        let state_tools = state.clone();
        let window_tools = window.downgrade();
        let pop = menu_pop.clone();
        tools_btn.connect_clicked(move |_| {
            pop.popdown();
            if let Some(window) = window_tools.upgrade() {
                crate::ui::tools::show(
                    &window,
                    &state_tools,
                    crate::application::commands::ToolRequest::Palette(String::new()),
                );
            }
        });
    }

    let refresh = Button::with_label("刷新当前页面");
    refresh.add_css_class("lx-more-menu-item");
    refresh.set_halign(Align::Fill);
    if let Some(label) = refresh.child().and_downcast::<Label>() {
        label.set_xalign(0.0);
    }
    {
        let state = state.clone();
        let pop = menu_pop.clone();
        refresh.connect_clicked(move |_| {
            pop.popdown();
            if *state.navigation.page.lock() == Page::Search {
                state.request_search();
            } else {
                state.source_epoch.fetch_add(1, Ordering::Relaxed);
                state.bump_settings_ui();
            }
        });
    }

    {
        let state = state.clone();
        let pop = menu_pop.clone();
        lightweight_btn.connect_clicked(move |_| {
            pop.popdown();
            use crate::core::settings::LightweightMode;
            let enabled = state.update_settings(|s| {
                s.lightweight_mode = match s.lightweight_mode {
                    LightweightMode::Off | LightweightMode::AutoTray => LightweightMode::On,
                    LightweightMode::On => LightweightMode::Off,
                };
                s.lightweight_mode == LightweightMode::On
            });
            state.persist();
            state.bump_settings_ui();
            state.toast(if enabled {
                "已开启轻量模式：减少视觉效果，保留当前布局"
            } else {
                "已关闭轻量模式：已恢复原有视觉效果"
            });
        });
    }

    let import_files = Button::with_label("导入本地音乐");
    let import_dir = Button::with_label("导入文件夹（含子文件夹）");
    let about = Button::with_label("关于 LX Music");
    for b in [&import_files, &import_dir, &about] {
        b.add_css_class("lx-more-menu-item");
        b.set_halign(Align::Fill);
        if let Some(label) = b.child().and_downcast::<Label>() {
            label.set_xalign(0.0);
        }
    }
    menu_box.append(&tools_btn);
    menu_box.append(&refresh);
    menu_box.append(&lightweight_btn);
    menu_box.append(&gtk::Separator::new(Orientation::Horizontal));
    menu_box.append(&import_files);
    menu_box.append(&import_dir);
    menu_box.append(&gtk::Separator::new(Orientation::Horizontal));
    menu_box.append(&about);
    {
        let state = state.clone();
        let win = window.clone();
        let pop = menu_pop.clone();
        import_files.connect_clicked(move |_| {
            pop.popdown();
            pick_local_files(&win, state.clone());
        });
    }
    {
        let state = state.clone();
        let win = window.clone();
        let pop = menu_pop.clone();
        import_dir.connect_clicked(move |_| {
            pop.popdown();
            pick_local_dir(&win, state.clone());
        });
    }
    {
        let pop = menu_pop.clone();
        let state = state.clone();
        about.connect_clicked(move |_| {
            pop.popdown();
            *state.navigation.setting_tab.lock() = crate::core::models::SettingTab::About;
            state.goto_page(Page::Setting);
        });
    }

    let dark_now = is_dark_setting(&state.settings.read());
    let theme_btn = Button::from_icon_name(if dark_now {
        "weather-clear-symbolic"
    } else {
        "weather-clear-night-symbolic"
    });
    theme_btn.add_css_class("lx-icon-btn");
    if dark_now {
        theme_btn.add_css_class("active");
    }
    theme_btn.set_tooltip_text(Some(if dark_now {
        "切换浅色主题"
    } else {
        "切换深色主题"
    }));
    {
        let state = state.clone();
        theme_btn.connect_clicked(move |btn| {
            let next_dark = state.update_settings(|s| {
                let to_dark = !is_dark_setting(s);
                s.theme_id = if to_dark {
                    let t = crate::ui::theme::Theme::by_id(&s.theme_dark_id);
                    if t.is_dark { t.id } else { "tianqing_dark" }.into()
                } else {
                    let t = crate::ui::theme::Theme::by_id(&s.theme_light_id);
                    if !t.is_dark { t.id } else { "tianqing" }.into()
                };
                to_dark
            });
            btn.set_icon_name(if next_dark {
                "weather-clear-symbolic"
            } else {
                "weather-clear-night-symbolic"
            });
            btn.set_tooltip_text(Some(if next_dark {
                "切换浅色主题"
            } else {
                "切换深色主题"
            }));
            if next_dark {
                btn.add_css_class("active");
            } else {
                btn.remove_css_class("active");
            }
            state.persist();
            state.bump_settings_ui();
        });
    }

    let mini_btn = Button::with_label("迷你");
    mini_btn.add_css_class("lx-header-pill");
    mini_btn.add_css_class("lx-mini-toggle");
    mini_btn.set_widget_name("mini-toggle");
    mini_btn.set_tooltip_text(Some("切换迷你播放器模式"));

    let min_btn = Button::from_icon_name("window-minimize-symbolic");
    min_btn.add_css_class("lx-win-btn");
    min_btn.set_focusable(false);
    min_btn.set_tooltip_text(Some("最小化"));
    {
        let win = window.clone();
        min_btn.connect_clicked(move |_| win.minimize());
    }

    let max_btn = Button::from_icon_name("window-maximize-symbolic");
    max_btn.add_css_class("lx-win-btn");
    max_btn.set_focusable(false);
    max_btn.set_tooltip_text(Some("最大化 / 还原"));
    {
        let win = window.clone();
        max_btn.connect_clicked(move |_| {
            if win.is_maximized() {
                win.unmaximize();
            } else {
                win.maximize();
            }
        });
    }

    let close_btn = Button::from_icon_name("window-close-symbolic");
    close_btn.add_css_class("lx-win-btn");
    close_btn.add_css_class("lx-win-close");
    close_btn.set_focusable(false);
    close_btn.set_tooltip_text(Some("关闭窗口"));
    {
        let win = window.clone();
        close_btn.connect_clicked(move |_| win.close());
    }

    right.append(&theme_btn);
    right.append(&more_menu);
    right.append(&mini_btn);
    right.append(&min_btn);
    right.append(&max_btn);
    right.append(&close_btn);

    // Keep the compact title bar within the mini player's width. The widgets
    // remain owned by the header; this observer must not keep the window alive.
    let full_only = [
        theme_btn.upcast::<gtk::Widget>(),
        more_menu.upcast(),
        max_btn.upcast(),
    ]
    .map(|widget| widget.downgrade());
    window.connect_css_classes_notify(move |window| {
        let full = !window.has_css_class("lx-mini");
        for widget in &full_only {
            if let Some(widget) = widget.upgrade() {
                widget.set_visible(full);
            }
        }
    });

    let brand = left.downgrade();
    let brand_title = title.downgrade();
    window.connect_css_classes_notify(move |window| {
        let compact = window.has_css_class("lx-compact") || window.has_css_class("lx-mini");
        if let Some(brand) = brand.upgrade() {
            brand.set_size_request(if compact { 60 } else { 208 }, -1);
        }
        if let Some(title) = brand_title.upgrade() {
            title.set_visible(!compact);
        }
    });
    search.set_halign(Align::Center);
    search.set_valign(Align::Center);
    let center = gtk::CenterBox::new();
    center.set_start_widget(Some(&left));
    center.set_center_widget(Some(search));
    center.set_end_widget(Some(&right));
    center.set_hexpand(true);
    center.set_vexpand(true);
    center.set_valign(Align::Fill);

    // 58px bar with a hairline; the WindowHandle makes it drag the frameless window.
    let bar = GtkBox::new(Orientation::Vertical, 0);
    bar.add_css_class("lx-header");
    bar.set_valign(Align::Start);
    bar.append(&center);

    let handle = gtk::WindowHandle::new();
    handle.set_child(Some(&bar));
    (handle, lightweight_btn, mini_btn)
}

type SidebarNavButtons = Rc<RefCell<Vec<(Page, Button)>>>;
type SidebarEntry = (Page, &'static str, &'static str);

pub(in crate::ui) fn build_sidebar(state: &Arc<AppState>) -> (GtkBox, SidebarNavButtons) {
    let bar = GtkBox::new(Orientation::Vertical, 0);
    bar.add_css_class("lx-sidebar");

    let nav = GtkBox::new(Orientation::Vertical, 0);
    nav.add_css_class("lx-nav");
    nav.set_vexpand(true);
    let buttons = Rc::new(RefCell::new(Vec::new()));

    let sections: [(&str, &[SidebarEntry]); 3] = [
        (
            "发现",
            &[
                (Page::SongList, "歌单精选", "view-grid-symbolic"),
                (
                    Page::Leaderboard,
                    "巅峰榜单",
                    "view-sort-descending-symbolic",
                ),
                (Page::Radio, "网络电台", "network-wireless-symbolic"),
                (Page::Search, "搜索音乐", "system-search-symbolic"),
            ],
        ),
        (
            "我的音乐",
            &[
                (Page::List, "我喜欢的音乐", "emblem-favorite-symbolic"),
                (Page::Download, "下载管理", "folder-download-symbolic"),
            ],
        ),
        (
            "系统",
            &[(Page::Setting, "偏好设置", "emblem-system-symbolic")],
        ),
    ];

    for (group_title, items) in sections {
        let group_label = Label::new(Some(group_title));
        group_label.add_css_class("lx-sidebar-group-title");
        group_label.set_halign(Align::Start);
        nav.append(&group_label);

        for &(page, text, icon_name) in items.iter() {
            let content = GtkBox::new(Orientation::Horizontal, 0);
            let is_active = *state.navigation.page.lock() == page;

            let icon: gtk::Widget = if page == Page::List {
                crate::ui::icon::favorite_outline(20).upcast()
            } else {
                let icon = Image::from_icon_name(icon_name);
                icon.set_pixel_size(20);
                icon.upcast()
            };
            icon.add_css_class("lx-nav-icon");
            icon.set_margin_start(11);
            icon.set_margin_end(9);
            icon.set_valign(Align::Center);

            let label = Label::new(Some(text));
            label.add_css_class("lx-nav-text");
            label.set_halign(Align::Start);
            label.set_hexpand(true);

            content.append(&icon);
            content.append(&label);

            if page == Page::Download {
                let badge = Label::new(Some("…"));
                badge.add_css_class("lx-nav-badge");
                badge.set_widget_name("nav-badge");
                badge.set_halign(Align::End);
                badge.set_valign(Align::Center);
                badge.set_margin_end(11);
                content.append(&badge);
            }

            let btn = Button::new();
            btn.set_child(Some(&content));
            btn.set_tooltip_text(Some(text));
            btn.set_halign(Align::Fill);
            if is_active {
                btn.add_css_class("active");
            }
            let state = state.clone();
            btn.connect_clicked(move |_| {
                if page == Page::List {
                    *state.navigation.current_list_id.lock() =
                        crate::core::models::LIST_LOVE.into();
                }
                state.goto_page(page);
            });
            nav.append(&btn);
            buttons.borrow_mut().push((page, btn));
        }
    }
    bar.append(&nav);

    let library = Button::new();
    library.add_css_class("lx-sidebar-library");
    library.set_tooltip_text(Some("本地歌曲 · 导入文件或文件夹"));
    let content = GtkBox::new(Orientation::Horizontal, 9);
    let dot = Image::from_icon_name("folder-music-symbolic");
    dot.set_pixel_size(18);
    dot.set_valign(Align::Center);
    content.append(&dot);
    let text = GtkBox::new(Orientation::Vertical, 2);
    text.add_css_class("lx-nav-text");
    for (label, class) in [
        ("本地音乐", "lx-sidebar-library-title"),
        ("导入与管理歌曲", "lx-sidebar-library-sub"),
    ] {
        let label = Label::new(Some(label));
        label.add_css_class(class);
        label.set_halign(Align::Start);
        text.append(&label);
    }
    content.append(&text);
    library.set_child(Some(&content));
    let state = state.clone();
    library.connect_clicked(move |_| {
        *state.navigation.current_list_id.lock() = crate::core::models::LIST_LOCAL.into();
        state.goto_page(Page::List);
    });
    bar.append(&library);
    buttons.borrow_mut().push((Page::List, library));
    (bar, buttons)
}

pub(in crate::ui) fn set_compact_navigation(
    window: &ApplicationWindow,
    sidebar: &GtkBox,
    compact: bool,
) {
    if compact {
        window.add_css_class("lx-compact");
    } else {
        window.remove_css_class("lx-compact");
    }
    sidebar.set_size_request(if compact { 60 } else { 208 }, -1);
    fn visit(widget: &gtk::Widget, compact: bool) {
        if widget.has_css_class("lx-nav-text")
            || widget.has_css_class("lx-sidebar-group-title")
            || widget.has_css_class("lx-nav-badge")
        {
            widget.set_visible(!compact);
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            visit(&current, compact);
            child = current.next_sibling();
        }
    }
    visit(sidebar.upcast_ref(), compact);
}

pub(in crate::ui) fn pending_download_count(state: &Arc<AppState>) -> anyhow::Result<usize> {
    state.db.try_pending_download_count()
}

pub(in crate::ui) fn build_toolbar(
    state: &Arc<AppState>,
    window: &ApplicationWindow,
) -> (GtkBox, Entry) {
    let capsule = GtkBox::new(Orientation::Horizontal, 0);
    capsule.add_css_class("lx-search-capsule");
    capsule.set_valign(Align::Center);
    capsule.set_hexpand(false);

    let icon = Image::from_icon_name("system-search-symbolic");
    icon.set_pixel_size(13);
    icon.set_margin_start(15);
    icon.set_valign(Align::Center);

    let search = Entry::new();
    search.set_placeholder_text(Some("搜索音乐、歌手、歌单或专辑..."));
    search.add_css_class("lx-search-field");
    search.set_hexpand(true);
    search.set_valign(Align::Center);
    search.set_margin_start(8);
    search.set_text(&state.navigation.search_text.lock());

    let clear_icon = Image::from_icon_name("window-close-symbolic");
    clear_icon.set_pixel_size(8);
    let clear = Button::new();
    clear.add_css_class("lx-search-clear");
    clear.set_child(Some(&clear_icon));
    clear.set_valign(Align::Center);
    clear.set_halign(Align::End);
    clear.set_margin_end(10);
    clear.set_tooltip_text(Some("清空"));
    clear.set_visible(!search.text().is_empty());

    {
        let entry = search.clone();
        let state = state.clone();
        clear.connect_clicked(move |_| {
            entry.set_text("");
            *state.navigation.search_text.lock() = String::new();
        });
    }

    let submit = {
        let state = state.clone();
        Rc::new(move |entry: &Entry| {
            *state.navigation.search_text.lock() = entry.text().to_string();
            state.request_search();
        }) as Rc<dyn Fn(&Entry)>
    };

    // Recent keywords hang under the field: typing narrows the list, a click fills
    // the box and runs the search.
    let suggest_pop = Popover::new();
    suggest_pop.add_css_class("lx-suggest-pop");
    suggest_pop.set_has_arrow(false);
    suggest_pop.set_autohide(false);
    let suggest_box = GtkBox::new(Orientation::Vertical, 2);
    suggest_box.add_css_class("lx-suggest");
    suggest_box.set_size_request(320, -1);
    let suggest_head = Label::new(Some("最近搜索"));
    suggest_head.add_css_class("lx-suggest-head");
    suggest_head.set_halign(Align::Start);
    suggest_box.append(&suggest_head);
    let suggest_list = GtkBox::new(Orientation::Vertical, 0);
    suggest_box.append(&suggest_list);
    suggest_pop.set_child(Some(&suggest_box));
    suggest_pop.set_parent(&search);

    let suppress = Rc::new(Cell::new(false));
    let composing = Rc::new(Cell::new(false));
    let pending = Rc::new(Cell::new(0u32));
    {
        let click = gtk::GestureClick::new();
        click.set_button(0);
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        let entry = search.downgrade();
        let pop = suggest_pop.clone();
        let pending = pending.clone();
        click.connect_pressed(move |gesture, _, click_x, click_y| {
            let (Some(entry), Some(widget)) = (entry.upgrade(), gesture.widget()) else {
                return;
            };
            if gesture
                .current_event()
                .and_then(|event| event.surface())
                .is_some_and(|surface| Some(surface) == pop.surface())
            {
                return;
            }
            if widget
                .pick(click_x, click_y, gtk::PickFlags::DEFAULT)
                .is_some_and(|target| target == entry || target.is_ancestor(&entry))
            {
                return;
            }
            pending.set(pending.get().wrapping_add(1));
            pop.popdown();
        });
        window.add_controller(click);
    }
    let focus = gtk::EventControllerFocus::new();
    {
        let pop = suggest_pop.clone();
        let pending = pending.clone();
        focus.connect_leave(move |_| {
            pending.set(pending.get().wrapping_add(1));
            pop.popdown();
        });
    }
    search.add_controller(focus.clone());
    if let Some(text) = search.delegate().and_downcast::<gtk::Text>() {
        let composing = composing.clone();
        let pending = pending.clone();
        let pop = suggest_pop.clone();
        text.connect_preedit_changed(move |_, preedit| {
            composing.set(!preedit.is_empty());
            if composing.get() {
                pending.set(pending.get().wrapping_add(1));
                pop.popdown();
            }
        });
    }
    {
        let keys = gtk::EventControllerKey::new();
        let pop = suggest_pop.clone();
        let pending = pending.clone();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape {
                pending.set(pending.get().wrapping_add(1));
                if pop.is_visible() {
                    pop.popdown();
                    return glib::Propagation::Stop;
                }
            }
            glib::Propagation::Proceed
        });
        search.add_controller(keys);
    }
    // Last successfully read history, reused when the DB is busy.
    let snapshot: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let refresh_suggest = {
        let state = state.clone();
        let suggest_list = suggest_list.clone();
        let suggest_pop = suggest_pop.clone();
        let search_c = search.downgrade();
        let submit = submit.clone();
        let suppress = suppress.clone();
        let composing = composing.clone();
        let pending = pending.clone();
        let snapshot = snapshot.clone();
        Rc::new(move |entry: &Entry| {
            if !state.settings.read().search_show_history {
                suggest_pop.popdown();
                return;
            }
            if suppress.get() {
                return;
            }
            // A popover can only be raised once its anchor sits in a mapped toplevel;
            // programmatic `set_text` (startup prefill, hotkeys) must not realize it early.
            if !entry.is_mapped() || !focus.contains_focus() || composing.get() {
                return;
            }
            let query = entry.text().trim().to_lowercase();
            // Never block the main loop on the DB: fall back to the last snapshot
            // when a worker is mid-write.
            match state.db.try_history(8) {
                Ok(Some(fresh)) => *snapshot.borrow_mut() = fresh,
                Ok(None) => {}
                Err(error) => entry.set_tooltip_text(Some(&format!("读取搜索历史失败: {error}"))),
            }
            let items: Vec<String> = snapshot
                .borrow()
                .iter()
                .filter(|k| query.is_empty() || k.to_lowercase().contains(&query))
                .cloned()
                .collect();
            while let Some(child) = suggest_list.first_child() {
                suggest_list.remove(&child);
            }
            if items.is_empty() {
                suggest_pop.popdown();
                return;
            }
            for keyword in items {
                let row = Button::new();
                row.add_css_class("lx-suggest-row");
                row.set_halign(Align::Fill);
                row.set_focus_on_click(false);
                let label = Label::new(Some(&keyword));
                label.set_halign(Align::Start);
                label.set_xalign(0.0);
                label.set_ellipsize(EllipsizeMode::End);
                row.set_child(Some(&label));
                let search_c = search_c.clone();
                let submit = submit.clone();
                let suppress = suppress.clone();
                let pending = pending.clone();
                let pop = suggest_pop.downgrade();
                row.connect_clicked(move |_| {
                    let Some(search_c) = search_c.upgrade() else {
                        return;
                    };
                    suppress.set(true);
                    search_c.set_text(&keyword);
                    suppress.set(false);
                    pending.set(pending.get().wrapping_add(1));
                    if let Some(pop) = pop.upgrade() {
                        pop.popdown();
                    }
                    submit(&search_c);
                });
                suggest_list.append(&row);
            }
            if !suggest_pop.is_visible() {
                suggest_pop.popup();
            }
            // No grab_focus() here: calling it from inside the entry's own
            // `changed` handler re-enters GTK's focus logic.
        }) as Rc<dyn Fn(&Entry)>
    };
    {
        let refresh = refresh_suggest.clone();
        let pending = pending.clone();
        let suppress = suppress.clone();
        search.connect_changed(move |entry| {
            clear_icon_state(entry, entry.text().is_empty());
            let ticket = pending.get().wrapping_add(1);
            pending.set(ticket);
            if suppress.get() {
                return;
            }
            let entry = entry.downgrade();
            let refresh = refresh.clone();
            let pending = pending.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(180), move || {
                if pending.get() == ticket {
                    if let Some(entry) = entry.upgrade() {
                        refresh(&entry);
                    }
                }
            });
        });
    }
    {
        let submit = submit.clone();
        let pop = suggest_pop.clone();
        search.connect_activate(move |entry| {
            pending.set(pending.get().wrapping_add(1));
            pop.popdown();
            submit(entry);
        });
    }

    capsule.append(&icon);
    capsule.append(&search);
    capsule.append(&clear);
    (capsule, search)
}

/// Keeps the trailing clear glyph in sync with the entry contents.
pub(in crate::ui) fn clear_icon_state(_entry: &Entry, empty: bool) {
    // The clear button is found through its parent capsule so the caller does not
    // need to thread another handle around.
    if let Some(parent) = _entry.parent().and_downcast::<GtkBox>() {
        let mut child = parent.first_child();
        while let Some(widget) = child {
            if widget.has_css_class("lx-search-clear") {
                widget.set_visible(!empty);
            }
            child = widget.next_sibling();
        }
    }
}
