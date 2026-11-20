//! Settings page layout: grouped sidebar, cards, and compact rows.

use crate::core::models::{Page, PlayMode, Quality, SettingTab};
use crate::core::state::AppState;
use crate::ui::theme;
use gtk::prelude::*;
use gtk::glib;
use gtk::{
    Align, ApplicationWindow, Box as GtkBox, Button, DropDown, Entry, EventControllerFocus,
    FileDialog, FlowBox, Label, Orientation, PolicyType, ScrolledWindow, SelectionMode,
    Switch,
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

    let nav = GtkBox::new(Orientation::Vertical, 2);
    nav.add_css_class("lx-setting-nav");
    let nav_buttons = Rc::new(RefCell::new(Vec::new()));
    const GROUPS: &[(&str, &[SettingTab])] = &[
        (
            "外观",
            &[SettingTab::Basic, SettingTab::PlayDetail, SettingTab::DesktopLyric],
        ),
        (
            "播放",
            &[SettingTab::Play, SettingTab::SoundEffect, SettingTab::HotKey],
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
            if *state.setting_tab.lock() == *tab {
                btn.add_css_class("active");
            }
            let state = state.clone();
            let tab = *tab;
            btn.connect_clicked(move |_| {
                *state.setting_tab.lock() = tab;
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
    // Preview pins the settings rail capsule to 172px.
    nav_scroll.set_size_request(172, -1);
    nav_scroll.set_hexpand(false);
    nav.set_hexpand(true);
    nav.set_vexpand(true);

    let content = GtkBox::new(Orientation::Vertical, 0);
    content.add_css_class("lx-setting-panel");
    content.set_hexpand(true);
    content.set_halign(Align::Fill);
    content.set_valign(Align::Start);
    content.set_size_request(640, -1);
    fill_settings(&content, state, window);

    let state_c = state.clone();
    let content_c = content.clone();
    let win = window.clone();
    let nav_buttons_c = nav_buttons.clone();
    let last_setting = Rc::new(RefCell::new((
        *state.setting_tab.lock(),
        state
            .settings_ui_epoch
            .load(std::sync::atomic::Ordering::Relaxed),
    )));
    let last_setting_c = last_setting.clone();
    crate::ui::bind_page_refresh(&page, &[Page::Setting], move || {
        if *state_c.page.lock() != Page::Setting {
            return;
        }
        let current_tab = *state_c.setting_tab.lock();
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
        fill_settings(&content_c, &state_c, &win);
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

    // Floating rail + content cards with a 12px capsule gap.
    let split = GtkBox::new(Orientation::Horizontal, 12);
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

fn fill_settings(box_: &GtkBox, state: &Arc<AppState>, window: &ApplicationWindow) {
    while let Some(c) = box_.first_child() {
        box_.remove(&c);
    }
    let tab = *state.setting_tab.lock();
    let heading = Label::new(Some(tab_title(tab)));
    heading.add_css_class("lx-setting-heading");
    heading.set_halign(Align::Start);
    heading.set_xalign(0.0);
    box_.append(&heading);

    match tab {
        SettingTab::Basic => fill_basic(box_, state, window),
        SettingTab::Play => fill_play(box_, state),
        SettingTab::PlayDetail => {
            let card = setting_card(box_, "详情页");
            setting_hint(&card, "下次打开播放详情页时生效。");
            setting_toggle(&card, state, "封面缩放动画", |s| &mut s.play_detail_zoom_active);
            setting_toggle(&card, state, "歌词延迟滚动", |s| &mut s.play_detail_delay_scroll);
        }
        SettingTab::DesktopLyric => fill_desktop_lyric(box_, state),
        SettingTab::Download => fill_download(box_, state, window),
        SettingTab::Search => {
            let card = setting_card(box_, "搜索页");
            setting_toggle(&card, state, "显示热搜", |s| &mut s.search_show_hot);
            setting_toggle(&card, state, "显示搜索历史", |s| &mut s.search_show_history);
            setting_toggle(&card, state, "打开时聚焦搜索框", |s| &mut s.search_focus_box);
        }
        SettingTab::List => {
            let card = setting_card(box_, "我的列表");
            setting_toggle(&card, state, "点击列表后直接播放", |s| {
                &mut s.list_is_click_play_list
            });
            setting_toggle(&card, state, "显示歌曲来源", |s| &mut s.list_is_show_source);
            setting_toggle(&card, state, "显示列表操作按钮", |s| &mut s.list_action_buttons);
        }
        SettingTab::Network => {
            let card = setting_card(box_, "HTTP 代理");
            setting_hint(&card, "代理设置在重启后生效。");
            setting_toggle(&card, state, "启用 HTTP 代理", |s| &mut s.proxy_enable);
            settings_text(&card, state, "代理地址", |s| s.proxy_host.clone(), |s, v| s.proxy_host = v);
            settings_text(&card, state, "代理端口", |s| s.proxy_port.clone(), |s, v| s.proxy_port = v);
        }
        SettingTab::Odc => {
            let card = setting_card(box_, "搜索后清理");
            setting_toggle(&card, state, "搜索后清空输入框", |s| {
                &mut s.odc_clear_search_input
            });
            setting_toggle(&card, state, "搜索后清空结果", |s| &mut s.odc_clear_search_list);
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
                "启用与端口在重启后生效。所有请求需携带令牌；播放控制仅接受 POST。",
            );
            setting_hint(
                &card,
                "局域网访问会监听 0.0.0.0，请勿在不可信网络开启，并妥善保管令牌。",
            );
            setting_toggle(&card, state, "启用开放 API", |s| &mut s.open_api_enable);
            setting_toggle(&card, state, "允许局域网访问", |s| &mut s.open_api_bind_lan);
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
        SettingTab::Backup => fill_backup(box_, state),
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
    let current_theme = state.settings.lock().theme_id.clone();
    for t in theme::Theme::all() {
        let btn = Button::with_label(t.name);
        btn.add_css_class("lx-setting-theme");
        if current_theme == t.id {
            btn.add_css_class("active");
        }
        let state = state.clone();
        let id = t.id.to_string();
        btn.connect_clicked(move |_| {
            state.settings.lock().theme_id = id.clone();
            theme::apply_from_settings(&state.settings.lock());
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
            state_auto.settings.lock().theme_dark_id.clone()
        } else {
            state_auto.settings.lock().theme_light_id.clone()
        };
        state_auto.settings.lock().theme_id = "auto".into();
        theme::apply_from_settings(&state_auto.settings.lock());
        state_auto.persist();
        state_auto.toast(format!("已跟随系统主题 → {id}"));
        state_auto.bump_settings_ui();
    });
    themes.append(&auto);
    appear.append(&themes);
    settings_text_theme(&appear, state, "界面字体", |s| s.font.clone(), |s, v| s.font = v);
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
        "建议 18–24，默认 20。行高与间距会随字号一起缩放。",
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
    setting_toggle(&window_card, state, "启动时全屏", |s| &mut s.start_in_fullscreen);
    setting_toggle(&window_card, state, "显示界面动画", |s| &mut s.is_show_animation);
    setting_toggle(&window_card, state, "随机动画", |s| &mut s.random_animate);
    setting_choice(
        &window_card,
        state,
        "窗口大小档位",
        &[
            ("1", "最小"),
            ("2", "较小"),
            ("3", "标准"),
            ("4", "较大"),
            ("5", "最大"),
        ],
        |s| s.window_size_id.clamp(1, 5).to_string(),
        |s, v| s.window_size_id = v.parse().unwrap_or(3).clamp(1, 5),
    );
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
    api.set_text(&state.settings.lock().custom_source_endpoint);
    let save = Button::with_label("保存");
    style_capsule(&save, true);
    let save_endpoint = Rc::new({
        let state_s = state.clone();
        let api_c = api.clone();
        move || match state_s.set_custom_source(&api_c.text()) {
            Ok(v) => {
                api_c.set_text(&v);
                if v.is_empty() {
                    state_s.toast("已清空自定义源");
                } else {
                    state_s.toast(format!("已保存自定义源: {v}"));
                }
            }
            Err(e) => state_s.toast(format!("保存失败: {e}")),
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
    clear.connect_clicked(move |_| {
        match state_clr.set_custom_source("") {
            Ok(_) => {
                api_clr.set_text("");
                state_clr.toast("已清空 HTTP 源");
            }
            Err(e) => state_clr.toast(format!("清除失败: {e}")),
        }
    });
    let api_row = setting_row(&source, "HTTP 地址");
    api_row.controls.append(&api);
    api_row.controls.append(&save);
    api_row.controls.append(&clear);

    let status = if state.sources.http_configured() {
        format!("HTTP 扩展已配置 · {}", state.sources.endpoint())
    } else if !state.settings.lock().custom_source_endpoint.is_empty() {
        format!(
            "已写入设置 · {}",
            state.settings.lock().custom_source_endpoint
        )
    } else {
        "HTTP 扩展未配置".into()
    };
    setting_hint(&source, &status);

    let js_status = state.sources.js_status();
    let js_playback = if state.sources.playback_ready() {
        "可播放"
    } else if js_status.loading {
        "加载中"
    } else {
        "未启用"
    };
    let js_line = if js_status.loading {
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
        format!("JS 音源：{} 加载失败 · {}（{js_playback}）", js_status.name, js_status.message)
    } else {
        format!("JS 音源未启用（{js_playback}）")
    };
    setting_hint(&source, &js_line);
    for line in &js_status.sources {
        setting_hint(&source, line);
    }
    if !js_status.ready {
        for line in state.sources.js_logs().iter().rev().take(3) {
            setting_hint(&source, &format!("脚本日志: {line}"));
        }
    }

    let source_json = Entry::new();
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

    let active_api = state.sources.active_api_id();
    for info in crate::source::SourceHub::load_user_apis() {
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
            info.endpoint.clone()
        };
        let mark = if info.id == active_api { "● " } else { "" };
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
        let use_btn = Button::with_label(if info.id == active_api {
            "使用中"
        } else {
            "启用"
        });
        style_capsule(&use_btn, info.id != active_api);
        use_btn.set_sensitive(info.id != active_api);
        let state_u = state.clone();
        let api_id = info.id.clone();
        let is_js = info.is_js();
        let endpoint = info.endpoint.clone();
        use_btn.connect_clicked(move |_| {
            if is_js {
                crate::ui::activate_user_api_async(&state_u, api_id.clone());
            } else {
                match state_u
                    .set_custom_source(&endpoint)
                    .and_then(|v| state_u.sources.activate_user_api(&api_id).map(|_| v))
                {
                    Ok(v) => state_u.toast(format!("已切换自定义源: {v}")),
                    Err(e) => state_u.toast(format!("切换失败: {e}")),
                }
            }
        });
        let del = Button::with_label("删除");
        style_capsule(&del, false);
        let state_d = state.clone();
        let id = info.id.clone();
        del.connect_clicked(move |_| {
            state_d.remove_user_api(&id);
            state_d.toast("已删除源");
        });
        actions.append(&use_btn);
        actions.append(&del);
        row.append(&actions);
        source.append(&row);
    }
}

fn fill_play(box_: &GtkBox, state: &Arc<AppState>) {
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
        |s, v| s.play_quality = Quality::from_str(&v),
    );
    setting_toggle(&play, state, "启动时自动播放", |s| &mut s.startup_auto_play);
    setting_toggle(&play, state, "播放失败自动跳过", |s| &mut s.auto_skip_on_error);
    setting_toggle(&play, state, "保存播放进度", |s| &mut s.is_save_play_time);
    setting_toggle(&play, state, "变速时保持音调", |s| &mut s.preserves_pitch);
    setting_toggle(&play, state, "自动清理已播放列表", |s| {
        &mut s.is_auto_clean_played_list
    });

    let rate = Entry::new();
    rate.set_width_chars(8);
    rate.set_placeholder_text(Some("1.0"));
    rate.set_text(&format!("{:.1}", state.player.playback_rate()));
    let state_r = state.clone();
    rate.connect_activate(move |entry| {
        let speed = entry.text().parse::<f32>().unwrap_or(1.0).clamp(0.5, 3.0);
        state_r.player.set_playback_rate(speed);
        state_r.persist();
        state_r.toast(format!("播放速度已设为 {speed:.1}x"));
    });
    let speed_row = setting_row(&play, "播放速度");
    speed_row.controls.append(&rate);
    settings_text(
        &play,
        state,
        "播放超时（分钟，0 关闭）",
        |s| s.play_timeout_minutes.to_string(),
        |s, v| s.play_timeout_minutes = v.parse().unwrap_or(0).min(1440),
    );
    setting_toggle(&play, state, "超时等当前曲播完再停", |s| {
        &mut s.wait_play_end_stop
    });

    let lyric = setting_card(box_, "歌词");
    setting_toggle(&lyric, state, "状态栏歌词（播放栏封面旁）", |s| {
        &mut s.status_bar_lyric
    });
    setting_toggle(&lyric, state, "显示歌词翻译", |s| {
        &mut s.is_show_lyric_translation
    });
    setting_toggle(&lyric, state, "显示罗马音", |s| &mut s.is_show_lyric_roma);
    setting_toggle(&lyric, state, "交换翻译 / 罗马音位置", |s| {
        &mut s.swap_lyric_trans_roma
    });
    setting_toggle(&lyric, state, "繁简转换歌词", |s| &mut s.is_s2t);
    setting_toggle(&lyric, state, "播放逐字歌词", |s| &mut s.is_play_lxlrc);

    let extra = setting_card(box_, "其他");
    setting_toggle(&extra, state, "音频可视化", |s| &mut s.audio_visualization);
    setting_toggle(&extra, state, "任务栏进度", |s| &mut s.show_task_progress);
}

fn fill_desktop_lyric(box_: &GtkBox, state: &Arc<AppState>) {
    let win = setting_card(box_, "窗口");
    setting_toggle(&win, state, "启用桌面歌词", |s| &mut s.desktop_lyric_enable);
    setting_toggle(&win, state, "锁定歌词窗口", |s| &mut s.desktop_lyric_lock);
    setting_toggle(&win, state, "始终置顶", |s| &mut s.desktop_lyric_always_on_top);
    setting_toggle(&win, state, "置顶循环刷新", |s| {
        &mut s.desktop_lyric_always_on_top_loop
    });
    setting_toggle(&win, state, "暂停时隐藏", |s| &mut s.desktop_lyric_pause_hide);
    setting_toggle(&win, state, "全屏时隐藏", |s| {
        &mut s.desktop_lyric_fullscreen_hide
    });
    setting_toggle(&win, state, "鼠标悬停隐藏", |s| &mut s.desktop_lyric_hover_hide);
    setting_toggle(&win, state, "音频可视化", |s| &mut s.audio_visualization);
    settings_text(
        &win,
        state,
        "窗口透明度（0–100）",
        |s| s.desktop_lyric_opacity.to_string(),
        |s, v| s.desktop_lyric_opacity = v.parse().unwrap_or(95).clamp(10, 100),
    );

    let look = setting_card(box_, "文字");
    setting_toggle(&look, state, "文字省略", |s| &mut s.desktop_lyric_ellipsis);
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
    setting_toggle(&basic, state, "跳过已存在文件", |s| &mut s.download_skip_exist);
    setting_toggle(&basic, state, "按列表分目录", |s| &mut s.download_save_group);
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
    path_entry.set_text(&state.settings.lock().download_save_path);
    let state_path = state.clone();
    path_entry.connect_activate(move |entry| {
        state_path.settings.lock().download_save_path = entry.text().to_string();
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
                    state_d.settings.lock().download_save_path = text;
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
    setting_toggle(&embed, state, "嵌入歌词", |s| &mut s.download_embed_lyric);
    setting_toggle(&embed, state, "嵌入翻译歌词", |s| &mut s.download_embed_tlyric);
    setting_toggle(&embed, state, "嵌入罗马音", |s| &mut s.download_embed_rlyric);
    setting_toggle(&embed, state, "嵌入逐字歌词", |s| &mut s.download_embed_lxlyric);
}

fn fill_other(box_: &GtkBox, state: &Arc<AppState>, window: &ApplicationWindow) {
    let card = setting_card(box_, "其他");
    setting_toggle(&card, state, "透明主窗口", |s| &mut s.transparent_window);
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
    setting_toggle(&card, state, "播放时阻止休眠", |s| &mut s.power_save_blocker);
    setting_hint(&card, "阻止休眠在重启后生效。");
    setting_toggle(&card, state, "尝试检查更新", |s| &mut s.try_auto_update);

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
}

fn fill_sync(box_: &GtkBox, state: &Arc<AppState>) {
    let card = setting_card(box_, "数据同步");
    setting_hint(
        &card,
        "服务端地址为 http://主机:端口/sync/export。启用后需重启。",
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
        let host = state_p.settings.lock().sync_client_host.clone();
        let state_w = state_p.clone();
        let done = pulling.clone();
        state_p.toast("正在从远端拉取…");
        // Never block the GTK main thread on DNS/HTTP/JSON/DB import.
        crate::core::worker::spawn_urgent(move || {
            let msg = match crate::services::sync::pull_snapshot(&state_w.db, &host) {
                Ok((lists, dislikes)) => {
                    format!("同步完成：{lists} 首歌曲，{dislikes} 条规则")
                }
                Err(e) => format!("同步失败: {e}"),
            };
            state_w.toast(msg);
            done.store(false, Ordering::Release);
        });
    });
    let actions = setting_actions(&card);
    actions.append(&pull);
}

fn fill_backup(box_: &GtkBox, state: &Arc<AppState>) {
    let lists = setting_card(box_, "列表");
    setting_action_grid(
        &lists,
        vec![
            action_btn("导出列表 JSON", {
                let state = state.clone();
                move || {
                    if let Ok(raw) = state.db.export_lists_json() {
                        let path = crate::core::paths::app_dir().join("lists-export.json");
                        let _ = std::fs::write(&path, raw);
                        state.toast(format!("已导出 {}", path.display()));
                    }
                }
            }),
            action_btn("导入 lists-export.json", {
                let state = state.clone();
                move || {
                    let path = crate::core::paths::app_dir().join("lists-export.json");
                    match std::fs::read_to_string(&path) {
                        Ok(raw) => match state.db.import_lists_json(&raw) {
                            Ok(n) => state.toast(format!("已导入 {n} 首歌曲")),
                            Err(e) => state.toast(format!("导入失败: {e}")),
                        },
                        Err(e) => state.toast(format!("读取失败: {e}")),
                    }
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
                move || match state.settings.lock().export_json() {
                    Ok(raw) => {
                        let path = crate::core::paths::app_dir().join("settings-export.json");
                        if std::fs::write(&path, raw).is_ok() {
                            state.toast(format!("已导出 {}", path.display()));
                        }
                    }
                    Err(e) => state.toast(format!("导出失败: {e}")),
                }
            }),
            action_btn("导入 settings-export.json", {
                let state = state.clone();
                move || {
                    let path = crate::core::paths::app_dir().join("settings-export.json");
                    match std::fs::read_to_string(&path)
                        .map_err(anyhow::Error::from)
                        .and_then(|raw| crate::core::settings::Settings::import_json(&raw))
                    {
                        Ok(settings) => {
                            state.apply_settings(settings);
                            state.toast("设置已导入；网络与服务设置重启后生效，其余已立即应用");
                        }
                        Err(e) => state.toast(format!("导入失败: {e}")),
                    }
                }
            }),
        ],
    );

    let dislike = setting_card(box_, "不喜欢规则");
    setting_hint(
        &dislike,
        &format!("当前 {} 条规则。", state.db.dislikes().len()),
    );
    setting_action_grid(
        &dislike,
        vec![
            action_btn("导出不喜欢规则", {
                let state = state.clone();
                move || match state.db.export_dislikes_json() {
                    Ok(raw) => {
                        let path = crate::core::paths::app_dir().join("dislikes-export.json");
                        if std::fs::write(&path, raw).is_ok() {
                            state.toast(format!("已导出 {}", path.display()));
                        }
                    }
                    Err(e) => state.toast(format!("导出失败: {e}")),
                }
            }),
            action_btn("导入 dislikes-export.json", {
                let state = state.clone();
                move || {
                    let path = crate::core::paths::app_dir().join("dislikes-export.json");
                    match std::fs::read_to_string(&path)
                        .map_err(anyhow::Error::from)
                        .and_then(|raw| state.db.import_dislikes_json(&raw))
                    {
                        Ok(n) => state.toast(format!("已导入 {n} 条不喜欢规则")),
                        Err(e) => state.toast(format!("导入失败: {e}")),
                    }
                }
            }),
            action_btn("清空不喜欢规则", {
                let state = state.clone();
                move || {
                    state.db.clear_dislike();
                    state.toast("已清空不喜欢列表");
                }
            }),
            action_btn("清空搜索历史", {
                let state = state.clone();
                move || {
                    state.db.clear_history();
                    state.toast("已清空搜索历史");
                }
            }),
        ],
    );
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
    setting_toggle(&verb, state, "启用混响", |s| &mut s.sound_effect_reverb_enable);
    settings_text(
        &verb,
        state,
        "干湿比（0–1）",
        |s| format!("{:.2}", s.sound_effect_reverb_wet),
        |s, v| s.sound_effect_reverb_wet = v.parse::<f32>().unwrap_or(0.35).clamp(0.0, 1.0),
    );
    settings_text(
        &verb,
        state,
        "IR 文件路径",
        |s| s.sound_effect_reverb_ir_path.clone(),
        |s, v| s.sound_effect_reverb_ir_path = v,
    );
    setting_hint(&verb, "wav / mp3 / flac，建议时长不超过 0.5 秒。");
    setting_toggle(&verb, state, "启用音调变换", |s| {
        &mut s.sound_effect_pitch_enable
    });
    settings_text(
        &verb,
        state,
        "半音（-12 ~ +12）",
        |s| format!("{:.1}", s.sound_effect_pitch_semitones),
        |s, v| {
            s.sound_effect_pitch_semitones = v.parse::<f32>().unwrap_or(0.0).clamp(-12.0, 12.0);
        },
    );

    let apply_fx = Button::with_label("应用到正在播放");
    style_capsule(&apply_fx, true);
    let state_fx = state.clone();
    apply_fx.connect_clicked(move |_| {
        let s = state_fx.settings.lock().clone();
        state_fx.player.apply_fx_settings(&s);
        state_fx.persist();
        state_fx.toast("EQ / 混响 / 音调已更新");
    });
    let actions = setting_actions(&verb);
    actions.append(&apply_fx);
    setting_hint(&verb, "10 段 peaking EQ 与短 IR 卷积混响在音频线程实时生效。");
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
    setting_hint(&global, "例如 Ctrl+Alt+P 或 MediaPlayPause，留空使用默认。");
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
    if !title.is_empty() {
        let heading = Label::new(Some(title));
        heading.add_css_class("lx-setting-card-title");
        heading.set_halign(Align::Start);
        heading.set_xalign(0.0);
        parent.append(&heading);
    }
    let card = GtkBox::new(Orientation::Vertical, 0);
    card.add_css_class("lx-setting-card");
    card.set_hexpand(true);
    parent.append(&card);
    card
}

fn setting_hint(parent: &GtkBox, text: &str) {
    let label = Label::new(Some(text));
    label.add_css_class("lx-setting-hint");
    label.set_wrap(true);
    label.set_wrap_mode(pango::WrapMode::WordChar);
    label.set_xalign(0.0);
    label.set_halign(Align::Start);
    parent.append(&label);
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
    toggle.set_active(*field(&mut state.settings.lock()));
    let state_c = state.clone();
    toggle.connect_state_set(move |_, enabled| {
        *field(&mut state_c.settings.lock()) = enabled;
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
    let current = get(&state.settings.lock());
    let selected = values
        .iter()
        .position(|v| v == &current)
        .unwrap_or(0);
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
        let buttons: Rc<RefCell<Vec<Button>>> = Rc::new(RefCell::new(Vec::new()));
        for (idx, (_, text)) in options.iter().enumerate() {
            let btn = Button::with_label(*text);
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
                if get_c(&state_c.settings.lock()) == *value {
                    return;
                }
                set_c(&mut state_c.settings.lock(), value.clone());
                state_c.persist();
                for (i, b) in buttons_c.borrow().iter().enumerate() {
                    if i == idx {
                        b.add_css_class("active");
                    } else {
                        b.remove_css_class("active");
                    }
                }
            });
            buttons.borrow_mut().push(btn.clone());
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
        if get(&state_c.settings.lock()) == *value {
            return;
        }
        set(&mut state_c.settings.lock(), value.clone());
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
    entry.set_text(&get(&state.settings.lock()));
    let state_c = state.clone();
    let set = Rc::new(set);
    let persist = {
        let state_c = state_c.clone();
        let set = set.clone();
        move |text: String| {
            set(&mut state_c.settings.lock(), text);
            state_c.persist();
            theme::apply_from_settings(&state_c.settings.lock());
        }
    };
    let persist_a = persist.clone();
    entry.connect_activate(move |entry| persist_a(entry.text().to_string()));
    let persist_f = persist;
    let entry_f = entry.clone();
    let focus = EventControllerFocus::new();
    focus.connect_leave(move |_| {
        persist_f(entry_f.text().to_string());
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
    entry.set_text(&get(&state.settings.lock()));
    let state_c = state.clone();
    let set = Rc::new(set);
    let persist = {
        let state_c = state_c.clone();
        let set = set.clone();
        move |text: String| {
            set(&mut state_c.settings.lock(), text);
            state_c.persist();
        }
    };
    let persist_a = persist.clone();
    entry.connect_activate(move |entry| persist_a(entry.text().to_string()));
    let persist_f = persist;
    let entry_f = entry.clone();
    let focus = EventControllerFocus::new();
    focus.connect_leave(move |_| {
        persist_f(entry_f.text().to_string());
    });
    entry.add_controller(focus);
    row.controls.append(&entry);
}
