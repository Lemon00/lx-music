use crate::application::state::AppState;
use crate::core::models::{LyricInfo, LyricLine, Page};
use crate::source::lyric::{adjusted_lines, current_line};
use crate::ui::bus::{self, UiWake};
use crate::ui::{components, seed_of};
use crate::ui::{
    decode_cover_pixbuf_for, fetch_track_cover_bytes, playback_tools, set_fav, toggle_favorite,
    CoverView, UI_GENERATION,
};
use gtk::prelude::*;
use gtk::{
    gio, Align, Box as GtkBox, Button, FileDialog, Label, MenuButton, Orientation, PolicyType,
    ScrolledWindow, Window,
};
use pango::EllipsizeMode;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

// Page eviction can rebuild this view without rebuilding the main window.
static DETAIL_GENERATION: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static PLAY_DETAIL_SYNC: RefCell<Option<Rc<dyn Fn()>>> = const { RefCell::new(None) };
    static DETAIL_COVER_APPLY: RefCell<Option<crate::ui::CoverApplyHook>> =
        const { RefCell::new(None) };
}

fn is_dark_theme(s: &crate::core::settings::Settings) -> bool {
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

/// Fast 2-pass box blur on a 28×28 downscaled copy of the album artwork (~0.1ms, ~3 KB).
fn blur_cover_pixbuf(pixbuf: &gtk::gdk_pixbuf::Pixbuf) -> Option<gtk::gdk_pixbuf::Pixbuf> {
    const TARGET: i32 = 28;
    const RADIUS: isize = 3;
    let small = pixbuf.scale_simple(TARGET, TARGET, gtk::gdk_pixbuf::InterpType::Bilinear)?;
    let w = usize::try_from(small.width()).ok()?;
    let h = usize::try_from(small.height()).ok()?;
    let rowstride = usize::try_from(small.rowstride()).ok()?;
    let channels = usize::try_from(small.n_channels()).ok()?;
    if w == 0 || h == 0 || channels < 3 {
        return None;
    }
    let bytes = small.read_pixel_bytes();
    let src = bytes.as_ref();
    let mut cur = vec![[0_u8; 3]; w * h];
    for y in 0..h {
        let row = y * rowstride;
        for x in 0..w {
            let idx = row + x * channels;
            if idx + 2 < src.len() {
                cur[y * w + x] = [src[idx], src[idx + 1], src[idx + 2]];
            }
        }
    }
    let mut next = vec![[0_u8; 3]; w * h];
    for _pass in 0..2 {
        for y in 0..h {
            for x in 0..w {
                let (mut sr, mut sg, mut sb, mut n) = (0_u32, 0_u32, 0_u32, 0_u32);
                for dy in -RADIUS..=RADIUS {
                    let ny = (y as isize + dy).clamp(0, h as isize - 1) as usize;
                    for dx in -RADIUS..=RADIUS {
                        let nx = (x as isize + dx).clamp(0, w as isize - 1) as usize;
                        let px = cur[ny * w + nx];
                        sr += u32::from(px[0]);
                        sg += u32::from(px[1]);
                        sb += u32::from(px[2]);
                        n += 1;
                    }
                }
                next[y * w + x] = [(sr / n) as u8, (sg / n) as u8, (sb / n) as u8];
            }
        }
        std::mem::swap(&mut cur, &mut next);
    }
    let mut flat = Vec::with_capacity(w * h * 3);
    for px in cur {
        flat.extend_from_slice(&px);
    }
    Some(gtk::gdk_pixbuf::Pixbuf::from_bytes(
        &glib::Bytes::from_owned(flat),
        gtk::gdk_pixbuf::Colorspace::Rgb,
        false,
        8,
        w as i32,
        h as i32,
        (w * 3) as i32,
    ))
}

fn load_detail_cover(
    generation: &Arc<AtomicU64>,
    detail: u64,
    ui: u64,
    fetch: impl FnOnce() -> Option<Vec<u8>> + Send + 'static,
) -> bool {
    let current = generation.clone();
    let id = current.fetch_add(1, Ordering::Relaxed) + 1;
    crate::core::worker::spawn_cover(move || {
        if DETAIL_GENERATION.load(Ordering::Relaxed) != detail
            || current.load(Ordering::Relaxed) != id
        {
            return;
        }
        let bytes = fetch();
        if current.load(Ordering::Relaxed) != id {
            return;
        }
        glib::idle_add_once(move || {
            if UI_GENERATION.load(Ordering::Relaxed) != ui
                || DETAIL_GENERATION.load(Ordering::Relaxed) != detail
            {
                return;
            }
            DETAIL_COVER_APPLY.with(|slot| {
                if let Some(apply) = slot.borrow().clone() {
                    apply(id, bytes);
                }
            });
        });
    })
}

pub(in crate::ui) fn sync_if_visible() {
    PLAY_DETAIL_SYNC.with(|slot| {
        if let Some(cb) = slot.borrow().clone() {
            cb();
        }
    });
}

pub(in crate::ui) fn clear() {
    DETAIL_GENERATION.fetch_add(1, Ordering::Relaxed);
    PLAY_DETAIL_SYNC.with(|slot| slot.borrow_mut().take());
    DETAIL_COVER_APPLY.with(|slot| slot.borrow_mut().take());
}

fn paired_lines(raw: Option<&str>, offset: i64) -> Vec<LyricLine> {
    raw.map(|raw| {
        adjusted_lines(
            &LyricInfo {
                lyric: raw.to_string(),
                ..Default::default()
            },
            false,
            offset,
        )
    })
    .unwrap_or_default()
}

fn find_paired_line(lines: &[LyricLine], target_ms: u64) -> Option<&str> {
    if lines.is_empty() {
        return None;
    }
    let pos = lines.partition_point(|line| line.time_ms <= target_ms);
    let mut best: Option<(u64, &str)> = None;
    for candidate in [pos.checked_sub(1), Some(pos)].into_iter().flatten() {
        if let Some(line) = lines.get(candidate) {
            let diff = line.time_ms.abs_diff(target_ms);
            if diff <= 500 && best.is_none_or(|(best_diff, _)| diff < best_diff) {
                best = Some((diff, line.text.as_str()));
            }
        }
    }
    best.map(|(_, text)| text.trim())
        .filter(|text| !text.is_empty())
}

pub(in crate::ui) fn build_play_detail_page(state: &Arc<AppState>) -> GtkBox {
    clear();
    let detail_generation = DETAIL_GENERATION.load(Ordering::Relaxed);
    let ui_generation = UI_GENERATION.load(Ordering::Relaxed);
    let outer = GtkBox::new(Orientation::Vertical, 0);
    outer.set_hexpand(true);
    outer.set_vexpand(true);

    let blurred_bg: Rc<RefCell<Option<gtk::gdk_pixbuf::Pixbuf>>> = Rc::new(RefCell::new(None));
    let ambient_bg = gtk::DrawingArea::new();
    ambient_bg.set_hexpand(true);
    ambient_bg.set_vexpand(true);
    {
        let state_bg = state.clone();
        let blurred_bg_c = blurred_bg.clone();
        ambient_bg.set_draw_func(move |_, cr, w, h| {
            let (wf, hf) = (w as f64, h as f64);
            let dark = is_dark_theme(&state_bg.settings.read());
            if state_bg.policy().lightweight {
                return;
            }
            let guard = blurred_bg_c.borrow();
            if let Some(pb) = guard.as_ref() {
                let pw = pb.width().max(1) as f64;
                let ph = pb.height().max(1) as f64;
                let scale = (wf / pw).max(hf / ph);
                let _ = cr.save();
                cr.translate((wf - pw * scale) / 2.0, (hf - ph * scale) / 2.0);
                cr.scale(scale, scale);
                cr.set_source_pixbuf(pb, 0.0, 0.0);
                let _ = cr.paint();
                let _ = cr.restore();
            } else {
                let base = crate::ui::theme::active_canvas_rgb();
                cr.set_source_rgb(base.0, base.1, base.2);
                let _ = cr.paint();
            }

            // Salt Player fluid ambient radial blooms derived from current cover art or theme accent.
            let active = crate::ui::theme::active_theme();
            let (c1, c2) = crate::ui::theme::current_ambient_colors().unwrap_or_else(|| {
                let p = (
                    active.primary.0 as f64 / 255.0,
                    active.primary.1 as f64 / 255.0,
                    active.primary.2 as f64 / 255.0,
                );
                (p, p)
            });
            let bloom_alpha = if dark { 0.34 } else { 0.24 };
            let r = wf.max(hf) * 0.65;
            let g1 =
                gtk::cairo::RadialGradient::new(wf * 0.22, hf * 0.30, 0.0, wf * 0.22, hf * 0.30, r);
            g1.add_color_stop_rgba(0.0, c1.0, c1.1, c1.2, bloom_alpha);
            g1.add_color_stop_rgba(1.0, c1.0, c1.1, c1.2, 0.0);
            let _ = cr.set_source(&g1);
            let _ = cr.paint();

            let g2 =
                gtk::cairo::RadialGradient::new(wf * 0.78, hf * 0.72, 0.0, wf * 0.78, hf * 0.72, r);
            g2.add_color_stop_rgba(0.0, c2.0, c2.1, c2.2, bloom_alpha * 0.9);
            g2.add_color_stop_rgba(1.0, c2.0, c2.1, c2.2, 0.0);
            let _ = cr.set_source(&g2);
            let _ = cr.paint();

            // Balanced atmospheric veil for razor-sharp lyric contrast.
            if dark {
                cr.set_source_rgba(0.039, 0.047, 0.063, 0.46);
            } else {
                cr.set_source_rgba(0.973, 0.976, 0.988, 0.54);
            }
            let _ = cr.paint();
        });
    }

    let overlay = gtk::Overlay::new();
    overlay.set_hexpand(true);
    overlay.set_vexpand(true);
    overlay.set_child(Some(&ambient_bg));

    let page = GtkBox::new(Orientation::Vertical, 14);
    page.add_css_class("lx-play-detail");
    page.set_hexpand(true);
    page.set_vexpand(true);
    overlay.add_overlay(&page);
    // The artwork is decorative. The actual page must contribute its minimum
    // size, including after a font or lightweight-mode change.
    overlay.set_measure_overlay(&page, true);
    outer.append(&overlay);

    // Top bar: return, source/quality tag, lyric micro-offset, desktop lyric toggle.
    let top = GtkBox::new(Orientation::Horizontal, 10);
    top.set_valign(Align::Center);
    let back = Button::with_label("← 返回");
    back.add_css_class("lx-secondary");
    {
        let state = state.clone();
        back.connect_clicked(move |_| state.toggle_play_detail());
    }
    top.append(&back);

    let meta_badge = Label::new(Some("播放详情"));
    meta_badge.add_css_class("lx-badge");
    meta_badge.set_ellipsize(pango::EllipsizeMode::End);
    meta_badge.set_halign(Align::Start);
    top.append(&meta_badge);

    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    top.append(&spacer);

    let offset_btn = MenuButton::new();
    offset_btn.set_label("歌词微调");
    offset_btn.add_css_class("lx-secondary");
    offset_btn.add_css_class("lx-lyric-menu");
    let offset_pop = gtk::Popover::new();
    offset_pop.add_css_class("lx-lyric-popover");
    offset_pop.set_has_arrow(false);
    let offset_box = playback_tools::lyric_offset_controls(state);
    offset_box.set_margin_top(8);
    offset_box.set_margin_bottom(8);
    offset_box.set_margin_start(8);
    offset_box.set_margin_end(8);
    {
        offset_box.append(&gtk::Separator::new(Orientation::Horizontal));
        let bind_btn = Button::with_label("绑定本地 .lrc 歌词…");
        bind_btn.add_css_class("lx-menu-item");
        let state_b = state.clone();
        let pop_b = offset_pop.downgrade();
        bind_btn.connect_clicked(move |btn| {
            let Some(music) = state_b.player.current() else {
                state_b.toast("请先选择歌曲");
                return;
            };
            if let Some(pop) = pop_b.upgrade() {
                pop.popdown();
            }
            let dialog = FileDialog::new();
            dialog.set_title("选择本地歌词文件 (.lrc)");
            let filter = gtk::FileFilter::new();
            filter.set_name(Some("LRC 歌词 (*.lrc)"));
            filter.add_pattern("*.lrc");
            let filters = gio::ListStore::new::<gtk::FileFilter>();
            filters.append(&filter);
            dialog.set_filters(Some(&filters));
            let parent = btn.root().and_downcast::<Window>();
            let state_w = state_b.clone();
            let music_id = music.id.clone();
            dialog.open(parent.as_ref(), None::<&gio::Cancellable>, move |res| {
                if let Ok(file) = res {
                    if let Some(path) = file.path() {
                        let _ =
                            crate::ui::spawn_action(state_w.clone(), false, move || match state_w
                                .bind_manual_lyric_file(&music_id, &path)
                            {
                                Ok(()) => state_w.toast("已绑定本地歌词"),
                                Err(error) => state_w.toast(format!("绑定歌词失败: {error}")),
                            });
                    }
                }
            });
        });
        let clear_btn = Button::with_label("恢复自动歌词");
        clear_btn.add_css_class("lx-menu-item");
        let state_c = state.clone();
        let pop_c = offset_pop.downgrade();
        clear_btn.connect_clicked(move |_| {
            let Some(music) = state_c.player.current() else {
                state_c.toast("请先选择歌曲");
                return;
            };
            if let Some(pop) = pop_c.upgrade() {
                pop.popdown();
            }
            let state_w = state_c.clone();
            let music_id = music.id.clone();
            let _ = crate::ui::spawn_action(state_w.clone(), false, move || {
                match state_w.clear_manual_lyric(&music_id) {
                    Ok(()) => state_w.toast("已恢复自动匹配歌词"),
                    Err(error) => state_w.toast(format!("清除手动歌词失败: {error}")),
                }
            });
        });
        offset_box.append(&bind_btn);
        offset_box.append(&clear_btn);
    }
    offset_pop.set_child(Some(&offset_box));
    offset_btn.set_popover(Some(&offset_pop));
    top.append(&offset_btn);

    let desk_btn = Button::with_label("桌面歌词");
    desk_btn.add_css_class("lx-secondary");
    {
        let state = state.clone();
        desk_btn.connect_clicked(move |_| {
            let enabled = state.update_settings(|s| {
                s.desktop_lyric_enable = !s.desktop_lyric_enable;
                s.desktop_lyric_enable
            });
            state.persist();
            bus::emit(UiWake::Lyric);
            state.toast(if enabled {
                "已开启桌面歌词"
            } else {
                "已关闭桌面歌词"
            });
        });
    }
    top.append(&desk_btn);
    page.append(&top);

    // 2-column body: cover + metadata/actions on left, scrollable lyrics on right.
    let body = GtkBox::new(Orientation::Horizontal, 28);
    body.set_hexpand(true);
    body.set_vexpand(true);

    let left = GtkBox::new(Orientation::Vertical, 12);
    left.set_size_request(320, -1);
    left.set_valign(Align::Center);
    left.set_halign(Align::Center);

    let cover_wrap = GtkBox::new(Orientation::Vertical, 0);
    cover_wrap.add_css_class("lx-detail-cover-wrap");
    cover_wrap.set_halign(Align::Center);
    let cover = CoverView::new(260, 14);
    cover_wrap.append(cover.widget());
    left.append(&cover_wrap);

    let title = Label::new(Some("未在播放"));
    title.add_css_class("lx-detail-title");
    title.set_wrap(true);
    title.set_max_width_chars(24);
    title.set_justify(gtk::Justification::Center);
    title.set_halign(Align::Center);
    title.set_margin_top(6);
    left.append(&title);

    let subtitle = Label::new(Some("选择一首歌曲开始播放"));
    subtitle.add_css_class("lx-detail-sub");
    subtitle.set_ellipsize(EllipsizeMode::End);
    subtitle.set_max_width_chars(28);
    subtitle.set_halign(Align::Center);
    left.append(&subtitle);

    let controls = GtkBox::new(Orientation::Horizontal, 14);
    controls.add_css_class("lx-detail-controls");
    controls.set_halign(Align::Center);
    controls.set_margin_top(6);
    let prev_btn = Button::from_icon_name("media-skip-backward-symbolic");
    prev_btn.add_css_class("lx-dock-ctrl");
    prev_btn.set_tooltip_text(Some("上一首"));
    {
        let state = state.clone();
        prev_btn.connect_clicked(move |_| state.player.prev());
    }
    let play_btn = Button::from_icon_name("media-playback-start-symbolic");
    play_btn.add_css_class("lx-dock-play");
    play_btn.add_css_class("lx-detail-play");
    play_btn.set_tooltip_text(Some("播放 / 暂停"));
    {
        let state = state.clone();
        play_btn.connect_clicked(move |_| state.player.toggle());
    }
    let next_btn = Button::from_icon_name("media-skip-forward-symbolic");
    next_btn.add_css_class("lx-dock-ctrl");
    next_btn.set_tooltip_text(Some("下一首"));
    {
        let state = state.clone();
        next_btn.connect_clicked(move |_| state.player.next());
    }
    let fav_btn = Button::with_label("♡");
    fav_btn.add_css_class("lx-dock-fav");
    fav_btn.set_tooltip_text(Some("收藏到「我喜欢的音乐」"));
    {
        let state = state.clone();
        fav_btn.connect_clicked(move |btn| {
            if let Some(station) = state.player.current_radio() {
                if let Ok(loved) = state.radio.toggle_favorite(&station) {
                    set_fav(btn, loved);
                    bus::emit(UiWake::Data);
                }
                return;
            }
            if let Some(music) = state.player.current() {
                if let Some(loved) = toggle_favorite(&state, &music) {
                    set_fav(btn, loved);
                }
            }
        });
    }
    controls.append(&prev_btn);
    controls.append(&play_btn);
    controls.append(&next_btn);
    controls.append(&fav_btn);
    left.append(&controls);

    let lyric_list = GtkBox::new(Orientation::Vertical, 10);
    lyric_list.set_hexpand(true);
    lyric_list.set_valign(Align::Start);
    lyric_list.set_margin_top(110);
    lyric_list.set_margin_bottom(110);
    lyric_list.set_margin_start(16);
    lyric_list.set_margin_end(16);

    let lyric_scroll = ScrolledWindow::builder()
        .hscrollbar_policy(PolicyType::Never)
        .vscrollbar_policy(PolicyType::Automatic)
        .hexpand(true)
        .vexpand(true)
        .child(&lyric_list)
        .build();
    lyric_scroll.add_css_class("lx-detail-lyrics");
    lyric_scroll.set_has_frame(false);

    body.append(&left);
    body.append(&lyric_scroll);
    let left_weak = left.downgrade();
    let cover_weak = cover.widget().downgrade();
    let body_weak = body.downgrade();
    let shell =
        components::adaptive_shell::AdaptiveShell::with_breakpoint(&body, 800, move |compact| {
            if let Some(left) = left_weak.upgrade() {
                left.set_size_request(if compact { 230 } else { 320 }, -1);
            }
            if let Some(cover) = cover_weak.upgrade() {
                let size = if compact { 210 } else { 260 };
                cover.set_content_width(size);
                cover.set_content_height(size);
                cover.set_size_request(size, size);
            }
            if let Some(body) = body_weak.upgrade() {
                body.set_spacing(if compact { 16 } else { 28 });
            }
        });
    shell.set_vexpand(true);
    shell.set_hexpand(true);
    page.append(&shell);

    let last_track_id: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let last_lyric_key: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));
    let last_lines: Rc<RefCell<Arc<[LyricLine]>>> = Rc::new(RefCell::new(Arc::from([])));
    let last_favorite_revision = Rc::new(Cell::new(None));
    let last_background_style = Rc::new(Cell::new(None));
    let line_widgets: Rc<RefCell<Vec<(u64, Button)>>> = Rc::new(RefCell::new(Vec::new()));
    let last_active_idx: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));
    let cover_gen = Arc::new(AtomicU64::new(0));

    {
        let cover_c = cover.clone();
        let cover_gen_ui = cover_gen.clone();
        let blurred_bg_c = blurred_bg.clone();
        let ambient_bg_c = ambient_bg.clone();
        DETAIL_COVER_APPLY.with(|slot| {
            *slot.borrow_mut() = Some(Rc::new(move |gen: u64, bytes: Option<Vec<u8>>| {
                if cover_gen_ui.load(Ordering::Relaxed) != gen {
                    return;
                }
                // 260px logical cover -> up to ~520 physical px at 2x scale;
                // keep enough source pixels so the cover is not stretched from 96x96.
                let pixbuf = bytes
                    .as_deref()
                    .and_then(|b| decode_cover_pixbuf_for(b, 560));
                *blurred_bg_c.borrow_mut() = pixbuf.as_ref().and_then(blur_cover_pixbuf);
                crate::ui::theme::set_ambient_colors(
                    pixbuf
                        .as_ref()
                        .map(crate::ui::theme::extract_ambient_from_pixbuf),
                );
                ambient_bg_c.queue_draw();
                cover_c.set_pixbuf(pixbuf);
            }) as Rc<dyn Fn(u64, Option<Vec<u8>>)>)
        });
    }

    let sync_fn = {
        let state = state.clone();
        let cover = cover.clone();
        let title = title.clone();
        let subtitle = subtitle.clone();
        let meta_badge = meta_badge.clone();
        let play_btn = play_btn.clone();
        let fav_btn = fav_btn.clone();
        let lyric_list = lyric_list.clone();
        let lyric_scroll = lyric_scroll.clone();
        let last_track_id = last_track_id.clone();
        let last_lyric_key = last_lyric_key.clone();
        let line_widgets = line_widgets.clone();
        let last_active_idx = last_active_idx.clone();
        let cover_gen = cover_gen.clone();
        let blurred_bg = blurred_bg.clone();
        let ambient_bg = ambient_bg.clone();

        Rc::new(move || {
            let policy = state.policy();
            if *state.navigation.page.lock() != Page::PlayDetail || !policy.ui_tick_enabled {
                return;
            }
            let background_style = (policy.lightweight, is_dark_theme(&state.settings.read()));
            if last_background_style.replace(Some(background_style)) != Some(background_style) {
                ambient_bg.queue_draw();
            }
            let snapshot = state.player.now_playing_snapshot();
            let playing = snapshot.is_playing;
            let radio = snapshot.station;
            offset_btn.set_sensitive(radio.is_none());
            fav_btn.set_tooltip_text(Some(if radio.is_some() {
                "收藏 / 取消收藏电台"
            } else {
                "收藏到「我喜欢的音乐」"
            }));
            prev_btn.set_tooltip_text(Some(if radio.is_some() {
                "上一个电台"
            } else {
                "上一首"
            }));
            next_btn.set_tooltip_text(Some(if radio.is_some() {
                "下一个电台"
            } else {
                "下一首"
            }));
            if let Some(station) = radio {
                let loading = snapshot.is_loading;
                let buffering = snapshot.is_buffering;
                let active = playing || loading;
                play_btn.set_icon_name(if active {
                    "media-playback-stop-symbolic"
                } else {
                    "media-playback-start-symbolic"
                });
                play_btn.set_tooltip_text(Some(if active {
                    "停止收听"
                } else {
                    "收听电台"
                }));
                let key = format!(
                    "radio:{}:{}:{}",
                    station.uuid, policy.lightweight, station.favicon
                );
                let track_changed = last_track_id.borrow().as_deref() != Some(key.as_str());
                if track_changed {
                    cover.set_pixbuf(None);
                    cover.set_seed(seed_of(&station.name));
                    *blurred_bg.borrow_mut() = None;
                    ambient_bg.queue_draw();
                    *last_track_id.borrow_mut() = Some(key);
                    if !policy.lightweight && !station.favicon.trim().is_empty() {
                        let http = state.sources.http().clone();
                        let url = station.favicon.clone();
                        if !load_detail_cover(
                            &cover_gen,
                            detail_generation,
                            ui_generation,
                            move || components::playbar::fetch_radio_icon(&http, &url),
                        ) {
                            *last_track_id.borrow_mut() = None;
                        }
                    } else {
                        cover_gen.fetch_add(1, Ordering::Relaxed);
                    }
                    *last_lines.borrow_mut() = Arc::from([]);
                    line_widgets.borrow_mut().clear();
                    last_active_idx.set(None);
                }
                title.set_text(&station.name);
                subtitle.set_text(&snapshot.subtitle);
                fav_btn.set_sensitive(true);
                meta_badge.set_tooltip_text(None);
                meta_badge.set_text(if loading {
                    "直播 · 正在连接"
                } else if buffering {
                    "直播 · 正在缓冲"
                } else if playing {
                    "● 直播 · 正在收听"
                } else {
                    "直播 · 已停止"
                });
                let revision = state.radio.revision();
                let favorite_changed =
                    last_favorite_revision.replace(Some(revision)) != Some(revision);
                if track_changed || favorite_changed {
                    set_fav(&fav_btn, state.radio.is_favorite(&station.uuid));
                }
                let status = state.player.status();
                let live_key = format!(
                    "live:{}:{loading}:{buffering}:{playing}:{status}:{}",
                    station.uuid, snapshot.subtitle
                );
                if *last_lyric_key.borrow() != live_key {
                    *last_lyric_key.borrow_mut() = live_key;
                    while let Some(child) = lyric_list.first_child() {
                        lyric_list.remove(&child);
                    }
                    let live = components::page_state::PageState::new("network-wireless-symbolic");
                    live.show(
                        if loading {
                            "正在连接直播"
                        } else if buffering {
                            "正在缓冲直播"
                        } else if playing {
                            "正在收听直播"
                        } else {
                            "收听已停止"
                        },
                        &status,
                    );
                    lyric_list.append(&live.widget);
                    let browse = Button::with_label("浏览其他电台");
                    browse.add_css_class("lx-pill-white");
                    browse.set_halign(Align::Center);
                    let state = state.clone();
                    browse.connect_clicked(move |_| state.goto_page(Page::Radio));
                    lyric_list.append(&browse);
                }
                return;
            }
            play_btn.set_tooltip_text(Some("播放 / 暂停"));
            play_btn.set_icon_name(if playing {
                "media-playback-pause-symbolic"
            } else {
                "media-playback-start-symbolic"
            });

            let current = state.player.current();
            let Some(music) = current else {
                if last_track_id.borrow().is_some() {
                    cover_gen.fetch_add(1, Ordering::Relaxed);
                    cover.set_pixbuf(None);
                    *blurred_bg.borrow_mut() = None;
                    ambient_bg.queue_draw();
                    *last_track_id.borrow_mut() = None;
                }
                title.set_text("未在播放");
                subtitle.set_text("选择一首歌曲开始播放");
                meta_badge.set_tooltip_text(None);
                meta_badge.set_text("播放详情");
                set_fav(&fav_btn, false);
                if *last_lyric_key.borrow() != "empty" {
                    *last_lines.borrow_mut() = Arc::from([]);
                    last_favorite_revision.set(None);
                    *last_lyric_key.borrow_mut() = String::from("empty");
                    line_widgets.borrow_mut().clear();
                    last_active_idx.set(None);
                    while let Some(child) = lyric_list.first_child() {
                        lyric_list.remove(&child);
                    }
                    let placeholder = Label::new(Some("暂无正在播放的歌曲"));
                    placeholder.add_css_class("lx-sub");
                    placeholder.set_margin_top(48);
                    lyric_list.append(&placeholder);
                }
                return;
            };

            let label = format!(
                "{} · {}",
                music.source.short(),
                state.player.quality_label(&music)
            );
            if meta_badge.text().as_str() != label {
                meta_badge.set_text(&label);
                meta_badge.set_tooltip_text(Some(&label));
            }
            let track_changed = last_track_id.borrow().as_deref() != Some(music.id.as_str());
            if track_changed {
                *blurred_bg.borrow_mut() = None;
                ambient_bg.queue_draw();
                *last_track_id.borrow_mut() = Some(music.id.clone());
                cover.set_music(&music);
                title.set_text(&music.name);
                let sub_text = if music.album.is_empty() {
                    music.singer.clone()
                } else {
                    format!("{} · {}", music.singer, music.album)
                };
                subtitle.set_text(&sub_text);
                let state_w = state.clone();
                let music_w = music.clone();
                if !load_detail_cover(&cover_gen, detail_generation, ui_generation, move || {
                    fetch_track_cover_bytes(&state_w, &music_w)
                }) {
                    // Pool busy: retry the cover on a later tick.
                    *last_track_id.borrow_mut() = None;
                }
            }
            let revision = state.db.revision();
            let favorite_changed = last_favorite_revision.replace(Some(revision)) != Some(revision);
            if track_changed || favorite_changed {
                match state
                    .db
                    .try_has_in_list(crate::core::models::LIST_LOVE, &music.id)
                {
                    Ok(Some(loved)) => {
                        fav_btn.set_sensitive(true);
                        set_fav(&fav_btn, loved);
                    }
                    Ok(None) => {
                        last_favorite_revision.set(None);
                    }
                    Err(error) => {
                        fav_btn.set_sensitive(false);
                        fav_btn.set_tooltip_text(Some(&format!("读取收藏失败: {error}")));
                        last_favorite_revision.set(None);
                    }
                }
            }

            let (
                font_size,
                align_str,
                zoom_active,
                prefer_lx,
                show_trans,
                show_roma,
                swap_trans_roma,
            ) = {
                let s = state.settings.read();
                (
                    s.play_detail_font_size.clamp(12, 64),
                    s.play_detail_align.clone(),
                    s.play_detail_zoom_active,
                    s.is_play_lxlrc,
                    s.is_show_lyric_translation,
                    s.is_show_lyric_roma,
                    s.swap_lyric_trans_roma,
                )
            };

            let lyric_key = format!(
                "{}|{font_size}|{align_str}|{zoom_active}|{prefer_lx}|{show_trans}|{show_roma}|{swap_trans_roma}",
                music.id
            );
            let lines = state.player.lyric_lines(prefer_lx);

            // Player replaces the parsed Arc on lyric/offset edits. Comparing its
            // identity also catches lxlyric edits without hashing all lyrics per tick.
            if *last_lyric_key.borrow() != lyric_key || !Arc::ptr_eq(&last_lines.borrow(), &lines) {
                *last_lines.borrow_mut() = lines.clone();
                let lyric_info = state.player.lyric();
                let offset = state.player.lyric_offset_ms();
                *last_lyric_key.borrow_mut() = lyric_key;
                last_active_idx.set(None);
                line_widgets.borrow_mut().clear();
                while let Some(child) = lyric_list.first_child() {
                    lyric_list.remove(&child);
                }
                if lines.is_empty() {
                    let placeholder = Label::new(Some("暂无滚动歌词"));
                    placeholder.add_css_class("lx-sub");
                    placeholder.set_margin_top(48);
                    lyric_list.append(&placeholder);
                } else {
                    let tlines = if show_trans {
                        paired_lines(lyric_info.tlyric.as_deref(), offset)
                    } else {
                        Vec::new()
                    };
                    let rlines = if show_roma {
                        paired_lines(lyric_info.rlyric.as_deref(), offset)
                    } else {
                        Vec::new()
                    };
                    let (halign, xalign) = match align_str.as_str() {
                        "left" => (Align::Start, 0.0),
                        "right" => (Align::End, 1.0),
                        _ => (Align::Center, 0.5),
                    };
                    let attrs = pango::AttrList::new();
                    // Match the UI's pixel sizes instead of interpreting the
                    // setting as points, which grows again with the font DPI.
                    attrs.insert(pango::AttrSize::new_size_absolute(font_size * pango::SCALE));

                    let mut widgets = Vec::with_capacity(lines.len());
                    for line in lines.iter() {
                        let mut text = line.text.trim().to_string();
                        if text.is_empty() {
                            text = String::from("· · ·");
                        }
                        let trans = find_paired_line(&tlines, line.time_ms);
                        let roma = find_paired_line(&rlines, line.time_ms);
                        let extras = if swap_trans_roma {
                            [roma, trans]
                        } else {
                            [trans, roma]
                        };
                        for extra in extras.into_iter().flatten() {
                            text.push('\n');
                            text.push_str(extra);
                        }

                        let lbl = Label::new(Some(&text));
                        lbl.set_wrap(true);
                        lbl.set_halign(halign);
                        lbl.set_xalign(xalign);
                        lbl.set_attributes(Some(&attrs));
                        lbl.set_justify(match align_str.as_str() {
                            "left" => gtk::Justification::Left,
                            "right" => gtk::Justification::Right,
                            _ => gtk::Justification::Center,
                        });

                        let btn = Button::new();
                        btn.add_css_class("lx-detail-lyric-btn");
                        btn.set_has_frame(false);
                        btn.set_halign(Align::Fill);
                        btn.set_hexpand(true);
                        btn.set_child(Some(&lbl));

                        let state_seek = state.clone();
                        let track_id = music.id.clone();
                        let time_ms = line.time_ms;
                        btn.connect_clicked(move |_| {
                            let player = state_seek.player.clone();
                            let track_id = track_id.clone();
                            let _ = crate::ui::spawn_action(state_seek.clone(), true, move || {
                                player.set_position(&track_id, time_ms);
                            });
                        });

                        lyric_list.append(&btn);
                        widgets.push((line.time_ms, btn));
                    }
                    *line_widgets.borrow_mut() = widgets;
                }
            }

            let widgets = line_widgets.borrow();
            if widgets.is_empty() {
                return;
            }
            let pos = state.player.position_ms();
            let active_idx = current_line(&lines, pos);
            let active_opt = widgets
                .get(active_idx)
                .filter(|(t, _)| *t <= pos)
                .map(|_| active_idx);

            if last_active_idx.get() != active_opt {
                if let Some(prev) = last_active_idx.get() {
                    if let Some((_, prev_btn)) = widgets.get(prev) {
                        prev_btn.remove_css_class("active");
                        prev_btn.remove_css_class("active-zoom");
                    }
                }
                if let Some(next_idx) = active_opt {
                    if let Some((_, next_btn)) = widgets.get(next_idx) {
                        next_btn.add_css_class("active");
                        if zoom_active {
                            next_btn.add_css_class("active-zoom");
                        }
                        if let Some(bounds) = next_btn.compute_bounds(&lyric_list) {
                            let vadj = lyric_scroll.vadjustment();
                            let page_h = vadj.page_size();
                            if page_h > 1.0 {
                                let center = bounds.y() as f64 + bounds.height() as f64 / 2.0;
                                let target = (center - page_h / 2.0)
                                    .clamp(0.0, (vadj.upper() - page_h).max(0.0));
                                vadj.set_value(target);
                            }
                        }
                    }
                }
                last_active_idx.set(active_opt);
            }
        }) as Rc<dyn Fn()>
    };

    PLAY_DETAIL_SYNC.with(|slot| *slot.borrow_mut() = Some(sync_fn.clone()));
    sync_fn();
    outer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paired_lyrics_follow_manual_offset_and_file_offset() {
        let original = paired_lines(Some("[offset:200]\n[00:01.00]原文"), 1200);
        let translation = paired_lines(Some("[offset:200]\n[00:01.00]translation"), 1200);
        assert_eq!(original[0].time_ms, 2000);
        assert_eq!(
            find_paired_line(&translation, original[0].time_ms),
            Some("translation")
        );
        assert!(paired_lines(None, 1200).is_empty());
    }
}
