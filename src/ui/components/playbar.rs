use crate::application::state::AppState;
use crate::core::models::{format_interval, MusicInfo, LIST_LOVE};
use crate::player::PlayerEvent;
use crate::ui::bus::{self, UiWake};
use crate::ui::*;
use crate::ui::{desktop_lyric, playback_tools};
use gtk::prelude::*;
use gtk::{
    Align, ApplicationWindow, Box as GtkBox, Button, Label, MenuButton, Orientation, PolicyType,
    Popover, Scale, ScrolledWindow,
};
use pango::EllipsizeMode;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

pub(in crate::ui) fn playbar_status_line(state: &AppState, qlen: usize) -> String {
    let prefix = if state.policy().lightweight {
        "轻量 · "
    } else {
        ""
    };
    format!(
        "{prefix}{}  {} / {}  #{}/{}",
        state.player.status(),
        format_interval(state.player.position_ms()),
        format_interval(state.player.duration_ms()),
        state.player.index() + 1,
        qlen.max(1),
    )
}

pub(in crate::ui) fn playbar_lyric_line(state: &AppState) -> String {
    if !state.settings.read().status_bar_lyric {
        return String::new();
    }
    let prefer_lx = state.settings.read().is_play_lxlrc;
    let lines = state.player.lyric_lines(prefer_lx);
    if lines.is_empty() {
        return String::new();
    }
    let position = state.player.position_ms();
    let idx = crate::source::lyric::current_line(&lines, position);
    lines
        .get(idx)
        .filter(|line| line.time_ms <= position)
        .map(|l| l.text.clone())
        .filter(|t| !t.is_empty())
        .unwrap_or_default()
}

pub(in crate::ui) fn fetch_track_cover_bytes(
    state: &AppState,
    music: &MusicInfo,
) -> Option<Vec<u8>> {
    state.sources.embedded_cover(music).or_else(|| {
        state
            .sources
            .pic(music)
            .as_deref()
            .and_then(|url| fetch_cover_bytes(state.sources.http(), url))
    })
}

pub(in crate::ui) fn fetch_cover_bytes(
    http: &crate::core::http::HttpClient,
    url: &str,
) -> Option<Vec<u8>> {
    fetch_image(http, url, 2 * 1024 * 1024, None)
}

pub(in crate::ui) fn fetch_radio_icon(
    http: &crate::core::http::HttpClient,
    url: &str,
) -> Option<Vec<u8>> {
    fetch_image(
        http,
        url,
        512 * 1024,
        Some(std::time::Duration::from_secs(4)),
    )
}

fn fetch_image(
    http: &crate::core::http::HttpClient,
    url: &str,
    limit: u64,
    timeout: Option<std::time::Duration>,
) -> Option<Vec<u8>> {
    let mut request = http.client().ok()?.get(url);
    if let Some(timeout) = timeout {
        request = request.timeout(timeout);
    }
    let resp = request.send().ok()?;
    if !resp.status().is_success() {
        return None;
    }
    if resp.content_length().is_some_and(|n| n > limit) {
        return None;
    }
    use std::io::Read;
    let mut bytes = Vec::new();
    resp.take(limit + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

/// Fit `(width, height)` proportionally into a `max_px` square without upscaling
/// images that are already smaller (CoverView center-crops at draw time).
fn fit_cover_size(width: i32, height: i32, max_px: i32) -> (i32, i32) {
    let max_px = max_px.max(1);
    if width <= 0 || height <= 0 || (width <= max_px && height <= max_px) {
        return (width.max(1), height.max(1));
    }
    if width >= height {
        let scaled_h = ((i64::from(height) * i64::from(max_px)) / i64::from(width)).max(1) as i32;
        (max_px, scaled_h.min(max_px))
    } else {
        let scaled_w = ((i64::from(width) * i64::from(max_px)) / i64::from(height)).max(1) as i32;
        (scaled_w.min(max_px), max_px)
    }
}

pub(in crate::ui) fn decode_cover_pixbuf(bytes: &[u8]) -> Option<gtk::gdk_pixbuf::Pixbuf> {
    decode_cover_pixbuf_for(bytes, 128)
}

/// Decode cover bytes capped to `max_px` on the longest side (aspect ratio kept).
/// Never decode large covers into tiny thumbnails before drawing them on a big
/// CoverView: a 96x96 thumbnail stretched onto a 260px cover looks blurry.
pub(in crate::ui) fn decode_cover_pixbuf_for(
    bytes: &[u8],
    max_px: i32,
) -> Option<gtk::gdk_pixbuf::Pixbuf> {
    let loader = gtk::gdk_pixbuf::PixbufLoader::new();
    let oversized = Rc::new(Cell::new(false));
    let invalid = oversized.clone();
    loader.connect_size_prepared(move |loader, width, height| {
        if width <= 0 || height <= 0 || i64::from(width) * i64::from(height) > 16_777_216 {
            invalid.set(true);
            loader.set_size(1, 1);
        } else {
            let (w, h) = fit_cover_size(width, height, max_px);
            loader.set_size(w, h);
        }
    });
    loader.write(bytes).ok()?;
    loader.close().ok()?;
    if oversized.get() {
        return None;
    }
    loader.pixbuf()
}

#[cfg(test)]
mod tests {
    use super::fit_cover_size;

    #[test]
    fn radio_icon_drip_cannot_hold_a_cover_worker_indefinitely() {
        use std::{io::Write, sync::Arc, time::Duration};
        let http = crate::core::http::HttpClient::new(Arc::new(
            crate::core::runtime_settings::RuntimeSettings::new(Default::default()),
        ));
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/drip", server.server_addr());
        let responder = std::thread::spawn(move || {
            let next = || {
                server
                    .recv_timeout(Duration::from_secs(3))
                    .unwrap()
                    .unwrap()
            };
            next()
                .respond(tiny_http::Response::from_data(vec![7; 20]))
                .unwrap();
            let mut socket = next().into_writer();
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 20\r\nConnection: close\r\n\r\n")
                .unwrap();
            for _ in 0..20 {
                if socket.write_all(b"x").and_then(|_| socket.flush()).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(300));
            }
        });
        assert_eq!(super::fetch_radio_icon(&http, &url), Some(vec![7; 20]));
        let start = std::time::Instant::now();
        let result = super::fetch_radio_icon(&http, &url);
        let elapsed = start.elapsed();
        eprintln!("radio drip response stopped after {elapsed:?}");
        responder.join().unwrap();
        assert!(
            result.is_none(),
            "small reads must not reset the download budget"
        );
    }

    #[test]
    fn cover_fit_preserves_aspect_ratio_and_never_upscales() {
        assert_eq!(fit_cover_size(1200, 1200, 560), (560, 560));
        assert_eq!(fit_cover_size(1200, 600, 128), (128, 64));
        assert_eq!(fit_cover_size(600, 1200, 128), (64, 128));
        assert_eq!(fit_cover_size(300, 300, 560), (300, 300));
        assert_eq!(fit_cover_size(0, 100, 128), (1, 100));
    }
}

/// Album-art tile used by every list, card and the dock. Draws the fetched cover
/// clipped to the mock-up radius, or the design's abstract colour disc when there
/// is no artwork.
#[derive(Clone)]
pub(in crate::ui) struct CoverView {
    area: gtk::DrawingArea,
    pixbuf: Rc<RefCell<Option<gtk::gdk_pixbuf::Pixbuf>>>,
    seed: Rc<RefCell<u32>>,
}

impl CoverView {
    pub(in crate::ui) fn new(size: i32, radius: i32) -> Self {
        let area = gtk::DrawingArea::new();
        area.set_size_request(size, size);
        area.set_valign(Align::Center);
        area.set_content_width(size);
        area.set_content_height(size);
        let pixbuf: Rc<RefCell<Option<gtk::gdk_pixbuf::Pixbuf>>> = Rc::new(RefCell::new(None));
        let seed = Rc::new(RefCell::new(0u32));
        {
            let pb = pixbuf.clone();
            let seed = seed.clone();
            area.set_draw_func(move |_, cr, w, h| {
                rounded_rect(cr, w as f64, h as f64, radius as f64);
                cr.clip();
                let art = pb.borrow();
                if let Some(pixbuf) = art.as_ref() {
                    let pw = pixbuf.width().max(1) as f64;
                    let ph = pixbuf.height().max(1) as f64;
                    let scale = (w as f64 / pw).max(h as f64 / ph);
                    cr.save().ok();
                    cr.translate((w as f64 - pw * scale) / 2.0, (h as f64 - ph * scale) / 2.0);
                    cr.scale(scale, scale);
                    cr.set_source_pixbuf(pixbuf, 0.0, 0.0);
                    let _ = cr.paint();
                    cr.restore().ok();
                } else {
                    let (start, end, disc) = cover_palette(*seed.borrow());
                    let wf = w as f64;
                    let hf = h as f64;
                    let grad = gtk::cairo::LinearGradient::new(0.0, 0.0, wf, hf);
                    grad.add_color_stop_rgb(0.0, start.0, start.1, start.2);
                    grad.add_color_stop_rgb(1.0, end.0, end.1, end.2);
                    let _ = cr.set_source(&grad);
                    let _ = cr.paint();
                    let cx = wf / 2.0;
                    let cy = hf / 2.0;
                    cr.set_source_rgba(1.0, 1.0, 1.0, 0.16);
                    cr.arc(wf * 0.72, hf * 0.24, wf * 0.34, 0.0, std::f64::consts::TAU);
                    let _ = cr.fill();
                    cr.set_source_rgba(disc.0, disc.1, disc.2, 0.78);
                    cr.arc(cx, cy, wf * 0.31, 0.0, std::f64::consts::TAU);
                    let _ = cr.fill();
                    cr.set_source_rgba(1.0, 1.0, 1.0, 0.30);
                    cr.set_line_width((wf * 0.015).max(1.0));
                    cr.arc(cx, cy, wf * 0.28, 0.0, std::f64::consts::TAU);
                    let _ = cr.stroke();
                    cr.set_source_rgba(1.0, 1.0, 1.0, 0.90);
                    cr.arc(cx, cy, wf * 0.085, 0.0, std::f64::consts::TAU);
                    let _ = cr.fill();
                }
            });
        }
        Self { area, pixbuf, seed }
    }

    pub(in crate::ui) fn widget(&self) -> &gtk::DrawingArea {
        &self.area
    }

    pub(in crate::ui) fn set_pixbuf(&self, pb: Option<gtk::gdk_pixbuf::Pixbuf>) {
        *self.pixbuf.borrow_mut() = pb;
        self.area.queue_draw();
    }

    pub(in crate::ui) fn set_seed(&self, seed: u32) {
        *self.seed.borrow_mut() = seed;
        self.area.queue_draw();
    }

    pub(in crate::ui) fn set_music(&self, music: &MusicInfo) {
        self.set_seed(seed_of(&music.name));
        self.set_pixbuf(None);
    }
}

pub(in crate::ui) fn rounded_rect(cr: &gtk::cairo::Context, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.0).min(h / 2.0);
    let tau = std::f64::consts::TAU;
    cr.new_sub_path();
    cr.arc(w - r, r, r, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(w - r, h - r, r, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(
        r,
        h - r,
        r,
        std::f64::consts::FRAC_PI_2,
        std::f64::consts::PI,
    );
    cr.arc(r, r, r, std::f64::consts::PI, 1.5 * std::f64::consts::PI);
    let _ = tau;
    cr.close_path();
}

pub(in crate::ui) fn seed_of(text: &str) -> u32 {
    text.bytes()
        .fold(0u32, |acc, b| acc.wrapping_mul(31).wrapping_add(b as u32))
}

type Rgb = (f64, f64, f64);
type CoverPalette = (Rgb, Rgb, Rgb);
type RgbU32 = (u32, u32, u32);

pub(in crate::ui) fn cover_palette(seed: u32) -> CoverPalette {
    const PALETTE: [(RgbU32, RgbU32, RgbU32); 6] = [
        ((0x9c, 0xcf, 0xcc), (0x65, 0xa9, 0xa5), (0x2f, 0x6d, 0x69)),
        ((0x68, 0xa2, 0xe0), (0x3e, 0x7c, 0xc4), (0x2a, 0x62, 0xa3)),
        ((0xe3, 0x98, 0x64), (0xc8, 0x74, 0x3e), (0xa8, 0x5c, 0x2c)),
        ((0xdc, 0x82, 0xa8), (0xbe, 0x59, 0x84), (0x9c, 0x41, 0x68)),
        ((0x9c, 0x8c, 0xd8), (0x78, 0x64, 0xbd), (0x5d, 0x4a, 0x9e)),
        ((0x56, 0xb6, 0xc8), (0x32, 0x8f, 0xa6), (0x21, 0x72, 0x87)),
    ];
    let (start, end, disc) = PALETTE[(seed as usize) % PALETTE.len()];
    (
        (
            start.0 as f64 / 255.0,
            start.1 as f64 / 255.0,
            start.2 as f64 / 255.0,
        ),
        (
            end.0 as f64 / 255.0,
            end.1 as f64 / 255.0,
            end.2 as f64 / 255.0,
        ),
        (
            disc.0 as f64 / 255.0,
            disc.1 as f64 / 255.0,
            disc.2 as f64 / 255.0,
        ),
    )
}

pub(in crate::ui) fn volume_icon_name(muted: bool, volume: f32) -> &'static str {
    if muted || volume <= 0.001 {
        "audio-volume-muted-symbolic"
    } else if volume < 0.34 {
        "audio-volume-low-symbolic"
    } else if volume < 0.67 {
        "audio-volume-medium-symbolic"
    } else {
        "audio-volume-high-symbolic"
    }
}

/// Android 17 / Material 3 Expressive wavy progress scrubber drawn cleanly in Cairo.
#[derive(Clone)]
struct WavyScrubber {
    area: gtk::DrawingArea,
    value: Rc<Cell<f64>>,
    phase: Rc<Cell<f64>>,
    playing: Rc<Cell<bool>>,
    lightweight: Rc<Cell<bool>>,
    sensitive: Rc<Cell<bool>>,
}

impl WavyScrubber {
    fn new(on_seek: impl Fn(f64) + 'static) -> Self {
        let area = gtk::DrawingArea::new();
        area.set_content_height(18);
        area.set_size_request(120, 18);
        area.set_hexpand(true);
        area.set_valign(Align::Center);
        area.add_css_class("lx-dock-progress");

        let value = Rc::new(Cell::new(0.0_f64));
        let phase = Rc::new(Cell::new(0.0_f64));
        let playing = Rc::new(Cell::new(false));
        let lightweight = Rc::new(Cell::new(false));
        let sensitive = Rc::new(Cell::new(true));
        let dragging = Rc::new(Cell::new(false));

        {
            let value = value.clone();
            let phase = phase.clone();
            let playing = playing.clone();
            let lightweight = lightweight.clone();
            let sensitive = sensitive.clone();
            let dragging = dragging.clone();
            area.set_draw_func(move |_, cr, w, h| {
                let (wf, hf) = (w as f64, h as f64);
                let pad = 7.0;
                let cy = hf / 2.0;
                let usable = (wf - 2.0 * pad).max(1.0);
                let val = value.get().clamp(0.0, 1.0);
                let split = pad + usable * val;
                let (accent, track) = crate::ui::theme::active_palette_rgb();
                let alpha = if sensitive.get() { 1.0 } else { 0.45 };

                // Unplayed straight track segment.
                let track_start = (split + 5.0).min(wf - pad);
                if wf - pad - track_start > 1.0 {
                    cr.set_line_width(3.0);
                    cr.set_line_cap(gtk::cairo::LineCap::Round);
                    cr.set_source_rgba(track.0, track.1, track.2, alpha);
                    cr.move_to(track_start, cy);
                    cr.line_to(wf - pad, cy);
                    let _ = cr.stroke();
                }

                // Played segment: subtle Salt-inspired sine wave when playing, sleek bar when paused/lightweight.
                let played_len = (split - pad).max(0.0);
                if played_len > 1.0 {
                    let wave = playing.get() && !lightweight.get() && sensitive.get();
                    cr.set_line_width(2.6);
                    cr.set_line_cap(gtk::cairo::LineCap::Round);
                    cr.set_line_join(gtk::cairo::LineJoin::Round);
                    cr.set_source_rgba(accent.0, accent.1, accent.2, alpha);
                    if wave {
                        let ph = phase.get();
                        let amp = 2.0;
                        let freq = 0.25;
                        let step = 2.0;
                        let mut x = pad;
                        cr.move_to(x, cy);
                        while x < split {
                            let d_left = ((x - pad) / 9.0).clamp(0.0, 1.0);
                            let d_right = ((split - x) / 9.0).clamp(0.0, 1.0);
                            let env = d_left.min(d_right);
                            let env = env * env * (3.0 - 2.0 * env);
                            let y = cy + ((x - pad) * freq - ph).sin() * amp * env;
                            cr.line_to(x, y);
                            x += step;
                        }
                        cr.line_to(split, cy);
                    } else {
                        cr.move_to(pad, cy);
                        cr.line_to(split, cy);
                    }
                    let _ = cr.stroke();
                }

                // Crisp circular desktop thumb.
                let tr = if dragging.get() { 5.5 } else { 4.5 };
                cr.arc(split, cy, tr, 0.0, std::f64::consts::TAU);
                cr.set_source_rgba(accent.0, accent.1, accent.2, alpha);
                let _ = cr.fill();
            });
        }

        let ratio_at = |widget: &gtk::DrawingArea, x: f64| {
            let pad = 7.0;
            let usable = (widget.width() as f64 - 2.0 * pad).max(1.0);
            ((x - pad) / usable).clamp(0.0, 1.0)
        };

        let on_seek = Rc::new(on_seek);
        {
            let click = gtk::GestureClick::new();
            click.set_button(1);
            let area_c = area.downgrade();
            let value_c = value.clone();
            let sensitive_c = sensitive.clone();
            let on_seek_c = on_seek.clone();
            click.connect_pressed(move |_, _, x, _| {
                if !sensitive_c.get() {
                    return;
                }
                if let Some(a) = area_c.upgrade() {
                    let r = ratio_at(&a, x);
                    value_c.set(r);
                    a.queue_draw();
                    on_seek_c(r);
                }
            });
            area.add_controller(click);
        }
        {
            let drag = gtk::GestureDrag::new();
            drag.set_button(1);
            let start_x = Rc::new(Cell::new(0.0));
            let area_b = area.downgrade();
            let start_b = start_x.clone();
            let dragging_b = dragging.clone();
            let sensitive_b = sensitive.clone();
            drag.connect_drag_begin(move |_, x, _| {
                if !sensitive_b.get() {
                    return;
                }
                start_b.set(x);
                dragging_b.set(true);
                if let Some(a) = area_b.upgrade() {
                    a.queue_draw();
                }
            });
            let area_u = area.downgrade();
            let start_u = start_x;
            let value_u = value.clone();
            let sensitive_u = sensitive.clone();
            let on_seek_u = on_seek;
            drag.connect_drag_update(move |_, dx, _| {
                if !sensitive_u.get() {
                    return;
                }
                if let Some(a) = area_u.upgrade() {
                    let r = ratio_at(&a, start_u.get() + dx);
                    value_u.set(r);
                    a.queue_draw();
                    on_seek_u(r);
                }
            });
            let area_e = area.downgrade();
            let dragging_e = dragging.clone();
            drag.connect_drag_end(move |_, _, _| {
                dragging_e.set(false);
                if let Some(a) = area_e.upgrade() {
                    a.queue_draw();
                }
            });
            area.add_controller(drag);
        }

        Self {
            area,
            value,
            phase,
            playing,
            lightweight,
            sensitive,
        }
    }

    fn widget(&self) -> &gtk::DrawingArea {
        &self.area
    }

    fn set_value(&self, v: f64) {
        self.value.set(v.clamp(0.0, 1.0));
        self.area.queue_draw();
    }

    fn set_sensitive(&self, sensitive: bool) {
        self.sensitive.set(sensitive);
        self.area.set_sensitive(sensitive);
        self.area.queue_draw();
    }

    fn set_state(&self, playing: bool, lightweight: bool, advance_phase: bool) {
        let was_playing = self.playing.replace(playing);
        let was_lw = self.lightweight.replace(lightweight);
        if playing && !lightweight && advance_phase {
            let next = (self.phase.get() + 0.42) % (std::f64::consts::TAU * 100.0);
            self.phase.set(next);
            self.area.queue_draw();
        } else if was_playing != playing || was_lw != lightweight {
            self.area.queue_draw();
        }
    }
}

pub(in crate::ui) fn build_playbar(state: &Arc<AppState>, window: &ApplicationWindow) -> GtkBox {
    let ui_generation = UI_GENERATION.load(Ordering::Relaxed);
    let outer = GtkBox::new(Orientation::Vertical, 0);
    outer.add_css_class("lx-dock");
    outer.set_size_request(-1, 70);
    outer.set_valign(Align::End);
    outer.set_halign(Align::Fill);
    // The dock must never claim vertical slack: the page stack above owns it.
    outer.set_vexpand(false);

    let time_pos = Label::new(Some("00:00"));
    time_pos.add_css_class("lx-dock-time");
    time_pos.set_width_chars(5);
    time_pos.set_xalign(0.0);

    let seeking = Rc::new(RefCell::new(false));
    let state_seek = state.clone();
    let seeking_c = seeking.clone();
    let seek_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    let seek_generation = Arc::new(AtomicU64::new(0));
    let progress = WavyScrubber::new(move |value| {
        if !value.is_finite() {
            return;
        }
        *seeking_c.borrow_mut() = true;
        if let Some(timer) = seek_timer.borrow_mut().take() {
            timer.remove();
        }
        let position = (value.clamp(0.0, 1.0) * state_seek.player.duration_ms() as f64) as u64;
        let music = state_seek.player.current();
        let player = state_seek.player.clone();
        let generation = seek_generation.clone();
        let request = generation.fetch_add(1, Ordering::Relaxed) + 1;
        let seeking_end = seeking_c.clone();
        let timer_slot = seek_timer.clone();
        let state_w = state_seek.clone();
        let timer =
            glib::timeout_add_local_once(std::time::Duration::from_millis(150), move || {
                timer_slot.borrow_mut().take();
                *seeking_end.borrow_mut() = false;
                if UI_GENERATION.load(Ordering::Relaxed) != ui_generation {
                    return;
                }
                let _ = crate::ui::spawn_action(state_w, true, move || {
                    if UI_GENERATION.load(Ordering::Relaxed) != ui_generation
                        || generation.load(Ordering::Relaxed) != request
                    {
                        return;
                    }
                    if let Some(music) = music {
                        if player
                            .current()
                            .is_some_and(|current| Arc::ptr_eq(&current, &music))
                        {
                            player.set_position(&music.id, position);
                        }
                    }
                });
            });
        *seek_timer.borrow_mut() = Some(timer);
    });

    let time_dur = Label::new(Some("00:00"));
    time_dur.add_css_class("lx-dock-time-sub");
    time_dur.set_width_chars(5);
    time_dur.set_xalign(0.0);

    let cover = CoverView::new(46, 8);

    // Title/status stay clean on the left; scrubber spans the full top edge.
    let info = GtkBox::new(Orientation::Vertical, 2);
    info.set_valign(Align::Center);
    info.set_size_request(150, -1);
    let title = Label::new(Some("未在播放"));
    title.add_css_class("lx-dock-title");
    title.set_halign(Align::Start);
    title.set_ellipsize(EllipsizeMode::End);
    title.set_max_width_chars(20);
    let status = Label::new(Some("空闲"));
    status.add_css_class("lx-dock-sub");
    status.set_halign(Align::Start);
    status.set_ellipsize(EllipsizeMode::End);
    status.set_max_width_chars(22);
    info.append(&title);
    info.append(&status);

    // Status-bar lyric shares the status slot instead of eating its own capsule.
    let lyric_line = Label::new(None);
    lyric_line.add_css_class("lx-dock-lyric");
    lyric_line.set_halign(Align::Start);
    lyric_line.set_valign(Align::Center);
    lyric_line.set_ellipsize(EllipsizeMode::End);
    lyric_line.set_xalign(0.0);
    lyric_line.set_max_width_chars(24);
    lyric_line.set_visible(false);
    info.append(&lyric_line);

    // Text label rather than `emblem-favorite-symbolic`: that icon is missing from
    // several icon themes and left the button looking empty.
    // Outline heart until the track is actually collected, then a filled red one.
    let add = Button::with_label("♡");
    add.add_css_class("lx-dock-fav");
    add.set_tooltip_text(Some("收藏到「我喜欢的音乐」"));
    let toggle_src = MenuButton::new();
    // A magnifier reads as "look for another source"; a second circular arrow would
    // be indistinguishable from the repeat-mode button right next to it.
    toggle_src.set_icon_name("system-search-symbolic");
    toggle_src.set_tooltip_text(Some("换源"));
    let vol_btn = MenuButton::new();
    vol_btn.set_icon_name(volume_icon_name(
        state.player.is_muted(),
        state.player.volume(),
    ));
    vol_btn.set_tooltip_text(Some("音量"));
    let vol_box = GtkBox::new(Orientation::Vertical, 6);
    vol_box.set_margin_top(10);
    vol_box.set_margin_bottom(10);
    vol_box.set_margin_start(8);
    vol_box.set_margin_end(8);
    vol_box.set_halign(Align::Center);
    let initial_vol = if state.player.is_muted() {
        0.0
    } else {
        state.player.volume() as f64
    };
    let vol_pct = Label::new(Some(&format!("{}%", (initial_vol * 100.0).round() as i32)));
    vol_pct.add_css_class("lx-sub");
    vol_pct.set_halign(Align::Center);
    // Vertical volume: inverted so the top is max and the bottom is mute.
    let volume = Scale::with_range(Orientation::Vertical, 0.0, 1.0, 0.01);
    volume.set_inverted(true);
    volume.set_draw_value(false);
    volume.set_value(initial_vol);
    volume.set_size_request(28, 120);
    volume.set_vexpand(true);
    volume.add_css_class("lx-volume");
    volume.set_tooltip_text(Some("拖到底部静音"));
    vol_box.append(&volume);
    vol_box.append(&vol_pct);
    let vol_pop = Popover::new();
    vol_pop.set_child(Some(&vol_box));
    vol_btn.set_popover(Some(&vol_pop));

    let mode = Button::from_icon_name("media-playlist-repeat-symbolic");
    mode.set_tooltip_text(Some("播放模式"));
    let prev = Button::from_icon_name("media-skip-backward-symbolic");
    prev.add_css_class("lx-dock-ctrl");
    let play = Button::from_icon_name("media-playback-start-symbolic");
    play.add_css_class("lx-dock-play");
    let next = Button::from_icon_name("media-skip-forward-symbolic");
    next.add_css_class("lx-dock-ctrl");

    let state_p = state.clone();
    prev.connect_clicked(move |_| state_p.player.prev());
    let state_n = state.clone();
    next.connect_clicked(move |_| state_n.player.next());
    let state_t = state.clone();
    play.connect_clicked(move |_| state_t.player.toggle());

    // Sync slider when the popover opens (hotkeys / other UI may have changed volume).
    {
        let state = state.clone();
        let volume = volume.clone();
        let vol_pct = vol_pct.clone();
        vol_pop.connect_show(move |_| {
            let muted = state.player.is_muted();
            let vol = state.player.volume();
            let shown = if muted { 0.0 } else { vol as f64 };
            if (volume.value() - shown).abs() > 0.001 {
                volume.set_value(shown);
            }
            vol_pct.set_text(&format!("{}%", (shown * 100.0).round() as i32));
        });
    }
    let state_v = state.clone();
    let vol_btn_c = vol_btn.clone();
    let vol_pct_c = vol_pct.clone();
    volume.connect_value_changed(move |scale| {
        let v = scale.value().clamp(0.0, 1.0) as f32;
        vol_pct_c.set_text(&format!("{}%", (v * 100.0).round() as i32));
        if v <= 0.001 {
            // Bottom = mute; keep the last non-zero level for restore.
            if !state_v.player.is_muted() {
                state_v.player.toggle_mute();
            }
        } else {
            if state_v.player.is_muted() {
                state_v.player.toggle_mute();
            }
            state_v.player.set_volume(v);
        }
        let muted = state_v.player.is_muted() || v <= 0.001;
        let level = state_v.player.volume();
        vol_btn_c.set_icon_name(volume_icon_name(muted, if muted { 0.0 } else { level }));
        state_v.persist();
    });
    let state_md = state.clone();
    mode.connect_clicked(move |mode_btn| {
        let m = state_md.player.cycle_mode();
        mode_btn.set_icon_name(m.icon());
        state_md.toast(m.label());
        state_md.persist();
    });
    let state_a = state.clone();
    add.connect_clicked(move |btn| {
        if let Some(station) = state_a.player.current_radio() {
            if let Ok(loved) = state_a.radio.toggle_favorite(&station) {
                set_fav(btn, loved);
                bus::emit(UiWake::Data);
            }
            return;
        }
        let Some(m) = state_a.player.current() else {
            return;
        };
        if let Some(loved) = toggle_favorite(&state_a, &m) {
            set_fav(btn, loved);
        }
    });

    // Lyric toggles live in the dock's "more" popover.
    let lyric_box = GtkBox::new(Orientation::Vertical, 4);
    {
        let status_chk = gtk::CheckButton::with_label("状态栏歌词");
        status_chk.set_active(state.settings.read().status_bar_lyric);
        let desk_chk = gtk::CheckButton::with_label("桌面歌词");
        desk_chk.set_active(state.settings.read().desktop_lyric_enable);
        let state_sb = state.clone();
        let lyric_line_chk = lyric_line.clone();
        status_chk.connect_toggled(move |b| {
            state_sb.update_settings(|s| s.status_bar_lyric = b.is_active());
            state_sb.persist();
            let text = playbar_lyric_line(&state_sb);
            lyric_line_chk.set_text(if b.is_active() { &text } else { "" });
            state_sb.toast(if b.is_active() {
                "已开启状态栏歌词"
            } else {
                "已关闭状态栏歌词"
            });
        });
        let state_dl = state.clone();
        desk_chk.connect_toggled(move |b| {
            state_dl.update_settings(|s| s.desktop_lyric_enable = b.is_active());
            state_dl.persist();
            bus::emit(UiWake::Lyric);
            state_dl.toast(if b.is_active() {
                "已开启桌面歌词"
            } else {
                "已关闭桌面歌词"
            });
        });
        lyric_box.append(&status_chk);
        lyric_box.append(&desk_chk);
    }

    // 换源：search other platforms for the current track, pick one to replace playback.
    let toggle_popover = Popover::new();
    let toggle_box = GtkBox::new(Orientation::Vertical, 6);
    toggle_box.set_margin_top(8);
    toggle_box.set_margin_bottom(8);
    toggle_box.set_margin_start(10);
    toggle_box.set_margin_end(10);
    toggle_box.set_hexpand(true);
    toggle_box.set_size_request(300, -1);
    let toggle_status = Label::new(Some("点击查找其他音源"));
    toggle_status.add_css_class("lx-sub");
    toggle_status.set_halign(Align::Start);
    toggle_box.append(&toggle_status);
    let toggle_list = GtkBox::new(Orientation::Vertical, 4);
    toggle_list.set_hexpand(true);
    toggle_box.append(&toggle_list);
    let toggle_scroll = ScrolledWindow::builder()
        .hscrollbar_policy(PolicyType::Never)
        .vscrollbar_policy(PolicyType::Automatic)
        .min_content_width(320)
        .min_content_height(220)
        .max_content_height(360)
        .child(&toggle_box)
        .build();
    toggle_popover.set_child(Some(&toggle_scroll));
    toggle_src.set_popover(Some(&toggle_popover));
    let toggle_gen = Arc::new(AtomicU64::new(0));
    {
        let state = state.clone();
        let toggle_list = toggle_list.clone();
        let toggle_status = toggle_status.clone();
        let toggle_popover = toggle_popover.clone();
        let toggle_gen_ui = toggle_gen.clone();
        TOGGLE_SRC_APPLY.with(|slot| {
            *slot.borrow_mut() = Some(Rc::new(move |reply: SourceCandidates| {
                if toggle_gen_ui.load(Ordering::Relaxed) != reply.request {
                    return;
                }
                while let Some(child) = toggle_list.first_child() {
                    toggle_list.remove(&child);
                }
                let generation = reply.generation;
                if !state.player.is_current_request(&reply.track_id, generation) {
                    toggle_status.set_text("歌曲已切换，请重新查找候选");
                    return;
                }
                let found = match reply.result {
                    Ok(found) => found,
                    Err(error) => {
                        toggle_status.set_text(&format!("查询换源候选失败: {error}"));
                        return;
                    }
                };
                if found.is_empty() {
                    toggle_status.set_text("未找到可换源的结果");
                    return;
                }
                toggle_status.set_text(&format!("找到 {} 个可用来源", found.len()));
                for alt in found {
                    let row = Button::new();
                    row.add_css_class("lx-secondary");
                    row.set_halign(Align::Fill);
                    row.set_hexpand(true);
                    let row_box = GtkBox::new(Orientation::Horizontal, 8);
                    let badge = Label::new(Some(alt.source.short()));
                    badge.add_css_class("lx-badge");
                    let meta = GtkBox::new(Orientation::Vertical, 0);
                    meta.set_hexpand(true);
                    let title = Label::new(Some(&alt.name));
                    title.set_halign(Align::Start);
                    title.set_ellipsize(EllipsizeMode::End);
                    title.set_max_width_chars(22);
                    let sub = Label::new(Some(&format!("{} · {}", alt.singer, alt.interval_or())));
                    sub.add_css_class("lx-sub");
                    sub.set_halign(Align::Start);
                    sub.set_ellipsize(EllipsizeMode::End);
                    sub.set_max_width_chars(24);
                    meta.append(&title);
                    meta.append(&sub);
                    row_box.append(&badge);
                    row_box.append(&meta);
                    row.set_child(Some(&row_box));
                    let state_c = state.clone();
                    let pop_c = toggle_popover.downgrade();
                    let expected = reply.track_id.clone();
                    row.connect_clicked(move |_| {
                        match state_c
                            .player
                            .replace_current_if(&expected, generation, alt.clone())
                        {
                            Ok(()) => state_c.toast(format!(
                                "已换源为 {} · {}",
                                alt.source.short(),
                                alt.display_title()
                            )),
                            Err(error) => state_c.toast(error.to_string()),
                        }
                        if let Some(pop) = pop_c.upgrade() {
                            pop.popdown();
                        }
                    });
                    toggle_list.append(&row);
                }
            }));
        });
    }
    {
        let state = state.clone();
        let toggle_list = toggle_list.clone();
        let toggle_status = toggle_status.clone();
        let toggle_gen = toggle_gen.clone();
        toggle_popover.connect_show(move |_| {
            while let Some(child) = toggle_list.first_child() {
                toggle_list.remove(&child);
            }
            let my_gen = toggle_gen.fetch_add(1, Ordering::Relaxed) + 1;
            let Some((music, generation)) = state.player.current_request() else {
                toggle_status.set_text("当前没有正在播放的歌曲");
                return;
            };
            toggle_status.set_text("正在查找其他音源…");
            let state_w = state.clone();
            let gen_w = toggle_gen.clone();
            if !crate::core::worker::spawn_work(move || {
                let result = state_w.sources.find_music_cancellable(&music, &|| {
                    gen_w.load(Ordering::Relaxed) != my_gen
                        || UI_GENERATION.load(Ordering::Relaxed) != ui_generation
                        || !state_w.player.is_current_request(&music.id, generation)
                });
                if gen_w.load(Ordering::Relaxed) != my_gen {
                    return;
                }
                let _ = glib::idle_add_once(move || {
                    if UI_GENERATION.load(Ordering::Relaxed) != ui_generation {
                        return;
                    }
                    TOGGLE_SRC_APPLY.with(|slot| {
                        if let Some(apply) = slot.borrow().clone() {
                            apply(SourceCandidates {
                                request: my_gen,
                                track_id: music.id,
                                generation,
                                result,
                            });
                        }
                    });
                });
            }) {
                toggle_status.set_text("后台任务繁忙，请稍后重试");
            }
        });
    }
    toggle_popover.connect_hide(move |_| {
        toggle_gen.fetch_add(1, Ordering::Relaxed);
    });

    // Secondary lyric & sleep-timer toggles tuck neatly into the popover.
    let extras = MenuButton::new();
    extras.set_icon_name("view-list-symbolic");
    extras.add_css_class("lx-dock-ctrl");
    extras.add_css_class("lx-dock-ctrl-sm");
    extras.set_tooltip_text(Some("歌词与定时"));
    let extras_box = GtkBox::new(Orientation::Vertical, 6);
    extras_box.set_margin_top(8);
    extras_box.set_margin_bottom(8);
    extras_box.set_margin_start(8);
    extras_box.set_margin_end(8);
    extras_box.set_size_request(220, -1);
    extras_box.append(&lyric_box);
    extras_box.append(&playback_tools::lyric_offset_controls(state));
    extras_box.append(&playback_tools::sleep_timer_button(state));
    let extras_pop = Popover::new();
    extras_pop.set_child(Some(&extras_box));
    extras.set_popover(Some(&extras_pop));

    add.add_css_class("lx-dock-ctrl");
    add.add_css_class("lx-dock-ctrl-sm");
    mode.add_css_class("lx-dock-ctrl");
    mode.add_css_class("lx-dock-ctrl-sm");
    vol_btn.add_css_class("lx-dock-ctrl");
    vol_btn.add_css_class("lx-dock-ctrl-sm");
    toggle_src.add_css_class("lx-dock-ctrl");
    toggle_src.add_css_class("lx-dock-ctrl-sm");

    // Progress lives below the centered transport controls.
    let scrub = GtkBox::new(Orientation::Horizontal, 10);
    scrub.set_valign(Align::Center);
    scrub.set_hexpand(true);
    scrub.set_margin_start(0);
    scrub.set_margin_end(0);
    scrub.set_margin_top(4);
    scrub.append(&time_pos);
    scrub.append(progress.widget());
    scrub.append(&time_dur);

    // Tier 2: 3-zone CenterBox (track+heart | centered transport | 4 compact actions).
    let center_row = gtk::CenterBox::new();
    center_row.add_css_class("lx-dock-row");
    center_row.set_margin_start(16);
    center_row.set_margin_end(16);
    center_row.set_margin_bottom(8);
    center_row.set_valign(Align::Center);
    center_row.set_vexpand(true);

    let now = GtkBox::new(Orientation::Horizontal, 12);
    now.set_valign(Align::Center);
    cover
        .widget()
        .set_tooltip_text(Some("点击展开 / 收起播放详情与歌词"));
    {
        let click = gtk::GestureClick::new();
        click.set_button(1);
        let state_detail = state.clone();
        let window = window.downgrade();
        click.connect_released(move |_, _, _, _| {
            if let Some(window) = window.upgrade() {
                if window.has_css_class("lx-mini") {
                    if let Some(button) = named_widget::<Button>(&window, "mini-toggle") {
                        button.emit_clicked();
                    }
                    state_detail.goto_page(crate::core::models::Page::PlayDetail);
                    return;
                }
            }
            state_detail.toggle_play_detail();
        });
        cover.widget().add_controller(click);
    }
    let cover_wrap = GtkBox::new(Orientation::Vertical, 0);
    cover_wrap.add_css_class("lx-dock-cover-wrap");
    cover_wrap.set_valign(Align::Center);
    cover_wrap.append(cover.widget());
    now.append(&cover_wrap);
    now.append(&info);
    now.append(&add);
    center_row.set_start_widget(Some(&now));

    let transport = GtkBox::new(Orientation::Horizontal, 12);
    transport.set_valign(Align::Center);
    transport.append(&mode);
    transport.append(&prev);
    transport.append(&play);
    transport.append(&next);
    let center_controls = GtkBox::new(Orientation::Vertical, 2);
    center_controls.set_valign(Align::Center);
    center_controls.set_hexpand(false);
    center_controls.set_halign(Align::Center);
    transport.set_halign(Align::Center);
    center_controls.set_size_request(300, -1);
    center_controls.append(&transport);
    center_controls.append(&scrub);
    let live_state = Label::new(None);
    live_state.add_css_class("lx-dock-live");
    live_state.set_visible(false);
    live_state.set_margin_top(6);
    center_controls.append(&live_state);
    center_row.set_center_widget(Some(&center_controls));

    let queue_btn = Button::from_icon_name("media-playlist-consecutive-symbolic");
    queue_btn.add_css_class("lx-dock-ctrl");
    queue_btn.add_css_class("lx-dock-ctrl-sm");
    queue_btn.set_tooltip_text(Some("展开 / 收起播放队列"));
    queue_btn.set_widget_name("later-queue");
    queue_btn.connect_clicked(move |_| {
        crate::ui::components::queue_drawer::toggle();
    });

    let actions = GtkBox::new(Orientation::Horizontal, 6);
    actions.set_valign(Align::Center);
    actions.append(&vol_btn);
    actions.append(&toggle_src);
    actions.append(&queue_btn);
    actions.append(&extras);
    center_row.set_end_widget(Some(&actions));

    let full_only = [
        mode.clone().upcast::<gtk::Widget>(),
        add.clone().upcast(),
        toggle_src.clone().upcast(),
        queue_btn.upcast(),
        extras.upcast(),
    ]
    .map(|widget| widget.downgrade());
    let info_weak = info.downgrade();
    let controls_weak = center_controls.downgrade();
    let title_weak = title.downgrade();
    let status_weak = status.downgrade();
    let lyric_weak = lyric_line.downgrade();
    window.connect_css_classes_notify(move |window| {
        let mini = window.has_css_class("lx-mini");
        for widget in &full_only {
            if let Some(widget) = widget.upgrade() {
                widget.set_visible(!mini);
            }
        }
        if let Some(info) = info_weak.upgrade() {
            info.set_size_request(if mini { 100 } else { 150 }, -1);
        }
        if let Some(controls) = controls_weak.upgrade() {
            controls.set_size_request(if mini { 240 } else { 300 }, -1);
        }
        for (label, normal_chars) in [(&title_weak, 20), (&status_weak, 22), (&lyric_weak, 24)] {
            if let Some(label) = label.upgrade() {
                label.set_max_width_chars(if mini { 13 } else { normal_chars });
            }
        }
    });

    outer.append(&center_row);

    let state_tick = state.clone();
    let title_c = title.clone();
    let lyric_line_c = lyric_line.clone();
    let status_c = status.clone();
    let progress_c = progress.clone();
    let time_pos_c = time_pos.clone();
    let time_dur_c = time_dur.clone();
    let play_c = play.clone();
    let vol_btn_c = vol_btn.clone();
    let cover_c = cover.clone();
    let mode_c = mode.clone();
    let seeking_tick = seeking.clone();
    let last_playbar_meta = Rc::new(RefCell::new(String::new()));
    let last_play_icon = Rc::new(RefCell::new(String::new()));
    let last_vol_icon = Rc::new(RefCell::new(String::new()));
    let last_time = Rc::new(RefCell::new(String::new()));
    // Progress Scale step is 0.001; skip set_value until the thumb moves a tick.
    let last_progress_milli = Rc::new(RefCell::new(-1i32));
    let last_music_id: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let cover_gen = Arc::new(AtomicU64::new(0));
    let cached_queue_len = Rc::new(RefCell::new(1usize));
    {
        let cover_c = cover_c.clone();
        let cover_gen_ui = cover_gen.clone();
        COVER_APPLY.with(|slot| {
            *slot.borrow_mut() = Some(Rc::new(move |gen: u64, bytes: Option<Vec<u8>>| {
                if cover_gen_ui.load(Ordering::Relaxed) != gen {
                    return;
                }
                let pixbuf = bytes.as_deref().and_then(decode_cover_pixbuf);
                crate::ui::theme::set_ambient_colors(
                    pixbuf
                        .as_ref()
                        .map(crate::ui::theme::extract_ambient_from_pixbuf),
                );
                cover_c.set_pixbuf(pixbuf);
            }) as Rc<dyn Fn(u64, Option<Vec<u8>>)>);
        });
    }
    let paint_meta = {
        let state_tick = state_tick.clone();
        let title_c = title_c.clone();
        let lyric_line_c = lyric_line_c.clone();
        let status_c = status_c.clone();
        let play_c = play_c.clone();
        let vol_btn_c = vol_btn_c.clone();
        let cover_c = cover_c.clone();
        let mode_c = mode_c.clone();
        let toggle_src_c = toggle_src.clone();
        let progress_meta_c = progress.clone();
        let add_c = add.clone();
        let last_fav = Rc::new(RefCell::new((String::new(), false)));
        let last_playbar_meta = last_playbar_meta.clone();
        let last_play_icon = last_play_icon.clone();
        let last_vol_icon = last_vol_icon.clone();
        let last_music_id = last_music_id.clone();
        let cover_gen = cover_gen.clone();
        let cached_queue_len = cached_queue_len.clone();
        Rc::new(move || {
            let snap = state_tick.player.now_playing_snapshot();
            let playing = snap.is_playing;
            let muted = state_tick.player.is_muted();
            let vol = state_tick.player.volume();
            let mode_icon = state_tick.player.mode().icon();
            let mut title = String::new();
            let mut subtitle = String::from("空闲");
            progress_meta_c.set_sensitive(!snap.is_live);
            progress_meta_c.set_state(
                playing && !snap.is_live,
                state_tick.policy().lightweight,
                false,
            );
            scrub.set_visible(!snap.is_live);
            live_state.set_visible(snap.is_live);
            if snap.is_live {
                live_state.set_text(if snap.is_buffering {
                    "● 直播 · 正在缓冲"
                } else if snap.is_loading {
                    "● 直播 · 正在连接"
                } else if playing {
                    "● 直播 · 正在收听"
                } else {
                    "直播 · 已停止"
                });
            }
            mode_c.set_sensitive(!snap.is_live);
            toggle_src_c.set_sensitive(!snap.is_live);
            // Keep the docked 收藏 heart in step with the current track or radio station.
            {
                let (track_id, loved) = if let Some(station) = snap.station.as_ref() {
                    (format!("radio:{}", station.uuid), {
                        add_c.set_sensitive(true);
                        state_tick.radio.is_favorite(&station.uuid)
                    })
                } else if let Some(m) = snap.track.as_ref() {
                    (
                        m.id.clone(),
                        match state_tick.db.try_has_in_list(LIST_LOVE, &m.id) {
                            Ok(Some(loved)) => {
                                add_c.set_sensitive(true);
                                set_fav(&add_c, loved);
                                loved
                            }
                            result => {
                                add_c.set_sensitive(false);
                                let message = match result {
                                    Err(error) => format!("读取收藏失败: {error}"),
                                    _ => "正在读取收藏状态".to_string(),
                                };
                                add_c.set_tooltip_text(Some(&message));
                                let cache = last_fav.borrow();
                                if cache.0 == m.id {
                                    cache.1
                                } else {
                                    false
                                }
                            }
                        },
                    )
                } else {
                    (String::new(), false)
                };
                let changed = {
                    let mut cache = last_fav.borrow_mut();
                    if cache.0 != track_id || cache.1 != loved {
                        *cache = (track_id, loved);
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    if add_c.is_sensitive() {
                        set_fav(&add_c, loved);
                    } else {
                        add_c.set_label("?");
                    }
                }
            }
            if let Some(station) = snap.station.as_ref() {
                title = snap.title.clone();
                subtitle = if snap.is_buffering {
                    format!("缓冲中 · {}", snap.subtitle)
                } else {
                    format!("● LIVE · {}", snap.subtitle)
                };
                let id = format!("radio:{}", station.uuid);
                if last_music_id.borrow().as_deref() != Some(id.as_str()) {
                    cover_c.set_seed(seed_of(&station.name));
                    cover_c.set_pixbuf(None);
                    *last_music_id.borrow_mut() = Some(id);
                    *cached_queue_len.borrow_mut() = 1;
                    let my_gen = cover_gen.fetch_add(1, Ordering::Relaxed) + 1;
                    if !state_tick.policy().lightweight && !station.favicon.trim().is_empty() {
                        let url = station.favicon.clone();
                        let http = state_tick.sources.http().clone();
                        let gen_w = cover_gen.clone();
                        if !crate::core::worker::spawn_cover(move || {
                            let bytes = fetch_radio_icon(&http, &url);
                            if gen_w.load(Ordering::Relaxed) != my_gen {
                                return;
                            }
                            let _ = glib::idle_add_once(move || {
                                if UI_GENERATION.load(Ordering::Relaxed) != ui_generation {
                                    return;
                                }
                                COVER_APPLY.with(|slot| {
                                    if let Some(apply) = slot.borrow().clone() {
                                        apply(my_gen, bytes);
                                    }
                                });
                            });
                        }) {
                            // Pool busy: retry the cover on a later tick.
                            *last_music_id.borrow_mut() = None;
                        }
                    }
                }
            } else if let Some(m) = snap.track.as_ref() {
                title = m.name.clone();
                subtitle = snap.subtitle.clone();
                let id = m.id.clone();
                if last_music_id.borrow().as_deref() != Some(id.as_str()) {
                    cover_c.set_music(m);
                    *last_music_id.borrow_mut() = Some(id);
                    *cached_queue_len.borrow_mut() = state_tick.player.queue_len().max(1);
                    let my_gen = cover_gen.fetch_add(1, Ordering::Relaxed) + 1;
                    let state_w = state_tick.clone();
                    let music = (**m).clone();
                    let gen_w = cover_gen.clone();
                    if !crate::core::worker::spawn_cover(move || {
                        let bytes = fetch_track_cover_bytes(&state_w, &music);
                        if gen_w.load(Ordering::Relaxed) != my_gen {
                            return;
                        }
                        let _ = glib::idle_add_once(move || {
                            if UI_GENERATION.load(Ordering::Relaxed) != ui_generation {
                                return;
                            }
                            COVER_APPLY.with(|slot| {
                                if let Some(apply) = slot.borrow().clone() {
                                    apply(my_gen, bytes);
                                }
                            });
                        });
                    }) {
                        // Pool busy: retry the cover on a later tick.
                        *last_music_id.borrow_mut() = None;
                    }
                }
            } else if last_music_id.borrow().is_some() {
                cover_gen.fetch_add(1, Ordering::Relaxed);
                cover_c.set_pixbuf(None);
                crate::ui::theme::set_ambient_colors(None);
                *last_music_id.borrow_mut() = None;
                *cached_queue_len.borrow_mut() = 1;
            }
            let _ = *cached_queue_len.borrow();
            let status = if title.is_empty() {
                title = String::from("未在播放");
                String::from("空闲")
            } else {
                subtitle
            };
            let lyric_text = if snap.is_live {
                String::new()
            } else {
                playbar_lyric_line(&state_tick)
            };
            let play_icon = if snap.is_live && (playing || snap.is_loading) {
                "media-playback-stop-symbolic"
            } else if playing {
                "media-playback-pause-symbolic"
            } else {
                "media-playback-start-symbolic"
            };
            play_c.set_tooltip_text(Some(if snap.is_live {
                if playing || snap.is_loading {
                    "停止收听"
                } else {
                    "收听电台"
                }
            } else {
                "播放 / 暂停"
            }));
            let vol_icon = volume_icon_name(muted, if muted { 0.0 } else { vol });
            let meta = format!("{mode_icon}\n{title}\n{lyric_text}\n{status}");
            if *last_playbar_meta.borrow() != meta {
                mode_c.set_icon_name(mode_icon);
                title_c.set_text(&title);
                let show_lyric = !snap.is_live && state_tick.settings.read().status_bar_lyric;
                let lyric = if show_lyric { &lyric_text } else { "" };
                lyric_line_c.set_text(lyric);
                lyric_line_c.set_visible(!lyric.is_empty());
                status_c.set_text(&status);
                status_c.set_visible(lyric.is_empty());
                *last_playbar_meta.borrow_mut() = meta;
            }
            if *last_play_icon.borrow() != play_icon {
                play_c.set_icon_name(play_icon);
                *last_play_icon.borrow_mut() = play_icon.into();
            }
            if *last_vol_icon.borrow() != vol_icon {
                vol_btn_c.set_icon_name(vol_icon);
                *last_vol_icon.borrow_mut() = vol_icon.into();
            }
        }) as Rc<dyn Fn()>
    };
    let paint_progress = {
        let state_tick = state_tick.clone();
        let lyric_line_c = lyric_line_c.clone();
        let status_c = status_c.clone();
        let progress_c = progress_c.clone();
        let time_pos_c = time_pos_c.clone();
        let time_dur_c = time_dur_c.clone();
        let seeking_tick = seeking_tick.clone();
        let last_playbar_meta = last_playbar_meta.clone();
        let last_time = last_time.clone();
        let last_progress_milli = last_progress_milli.clone();
        let cached_queue_len = cached_queue_len.clone();
        let last_music_id = last_music_id.clone();
        Rc::new(move || {
            let pos_ms = state_tick.player.position_ms();
            if state_tick.player.is_live() {
                if !*seeking_tick.borrow() && *last_progress_milli.borrow() != 0 {
                    progress_c.set_value(0.0);
                    *last_progress_milli.borrow_mut() = 0;
                }
                let time = format!("{}|LIVE", format_interval(pos_ms));
                if *last_time.borrow() != time {
                    let (pos, dur) = time.split_once('|').unwrap_or(("00:00", "LIVE"));
                    time_pos_c.set_text(pos);
                    time_dur_c.set_text(dur);
                    *last_time.borrow_mut() = time;
                }
                return;
            }
            let dur_ms = state_tick.player.duration_ms();
            let progress = state_tick.player.progress();
            progress_c.set_state(
                state_tick.player.is_playing(),
                state_tick.policy().lightweight,
                true,
            );
            if !*seeking_tick.borrow() {
                let milli = (progress * 1000.0).round() as i32;
                if *last_progress_milli.borrow() != milli {
                    progress_c.set_value(progress);
                    *last_progress_milli.borrow_mut() = milli;
                }
            }
            let time = format!("{}|{}", format_interval(pos_ms), format_interval(dur_ms));
            if *last_time.borrow() != time {
                let (pos, dur) = time.split_once('|').unwrap_or(("00:00", "00:00"));
                time_pos_c.set_text(pos);
                time_dur_c.set_text(dur);
                *last_time.borrow_mut() = time;
            }
            if last_music_id.borrow().is_none() {
                return;
            }
            let status = playbar_status_line(&state_tick, *cached_queue_len.borrow());
            let lyric_text = playbar_lyric_line(&state_tick);
            let mut meta = last_playbar_meta.borrow_mut();
            let lines: Vec<&str> = meta.lines().collect();
            let mode = lines.first().copied().unwrap_or("");
            let title = lines.get(1).copied().unwrap_or("");
            let next = format!("{mode}\n{title}\n{lyric_text}\n{status}");
            if *meta != next {
                let show_lyric = state_tick.settings.read().status_bar_lyric;
                let lyric = if show_lyric { &lyric_text } else { "" };
                lyric_line_c.set_text(lyric);
                lyric_line_c.set_visible(!lyric.is_empty());
                status_c.set_text(&status);
                status_c.set_visible(lyric.is_empty());
                *meta = next;
            }
            crate::ui::pages::play_detail::sync_if_visible();
        }) as Rc<dyn Fn()>
    };
    let paint = {
        let paint_meta = paint_meta.clone();
        let paint_progress = paint_progress.clone();
        Rc::new(move || {
            paint_meta();
            paint_progress();
        }) as Rc<dyn Fn()>
    };
    paint();
    let progress_src: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    let progress_interval_ms: Rc<Cell<u64>> = Rc::new(Cell::new(0));
    let sync_progress_timer = {
        let progress_src = progress_src.clone();
        let progress_interval_ms = progress_interval_ms.clone();
        let paint_progress = paint_progress.clone();
        let paint_meta = paint_meta.clone();
        let state_tick = state_tick.clone();
        Rc::new(move || {
            let policy = state_tick.policy();
            if !state_tick.player.is_playing() || !policy.ui_tick_enabled {
                if let Some(id) = progress_src.borrow_mut().take() {
                    id.remove();
                }
                progress_interval_ms.set(0);
                return;
            }
            if progress_src.borrow().is_some() && progress_interval_ms.get() == policy.ui_tick_ms {
                return;
            }
            if let Some(id) = progress_src.borrow_mut().take() {
                id.remove();
            }
            let tick_ms = policy.ui_tick_ms;
            progress_interval_ms.set(tick_ms);
            let paint_progress = paint_progress.clone();
            let paint_meta = paint_meta.clone();
            let state_tick = state_tick.clone();
            let progress_src_c = progress_src.clone();
            let progress_ms_c = progress_interval_ms.clone();
            let id =
                glib::timeout_add_local(std::time::Duration::from_millis(tick_ms), move || {
                    paint_progress();
                    let policy = state_tick.policy();
                    if !state_tick.player.is_playing() || !policy.ui_tick_enabled {
                        *progress_src_c.borrow_mut() = None;
                        progress_ms_c.set(0);
                        paint_meta();
                        return glib::ControlFlow::Break;
                    }
                    glib::ControlFlow::Continue
                });
            *progress_src.borrow_mut() = Some(id);
        }) as Rc<dyn Fn()>
    };
    {
        let sync_progress_timer = sync_progress_timer.clone();
        let paint = paint.clone();
        PLAYBAR_POLICY_HOOK.with(|slot| {
            *slot.borrow_mut() = Some(Rc::new(move || {
                sync_progress_timer();
                paint();
            }) as Rc<dyn Fn()>)
        });
    }
    let on_event = {
        let state = state.clone();
        let paint = paint.clone();
        let sync_progress_timer = sync_progress_timer.clone();
        Rc::new(move |ev: PlayerEvent| {
            match ev {
                PlayerEvent::PlaybackBlocked(block) => state.toast(block.to_string()),
                PlayerEvent::RelinkRequired => {
                    state.toast("本地文件内容已变化，请在「失效文件」中重新定位")
                }
                _ => {}
            }
            if matches!(ev, PlayerEvent::TrackChange(_)) {
                // Auto-next, hotkeys, OpenAPI and MPRIS all emit TrackChange;
                // rebind visible lists so the active-row highlight follows.
                crate::ui::bus::emit(crate::ui::bus::UiWake::Data);
            }
            if matches!(
                ev,
                PlayerEvent::TrackChange(_)
                    | PlayerEvent::QueueChange
                    | PlayerEvent::PlaybackStateChanged
            ) {
                crate::ui::components::queue_drawer::sync_if_open();
            }
            sync_progress_timer();
            desktop_lyric::sync();
            #[cfg(target_os = "windows")]
            crate::ui::taskbar::sync();
            paint();
            crate::ui::pages::play_detail::sync_if_visible();
        }) as Rc<dyn Fn(PlayerEvent)>
    };
    PLAYBAR_HOOK.with(|slot| *slot.borrow_mut() = Some(on_event));
    let events = state.player.subscribe();
    let (stop, stopped) = crossbeam_channel::bounded(1);
    let worker = std::thread::Builder::new()
        .name("lx-ui-events".into())
        .stack_size(crate::core::mem::WORKER_STACK)
        .spawn(move || loop {
            let first = crossbeam_channel::select_biased! {
                recv(stopped) -> _ => break,
                recv(events) -> event => match event { Ok(event) => event, Err(_) => break },
            };
            let mut batch = vec![first];
            while batch.len() < 128 {
                let Ok(more) = events.try_recv() else {
                    break;
                };
                batch.push(more);
            }
            let _ = glib::idle_add_once(move || {
                if UI_GENERATION.load(Ordering::Relaxed) != ui_generation {
                    return;
                }
                PLAYBAR_HOOK.with(|slot| {
                    if let Some(hook) = slot.borrow().clone() {
                        for ev in batch {
                            hook(ev);
                        }
                    }
                });
            });
        });
    let worker = match worker {
        Ok(worker) => Some(worker),
        Err(error) => {
            state.toast(format!("无法启动播放界面事件处理: {error}"));
            None
        }
    };
    sync_progress_timer();
    PLAYBAR_RUNTIME.with(|slot| {
        *slot.borrow_mut() = Some(PlaybarRuntime {
            stop,
            worker,
            progress: progress_src,
        })
    });
    let _ = window;
    outer
}
