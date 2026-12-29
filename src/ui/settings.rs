//! Settings page layout: grouped sidebar, cards, and compact rows.

use crate::application::state::AppState;
use crate::core::models::{Page, PlayMode, Quality, SettingTab};
use crate::ui::theme;
use gtk::glib;
use gtk::prelude::*;
use gtk::{
    Align, ApplicationWindow, Box as GtkBox, Button, DropDown, Entry, EventControllerFocus,
    FileDialog, FlowBox, Label, Orientation, PolicyType, ScrolledWindow, SelectionMode, Switch,
};
use pango::EllipsizeMode;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub fn build(state: &Arc<AppState>, window: &ApplicationWindow) -> GtkBox {
    let page = GtkBox::new(Orientation::Vertical, 0);
    page.add_css_class("lx-page");
    page.add_css_class("lx-settings-page");
    page.set_vexpand(true);
    page.set_hexpand(true);

    let heading = Label::new(Some("偏好设置"));
    heading.add_css_class("lx-page-title");
    heading.set_xalign(0.0);
    heading.set_margin_bottom(16);
    page.append(&heading);

    let tab_items = SettingTab::all();
    let tab_names: Vec<_> = tab_items.iter().map(|(_, title)| *title).collect();
    let compact_nav = DropDown::from_strings(&tab_names);
    compact_nav.add_css_class("lx-setting-compact-nav");
    compact_nav.set_tooltip_text(Some("选择设置分类"));
    compact_nav.set_halign(Align::Start);
    compact_nav.set_margin_bottom(12);
    compact_nav.set_selected(
        tab_items
            .iter()
            .position(|(tab, _)| *tab == *state.navigation.setting_tab.lock())
            .unwrap_or(0) as u32,
    );
    compact_nav.set_visible(window.has_css_class("lx-compact"));
    let state_nav = state.clone();
    compact_nav.connect_selected_notify(move |dropdown| {
        if let Some((tab, _)) = SettingTab::all().get(dropdown.selected() as usize) {
            *state_nav.navigation.setting_tab.lock() = *tab;
            crate::ui::bus::emit(crate::ui::bus::UiWake::Settings);
        }
    });
    page.append(&compact_nav);

    let nav = GtkBox::new(Orientation::Vertical, 2);
    nav.add_css_class("lx-setting-nav");
    let nav_buttons = Rc::new(RefCell::new(Vec::new()));
    const GROUPS: &[(&str, &[SettingTab])] = &[
        (
            "外观",
            &[
                SettingTab::Basic,
                SettingTab::Source,
                SettingTab::PlayDetail,
                SettingTab::DesktopLyric,
            ],
        ),
        (
            "播放",
            &[
                SettingTab::Play,
                SettingTab::SoundEffect,
                SettingTab::HotKey,
            ],
        ),
        (
            "内容",
            &[
                SettingTab::Search,
                SettingTab::List,
                SettingTab::Download,
                SettingTab::Odc,
            ],
        ),
        (
            "网络",
            &[SettingTab::Network, SettingTab::Sync, SettingTab::OpenApi],
        ),
        (
            "系统",
            &[
                SettingTab::Backup,
                SettingTab::Other,
                SettingTab::Update,
                SettingTab::About,
            ],
        ),
    ];
    for (group, tabs) in GROUPS {
        let header = Label::new(Some(*group));
        header.add_css_class("lx-setting-nav-group");
        header.set_halign(Align::Start);
        header.set_xalign(0.0);
        nav.append(&header);
        for tab in *tabs {
            let title = tab_title(*tab);
            let btn = Button::with_label(title);
            btn.set_halign(Align::Fill);
            btn.set_has_frame(false);
            if let Some(label) = btn.child().and_downcast::<Label>() {
                label.set_halign(Align::Start);
                label.set_hexpand(true);
                label.set_xalign(0.0);
            }
            if *state.navigation.setting_tab.lock() == *tab {
                btn.add_css_class("active");
            }
            let state = state.clone();
            let tab = *tab;
            btn.connect_clicked(move |_| {
                *state.navigation.setting_tab.lock() = tab;
                crate::ui::bus::emit(crate::ui::bus::UiWake::Settings);
            });
            nav.append(&btn);
            nav_buttons.borrow_mut().push((tab, btn));
        }
    }
    let nav_scroll = ScrolledWindow::builder()
        .hscrollbar_policy(PolicyType::Never)
        .vscrollbar_policy(PolicyType::Automatic)
        .vexpand(true)
        .hexpand(false)
        .child(&nav)
        .build();
    nav_scroll.add_css_class("lx-setting-nav-scroll");
    nav_scroll.set_has_frame(false);
    nav_scroll.set_visible(!window.has_css_class("lx-compact"));
    let nav_weak = nav_scroll.downgrade();
    let dropdown_weak = compact_nav.downgrade();
    window.connect_css_classes_notify(move |window| {
        let compact = window.has_css_class("lx-compact");
        if let Some(nav) = nav_weak.upgrade() {
            nav.set_visible(!compact);
        }
        if let Some(dropdown) = dropdown_weak.upgrade() {
            dropdown.set_visible(compact);
        }
    });
    // Preview pins the settings rail capsule to 172px.
    nav_scroll.set_size_request(150, -1);
    nav_scroll.set_hexpand(false);
    nav.set_hexpand(true);
    nav.set_vexpand(true);

    let content = GtkBox::new(Orientation::Vertical, 0);
    content.add_css_class("lx-setting-panel");
    content.set_hexpand(true);
    content.set_halign(Align::Fill);
    content.set_valign(Align::Start);
    content.set_size_request(420, -1);
    let source_panel = RefCell::new(fill_settings(&content, state, window));

    let state_c = state.clone();
    let content_c = content.clone();
    let win = window.clone();
    let nav_buttons_c = nav_buttons.clone();
    let last_setting = Rc::new(RefCell::new((
        *state.navigation.setting_tab.lock(),
        state
            .settings_ui_epoch
            .load(std::sync::atomic::Ordering::Relaxed),
    )));
    let last_setting_c = last_setting.clone();
    crate::ui::bind_page_refresh(&page, &[Page::Setting], move || {
        if *state_c.navigation.page.lock() != Page::Setting {
            return;
        }
        let current_tab = *state_c.navigation.setting_tab.lock();
        let selected = SettingTab::all()
            .iter()
            .position(|(tab, _)| *tab == current_tab)
            .unwrap_or(0) as u32;
        if compact_nav.selected() != selected {
            compact_nav.set_selected(selected);
        }
        let current = (
            current_tab,
            state_c
                .settings_ui_epoch
                .load(std::sync::atomic::Ordering::Relaxed),
        );
        if *last_setting_c.borrow() == current {
            return;
        }
        for (tab, btn) in nav_buttons_c.borrow().iter() {
            if *tab == current_tab {
                btn.add_css_class("active");
            } else {
                btn.remove_css_class("active");
            }
        }
        let mut panel = source_panel.borrow_mut();
        if let (SettingTab::Source, Some(existing)) = (current_tab, panel.as_mut()) {
            // Activating/removing a script also bumps the settings epoch.
            // Refresh the registry, not the two editable fields.
            existing.refresh(&state_c);
        } else {
            *panel = fill_settings(&content_c, &state_c, &win);
        }
        *last_setting_c.borrow_mut() = current;
    });

    let canvas = GtkBox::new(Orientation::Vertical, 0);
    canvas.add_css_class("lx-setting-canvas");
    canvas.set_hexpand(true);
    canvas.append(&content);

    let scroll = ScrolledWindow::builder()
        .hexpand(true)
        .vexpand(true)
        .hscrollbar_policy(PolicyType::Never)
        .child(&canvas)
        .build();
    scroll.add_css_class("lx-setting-canvas");

    // Keep the settings rail close to the content, like the main navigation.
    let split = GtkBox::new(Orientation::Horizontal, 8);
    split.set_vexpand(true);
    split.set_hexpand(true);
    split.append(&nav_scroll);
    split.append(&scroll);
    page.append(&split);
    page
}

fn tab_title(tab: SettingTab) -> &'static str {
    SettingTab::all()
        .iter()
        .find(|t| t.0 == tab)
        .map(|t| t.1)
        .unwrap_or("设置")
}

fn fill_settings(
    box_: &GtkBox,
    state: &Arc<AppState>,
    window: &ApplicationWindow,
) -> Option<SourcePanel> {
    while let Some(c) = box_.first_child() {
        box_.remove(&c);
    }
    let tab = *state.navigation.setting_tab.lock();
    let heading = Label::new(Some(tab_title(tab)));
    heading.add_css_class("lx-setting-heading");
    heading.set_halign(Align::Start);
    heading.set_xalign(0.0);
    box_.append(&heading);

    match tab {
        SettingTab::Basic => fill_basic(box_, state, window),
        SettingTab::Source => return Some(fill_sources(box_, state, window)),
        SettingTab::Play => fill_play(box_, state, window),
        SettingTab::PlayDetail => {
            let card = setting_card(box_, "详情页");
            setting_hint(
                &card,
                "当前版本尚未提供独立播放详情页、封面缩放动画与歌词延迟滚动。",
            );
        }
        SettingTab::DesktopLyric => fill_desktop_lyric(box_, state),
        SettingTab::Download => fill_download(box_, state, window),
        SettingTab::Search => {
            let card = setting_card(box_, "搜索页");
            setting_toggle(&card, state, "显示热搜", |s| &mut s.search_show_hot);
            setting_toggle(&card, state, "显示搜索历史", |s| {
                &mut s.search_show_history
            });
            setting_toggle(&card, state, "打开时聚焦搜索框", |s| {
                &mut s.search_focus_box
            });
        }
        SettingTab::List => {
            let card = setting_card(box_, "我的列表");
            setting_toggle(&card, state, "点击列表后直接播放", |s| {
                &mut s.list_is_click_play_list
            });
            setting_toggle(&card, state, "显示歌曲来源", |s| {
                &mut s.list_is_show_source
            });
            setting_toggle(&card, state, "显示列表操作按钮", |s| {
                &mut s.list_action_buttons
            });
        }
        SettingTab::Network => {
            let card = setting_card(box_, "HTTP 代理");
            setting_hint(&card, "代理修改用于后续请求；脚本音源在下次解析时重载。");
            setting_toggle(&card, state, "启用 HTTP 代理", |s| &mut s.proxy_enable);
            settings_text(
                &card,
                state,
                "代理地址",
                |s| s.proxy_host.clone(),
                |s, v| s.proxy_host = v,
            );
            settings_text(
                &card,
                state,
                "代理端口",
                |s| s.proxy_port.clone(),
                |s, v| s.proxy_port = v,
            );
        }
        SettingTab::Odc => {
            let card = setting_card(box_, "搜索后清理");
            setting_toggle(&card, state, "搜索后清空输入框", |s| {
                &mut s.odc_clear_search_input
            });
            setting_toggle(&card, state, "搜索后清空结果", |s| {
                &mut s.odc_clear_search_list
            });
        }
        SettingTab::Other => fill_other(box_, state, window),
        SettingTab::Update => {
            let card = setting_card(box_, "更新");
            setting_hint(&card, "GTK 版暂不自动替换安装包，请从发布页下载。");
            let check = Button::with_label("打开发布页");
            style_capsule(&check, false);
            check.connect_clicked(move |_| {
                let _ = open::that("https://github.com/lyswhut/lx-music-desktop/releases");
            });
            let actions = setting_actions(&card);
            actions.append(&check);
        }
        SettingTab::Sync => fill_sync(box_, state),
        SettingTab::OpenApi => {
            let card = setting_card(box_, "开放 API");
            setting_hint(
                &card,
                "启用、端口与令牌修改后自动生效。所有请求需携带令牌；播放控制仅接受 POST。",
            );
            setting_hint(
                &card,
                "局域网访问会监听 0.0.0.0，请勿在不可信网络开启，并妥善保管令牌。",
            );
            setting_toggle(&card, state, "启用开放 API", |s| &mut s.open_api_enable);
            setting_toggle(&card, state, "允许局域网访问", |s| {
                &mut s.open_api_bind_lan
            });
            settings_text(
                &card,
                state,
                "端口",
                |s| s.open_api_port.to_string(),
                |s, v| s.open_api_port = v.parse().unwrap_or(23330).clamp(1024, 65535),
            );
            settings_text(
                &card,
                state,
                "访问令牌",
                |s| s.open_api_token.clone(),
                |s, v| s.open_api_token = v.trim().to_string(),
            );
        }
        SettingTab::Backup => fill_backup(box_, state, window),
        SettingTab::SoundEffect => fill_sound(box_, state),
        SettingTab::HotKey => fill_hotkey(box_, state),
        SettingTab::About => {
            let card = setting_card(box_, "LX Music GTK");
            setting_hint(
                &card,
                "Rust + GTK4 复刻版。搜索内置酷我 / 酷狗；在线取链走自定义源脚本或本地文件。",
            );
            setting_hint(
                &card,
                "协议补充条款与原版一致：请于 24 小时内清除版权数据，支持正版。",
            );
        }
    }
    None
}

fn fill_basic(box_: &GtkBox, state: &Arc<AppState>, window: &ApplicationWindow) {
    let appear = setting_card(box_, "外观");
    let themes = FlowBox::new();
    themes.add_css_class("lx-setting-theme-grid");
    themes.set_selection_mode(SelectionMode::None);
    themes.set_max_children_per_line(6);
    themes.set_min_children_per_line(2);
    themes.set_column_spacing(8);
    themes.set_row_spacing(8);
    let current_theme = state.settings.read().theme_id.clone();
    for t in theme::Theme::all() {
        let btn = Button::new();
        btn.add_css_class("lx-setting-theme");
        let row = GtkBox::new(Orientation::Horizontal, 8);
        row.set_valign(Align::Center);
        row.set_halign(Align::Center);
        let swatch = gtk::DrawingArea::new();
        swatch.set_content_width(12);
        swatch.set_content_height(12);
        swatch.set_valign(Align::Center);
        let (pr, pg, pb) = (
            t.primary.0 as f64 / 255.0,
            t.primary.1 as f64 / 255.0,
            t.primary.2 as f64 / 255.0,
        );
        swatch.set_draw_func(move |_, cr, w, h| {
            let r = (w.min(h) as f64) / 2.0;
            cr.arc(
                w as f64 / 2.0,
                h as f64 / 2.0,
                r,
                0.0,
                std::f64::consts::TAU,
            );
            cr.set_source_rgb(pr, pg, pb);
            let _ = cr.fill();
        });
        let label = Label::new(Some(t.name));
        label.set_ellipsize(EllipsizeMode::End);
        row.append(&swatch);
        row.append(&label);
        btn.set_child(Some(&row));
        if current_theme != "auto" && theme::Theme::by_id(&current_theme).id == t.id {
            btn.add_css_class("active");
        }
        let state = state.clone();
        let id = t.id.to_string();
        let is_dark = t.is_dark;
        btn.connect_clicked(move |_| {
            state.update_settings(|s| {
                s.theme_id = id.clone();
                if is_dark {
                    s.theme_dark_id = id.clone();
                } else {
                    s.theme_light_id = id.clone();
                }
            });
            state.persist();
            state.bump_settings_ui();
        });
        themes.append(&btn);
    }
    let auto = Button::with_label("跟随系统");
    auto.add_css_class("lx-setting-theme");
    if current_theme == "auto" {
        auto.add_css_class("active");
    }
    let state_auto = state.clone();
    auto.connect_clicked(move |_| {
        let prefer_dark = gtk::Settings::default()
            .map(|s| s.is_gtk_application_prefer_dark_theme())
            .unwrap_or(false);
        let id = if prefer_dark {
            state_auto.settings.read().theme_dark_id.clone()
        } else {
            state_auto.settings.read().theme_light_id.clone()
        };
        let resolved_name = theme::Theme::by_id(&id).name;
        state_auto.update_settings(|s| s.theme_id = "auto".into());
        state_auto.persist();
        state_auto.toast(format!("已跟随系统主题 → {resolved_name}"));
        state_auto.bump_settings_ui();
    });
    themes.append(&auto);
    appear.append(&themes);
    settings_text_theme(
        &appear,
        state,
        "界面字体",
        |s| s.font.clone(),
        |s, v| s.font = v,
    );
    setting_hint(&appear, "留空则使用系统默认字体。");
    settings_text_theme(
        &appear,
        state,
        "界面字号",
        |s| s.font_size.to_string(),
        |s, v| s.font_size = v.parse().unwrap_or(20).clamp(14, 32),
    );
    setting_hint(
        &appear,
        "建议 20–24，默认 20；支持 14–32。数值越大，界面文字越大。",
    );
    setting_choice(
        &appear,
        state,
        "源名显示",
        &[("alias", "别名"), ("real", "原名")],
        |s| s.source_name_type.clone(),
        |s, v| s.source_name_type = v,
    );

    let window_card = setting_card(box_, "窗口与界面");
    setting_toggle(&window_card, state, "启动时全屏", |s| {
        &mut s.start_in_fullscreen
    });
    setting_toggle(&window_card, state, "显示界面动画", |s| {
        &mut s.is_show_animation
    });
    let sizes = setting_row(&window_card, "窗口大小");
    let bar = GtkBox::new(Orientation::Horizontal, 2);
    bar.add_css_class("lx-segmented");
    bar.add_css_class("lx-setting-segment");
    for (label, width, height) in [
        ("最小", 820, 540),
        ("较小", 900, 600),
        ("标准", 980, 670),
        ("较大", 1120, 720),
        ("最大", 1280, 800),
    ] {
        let button = Button::with_label(label);
        button.set_tooltip_text(Some(&format!("{width} × {height}")));
        let win = window.downgrade();
        button.connect_clicked(move |_| {
            if let Some(win) = win.upgrade() {
                win.unfullscreen();
                win.unmaximize();
                crate::ui::resize_player_window(&win, width, height);
            }
        });
        bar.append(&button);
    }
    sizes.controls.append(&bar);
    setting_choice(
        &window_card,
        state,
        "控制按钮位置",
        &[("left", "左侧"), ("right", "右侧")],
        |s| s.control_btn_position.clone(),
        |s, v| s.control_btn_position = v,
    );
    setting_choice(
        &window_card,
        state,
        "进度条样式",
        &[("mini", "迷你"), ("middle", "适中"), ("full", "完整")],
        |s| s.play_bar_progress_style.clone(),
        |s, v| s.play_bar_progress_style = v,
    );

    let lw_card = setting_card(box_, "轻量模式");
    setting_choice(
        &lw_card,
        state,
        "触发方式",
        &[
            ("off", "关闭"),
            ("on", "始终开启"),
            ("auto_tray", "进托盘自动"),
        ],
        |s| match s.lightweight_mode {
            crate::core::settings::LightweightMode::Off => "off".into(),
            crate::core::settings::LightweightMode::On => "on".into(),
            crate::core::settings::LightweightMode::AutoTray => "auto_tray".into(),
        },
        |s, v| {
            use crate::core::settings::LightweightMode;
            s.lightweight_mode = match v.as_str() {
                "on" => LightweightMode::On,
                "auto_tray" => LightweightMode::AutoTray,
                _ => LightweightMode::Off,
            };
        },
    );
    setting_toggle(
        &lw_card,
        state,
        "轻量时旁路音效（EQ / 混响 / 音调）",
        |s| &mut s.lightweight_bypass_dsp,
    );
    setting_toggle(&lw_card, state, "轻量时保留桌面歌词", |s| {
        &mut s.lightweight_keep_desktop_lyric
    });
    setting_toggle(
        &lw_card,
        state,
        "轻量时回收闲置页面（30 秒）",
        |s| &mut s.lightweight_evict_idle_pages,
    );
    setting_hint(
        &lw_card,
        "开启后将临时关闭动效、频谱、任务栏进度并降低进度刷新频率，不修改原有设置；关闭后自动恢复。透明主窗口仍需重启生效。",
    );
}

fn refresh_js_status(label: &Label, sources: &crate::source::SourceHub) {
    let js_status = sources.js_status();
    let js_playback = if js_status.ready {
        "可请求解析，实际可用性取决于曲目"
    } else if js_status.loading {
        "加载中"
    } else {
        "未启用"
    };
    let mut js_line = if js_status.loading {
        format!("JS 音源：正在加载 {}（{js_playback}）", js_status.name)
    } else if js_status.ready {
        format!(
            "JS 音源：{} {} 已就绪（{js_playback}）{}",
            js_status.name,
            if js_status.version.is_empty() {
                String::new()
            } else {
                format!("v{}", js_status.version)
            },
            if js_status.api_id.is_empty() {
                String::new()
            } else {
                format!(" · id={}", js_status.api_id)
            }
        )
    } else if !js_status.message.is_empty() {
        format!(
            "JS 音源：{} 加载失败 · {}（{js_playback}）",
            js_status.name, js_status.message
        )
    } else {
        format!("JS 音源未启用（{js_playback}）")
    };
    for line in &js_status.sources {
        js_line.push('\n');
        js_line.push_str(line);
    }
    label.set_text(&js_line);
}

struct SourcePanel {
    endpoint: Entry,
    saved_endpoint: String,
    http_status: Label,
    registry: GtkBox,
}

impl SourcePanel {
    fn refresh(&mut self, state: &Arc<AppState>) {
        let saved = state.settings.read().custom_source_endpoint.clone();
        if self.saved_endpoint != saved && self.endpoint.text() == self.saved_endpoint {
            self.endpoint.set_text(&saved);
        }
        self.saved_endpoint = saved;
        self.http_status
            .set_text(if state.sources.http_configured() {
                "HTTP 扩展已配置"
            } else {
                "HTTP 扩展未配置"
            });
        while let Some(row) = self.registry.first_child() {
            self.registry.remove(&row);
        }
        fill_source_rows(&self.registry, state);
    }
}

fn fill_sources(box_: &GtkBox, state: &Arc<AppState>, window: &ApplicationWindow) -> SourcePanel {
    let source = setting_card(box_, "音源");
    setting_hint(
        &source,
        "JS 脚本（与桌面版 userApi 相同）：负责播放链接解析，同一时间启用一个。",
    );
    setting_hint(
        &source,
        "发现（搜索/歌单/排行榜）：内置五平台直连，不依赖 JS 脚本。",
    );
    setting_hint(
        &source,
        "HTTP 端点（可选）：扩展歌单搜索、歌词、封面等 REST 接口。",
    );
    let api = Entry::new();
    api.set_placeholder_text(Some("HTTP 地址，例如 http://127.0.0.1:8787"));
    api.set_hexpand(true);
    api.set_halign(Align::Fill);
    let saved_endpoint = state.settings.read().custom_source_endpoint.clone();
    api.set_text(&saved_endpoint);
    let save = Button::with_label("保存");
    style_capsule(&save, true);
    let save_endpoint = Rc::new({
        let state_s = state.clone();
        let api_c = api.downgrade();
        move || {
            let Some(api_c) = api_c.upgrade() else {
                return;
            };
            match state_s.set_custom_source(&api_c.text()) {
                Ok(v) => {
                    api_c.set_text(&v);
                    if v.is_empty() {
                        state_s.toast("已清空自定义源");
                    } else {
                        state_s.toast("已保存 HTTP 音源");
                    }
                }
                Err(_) => state_s.toast("保存音源失败，请检查地址和配置"),
            }
        }
    });
    let save_click = save_endpoint.clone();
    save.connect_clicked(move |_| save_click());
    let save_act = save_endpoint.clone();
    api.connect_activate(move |_| save_act());
    let clear = Button::with_label("清除");
    style_capsule(&clear, false);
    let state_clr = state.clone();
    let api_clr = api.clone();
    clear.connect_clicked(move |_| match state_clr.set_custom_source("") {
        Ok(_) => {
            api_clr.set_text("");
            state_clr.toast("已清空 HTTP 源");
        }
        Err(e) => state_clr.toast(format!("清除失败: {e}")),
    });
    let api_row = setting_row(&source, "HTTP 地址");
    api_row.controls.append(&api);
    api_row.controls.append(&save);
    api_row.controls.append(&clear);

    let http_status = hint_label("");
    source.append(&http_status);

    // Subscribe before the initial read: startup can finish while this tab
    // is being built. Never replace the form (or its focused entry) on events.
    let status = hint_label("");
    status.set_widget_name("lx-js-status");
    let weak: glib::SendWeakRef<Label> = status.downgrade().into();
    let sources = Arc::downgrade(&state.sources);
    let subscription = state.sources.subscribe_js_status(move |_| {
        let weak = weak.clone();
        let sources = sources.clone();
        glib::idle_add_once(move || {
            if let (Some(label), Some(sources)) = (weak.upgrade(), sources.upgrade()) {
                refresh_js_status(&label, &sources);
            }
        });
    });
    status.connect_destroy(move |_| {
        let _keep_alive = &subscription;
    });
    refresh_js_status(&status, &state.sources);
    source.append(&status);
    let source_json = Entry::new();
    source_json.set_widget_name("lx-source-import");
    source_json.set_hexpand(true);
    source_json.set_halign(Align::Fill);
    source_json.set_placeholder_text(Some("粘贴 HTTP 地址或 user_api JSON"));
    let import_api = Button::with_label("导入粘贴");
    style_capsule(&import_api, false);
    let state_i = state.clone();
    let source_json_entry = source_json.clone();
    import_api.connect_clicked(move |_| {
        crate::ui::import_user_api_async(
            &state_i,
            source_json_entry.text().to_string(),
            None,
            "粘贴内容",
        );
    });
    let import_file = Button::with_label("从文件导入");
    style_capsule(&import_file, false);
    let state_f = state.clone();
    let win_f = window.clone();
    import_file.connect_clicked(move |_| {
        crate::ui::pick_custom_source_file(&win_f, state_f.clone());
    });
    let import_row = setting_row(&source, "导入源");
    import_row.controls.append(&source_json);
    import_row.controls.append(&import_api);
    import_row.controls.append(&import_file);

    let registry = GtkBox::new(Orientation::Vertical, 0);
    source.append(&registry);
    let mut panel = SourcePanel {
        endpoint: api,
        saved_endpoint,
        http_status,
        registry,
    };
    panel.refresh(state);
    panel
}

fn fill_source_rows(source: &GtkBox, state: &Arc<AppState>) {
    let active_api = state.sources.active_api_id();
    if let Err(error) = &active_api {
        setting_hint(source, &format!("读取当前音源失败: {error}"));
    }
    let apis = state.sources.user_apis().unwrap_or_else(|error| {
        state.toast(format!("读取音源索引失败: {error}"));
        Vec::new()
    });
    for info in apis {
        let row = GtkBox::new(Orientation::Horizontal, 8);
        row.add_css_class("lx-setting-row");
        row.add_css_class("lx-setting-source-row");
        let col = GtkBox::new(Orientation::Vertical, 2);
        col.set_hexpand(true);
        col.set_halign(Align::Fill);
        col.set_valign(Align::Center);
        let target = if info.is_js() {
            info.description.clone()
        } else {
            crate::player::diagnostics::endpoint_label(&info.endpoint)
        };
        let selected = if info.is_js() {
            active_api.as_ref().is_ok_and(|id| &info.id == id)
        } else {
            info.endpoint.trim().trim_end_matches('/') == state.sources.endpoint()
        };
        let mark = if selected { "● " } else { "" };
        let name = Label::new(Some(&format!(
            "{mark}{} · {}",
            info.name,
            info.kind_label()
        )));
        name.add_css_class("lx-setting-label");
        name.set_halign(Align::Start);
        name.set_xalign(0.0);
        name.set_ellipsize(EllipsizeMode::End);
        name.set_single_line_mode(true);
        let meta = Label::new(Some(&target));
        meta.add_css_class("lx-setting-hint");
        meta.set_halign(Align::Start);
        meta.set_xalign(0.0);
        meta.set_ellipsize(EllipsizeMode::End);
        meta.set_single_line_mode(true);
        col.append(&name);
        col.append(&meta);
        row.append(&col);
        let actions = GtkBox::new(Orientation::Horizontal, 6);
        actions.set_valign(Align::Center);
        actions.set_halign(Align::End);
        actions.set_hexpand(false);
        let use_btn = Button::with_label(if selected { "使用中" } else { "启用" });
        style_capsule(&use_btn, !selected);
        use_btn.set_sensitive(!selected);
        let state_u = state.clone();
        let api_id = info.id.clone();
        let is_js = info.is_js();
        let endpoint = info.endpoint.clone();
        use_btn.connect_clicked(move |_| {
            if is_js {
                crate::ui::activate_user_api_async(&state_u, api_id.clone());
            } else {
                match state_u.set_custom_source(&endpoint) {
                    Ok(_) => state_u.toast("已切换 HTTP 音源"),
                    Err(_) => state_u.toast("音源切换失败，请检查配置"),
                }
            }
        });
        let del = Button::with_label("删除");
        style_capsule(&del, false);
        let state_d = state.clone();
        let id = info.id.clone();
        del.connect_clicked(move |_| {
            let state = state_d.clone();
            let id = id.clone();
            let _ = crate::ui::spawn_action(state.clone(), true, move || {
                match state.remove_user_api(&id) {
                    Ok(()) => state.toast("已删除源"),
                    Err(error) => state.toast(format!("删除音源失败: {error}")),
                }
            });
        });
        actions.append(&use_btn);
        actions.append(&del);
        row.append(&actions);
        source.append(&row);
    }
}

fn feature_button(
    parent: &GtkBox,
    state: &Arc<AppState>,
    window: &ApplicationWindow,
    title: &str,
    request: crate::application::commands::features::Request,
) {
    let button = Button::with_label(title);
    style_capsule(&button, false);
    let state = state.clone();
    let weak = window.downgrade();
    button.connect_clicked(move |_| {
        if let Some(window) = weak.upgrade() {
            crate::ui::tools::show(
                &window,
                &state,
                crate::application::commands::ToolRequest::Feature(request.clone()),
            );
        }
    });
    parent.append(&button);
}

fn fill_play(box_: &GtkBox, state: &Arc<AppState>, window: &ApplicationWindow) {
    let play = setting_card(box_, "播放");
    let player = state.player.clone();
    setting_choice(
        &play,
        state,
        "播放模式",
        &[
            ("ListLoop", "列表循环"),
            ("Random", "随机播放"),
            ("SingleLoop", "单曲循环"),
            ("List", "顺序播放"),
            ("None", "禁用"),
        ],
        |s| format!("{:?}", s.play_mode),
        move |s, v| {
            let mode = match v.as_str() {
                "Random" => PlayMode::Random,
                "SingleLoop" => PlayMode::SingleLoop,
                "List" => PlayMode::List,
                "None" => PlayMode::None,
                _ => PlayMode::ListLoop,
            };
            s.play_mode = mode;
            player.set_mode(mode);
        },
    );
    setting_choice(
        &play,
        state,
        "默认播放音质",
        // WAV is not offered: sources map it to FLAC, so a `.wav` download
        // would contain FLAC data. Existing configs still resolve via FLAC.
        &[("128k", "128k"), ("320k", "320k"), ("flac", "FLAC")],
        |s| s.play_quality.as_str().to_string(),
        |s, v| s.play_quality = Quality::parse_or_default(&v),
    );
    feature_button(
        &play,
        state,
        window,
        "选择音频输出设备…",
        crate::application::commands::features::Request::Output,
    );
    feature_button(
        &play,
        state,
        window,
        "本地 ReplayGain 音量标准化…",
        crate::application::commands::features::Request::Gain,
    );
    feature_button(
        &play,
        state,
        window,
        "播放诊断与电台线路…",
        crate::application::commands::features::Request::Diagnostics,
    );
    setting_toggle(&play, state, "启动时自动播放", |s| {
        &mut s.startup_auto_play
    });
    setting_toggle(&play, state, "记住歌曲与播放进度", |s| {
        &mut s.is_save_play_time
    });
    setting_hint(
        &play,
        "暂停、切歌、定位和退出时保存；上次已暂停时，重启后仍保持暂停。异常退出可能丢失最近进度。",
    );
    setting_toggle(&play, state, "播放失败自动跳过", |s| {
        &mut s.auto_skip_on_error
    });
    setting_hint(
        &play,
        "当前变速会同时改变音调；尚不支持独立保持音调或自动清理已播放列表。",
    );

    let rate = Entry::new();
    rate.set_width_chars(8);
    rate.set_placeholder_text(Some("1.0"));
    rate.set_text(&format!("{:.1}", state.player.playback_rate()));
    let state_r = state.clone();
    rate.connect_activate(move |entry| {
        let speed = finite_number(&entry.text(), 1.0, 0.5, 3.0);
        state_r.player.set_playback_rate(speed);
        state_r.persist();
        state_r.toast(format!("播放速度已设为 {speed:.1}x"));
    });
    let speed_row = setting_row(&play, "播放速度");
    speed_row.controls.append(&rate);
    settings_text(
        &play,
        state,
        "定时停止（分钟，0 关闭）",
        |s| s.play_timeout_minutes.to_string(),
        |s, v| s.play_timeout_minutes = v.parse().unwrap_or(0).min(1440),
    );
    setting_toggle(&play, state, "超时等当前曲播完再停", |s| {
        &mut s.wait_play_end_stop
    });
    setting_hint(&play, "从开始播放或修改定时时长起计时；切歌、拖动进度、倍速和暂停不重置倒计时。手动停止后，下次播放重新计时。");

    let lyric = setting_card(box_, "歌词");
    setting_toggle(
        &lyric,
        state,
        "状态栏歌词（播放栏封面旁）",
        |s| &mut s.status_bar_lyric,
    );
    setting_toggle(&lyric, state, "显示歌词翻译", |s| {
        &mut s.is_show_lyric_translation
    });
    setting_toggle(&lyric, state, "显示罗马音", |s| {
        &mut s.is_show_lyric_roma
    });
    setting_toggle(&lyric, state, "交换翻译 / 罗马音位置", |s| {
        &mut s.swap_lyric_trans_roma
    });
    setting_hint(&lyric, "歌词按音源原文显示，尚不支持繁简转换。");
    setting_toggle(&lyric, state, "播放逐字歌词", |s| {
        &mut s.is_play_lxlrc
    });

    let extra = setting_card(box_, "其他");
    setting_toggle(&extra, state, "音频可视化", |s| {
        &mut s.audio_visualization
    });
    setting_toggle(&extra, state, "任务栏进度", |s| {
        &mut s.show_task_progress
    });
}

fn fill_desktop_lyric(box_: &GtkBox, state: &Arc<AppState>) {
    let win = setting_card(box_, "窗口");
    setting_toggle(&win, state, "启用桌面歌词", |s| {
        &mut s.desktop_lyric_enable
    });
    setting_toggle(&win, state, "锁定歌词窗口", |s| {
        &mut s.desktop_lyric_lock
    });
    setting_toggle(&win, state, "始终置顶", |s| {
        &mut s.desktop_lyric_always_on_top
    });
    setting_toggle(&win, state, "置顶循环刷新", |s| {
        &mut s.desktop_lyric_always_on_top_loop
    });
    setting_toggle(&win, state, "暂停时隐藏", |s| {
        &mut s.desktop_lyric_pause_hide
    });
    setting_toggle(&win, state, "全屏时隐藏", |s| {
        &mut s.desktop_lyric_fullscreen_hide
    });
    setting_toggle(&win, state, "鼠标悬停隐藏", |s| {
        &mut s.desktop_lyric_hover_hide
    });
    setting_toggle(&win, state, "音频可视化", |s| {
        &mut s.audio_visualization
    });
    settings_text(
        &win,
        state,
        "窗口透明度（0–100）",
        |s| s.desktop_lyric_opacity.to_string(),
        |s, v| s.desktop_lyric_opacity = v.parse().unwrap_or(95).clamp(10, 100),
    );

    let look = setting_card(box_, "文字");
    setting_toggle(&look, state, "文字省略", |s| {
        &mut s.desktop_lyric_ellipsis
    });
    setting_choice(
        &look,
        state,
        "文字方向",
        &[("horizontal", "横向"), ("vertical", "纵向")],
        |s| s.desktop_lyric_direction.clone(),
        |s, v| s.desktop_lyric_direction = v,
    );
    setting_choice(
        &look,
        state,
        "对齐",
        &[("left", "居左"), ("center", "居中"), ("right", "居右")],
        |s| s.desktop_lyric_align.clone(),
        |s, v| s.desktop_lyric_align = v,
    );
    setting_choice(
        &look,
        state,
        "字重",
        &[("normal", "常规"), ("bold", "粗体"), ("extended", "加宽")],
        |s| s.desktop_lyric_font_weight.clone(),
        |s, v| s.desktop_lyric_font_weight = v,
    );
    settings_text(
        &look,
        state,
        "字体",
        |s| s.desktop_lyric_font.clone(),
        |s, v| s.desktop_lyric_font = v,
    );
    setting_hint(&look, "Pango 字体名，留空为 Sans。");
    settings_text(
        &look,
        state,
        "歌词字号",
        |s| s.desktop_lyric_font_size.to_string(),
        |s, v| s.desktop_lyric_font_size = v.parse().unwrap_or(22).clamp(10, 72),
    );
    settings_text(
        &look,
        state,
        "行间距",
        |s| s.desktop_lyric_line_gap.to_string(),
        |s, v| s.desktop_lyric_line_gap = v.parse().unwrap_or(15).clamp(0, 80),
    );
    settings_text(
        &look,
        state,
        "已播放颜色",
        |s| s.desktop_lyric_played_color.clone(),
        |s, v| s.desktop_lyric_played_color = v,
    );
    settings_text(
        &look,
        state,
        "未播放颜色",
        |s| s.desktop_lyric_unplay_color.clone(),
        |s, v| s.desktop_lyric_unplay_color = v,
    );
}

fn fill_download(box_: &GtkBox, state: &Arc<AppState>, window: &ApplicationWindow) {
    let basic = setting_card(box_, "下载");
    setting_toggle(&basic, state, "启用下载", |s| &mut s.download_enable);
    setting_toggle(&basic, state, "跳过已存在文件", |s| {
        &mut s.download_skip_exist
    });
    setting_toggle(&basic, state, "按列表分目录", |s| {
        &mut s.download_save_group
    });
    setting_toggle(&basic, state, "下载失败时换源重试", |s| {
        &mut s.download_use_other_source
    });
    setting_choice(
        &basic,
        state,
        "文件名模板",
        &[
            ("歌名 - 歌手", "歌名 - 歌手"),
            ("歌手 - 歌名", "歌手 - 歌名"),
            ("歌名", "歌名"),
        ],
        |s| s.download_file_name.clone(),
        |s, v| s.download_file_name = v,
    );
    settings_text(
        &basic,
        state,
        "最大并发数",
        |s| s.download_max_num.to_string(),
        |s, v| s.download_max_num = v.parse().unwrap_or(3).clamp(1, 8),
    );

    let path_entry = Entry::new();
    path_entry.set_text(&state.settings.read().download_save_path);
    let state_path = state.clone();
    path_entry.connect_activate(move |entry| {
        state_path.update_settings(|s| s.download_save_path = entry.text().to_string());
        state_path.persist();
        state_path.toast("已保存下载目录");
    });
    let pick = Button::with_label("浏览…");
    style_capsule(&pick, false);
    let state_pick = state.clone();
    let win_pick = window.clone();
    let path_entry_pick = path_entry.clone();
    pick.connect_clicked(move |_| {
        let dialog = FileDialog::new();
        dialog.set_title("选择下载目录");
        let state_d = state_pick.clone();
        let entry_d = path_entry_pick.clone();
        dialog.select_folder(Some(&win_pick), None::<&gio::Cancellable>, move |res| {
            if let Ok(file) = res {
                if let Some(path) = file.path() {
                    let text = path.to_string_lossy().into_owned();
                    entry_d.set_text(&text);
                    state_d.update_settings(|s| s.download_save_path = text);
                    state_d.persist();
                    state_d.toast("已保存下载目录");
                }
            }
        });
    });
    let path_row = setting_row(&basic, "保存目录");
    path_entry.set_hexpand(true);
    path_entry.set_halign(Align::Fill);
    path_row.controls.append(&path_entry);
    path_row.controls.append(&pick);

    let lrc = setting_card(box_, "歌词文件");
    setting_toggle(&lrc, state, "下载歌词 sidecar", |s| &mut s.download_lrc);
    setting_choice(
        &lrc,
        state,
        "歌词文件编码",
        &[("utf8", "UTF-8"), ("gbk", "GBK")],
        |s| s.download_lrc_format.clone(),
        |s, v| s.download_lrc_format = v,
    );

    let embed = setting_card(box_, "写入音频标签");
    setting_toggle(&embed, state, "嵌入封面", |s| &mut s.download_embed_pic);
    setting_toggle(&embed, state, "嵌入歌词", |s| {
        &mut s.download_embed_lyric
    });
    setting_toggle(&embed, state, "嵌入翻译歌词", |s| {
        &mut s.download_embed_tlyric
    });
    setting_toggle(&embed, state, "嵌入罗马音", |s| {
        &mut s.download_embed_rlyric
    });
    setting_toggle(&embed, state, "嵌入逐字歌词", |s| {
        &mut s.download_embed_lxlyric
    });
}

fn fill_other(box_: &GtkBox, state: &Arc<AppState>, window: &ApplicationWindow) {
    let card = setting_card(box_, "其他");
    setting_toggle(&card, state, "透明主窗口", |s| {
        &mut s.transparent_window
    });
    #[cfg(not(target_os = "linux"))]
    {
        setting_toggle(&card, state, "启用系统托盘", |s| &mut s.tray_enable);
        setting_choice(
            &card,
            state,
            "托盘图标主题",
            &[("native", "系统"), ("color", "彩色"), ("black", "黑色")],
            |s| s.tray_theme.clone(),
            |s, v| s.tray_theme = v,
        );
        setting_hint(&card, "托盘与透明窗口在下次启动时应用。");
    }
    #[cfg(target_os = "linux")]
    setting_hint(
        &card,
        "Linux 暂不支持系统托盘：GTK3 AppIndicator 会与 GTK4 冲突导致崩溃。透明窗口下次启动生效。",
    );
    setting_toggle(&card, state, "播放时阻止休眠", |s| {
        &mut s.power_save_blocker
    });
    setting_hint(&card, "阻止休眠开关立即生效。");
    setting_toggle(&card, state, "尝试检查更新", |s| {
        &mut s.try_auto_update
    });

    let dislike = Button::with_label("打开不喜欢列表");
    style_capsule(&dislike, false);
    let state_d = state.clone();
    let win_d = window.clone();
    dislike.connect_clicked(move |_| {
        crate::ui::show_dislike_list(&win_d, &state_d);
    });
    let actions = setting_actions(&card);
    actions.append(&dislike);
    setting_hint(&card, "不喜欢规则会影响搜索与播放列表过滤。");

    let svc_card = setting_card(box_, "后台服务状态");
    let statuses = state.plugin_statuses();
    if statuses.is_empty() {
        setting_hint(&svc_card, "后台服务尚未初始化。");
    } else {
        for snap in statuses {
            let row = setting_row(&svc_card, snap.meta.name);
            let status_text = match snap.status {
                crate::plugin::PluginStatus::Running => String::from("运行中"),
                crate::plugin::PluginStatus::Stopped => String::from("已停止"),
                crate::plugin::PluginStatus::Failed(err) => format!("失败: {err}"),
            };
            let lbl = Label::new(Some(&status_text));
            lbl.add_css_class("lx-setting-hint");
            lbl.set_ellipsize(EllipsizeMode::End);
            lbl.set_max_width_chars(36);
            lbl.set_tooltip_text(Some(&status_text));
            row.controls.append(&lbl);
        }
    }

    let cache_card = setting_card(box_, "音频缓存");
    let stats = state.cache_stats();
    setting_hint(
        &cache_card,
        &format!(
            "已占用 {}（{} 个音频缓存文件，上限 128 MiB）",
            crate::ui::format_bytes(stats.total_bytes),
            stats.file_count
        ),
    );
    let clean_btn = Button::with_label("清理播放缓存");
    style_capsule(&clean_btn, false);
    let state_cache = state.clone();
    clean_btn.connect_clicked(move |btn| {
        btn.set_sensitive(false);
        let state = state_cache.clone();
        if !crate::core::worker::spawn_work(move || {
            let report = match state.clear_audio_cache() {
                Ok(report) => report,
                Err(error) => {
                    state.toast(format!("清理缓存失败: {error}"));
                    state.bump_settings_ui();
                    return;
                }
            };
            let mut msg = format!(
                "已清理 {} 个缓存文件（释放 {}）",
                report.removed_files,
                crate::ui::format_bytes(report.freed_bytes)
            );
            if report.skipped_active > 0 {
                msg.push_str(&format!(
                    "，保留 {} 个正在使用的文件",
                    report.skipped_active
                ));
            }
            if report.failed_files > 0 {
                msg.push_str(&format!("，{} 个删除失败", report.failed_files));
            }
            state.toast(msg);
            state.bump_settings_ui();
        }) {
            btn.set_sensitive(true);
            state_cache.toast("后台任务繁忙，请稍后重试");
        }
    });
    let cache_actions = setting_actions(&cache_card);
    cache_actions.append(&clean_btn);
}

fn fill_sync(box_: &GtkBox, state: &Arc<AppState>) {
    let card = setting_card(box_, "数据同步");
    setting_hint(
        &card,
        "填写服务基础地址，例如 http://主机:端口。本机服务端开启后立即生效，仅允许本机连接。",
    );
    setting_toggle(&card, state, "启用数据同步", |s| &mut s.sync_enable);
    setting_choice(
        &card,
        state,
        "同步模式",
        &[("server", "本机服务端"), ("client", "远端客户端")],
        |s| s.sync_mode.clone(),
        |s, v| s.sync_mode = v,
    );
    settings_text(
        &card,
        state,
        "本机同步端口",
        |s| s.sync_server_port.clone(),
        |s, v| s.sync_server_port = v,
    );
    settings_text(
        &card,
        state,
        "远端服务地址",
        |s| s.sync_client_host.clone(),
        |s, v| s.sync_client_host = v,
    );
    let pull = Button::with_label("立即从远端拉取");
    style_capsule(&pull, true);
    let pulling = Arc::new(AtomicBool::new(false));
    let state_p = state.clone();
    pull.connect_clicked(move |_| {
        if pulling
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
            .is_err()
        {
            state_p.toast("正在同步，请稍候");
            return;
        }
        let host = state_p.settings.read().sync_client_host.clone();
        let state_w = state_p.clone();
        let done = pulling.clone();
        state_p.toast("正在从远端拉取…");
        // Never block the GTK main thread on DNS/HTTP/JSON/DB import.
        if !crate::core::worker::spawn_urgent(move || {
            let msg = match crate::services::sync::pull_snapshot(
                &state_w.db,
                state_w.sources.http(),
                &host,
            ) {
                Ok((lists, dislikes)) => {
                    format!("同步完成：{lists} 首歌曲，{dislikes} 条规则")
                }
                Err(e) => format!("同步失败: {e}"),
            };
            state_w.toast(msg);
            done.store(false, Ordering::Release);
        }) {
            pulling.store(false, Ordering::Release);
            state_p.toast("后台任务繁忙，请稍后重试");
        }
    });
    let actions = setting_actions(&card);
    actions.append(&pull);
}

fn fill_backup(box_: &GtkBox, state: &Arc<AppState>, window: &ApplicationWindow) {
    let unified = setting_card(box_, "统一备份");
    setting_hint(
        &unified,
        "备份歌单、手动歌词、偏移、播放历史、电台及设置。恢复前可预览，并自动保留恢复前快照。",
    );
    feature_button(
        &unified,
        state,
        window,
        "创建备份 / 预览恢复…",
        crate::application::commands::features::Request::Backups,
    );
    let lists = setting_card(box_, "列表");
    setting_action_grid(
        &lists,
        vec![
            action_btn("导出列表 JSON", {
                let state = state.clone();
                move || {
                    export_backup(&state, "lists-export.json", |state| {
                        state.db.export_lists_json()
                    })
                }
            }),
            action_btn("导入 lists-export.json", {
                let state = state.clone();
                move || {
                    import_backup(&state, "lists-export.json", |state, raw| {
                        state
                            .db
                            .import_lists_json(raw)
                            .map(|n| format!("已导入 {n} 首歌曲"))
                    });
                }
            }),
        ],
    );

    let cfg = setting_card(box_, "设置");
    setting_action_grid(
        &cfg,
        vec![
            action_btn("导出设置 JSON", {
                let state = state.clone();
                move || {
                    export_backup(&state, "settings-export.json", |state| {
                        state.settings_snapshot().export_json()
                    })
                }
            }),
            action_btn("导入 settings-export.json", {
                let state = state.clone();
                move || {
                    import_backup(&state, "settings-export.json", |state, raw| {
                        let settings = crate::core::settings::Settings::import_json(raw)?;
                        state.apply_settings(settings)?;
                        Ok("设置已导入；后台服务设置重启后生效，代理与播放设置已立即应用".into())
                    });
                }
            }),
        ],
    );

    let dislike = setting_card(box_, "不喜欢规则");
    setting_hint(
        &dislike,
        &match state.db.read_dislikes() {
            Ok(rules) => format!("当前 {} 条规则。", rules.len()),
            Err(error) => format!("读取规则失败: {error}"),
        },
    );
    setting_action_grid(
        &dislike,
        vec![
            action_btn("导出不喜欢规则", {
                let state = state.clone();
                move || {
                    export_backup(&state, "dislikes-export.json", |state| {
                        state.db.export_dislikes_json()
                    })
                }
            }),
            action_btn("导入 dislikes-export.json", {
                let state = state.clone();
                move || {
                    import_backup(&state, "dislikes-export.json", |state, raw| {
                        state
                            .db
                            .import_dislikes_json(raw)
                            .map(|n| format!("已导入 {n} 条不喜欢规则"))
                    });
                }
            }),
            action_btn("清空不喜欢规则", {
                let state = state.clone();
                move || {
                    if let Err(error) = state.db.clear_dislike() {
                        state.toast(format!("清空失败: {error}"));
                        return;
                    }
                    state.toast("已清空不喜欢列表");
                }
            }),
            action_btn("清空搜索历史", {
                let state = state.clone();
                move || {
                    if let Err(error) = state.db.clear_history() {
                        state.toast(format!("清空失败: {error}"));
                        return;
                    }
                    state.toast("已清空搜索历史");
                }
            }),
        ],
    );
}

fn read_backup(path: &std::path::Path) -> anyhow::Result<String> {
    anyhow::ensure!(std::fs::metadata(path)?.is_file(), "备份不是普通文件");
    let bytes = crate::core::storage::read_optional(path)?
        .ok_or_else(|| anyhow::anyhow!("备份文件不存在: {}", path.display()))?;
    Ok(String::from_utf8(bytes)?)
}

fn import_backup(
    state: &Arc<AppState>,
    name: &'static str,
    import: fn(&AppState, &str) -> anyhow::Result<String>,
) {
    let state = state.clone();
    let _ = crate::ui::spawn_action(state.clone(), false, move || {
        let path = crate::core::paths::app_dir().join(name);
        match read_backup(&path).and_then(|raw| import(&state, &raw)) {
            Ok(message) => state.toast(message),
            Err(error) => state.toast(format!("导入失败: {error}")),
        }
    });
}

fn export_backup(
    state: &Arc<AppState>,
    name: &'static str,
    export: fn(&AppState) -> anyhow::Result<String>,
) {
    let state = state.clone();
    let _ = crate::ui::spawn_action(state.clone(), false, move || {
        let path = crate::core::paths::app_dir().join(name);
        match export(&state)
            .and_then(|raw| crate::core::storage::atomic_write(&path, raw.as_bytes()))
        {
            Ok(()) => state.toast(format!("已导出 {}", path.display())),
            Err(error) => state.toast(format!("导出失败: {error}")),
        }
    });
}

fn finite_number(text: &str, fallback: f32, min: f32, max: f32) -> f32 {
    text.parse::<f32>()
        .ok()
        .filter(|value| value.is_finite())
        .unwrap_or(fallback)
        .clamp(min, max)
}

fn fill_sound(box_: &GtkBox, state: &Arc<AppState>) {
    let eq = setting_card(box_, "均衡器");
    setting_toggle(&eq, state, "启用 EQ", |s| &mut s.sound_effect_eq_enable);
    setting_choice(
        &eq,
        state,
        "EQ 预设",
        &[
            ("Flat", "Flat"),
            ("Pop", "Pop"),
            ("Rock", "Rock"),
            ("Jazz", "Jazz"),
            ("Classical", "Classical"),
            ("Bass", "Bass"),
            ("Boost", "Boost"),
        ],
        |s| s.sound_effect_eq_preset.clone(),
        |s, v| {
            s.sound_effect_eq_preset = v.clone();
            if let Some(bands) = crate::player::sound_effect::bands_for_preset(&v) {
                s.sound_effect_eq_bands = bands;
            }
        },
    );

    let verb = setting_card(box_, "混响与音调");
    setting_toggle(&verb, state, "启用混响", |s| {
        &mut s.sound_effect_reverb_enable
    });
    settings_text(
        &verb,
        state,
        "干湿比（0–1）",
        |s| format!("{:.2}", s.sound_effect_reverb_wet),
        |s, v| s.sound_effect_reverb_wet = finite_number(&v, 0.35, 0.0, 1.0),
    );
    setting_hint(&verb, "当前使用内置混响，尚不支持自定义 IR 文件。");
    setting_toggle(&verb, state, "启用音调变换", |s| {
        &mut s.sound_effect_pitch_enable
    });
    settings_text(
        &verb,
        state,
        "半音（-12 ~ +12）",
        |s| format!("{:.1}", s.sound_effect_pitch_semitones),
        |s, v| {
            s.sound_effect_pitch_semitones = finite_number(&v, 0.0, -12.0, 12.0);
        },
    );

    let apply_fx = Button::with_label("应用到正在播放");
    style_capsule(&apply_fx, true);
    let state_fx = state.clone();
    apply_fx.connect_clicked(move |_| {
        state_fx.apply_effective_fx();
        state_fx.persist();
        state_fx.toast("EQ / 混响 / 音调已更新");
    });
    let actions = setting_actions(&verb);
    actions.append(&apply_fx);
    setting_hint(
        &verb,
        "10 段 EQ 与内置混响在应用后生效；音调倍数叠加到基础播放速度上，关闭音调变换会恢复基础速度。",
    );
}

fn fill_hotkey(box_: &GtkBox, state: &Arc<AppState>) {
    const ACTIONS: &[(&str, &str)] = &[
        ("toggle", "播放/暂停"),
        ("next", "下一首"),
        ("prev", "上一首"),
        ("volume_up", "音量+"),
        ("volume_down", "音量-"),
        ("love", "收藏当前"),
        ("hide_toggle", "显示/隐藏主窗口"),
        ("desktop_lyric", "显示/隐藏桌面歌词"),
    ];
    let enable = setting_card(box_, "快捷键");
    setting_hint(
        &enable,
        "本地快捷键仅在主窗口聚焦时生效；全局快捷键在 Wayland 下可能不可用。改完后重启生效。",
    );
    setting_toggle(&enable, state, "启用本地快捷键", |s| {
        &mut s.hotkey_local_enable
    });
    setting_toggle(&enable, state, "启用全局快捷键", |s| {
        &mut s.hotkey_global_enable
    });

    let local = setting_card(box_, "本地");
    for (name, label) in ACTIONS {
        let key_name = (*name).to_string();
        settings_text(
            &local,
            state,
            label,
            {
                let key_name = key_name.clone();
                move |s| s.hotkey_local.get(&key_name).cloned().unwrap_or_default()
            },
            {
                let key_name = key_name.clone();
                move |s, v| {
                    s.hotkey_local.insert(key_name.clone(), v);
                }
            },
        );
    }

    let global = setting_card(box_, "全局");
    setting_hint(
        &global,
        "例如 Ctrl+Alt+P 或 MediaPlayPause，留空禁用该快捷键。",
    );
    for (name, label) in ACTIONS {
        let key_name = (*name).to_string();
        settings_text(
            &global,
            state,
            label,
            {
                let key_name = key_name.clone();
                move |s| s.hotkey_global.get(&key_name).cloned().unwrap_or_default()
            },
            {
                let key_name = key_name.clone();
                move |s, v| {
                    s.hotkey_global.insert(key_name.clone(), v);
                }
            },
        );
    }
}

fn setting_card(parent: &GtkBox, title: &str) -> GtkBox {
    let card = GtkBox::new(Orientation::Vertical, 0);
    card.add_css_class("lx-setting-card");
    card.set_hexpand(true);
    if !title.is_empty() {
        let heading = Label::new(Some(title));
        heading.add_css_class("lx-setting-card-title");
        heading.set_halign(Align::Start);
        heading.set_xalign(0.0);
        heading.set_margin_bottom(8);
        card.append(&heading);
    }
    parent.append(&card);
    card
}

fn setting_hint(parent: &GtkBox, text: &str) {
    parent.append(&hint_label(text));
}

fn hint_label(text: &str) -> Label {
    let label = Label::new(Some(text));
    label.add_css_class("lx-setting-hint");
    label.set_wrap(true);
    label.set_wrap_mode(pango::WrapMode::WordChar);
    label.set_xalign(0.0);
    label.set_halign(Align::Start);
    label
}

fn setting_actions(parent: &GtkBox) -> GtkBox {
    let row = GtkBox::new(Orientation::Horizontal, 8);
    row.add_css_class("lx-setting-actions");
    row.set_halign(Align::Start);
    parent.append(&row);
    row
}

fn setting_action_grid(parent: &GtkBox, buttons: Vec<Button>) {
    let col = GtkBox::new(Orientation::Vertical, 8);
    col.add_css_class("lx-setting-actions");
    col.set_hexpand(true);
    for btn in buttons {
        btn.set_hexpand(true);
        btn.set_halign(Align::Fill);
        if let Some(label) = btn.child().and_downcast::<Label>() {
            label.set_ellipsize(EllipsizeMode::End);
            label.set_single_line_mode(true);
        }
        col.append(&btn);
    }
    parent.append(&col);
}

fn action_btn(label: &str, on_click: impl Fn() + 'static) -> Button {
    let btn = Button::with_label(label);
    style_capsule(&btn, false);
    btn.connect_clicked(move |_| on_click());
    btn
}

fn style_capsule(btn: &Button, soft: bool) {
    btn.add_css_class(if soft {
        "lx-pill-soft"
    } else {
        "lx-pill-white"
    });
}

struct SettingRow {
    controls: GtkBox,
}

fn setting_row(parent: &GtkBox, label: &str) -> SettingRow {
    let row = GtkBox::new(Orientation::Horizontal, 12);
    row.add_css_class("lx-setting-row");
    row.set_hexpand(true);

    let label_w = Label::new(Some(label));
    label_w.add_css_class("lx-setting-label");
    label_w.set_halign(Align::Start);
    label_w.set_xalign(0.0);
    label_w.set_valign(Align::Center);
    label_w.set_ellipsize(EllipsizeMode::End);
    label_w.set_single_line_mode(true);
    label_w.set_width_chars(14);
    label_w.set_max_width_chars(20);
    label_w.set_tooltip_text(Some(label));

    let controls = GtkBox::new(Orientation::Horizontal, 8);
    controls.add_css_class("lx-setting-controls");
    controls.set_hexpand(true);
    controls.set_halign(Align::End);
    controls.set_valign(Align::Center);
    controls.set_homogeneous(false);

    row.append(&label_w);
    row.append(&controls);
    parent.append(&row);

    SettingRow { controls }
}

fn setting_toggle(
    box_: &GtkBox,
    state: &Arc<AppState>,
    label: &str,
    field: impl Fn(&mut crate::core::settings::Settings) -> &mut bool + 'static,
) {
    let row = setting_row(box_, label);
    let toggle = Switch::new();
    toggle.set_valign(Align::Center);
    toggle.set_halign(Align::End);
    toggle.set_active(*field(&mut state.settings.snapshot()));
    let state_c = state.clone();
    toggle.connect_state_set(move |_, enabled| {
        state_c.update_settings(|s| *field(s) = enabled);
        state_c.persist();
        crate::ui::bus::emit(crate::ui::bus::UiWake::Lyric);
        glib::Propagation::Proceed
    });
    row.controls.append(&toggle);
}

fn setting_choice(
    box_: &GtkBox,
    state: &Arc<AppState>,
    label: &str,
    options: &[(&str, &str)],
    get: impl Fn(&crate::core::settings::Settings) -> String + 'static,
    set: impl Fn(&mut crate::core::settings::Settings, String) + 'static,
) {
    let row = setting_row(box_, label);
    let values: Vec<String> = options.iter().map(|(v, _)| (*v).to_string()).collect();
    let current = get(&state.settings.read());
    let selected = values.iter().position(|v| v == &current).unwrap_or(0);
    let get = Rc::new(get);
    let set = Rc::new(set);

    // Short enums → capsule segment (unified with the rest of settings chrome).
    // Longer lists keep a styled DropDown so the row stays compact.
    if options.len() <= 5 {
        let bar = GtkBox::new(Orientation::Horizontal, 2);
        bar.add_css_class("lx-segmented");
        bar.add_css_class("lx-setting-segment");
        bar.set_valign(Align::Center);
        bar.set_halign(Align::End);
        let buttons: Rc<RefCell<Vec<glib::WeakRef<Button>>>> = Rc::new(RefCell::new(Vec::new()));
        for (idx, (_, text)) in options.iter().enumerate() {
            let btn = Button::with_label(text);
            btn.set_has_frame(false);
            if idx == selected {
                btn.add_css_class("active");
            }
            let state_c = state.clone();
            let values_c = values.clone();
            let buttons_c = buttons.clone();
            let get_c = get.clone();
            let set_c = set.clone();
            btn.connect_clicked(move |_| {
                let Some(value) = values_c.get(idx) else {
                    return;
                };
                if get_c(&state_c.settings.read()) == *value {
                    return;
                }
                state_c.update_settings(|s| set_c(s, value.clone()));
                state_c.persist();
                for (i, b) in buttons_c.borrow().iter().enumerate() {
                    let Some(b) = b.upgrade() else {
                        continue;
                    };
                    if i == idx {
                        b.add_css_class("active");
                    } else {
                        b.remove_css_class("active");
                    }
                }
            });
            buttons.borrow_mut().push(btn.downgrade());
            bar.append(&btn);
        }
        row.controls.append(&bar);
        return;
    }

    let labels: Vec<&str> = options.iter().map(|(_, l)| *l).collect();
    let dropdown = DropDown::from_strings(&labels);
    dropdown.add_css_class("lx-setting-dropdown");
    dropdown.set_selected(selected as u32);
    dropdown.set_valign(Align::Center);
    dropdown.set_halign(Align::End);
    let state_c = state.clone();
    dropdown.connect_selected_notify(move |dd| {
        let idx = dd.selected() as usize;
        let Some(value) = values.get(idx) else {
            return;
        };
        if get(&state_c.settings.read()) == *value {
            return;
        }
        state_c.update_settings(|s| set(s, value.clone()));
        state_c.persist();
    });
    row.controls.append(&dropdown);
}

fn settings_text_theme(
    box_: &GtkBox,
    state: &Arc<AppState>,
    label: &str,
    get: impl Fn(&crate::core::settings::Settings) -> String + 'static,
    set: impl Fn(&mut crate::core::settings::Settings, String) + 'static,
) {
    let row = setting_row(box_, label);
    let entry = Entry::new();
    entry.set_width_chars(14);
    entry.set_hexpand(true);
    entry.set_halign(Align::Fill);
    entry.set_text(&get(&state.settings.read()));
    let state_c = state.clone();
    let set = Rc::new(set);
    let persist = {
        let state_c = state_c.clone();
        let set = set.clone();
        move |text: String| {
            state_c.update_settings(|s| set(s, text));
            state_c.persist();
            theme::apply_from_settings(&state_c.settings.read());
        }
    };
    let persist_a = persist.clone();
    entry.connect_activate(move |entry| persist_a(entry.text().to_string()));
    let persist_f = persist;
    let entry_f = entry.downgrade();
    let focus = EventControllerFocus::new();
    focus.connect_leave(move |_| {
        if let Some(entry) = entry_f.upgrade() {
            persist_f(entry.text().to_string());
        }
    });
    entry.add_controller(focus);
    row.controls.append(&entry);
}

fn settings_text(
    box_: &GtkBox,
    state: &Arc<AppState>,
    label: &str,
    get: impl Fn(&crate::core::settings::Settings) -> String + 'static,
    set: impl Fn(&mut crate::core::settings::Settings, String) + 'static,
) {
    let row = setting_row(box_, label);
    let entry = Entry::new();
    entry.set_width_chars(14);
    entry.set_hexpand(true);
    entry.set_halign(Align::Fill);
    entry.set_text(&get(&state.settings.read()));
    let state_c = state.clone();
    let set = Rc::new(set);
    let persist = {
        let state_c = state_c.clone();
        let set = set.clone();
        move |text: String| {
            state_c.update_settings(|s| set(s, text));
            state_c.persist();
        }
    };
    let persist_a = persist.clone();
    entry.connect_activate(move |entry| persist_a(entry.text().to_string()));
    let persist_f = persist;
    let entry_f = entry.downgrade();
    let focus = EventControllerFocus::new();
    focus.connect_leave(move |_| {
        if let Some(entry) = entry_f.upgrade() {
            persist_f(entry.text().to_string());
        }
    });
    entry.add_controller(focus);
    row.controls.append(&entry);
}

#[cfg(test)]
mod audit_tests {
    use super::read_backup;

    #[test]
    fn backup_read_rejects_missing_directory_non_utf8_and_oversize_files() {
        let path = std::env::temp_dir().join(format!("lx-backup-{}", uuid::Uuid::new_v4()));
        assert!(read_backup(&path).is_err());
        assert!(read_backup(&std::env::temp_dir()).is_err());
        std::fs::write(&path, [0xff]).unwrap();
        assert!(read_backup(&path).is_err());
        std::fs::write(&path, "{\"标题\":1}").unwrap();
        assert_eq!(read_backup(&path).unwrap(), "{\"标题\":1}");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(crate::core::storage::MAX_JSON_BYTES as u64 + 1)
            .unwrap();
        drop(file);
        assert!(read_backup(&path).is_err());
        std::fs::remove_file(path).unwrap();
    }
}
