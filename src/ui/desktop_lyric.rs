//! Desktop lyric window: DrawingArea karaoke, spectrum, keep-above, lock-screen,
//! and cross-monitor follow.

use crate::application::state::AppState;
use crate::source::lyric::{current_line, display_text, line_word_progress};
use cairo::{Context, FontWeight};
use gdk4::prelude::*;
use gtk::prelude::*;
use gtk::{DrawingArea, EventControllerMotion, GestureClick, Window};
use pangocairo::functions::{create_layout, show_layout};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

thread_local! {
    static LYRIC_SYNC: RefCell<Option<Rc<dyn Fn()>>> = const { RefCell::new(None) };
}

pub fn sync() {
    LYRIC_SYNC.with(|slot| {
        if let Some(cb) = slot.borrow().clone() {
            cb();
        }
    });
}

pub fn clear_sync() {
    LYRIC_SYNC.with(|slot| slot.borrow_mut().take());
}

pub fn open(state: &Arc<AppState>) -> Window {
    let settings = state.settings.read().clone();
    let win = Window::builder()
        .title("桌面歌词")
        .decorated(false)
        .default_width(settings.desktop_lyric_width)
        .default_height(settings.desktop_lyric_height)
        .build();
    win.set_opacity(settings.desktop_lyric_opacity as f64 / 100.0);

    let area = DrawingArea::new();
    area.set_content_width(settings.desktop_lyric_width.max(200));
    area.set_content_height(settings.desktop_lyric_height.max(80));
    area.set_hexpand(true);
    area.set_vexpand(true);
    win.set_child(Some(&area));
    win.present();

    apply_window_chrome(&win, &settings);

    let snapshot = Rc::new(RefCell::new(LyricSnapshot::default()));
    let snapshot_draw = snapshot.clone();
    area.set_draw_func(move |_area, cr, width, height| {
        let snap = snapshot_draw.borrow();
        draw_frame(cr, width, height, &snap);
    });

    // GTK4: interactive window move via GdkToplevel::begin_move.
    let click = GestureClick::new();
    click.set_button(1);
    let win_move = win.downgrade();
    let state_move = state.clone();
    click.connect_pressed(move |g, n_press, x, y| {
        let Some(win_move) = win_move.upgrade() else {
            return;
        };
        if state_move.settings.read().desktop_lyric_lock {
            return;
        }
        if n_press != 1 {
            return;
        }
        let Some(native) = win_move.native() else {
            return;
        };
        let Some(surface) = native.surface() else {
            return;
        };
        let Ok(toplevel) = surface.downcast::<gdk4::Toplevel>() else {
            return;
        };
        let Some(device) = g.device() else {
            return;
        };
        toplevel.begin_move(&device, 1, x, y, g.current_event_time());
    });
    let win_end = win.downgrade();
    click.connect_released(move |_, _, _, _| {
        if let Some(win) = win_end.upgrade() {
            snap_to_containing_monitor(&win);
        }
    });
    area.add_controller(click);

    if settings.desktop_lyric_hover_hide {
        let motion = EventControllerMotion::new();
        let area_h = area.clone();
        motion.connect_enter(move |_, _, _| {
            area_h.set_opacity(0.15);
        });
        let area_h = area.clone();
        motion.connect_leave(move |_| {
            area_h.set_opacity(1.0);
        });
        win.add_controller(motion);
    }

    let state_tick = state.clone();
    let area_tick = area.downgrade();
    let win_tick = win.downgrade();
    let closed = Rc::new(Cell::new(false));
    let timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    let closed_signal = closed.clone();
    let timer_close = timer.clone();
    win.connect_close_request(move |_| {
        closed_signal.set(true);
        if let Some(id) = timer_close.borrow_mut().take() {
            id.remove();
        }
        clear_sync();
        glib::Propagation::Proceed
    });
    let last_chrome = Rc::new(RefCell::new(String::new()));
    let last_draw = Rc::new(RefCell::new(0u64));

    let tick_once = Rc::new(move || -> bool {
        let (Some(win_tick), Some(area_tick)) = (win_tick.upgrade(), area_tick.upgrade()) else {
            return false;
        };
        let policy = state_tick.policy();
        if !policy.desktop_lyric || closed.get() {
            return false;
        }
        let playing = state_tick.player.is_playing();
        let audio_viz = policy.visualization;
        let (opacity, always_on_top, always_on_top_loop, lock_screen, pause_hide) = {
            let s = state_tick.settings.read();
            (
                s.desktop_lyric_opacity,
                s.desktop_lyric_always_on_top,
                s.desktop_lyric_always_on_top_loop,
                s.desktop_lyric_lock_screen,
                s.desktop_lyric_pause_hide,
            )
        };
        if !playing && audio_viz {
            state_tick.player.tick_spectrum();
        }
        let chrome_key =
            format!("{opacity}|{always_on_top}|{always_on_top_loop}|{lock_screen}|{pause_hide}");
        if *last_chrome.borrow() != chrome_key {
            win_tick.set_opacity(opacity as f64 / 100.0);
            apply_lock_screen(&win_tick, lock_screen);
            apply_keep_above(
                &win_tick,
                always_on_top || always_on_top_loop || lock_screen,
            );
            *last_chrome.borrow_mut() = chrome_key;
        }
        if pause_hide && !playing {
            area_tick.set_visible(false);
        } else {
            area_tick.set_visible(true);
            let next = {
                let s = state_tick.settings.read();
                build_snapshot_locked(&state_tick, &s, audio_viz)
            };
            let key = next.draw_key();
            if *last_draw.borrow() != key {
                *snapshot.borrow_mut() = next;
                *last_draw.borrow_mut() = key;
                area_tick.queue_draw();
            }
        }
        let viz_settling = audio_viz
            && state_tick
                .player
                .spectrum()
                .iter()
                .any(|&value| value > 0.001);
        playing || viz_settling
    });

    let ensure_synced = {
        let tick_once = tick_once.clone();
        let timer = timer.clone();
        Rc::new(move || {
            let keep = tick_once();
            if !keep {
                if let Some(id) = timer.borrow_mut().take() {
                    id.remove();
                }
                return;
            }
            if timer.borrow().is_some() {
                return;
            }
            let tick_timer = tick_once.clone();
            let timer_weak = Rc::downgrade(&timer);
            let id = glib::timeout_add_local(std::time::Duration::from_millis(250), move || {
                let Some(timer_strong) = timer_weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                if !tick_timer() {
                    *timer_strong.borrow_mut() = None;
                    return glib::ControlFlow::Break;
                }
                glib::ControlFlow::Continue
            });
            *timer.borrow_mut() = Some(id);
        }) as Rc<dyn Fn()>
    };
    LYRIC_SYNC.with(|slot| *slot.borrow_mut() = Some(ensure_synced.clone()));
    ensure_synced();

    win
}

#[derive(Clone)]
struct LyricSnapshot {
    line: String,
    progress: f64,
    played: (f64, f64, f64),
    unplayed: (f64, f64, f64),
    font_size: f64,
    font_family: String,
    font_weight: FontWeight,
    align: f64,
    vertical: bool,
    show_viz: bool,
    bars: [f32; 16],
}

impl Default for LyricSnapshot {
    fn default() -> Self {
        Self {
            line: String::new(),
            progress: 0.0,
            played: (0.612, 0.812, 0.800),
            unplayed: (0.902, 0.953, 0.949),
            font_size: 22.0,
            font_family: "Sans".into(),
            font_weight: FontWeight::Normal,
            align: 0.5,
            vertical: false,
            show_viz: false,
            bars: [0.0; 16],
        }
    }
}

fn radio_line(station: &str, live_title: Option<&str>) -> String {
    match live_title.map(str::trim).filter(|title| !title.is_empty()) {
        Some(title) => format!("{station} · {title}"),
        None => station.to_owned(),
    }
}

#[test]
fn desktop_radio_line_redraws_on_icy_changes_and_clears_blank_titles() {
    let snapshot = |title| LyricSnapshot {
        line: radio_line("本机电台", title),
        ..Default::default()
    };
    let station = snapshot(None);
    let track = snapshot(Some("  凌晨两点  "));
    assert_eq!(station.line, "本机电台");
    assert_eq!(track.line, "本机电台 · 凌晨两点");
    assert_eq!(station.draw_key(), snapshot(Some("  ")).draw_key());
    assert_ne!(track.draw_key(), snapshot(Some("下一曲")).draw_key());
    assert_ne!(station.draw_key(), track.draw_key());
}

fn build_snapshot_locked(
    state: &Arc<AppState>,
    settings: &crate::core::settings::Settings,
    show_viz: bool,
) -> LyricSnapshot {
    let lines = state.player.lyric_lines(settings.is_play_lxlrc);
    let pos = state.player.position_ms();
    let idx = current_line(&lines, pos);
    let (mut line, progress) = if let Some(crate::player::ActiveMedia::Radio {
        station,
        live_title,
    }) = state.player.active_media()
    {
        (radio_line(&station.name, live_title.as_deref()), 0.0)
    } else if let Some(l) = lines.get(idx).filter(|line| line.time_ms <= pos) {
        let p = if l.words.is_empty() {
            let start = l.time_ms;
            let end = lines
                .get(idx + 1)
                .map(|n| n.time_ms)
                .unwrap_or(start.saturating_add(4000));
            if end > start {
                ((pos.saturating_sub(start)) as f64 / (end - start) as f64).clamp(0.0, 1.0)
            } else {
                0.0
            }
        } else {
            line_word_progress(l, pos)
        };
        (l.text.clone(), p)
    } else if !lines.is_empty() {
        (String::new(), 0.0)
    } else {
        let lyric = state.player.lyric();
        let fallback = display_text(
            &lyric,
            settings.is_show_lyric_translation,
            settings.is_show_lyric_roma,
        );
        let line = fallback
            .lines()
            .next()
            .map(str::to_string)
            .filter(|s| !s.trim().is_empty())
            .or_else(|| state.player.current().map(|m| m.name.clone()))
            .unwrap_or_else(|| "LX Music".into());
        (line, 0.0)
    };
    if settings.desktop_lyric_ellipsis && line.chars().count() > 80 {
        line = format!("{}…", line.chars().take(79).collect::<String>());
    }
    if line.trim().is_empty() {
        line = "…".into();
    }
    LyricSnapshot {
        line,
        progress,
        played: parse_color(&settings.desktop_lyric_played_color),
        unplayed: parse_color(&settings.desktop_lyric_unplay_color),
        font_size: settings.desktop_lyric_font_size as f64,
        font_family: if settings.desktop_lyric_font.is_empty() {
            "Sans".into()
        } else {
            settings.desktop_lyric_font.clone()
        },
        font_weight: match settings.desktop_lyric_font_weight.as_str() {
            "bold" | "line" | "extended" => FontWeight::Bold,
            _ => FontWeight::Normal,
        },
        align: match settings.desktop_lyric_align.as_str() {
            "left" => 0.0,
            "right" => 1.0,
            _ => 0.5,
        },
        vertical: settings.desktop_lyric_direction == "vertical",
        show_viz,
        bars: if show_viz {
            state.player.spectrum()
        } else {
            [0.0; 16]
        },
    }
}

impl LyricSnapshot {
    fn draw_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.line.hash(&mut h);
        ((self.progress * 40.0).round() as i32).hash(&mut h);
        self.played.0.to_bits().hash(&mut h);
        self.played.1.to_bits().hash(&mut h);
        self.played.2.to_bits().hash(&mut h);
        self.unplayed.0.to_bits().hash(&mut h);
        self.unplayed.1.to_bits().hash(&mut h);
        self.unplayed.2.to_bits().hash(&mut h);
        self.font_size.to_bits().hash(&mut h);
        self.font_family.hash(&mut h);
        matches!(self.font_weight, FontWeight::Bold).hash(&mut h);
        self.align.to_bits().hash(&mut h);
        self.vertical.hash(&mut h);
        self.show_viz.hash(&mut h);
        if self.show_viz {
            for b in self.bars {
                ((b * 20.0).round() as i32).hash(&mut h);
            }
        }
        h.finish()
    }
}

fn draw_frame(cr: &Context, width: i32, height: i32, snap: &LyricSnapshot) {
    let w = width as f64;
    let h = height as f64;
    cr.set_source_rgba(0.078, 0.169, 0.161, 0.90);
    cr.rectangle(0.0, 0.0, w, h);
    cr.fill().ok();

    if snap.show_viz {
        let bar_w = w / snap.bars.len() as f64;
        for (i, level) in snap.bars.iter().enumerate() {
            let bh = h * 0.22 * *level as f64;
            cr.set_source_rgba(snap.played.0, snap.played.1, snap.played.2, 0.85);
            cr.rectangle(i as f64 * bar_w + 1.0, h - bh, bar_w - 2.0, bh);
            cr.fill().ok();
        }
    }

    if snap.vertical {
        draw_vertical(cr, w, h, snap);
    } else {
        draw_horizontal(cr, w, h, snap);
    }
}

fn draw_horizontal(cr: &Context, w: f64, h: f64, snap: &LyricSnapshot) {
    let layout = create_layout(cr);
    let desc = pango::FontDescription::from_string(&format!(
        "{} {} {}",
        snap.font_family,
        if matches!(snap.font_weight, FontWeight::Bold) {
            "Bold"
        } else {
            "Normal"
        },
        snap.font_size
    ));
    layout.set_font_description(Some(&desc));
    layout.set_text(&snap.line);
    let (tw, th) = layout.pixel_size();
    let x = (w - tw as f64) * snap.align;
    let y = (h - th as f64) * 0.5;

    // Shadow
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.55);
    cr.move_to(x + 1.5, y + 1.5);
    show_layout(cr, &layout);

    // Unplayed full line
    cr.set_source_rgba(snap.unplayed.0, snap.unplayed.1, snap.unplayed.2, 1.0);
    cr.move_to(x, y);
    show_layout(cr, &layout);

    // Played clip
    cr.save().ok();
    cr.rectangle(x, y - 2.0, (tw as f64) * snap.progress, th as f64 + 4.0);
    cr.clip();
    cr.set_source_rgba(snap.played.0, snap.played.1, snap.played.2, 1.0);
    cr.move_to(x, y);
    show_layout(cr, &layout);
    cr.restore().ok();
}

fn draw_vertical(cr: &Context, w: f64, h: f64, snap: &LyricSnapshot) {
    let chars: Vec<char> = snap.line.chars().collect();
    let n = chars.len().max(1);
    let played_n = (n as f64 * snap.progress).round() as usize;
    let start_y = h * 0.12;
    let step = snap.font_size * 1.15;
    let x = w * 0.5 - snap.font_size * 0.4;
    let layout = create_layout(cr);
    let desc = pango::FontDescription::from_string(&format!(
        "{} {} {}",
        snap.font_family,
        if matches!(snap.font_weight, FontWeight::Bold) {
            "Bold"
        } else {
            "Normal"
        },
        snap.font_size
    ));
    layout.set_font_description(Some(&desc));
    for (i, ch) in chars.iter().enumerate() {
        let y = start_y + i as f64 * step;
        let s = ch.to_string();
        layout.set_text(&s);
        let color = if i < played_n {
            snap.played
        } else {
            snap.unplayed
        };
        cr.set_source_rgba(color.0, color.1, color.2, 1.0);
        cr.move_to(x, y);
        show_layout(cr, &layout);
    }
}

fn parse_color(hex: &str) -> (f64, f64, f64) {
    let s = hex.trim().trim_start_matches('#');
    // Only accept exact 6 hex digits. Byte slices on UTF-8 (e.g. "红色") panic.
    if s.len() == 6 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        let r = u8::from_str_radix(&s[0..2], 16).unwrap_or(255) as f64 / 255.0;
        let g = u8::from_str_radix(&s[2..4], 16).unwrap_or(255) as f64 / 255.0;
        let b = u8::from_str_radix(&s[4..6], 16).unwrap_or(255) as f64 / 255.0;
        (r, g, b)
    } else {
        (1.0, 1.0, 1.0)
    }
}

fn apply_window_chrome(win: &Window, settings: &crate::core::settings::Settings) {
    apply_lock_screen(win, settings.desktop_lyric_lock_screen);
    apply_keep_above(
        win,
        settings.desktop_lyric_always_on_top || settings.desktop_lyric_lock_screen,
    );
}

fn apply_keep_above(win: &Window, on: bool) {
    if on {
        win.present();
    }
    #[cfg(target_os = "windows")]
    win_keep_above(on);
}

fn apply_lock_screen(win: &Window, on: bool) {
    #[cfg(target_os = "windows")]
    {
        let _ = win;
        win_tool_topmost(on);
    }
    #[cfg(target_os = "linux")]
    if on {
        win.present();
    }
}

fn snap_to_containing_monitor(win: &Window) {
    let display = gtk::prelude::WidgetExt::display(win);
    let Some(surface) = win.surface() else {
        return;
    };
    let Some(monitor) = display.monitor_at_surface(&surface) else {
        return;
    };
    let geo = monitor.geometry();
    // Soft “still on this screen” toast via size clamp — GTK4 can't freely
    // reposition; ensure the window default size still fits the monitor.
    let max_w = geo.width().max(320);
    let max_h = geo.height().max(120);
    if win.width() > max_w || win.height() > max_h {
        win.set_default_size(max_w.min(800), max_h.min(240));
    }
}

#[cfg(target_os = "windows")]
fn win_keep_above(on: bool) {
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
    };
    unsafe {
        let Some(hwnd) = crate::ui::native_window::find_owned("桌面歌词") else {
            return;
        };
        let insert = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
        let _ = SetWindowPos(
            hwnd,
            insert,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
    }
}

#[cfg(target_os = "windows")]
fn win_tool_topmost(on: bool) {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, HWND_NOTOPMOST,
        HWND_TOPMOST, SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, WINDOW_EX_STYLE,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    };
    unsafe {
        let Some(hwnd) = crate::ui::native_window::find_owned("桌面歌词") else {
            return;
        };
        let mut ex = WINDOW_EX_STYLE(GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32);
        if on {
            ex |= WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
        } else {
            ex &= !(WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE);
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex.0 as _);
        let insert = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
        let _ = SetWindowPos(
            hwnd,
            insert,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW | SWP_FRAMECHANGED,
        );
    }
}
