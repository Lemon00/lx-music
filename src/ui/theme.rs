use crate::core::runtime_settings::{EffectivePolicy, RuntimeHints};
use crate::core::settings::Settings;
use gtk::prelude::*;
use gtk::CssProvider;
use std::cell::RefCell;

mod palette;
use palette::{Palette, THEMES};

struct AppliedTheme {
    id: &'static str,
    font_size: i32,
    font_family: String,
    provider: CssProvider,
}

type AmbientPair = ((f64, f64, f64), (f64, f64, f64));

thread_local! {
    // Retain only the active stylesheet, regardless of how many palettes exist.
    static APP_CSS: RefCell<Option<AppliedTheme>> = const { RefCell::new(None) };
    // Salt Player ambient cover colors + weak observers to redraw on track/theme changes.
    static AMBIENT_COLORS: RefCell<Option<AmbientPair>> = const { RefCell::new(None) };
    static AMBIENT_SURFACES: RefCell<Vec<glib::WeakRef<gtk::DrawingArea>>> =
        const { RefCell::new(Vec::new()) };
}

const DESIGN_FONT_PX: f32 = 20.0;
const TYPE_BOOST: f32 = 1.08;

/// All themes share one widget tree and stylesheet; only static colors vary.
#[derive(Debug, Clone)]
pub struct Theme {
    pub id: &'static str,
    pub name: &'static str,
    pub is_dark: bool,
    pub primary: (u8, u8, u8),
    pub font: (u8, u8, u8),
    palette: Palette,
}

impl Theme {
    pub fn all() -> &'static [Theme] {
        &THEMES
    }

    pub fn by_id(id: &str) -> &'static Theme {
        let normalized = match id {
            // Migrate retired dark themes to the single dark theme.
            "nordic_mist_slate" | "midnight_indigo" | "obsidian_amber" | "velvet_plum"
            | "amoled_teal" | "deep_space" | "midnight_blue" | "mist_pine" | "black"
            | "ios_alpine_dark" | "jade_dark" | "android_m3e_dark" | "harmonoid_dark"
            | "ink_night" => "tianqing_dark",
            // Migrate retired light themes to the closest surviving light theme.
            "morning_mint" | "matcha_cream" | "ios_alpine_light" | "green" | "bamboo"
            | "android_m3e_light" => "tianqing",
            "sakura_bloom" | "camellia" | "pink" => "peach_soda",
            "lavender_cloud" | "purple" | "quiet_paper" | "blue" | "blue2" | "mist" | "canghai" => {
                "glacier_azure"
            }
            "oat_latte" | "orange" | "lemon" => "sunlit_apricot",
            other => other,
        };
        THEMES
            .iter()
            .find(|t| t.id == normalized)
            .unwrap_or(&THEMES[0])
    }

    pub fn primary_hex(&self) -> String {
        format!(
            "#{:02x}{:02x}{:02x}",
            self.primary.0, self.primary.1, self.primary.2
        )
    }

    pub fn font_hex(&self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.font.0, self.font.1, self.font.2)
    }

    pub fn css(&self, font_size: i32, font_family: &str) -> String {
        let dark = self.is_dark;
        let p = self.primary_hex();
        let font = self.font_hex();
        let family = css_font_family(font_family);
        let size = font_size.clamp(14, 32);
        let factor = (size as f32 / DESIGN_FONT_PX) * TYPE_BOOST;
        let palette = &self.palette;
        let (danger_bg, danger_fg, warning_bg, warning_fg, info_bg, info_fg) = if dark {
            (
                "#3d2125", "#f49da5", "#3b2f1b", "#eab972", "#1d3533", "#a9d6d3",
            )
        } else {
            (
                "#f7e1e0", "#a13945", "#f6e7cd", "#875511", "#d7ecea", "#2f6d69",
            )
        };

        let spec = format!("{APP_SPEC}\n{}", include_str!("theme/interface.css"))
            .replace("@P@", &p)
            .replace("@ACCENTINK@", palette.accent_ink)
            .replace("@ACCENTHOVER@", palette.accent_hover)
            .replace("@ONACCENT@", palette.on_accent)
            .replace("@PLAYED@", palette.played)
            .replace("@BORDER@", palette.border)
            .replace("@BORDERSTRONG@", palette.border_strong)
            .replace("@CANVAS@", palette.canvas)
            .replace("@MAINBG@", palette.main_bg)
            .replace("@CARD@", palette.surface)
            .replace("@SURFACESOFT@", palette.raised)
            .replace("@INSET@", palette.inset)
            .replace("@DOCKBG@", palette.dock_bg)
            .replace("@DOCKBORDER@", palette.dock_border)
            .replace("@TRACK@", palette.track)
            .replace("@SIDEBARBG@", palette.raised)
            .replace("@SOFT@", palette.accent_soft)
            .replace("@SOFTBORDER@", palette.accent_line)
            .replace("@FONT@", &font)
            .replace("@SUBTLE@", palette.subtle)
            .replace("@MUTED@", palette.muted)
            .replace("@NAVFG@", palette.nav_fg)
            .replace("@NAVICON@", palette.nav_icon)
            .replace("@NAVHEADING@", palette.nav_heading)
            .replace("@NAVBADGEBG@", palette.nav_badge_bg)
            .replace("@NAVBADGEFG@", palette.nav_badge_fg)
            .replace("@EQACCENT@", palette.eq_accent)
            .replace("@TOASTBG@", palette.toast_bg)
            .replace("@TOASTFG@", palette.toast_fg)
            .replace("@SEARCHBG@", palette.search)
            .replace("@DANGERBG@", danger_bg)
            .replace("@DANGERFG@", danger_fg)
            .replace("@WARNINGBG@", warning_bg)
            .replace("@WARNINGFG@", warning_fg)
            .replace("@INFOBG@", info_bg)
            .replace("@INFOFG@", info_fg);
        let spec = scale_font_sizes(&spec, factor);

        format!(
            "* {{\n  font-family: {family};\n}}\n\nwindow {{\n  background: {canvas};\n  color: {font};\n}}\n\n{spec}",
            canvas = palette.canvas,
        )
    }
}

/// Parse a `#rrggbb` hex string into normalized `(r, g, b)` floats for Cairo.
fn parse_hex_rgb(hex: &str) -> (f64, f64, f64) {
    let hex = hex.trim().trim_start_matches('#');
    if hex.len() != 6 {
        return (0.106, 0.420, 0.396);
    }
    let r = u8::from_str_radix(&hex[0..2], 16).unwrap_or(27) as f64 / 255.0;
    let g = u8::from_str_radix(&hex[2..4], 16).unwrap_or(107) as f64 / 255.0;
    let b = u8::from_str_radix(&hex[4..6], 16).unwrap_or(101) as f64 / 255.0;
    (r, g, b)
}

/// Active theme's `(accent_rgb, track_rgb)` for Cairo widgets (scrubber, hero banner).
pub fn active_palette_rgb() -> ((f64, f64, f64), (f64, f64, f64)) {
    let id = APP_CSS.with(|slot| slot.borrow().as_ref().map(|a| a.id));
    let theme = id.map(Theme::by_id).unwrap_or(&THEMES[0]);
    let accent = (
        theme.primary.0 as f64 / 255.0,
        theme.primary.1 as f64 / 255.0,
        theme.primary.2 as f64 / 255.0,
    );
    let track = parse_hex_rgb(theme.palette.track);
    (accent, track)
}

/// Returns the active theme metadata (falls back to default if none applied yet).
pub fn active_theme() -> &'static Theme {
    let id = APP_CSS.with(|slot| slot.borrow().as_ref().map(|a| a.id));
    id.map(Theme::by_id).unwrap_or(&THEMES[0])
}

/// Active theme's canvas base color as `(r, g, b)` floats for Cairo backdrops.
pub fn active_canvas_rgb() -> (f64, f64, f64) {
    parse_hex_rgb(active_theme().palette.canvas)
}

/// Fast ambient color extraction from a cover pixbuf (~0.05ms on a 16x16 sample).
pub fn extract_ambient_from_pixbuf(
    pixbuf: &gtk::gdk_pixbuf::Pixbuf,
) -> ((f64, f64, f64), (f64, f64, f64)) {
    let fallback = (
        active_theme().primary.0 as f64 / 255.0,
        active_theme().primary.1 as f64 / 255.0,
        active_theme().primary.2 as f64 / 255.0,
    );
    let Some(small) = pixbuf.scale_simple(16, 16, gtk::gdk_pixbuf::InterpType::Bilinear) else {
        return (fallback, fallback);
    };
    let w = usize::try_from(small.width()).unwrap_or(0);
    let h = usize::try_from(small.height()).unwrap_or(0);
    let stride = usize::try_from(small.rowstride()).unwrap_or(0);
    let ch = usize::try_from(small.n_channels()).unwrap_or(0);
    if w == 0 || h == 0 || ch < 3 {
        return (fallback, fallback);
    }
    let bytes = small.read_pixel_bytes();
    let src = bytes.as_ref();
    let mut best1 = (0.0_f64, fallback);
    let mut best2 = (0.0_f64, fallback);
    for y in 0..h {
        let row = y * stride;
        for x in 0..w {
            let idx = row + x * ch;
            if idx + 2 >= src.len() {
                continue;
            }
            let r = f64::from(src[idx]) / 255.0;
            let g = f64::from(src[idx + 1]) / 255.0;
            let b = f64::from(src[idx + 2]) / 255.0;
            let max_c = r.max(g).max(b);
            let min_c = r.min(g).min(b);
            let sat = if max_c > 0.01 {
                (max_c - min_c) / max_c
            } else {
                0.0
            };
            let lum = 0.299 * r + 0.587 * g + 0.114 * b;
            // Favor vibrant mid-luminance hues suitable for ambient glow.
            let lum_weight = 1.0 - (lum - 0.50).abs() * 1.6;
            let score = sat * lum_weight.max(0.05);
            if score > best1.0 {
                let prev = best1.1;
                let dist = (prev.0 - r).abs() + (prev.1 - g).abs() + (prev.2 - b).abs();
                if dist > 0.28 {
                    best2 = best1;
                }
                best1 = (score, (r, g, b));
            } else if score > best2.0 {
                let dist = (best1.1 .0 - r).abs() + (best1.1 .1 - g).abs() + (best1.1 .2 - b).abs();
                if dist > 0.28 {
                    best2 = (score, (r, g, b));
                }
            }
        }
    }
    let c1 = if best1.0 > 0.02 { best1.1 } else { fallback };
    let c2 = if best2.0 > 0.02 { best2.1 } else { c1 };
    (c1, c2)
}

pub fn register_ambient_surface(area: &gtk::DrawingArea) {
    AMBIENT_SURFACES.with(|list| {
        let mut list = list.borrow_mut();
        list.retain(|w| w.upgrade().is_some());
        list.push(area.downgrade());
    });
}

pub fn notify_ambient_surfaces() {
    AMBIENT_SURFACES.with(|list| {
        let mut list = list.borrow_mut();
        list.retain(|w| {
            if let Some(area) = w.upgrade() {
                area.queue_draw();
                true
            } else {
                false
            }
        });
    });
}

pub fn set_ambient_colors(colors: Option<((f64, f64, f64), (f64, f64, f64))>) {
    AMBIENT_COLORS.with(|slot| *slot.borrow_mut() = colors);
    notify_ambient_surfaces();
}

pub fn current_ambient_colors() -> Option<((f64, f64, f64), (f64, f64, f64))> {
    AMBIENT_COLORS.with(|slot| *slot.borrow())
}

/// Effective multiplier applied to every design px at `font_size`.
pub fn type_scale(font_size: i32) -> f32 {
    (font_size.clamp(14, 32) as f32 / DESIGN_FONT_PX) * TYPE_BOOST
}

/// Largest `max_width_chars` that keeps a label inside `budget_px` at the current
/// type size.
pub fn char_cap(budget_px: f32, design_font_px: f32, font_size: i32) -> i32 {
    let char_px = 0.6 * design_font_px * type_scale(font_size);
    ((budget_px / char_px).round() as i32).max(4)
}

/// Rewrites every `font-size: <n>px` declaration in `css` so its sizes follow
/// the user's font scale.
fn scale_font_sizes(css: &str, factor: f32) -> String {
    if (factor - 1.0).abs() < 0.001 {
        return css.to_string();
    }
    const KEY: &str = "font-size:";
    let mut out = String::with_capacity(css.len() + 128);
    let mut rest = css;
    while let Some(pos) = rest.find(KEY) {
        out.push_str(&rest[..pos + KEY.len()]);
        rest = &rest[pos + KEY.len()..];
        let value_start = rest.len() - rest.trim_start().len();
        out.push_str(&rest[..value_start]);
        rest = &rest[value_start..];
        let digits: String = rest
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        let Some(value) = digits.parse::<f32>().ok() else {
            out.push_str(&digits);
            if let Some(ch) = rest[digits.len()..].chars().next() {
                out.push(ch);
                rest = &rest[digits.len() + ch.len_utf8()..];
            } else {
                rest = &rest[digits.len()..];
            }
            continue;
        };
        rest = &rest[digits.len()..];
        if !rest.starts_with("px") {
            out.push_str(&digits);
            continue;
        }
        rest = &rest[2..];
        // Snap scaled sizes to whole pixels so CJK strokes stay crisp under Cairo/Pango.
        let scaled = (value * factor).round().max(1.0) as i32;
        out.push_str(&format!("{scaled}px"));
    }
    out.push_str(rest);
    out
}

fn css_font_family(user: &str) -> String {
    let user = user.trim();
    let system = if cfg!(target_os = "windows") {
        "\"Microsoft YaHei UI\", \"Microsoft YaHei\", \"Segoe UI\", sans-serif"
    } else if cfg!(target_os = "macos") {
        "\".AppleSystemUIFont\", \"PingFang SC\", \"Hiragino Sans GB\", sans-serif"
    } else {
        "sans-serif, \"Noto Sans CJK SC\", \"Source Han Sans SC\", \"WenQuanYi Micro Hei\""
    };
    if user.is_empty() {
        system.into()
    } else {
        let escaped = user
            .chars()
            .filter(|ch| !ch.is_control())
            .collect::<String>()
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        format!("\"{escaped}\", {system}")
    }
}

pub fn apply_from_settings(settings: &Settings) {
    let policy = EffectivePolicy::compute(settings, RuntimeHints::default());
    apply_from_policy(settings, &policy);
}

pub fn apply_from_policy(settings: &Settings, policy: &EffectivePolicy) {
    let is_cairo = std::env::var("GSK_RENDERER")
        .unwrap_or_default()
        .eq_ignore_ascii_case("cairo");
    if let Some(gtk_settings) = gtk::Settings::default() {
        gtk_settings.set_gtk_enable_animations(policy.animations && !is_cairo);
        // Snap glyph metrics and strokes to the pixel grid (fixes fuzzy CJK text on Windows/Cairo).
        gtk_settings.set_gtk_hint_font_metrics(true);
        gtk_settings.set_gtk_xft_antialias(1);
        gtk_settings.set_gtk_xft_hinting(1);
        gtk_settings.set_gtk_xft_hintstyle(Some("hintmedium"));
    }
    let Some(display) = gtk::gdk::Display::default() else {
        eprintln!("lx-music-gtk: no GDK display; skip theme");
        return;
    };
    let theme_id = if settings.theme_id == "auto" {
        let prefer_dark = gtk::Settings::default()
            .map(|s| s.is_gtk_application_prefer_dark_theme())
            .unwrap_or(false);
        if prefer_dark {
            &settings.theme_dark_id
        } else {
            &settings.theme_light_id
        }
    } else {
        &settings.theme_id
    };
    let theme = Theme::by_id(theme_id);
    if settings.theme_id != "auto" {
        if let Some(gtk_settings) = gtk::Settings::default() {
            gtk_settings.set_gtk_application_prefer_dark_theme(theme.is_dark);
        }
    }
    APP_CSS.with(|slot| {
        let mut guard = slot.borrow_mut();
        let font_size = settings.font_size.clamp(14, 32);
        let font_family = settings.font.trim();
        if guard.as_ref().is_some_and(|active| {
            active.id == theme.id
                && active.font_size == font_size
                && active.font_family == font_family
        }) {
            return;
        }
        let css = theme.css(font_size, font_family);
        if let Ok(path) = std::env::var("LX_DUMP_CSS") {
            let _ = std::fs::write(&path, &css);
        }
        if let Some(active) = guard.as_mut() {
            active.provider.load_from_string(&css);
            active.id = theme.id;
            active.font_size = font_size;
            active.font_family = font_family.to_string();
            return;
        }
        let provider = CssProvider::new();
        provider.load_from_string(&css);
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_USER,
        );
        *guard = Some(AppliedTheme {
            id: theme.id,
            font_size,
            font_family: font_family.to_string(),
            provider,
        });
    });
    notify_ambient_surfaces();
}

const APP_SPEC: &str = r#"
/* ============================================================================
 * LX Music GTK4 — Single-Layer Modern Shell & Echo-Inspired Surfaces
 * ============================================================================ */

button,
button:backdrop {
  text-shadow: none;
  -gtk-icon-shadow: none;
  -gtk-icon-filter: none;
}
window:backdrop,
window:backdrop label,
window:backdrop image {
  text-shadow: none;
  -gtk-icon-shadow: none;
  -gtk-icon-filter: none;
}

list,
listview,
gridview,
flowbox,
scrolledwindow,
scrolledwindow > viewport {
  background: transparent;
  border: none;
  box-shadow: none;
}

scrollbar {
  background: transparent;
  border: none;
  margin: 0;
  padding: 0;
}
scrollbar trough {
  background: transparent;
  border: none;
}
scrollbar slider {
  min-width: 5px;
  min-height: 5px;
  border-radius: 999px;
  background: @BORDERSTRONG@;
  opacity: 0.42;
  margin: 2px;
}
scrollbar slider:hover {
  opacity: 0.82;
}

selection {
  background: @SOFT@;
  color: @ACCENTINK@;
}
tooltip.background {
  background: @TOASTBG@;
  color: @TOASTFG@;
  border: 1px solid @BORDERSTRONG@;
  border-radius: 8px;
}
separator {
  background: @BORDER@;
}
entry {
  background: @SEARCHBG@;
  color: @FONT@;
  border: 1px solid @BORDER@;
  border-radius: 8px;
  min-height: 30px;
  padding: 0 10px;
  font-size: 11.5px;
  box-shadow: none;
  outline: none;
}
entry:focus-within {
  background: @CARD@;
  border-color: @EQACCENT@;
  box-shadow: 0 0 0 2px @SOFT@;
}
entry > text > placeholder {
  color: @SUBTLE@;
  opacity: 1;
}
dropdown > button {
  min-height: 30px;
  padding: 0 10px;
  border-radius: 8px;
  border: 1px solid @BORDER@;
  background: @CARD@;
  color: @FONT@;
  font-size: 11.5px;
  font-weight: 500;
  box-shadow: none;
}
dropdown > button:hover {
  background: @INSET@;
  border-color: @BORDERSTRONG@;
}
progressbar trough {
  min-height: 6px;
  background: @TRACK@;
  border-radius: 999px;
  border: none;
}
progressbar progress {
  min-height: 6px;
  background: linear-gradient(to right, @P@, @PLAYED@);
  border-radius: 999px;
  border: none;
}

popover > contents {
  background: @CARD@;
  color: @FONT@;
  border: 1px solid @BORDERSTRONG@;
  border-radius: 12px;
  padding: 6px;
  box-shadow: 0 12px 30px rgba(0, 0, 0, 0.22);
}
popover listview > row:hover {
  background: @INSET@;
}
popover listview > row:selected {
  background: @SOFT@;
  color: @ACCENTINK@;
}
checkbutton > check {
  border: 1px solid @BORDERSTRONG@;
  background: @CARD@;
  border-radius: 4px;
}
checkbutton > check:checked {
  background: @P@;
  border-color: @P@;
  color: @ONACCENT@;
}

/* ---------- Application Dialogs & Command Palette ---------- */
window.lx-dialog {
  background: @CARD@;
  color: @FONT@;
  border: 1px solid @BORDERSTRONG@;
  border-radius: 14px;
  font-size: 12px;
}
.lx-dialog-header {
  padding: 14px 18px 12px;
}
.lx-dialog-title {
  font-size: 14px;
  font-weight: 600;
  color: @FONT@;
}
.lx-dialog-content {
  padding: 4px 18px 16px;
}
.lx-dialog button {
  min-height: 30px;
  padding: 3px 12px;
  border: 1px solid @BORDER@;
  border-radius: 8px;
  background: @CARD@;
  color: @FONT@;
  font-size: 11.5px;
  font-weight: 500;
  box-shadow: none;
  text-shadow: none;
}
.lx-dialog button:hover {
  background: @INSET@;
  border-color: @BORDERSTRONG@;
}
.lx-dialog button:focus-visible {
  outline: 2px solid @EQACCENT@;
  outline-offset: 1px;
}
.lx-dialog button:disabled { opacity: 0.4; }
.lx-dialog button.suggested-action {
  background: @P@;
  color: @ONACCENT@;
  border-color: @P@;
}
.lx-dialog button.suggested-action:hover {
  background: @ACCENTHOVER@;
  border-color: @ACCENTHOVER@;
}
.lx-dialog button.destructive-action {
  background: @DANGERBG@;
  color: @DANGERFG@;
  border-color: transparent;
}
.lx-dialog button.lx-dialog-close {
  min-width: 28px;
  min-height: 28px;
  padding: 2px;
  background: transparent;
  border-color: transparent;
  color: @MUTED@;
}
.lx-dialog button.lx-dialog-close:hover {
  background: @DANGERBG@;
  color: @DANGERFG@;
}
.lx-dialog entry {
  background: @SEARCHBG@;
  color: @FONT@;
  border: 1px solid @BORDER@;
  border-radius: 10px;
  padding: 5px 12px;
  min-height: 32px;
  font-size: 12px;
  box-shadow: none;
  outline: none;
}
.lx-dialog entry:focus-within {
  background: @CARD@;
  border-color: @EQACCENT@;
  box-shadow: 0 0 0 2px @SOFT@;
}
.lx-dialog entry text.placeholder,
.lx-dialog entry > text > placeholder { color: @MUTED@; opacity: 1; }
.lx-dialog entry image { color: @MUTED@; }
.lx-dialog entry image.left { margin-right: 10px; }
.lx-dialog entry image.right { margin-left: 8px; }
.lx-dialog entry.lx-command-search {
  min-height: 40px;
  padding: 5px 14px;
  font-size: 14px;
  border-radius: 12px;
}
.lx-dialog button.lx-command-tab {
  min-height: 26px;
  padding: 3px 10px;
  background: transparent;
  border: 1px solid transparent;
  color: @MUTED@;
}
.lx-dialog button.lx-command-tab:hover { background: @INSET@; }
.lx-dialog button.lx-command-tab.active {
  background: @SOFT@;
  border-color: @SOFTBORDER@;
  color: @ACCENTINK@;
}
.lx-command-caption {
  font-size: 10.5px;
  color: @MUTED@;
  padding: 0 4px;
}
.lx-command-results > row,
.lx-dialog-list > row {
  background: transparent;
  color: @FONT@;
  padding: 10px;
  margin: 2px 0;
  border: 1px solid transparent;
  border-radius: 10px;
  box-shadow: none;
  outline: none;
}
.lx-command-results > row:hover { background: @INSET@; }
.lx-command-results > row:selected,
.lx-command-results > row:selected:hover {
  background: @SOFT@;
  color: @FONT@;
  border-color: @SOFTBORDER@;
}
.lx-command-results > row:focus-visible { border-color: @EQACCENT@; }
.lx-command-icon {
  padding: 9px;
  border-radius: 10px;
  background: @INSET@;
  color: @MUTED@;
}
.lx-command-results > row:selected .lx-command-icon {
  background: @CARD@;
  color: @ACCENTINK@;
}
.lx-command-row-title { font-size: 12.5px; font-weight: 500; }
.lx-command-row-detail { font-size: 10.5px; color: @MUTED@; }
.lx-command-badge {
  font-size: 10px;
  color: @MUTED@;
  background: @INSET@;
  border-radius: 6px;
  padding: 3px 8px;
}
.lx-command-results > row:selected .lx-command-badge {
  color: @ACCENTINK@;
  background: @CARD@;
}
.lx-command-empty-icon { color: @SUBTLE@; }
.lx-command-empty { color: @MUTED@; font-size: 12px; }
.lx-command-confirmation {
  background: @SOFT@;
  border: 1px solid @SOFTBORDER@;
  border-radius: 10px;
  padding: 12px;
}
.lx-command-footer {
  border-top: 1px solid @BORDER@;
  padding-top: 10px;
}
.lx-command-hint { font-size: 10px; color: @MUTED@; }
.lx-dialog button.lx-command-footer-button {
  padding: 0;
  min-width: 30px;
  min-height: 30px;
  background: transparent;
  border-color: transparent;
  color: @MUTED@;
}
.lx-dialog button.lx-command-footer-button:hover { background: @INSET@; }

/* ---------- Root Shell: Seamless Unified Panes ---------- */
.lx-root {
  background: @CARD@;
  font-size: 12px;
}
.lx-header {
  background: @SURFACESOFT@;
  border: none;
  border-bottom: 1px solid @BORDER@;
  min-height: 52px;
  padding: 0 12px;
}
.lx-body {
  background: @CARD@;
  padding: 0;
}
.lx-sidebar {
  background: @SURFACESOFT@;
  min-width: 208px;
  padding: 12px 8px 10px;
  border: none;
  border-right: 1px solid @BORDER@;
}
.lx-main {
  background: @CARD@;
  border: none;
}
.lx-content {
  background: transparent;
  padding: 0;
}
.lx-queue-drawer {
  background: @SURFACESOFT@;
  border: none;
  border-left: 1px solid @BORDER@;
  padding: 14px;
}

/* ---------- Header Chrome & Search ---------- */
.lx-brand-mark {
  min-width: 32px;
  min-height: 32px;
  border-radius: 11px;
  background: @P@;
  color: @ONACCENT@;
  font-size: 13px;
  font-weight: 700;
  padding: 0;
}
.lx-app-title {
  font-size: 13.5px;
  font-weight: 600;
  color: @FONT@;
  letter-spacing: -0.2px;
}
.lx-search-capsule {
  background: @SEARCHBG@;
  border: 1px solid transparent;
  border-radius: 10px;
  min-width: 240px;
  min-height: 32px;
  padding: 0;
}
.lx-search-capsule:focus-within {
  border-color: @EQACCENT@;
  background: @CARD@;
}
entry.lx-search-field {
  background: transparent;
  border: none;
  border-radius: 0;
  box-shadow: none;
  outline: none;
  padding: 0;
  margin: 0;
  min-height: 0;
  font-size: 11.5px;
  font-weight: 400;
  color: @FONT@;
}
entry.lx-search-field:focus,
entry.lx-search-field:focus-within {
  background: transparent;
  border: none;
  box-shadow: none;
  outline: none;
}
entry.lx-search-field > text > placeholder {
  color: @SUBTLE@;
}
button.lx-search-clear {
  min-width: 16px;
  min-height: 16px;
  padding: 0;
  margin: 0;
  border: none;
  outline: none;
  border-radius: 999px;
  background: @SOFT@;
  color: @ACCENTINK@;
  box-shadow: none;
}
button.lx-search-clear:hover {
  background: @P@;
  color: @ONACCENT@;
}

button.lx-header-pill {
  min-height: 36px;
  padding: 0 12px;
  margin: 0;
  border: 1px solid transparent;
  border-radius: 6px;
  background: transparent;
  color: @MUTED@;
  font-size: 11px;
  font-weight: 500;
  box-shadow: none;
  outline: none;
}
button.lx-header-pill:hover {
  background: @INSET@;
  color: @FONT@;
}
button.lx-header-pill.active {
  background: @P@;
  color: @ONACCENT@;
  border-color: @P@;
  font-weight: 600;
}
button.lx-icon-btn,
menubutton.lx-icon-btn,
menubutton.lx-icon-btn > button {
  min-width: 28px;
  min-height: 28px;
  padding: 0;
  margin: 0;
  border: none;
  outline: none;
  border-radius: 6px;
  background: transparent;
  color: @MUTED@;
  box-shadow: none;
}
button.lx-icon-btn:hover,
menubutton.lx-icon-btn:hover,
menubutton.lx-icon-btn > button:hover {
  background: @INSET@;
  color: @FONT@;
}
button.lx-icon-btn.active {
  background: @SOFT@;
  color: @ACCENTINK@;
}
.lx-header button.lx-icon-btn,
.lx-header menubutton.lx-icon-btn > button {
  min-width: 36px;
  min-height: 36px;
  -gtk-icon-size: 20px;
}
.lx-header-sep {
  min-width: 1px;
  min-height: 14px;
  background: @BORDERSTRONG@;
  margin: 0 4px;
}
button.lx-win-btn {
  min-width: 36px;
  min-height: 36px;
  -gtk-icon-size: 20px;
  padding: 0;
  margin: 0;
  border: none;
  border-radius: 6px;
  background: transparent;
  color: @MUTED@;
  box-shadow: none;
  outline: none;
}
button.lx-win-btn:hover {
  background: @INSET@;
  color: @FONT@;
}
button.lx-win-btn.lx-win-close:hover {
  background: @DANGERBG@;
  color: @DANGERFG@;
}

.lx-suggest-pop {
  background: transparent;
  border: none;
  box-shadow: none;
  padding: 0;
}
.lx-suggest {
  background: @CARD@;
  border: 1px solid @BORDERSTRONG@;
  border-radius: 12px;
  padding: 6px;
}
.lx-suggest-head {
  font-size: 10.5px;
  font-weight: 600;
  color: @SUBTLE@;
  padding: 2px 8px 4px;
}
button.lx-suggest-row {
  background: transparent;
  border: none;
  border-radius: 8px;
  padding: 6px 10px;
  min-height: 30px;
  color: @FONT@;
  font-size: 11.5px;
  font-weight: 400;
  box-shadow: none;
}
button.lx-suggest-row:hover {
  background: @INSET@;
  color: @ACCENTINK@;
}

/* ---------- Sidebar Navigation ---------- */
.lx-nav {
  padding: 0;
}
.lx-sidebar-group-title {
  color: @NAVHEADING@;
  font-size: 10px;
  font-weight: 600;
  letter-spacing: 0.4px;
  padding: 12px 12px 4px;
}
.lx-sidebar-group-title:first-child {
  padding-top: 2px;
}
.lx-nav button {
  background: transparent;
  border: none;
  border-radius: 10px;
  min-height: 42px;
  padding: 0;
  margin: 2px 2px 0;
  color: @NAVFG@;
  font-size: 12px;
  font-weight: 500;
  box-shadow: none;
  outline: none;
}
.lx-nav button:hover {
  background: @INSET@;
  color: @FONT@;
}
.lx-nav button.active {
  background: @P@;
  color: @ONACCENT@;
  font-weight: 700;
}
.lx-nav-icon {
  color: @NAVICON@;
}
.lx-nav button.active .lx-nav-icon {
  color: @ONACCENT@;
}
.lx-nav-badge {
  background: @NAVBADGEBG@;
  color: @NAVBADGEFG@;
  font-size: 10px;
  font-weight: 600;
  border-radius: 999px;
  min-width: 18px;
  min-height: 18px;
  padding: 0 6px;
}
.lx-nav button.active .lx-nav-badge {
  background: @CARD@;
  color: @ACCENTINK@;
}
button.lx-sidebar-library {
  background: @CARD@;
  border: 1px solid @BORDER@;
  border-radius: 10px;
  padding: 9px 10px;
  margin: 12px 4px 0;
  box-shadow: none;
}
button.lx-sidebar-library:hover {
  background: @INSET@;
  border-color: @SOFTBORDER@;
}
.lx-sidebar-library-dot {
  min-width: 8px;
  min-height: 8px;
  border-radius: 999px;
  background: @P@;
}
.lx-sidebar-library-title {
  color: @FONT@;
  font-size: 11.5px;
  font-weight: 600;
}
.lx-sidebar-library-sub {
  color: @MUTED@;
  font-size: 10px;
  font-weight: 400;
}

/* ---------- Shared Page & Typography ---------- */
.lx-page {
  background: transparent;
  padding: 16px 22px 12px;
}
.lx-list-page {
  padding: 0;
}
.lx-page-title {
  font-size: 17px;
  font-weight: 600;
  color: @FONT@;
  letter-spacing: -0.3px;
}
.lx-list-title {
  font-size: 18px;
  font-weight: 600;
  color: @FONT@;
  letter-spacing: -0.3px;
}
.lx-page-count {
  font-size: 11.5px;
  font-weight: 400;
  color: @SUBTLE@;
}
.lx-section-title {
  font-size: 13.5px;
  font-weight: 600;
  color: @FONT@;
}
.lx-sub {
  color: @MUTED@;
  font-size: 11px;
  font-weight: 400;
}
.lx-badge {
  background: @SOFT@;
  color: @ACCENTINK@;
  font-size: 10px;
  font-weight: 600;
  border-radius: 6px;
  padding: 2px 7px;
}

/* ---------- Left Sub-Rails (My Music / Leaderboard) ---------- */
paned.lx-library-split > separator {
  min-width: 8px;
  min-height: 0;
  margin: 0;
  padding: 0;
  border: none;
  border-left: 1px solid @BORDER@;
  border-right: 1px solid @BORDER@;
  background-image: none;
  background-color: @SOFT@;
  box-shadow: none;
}
paned.lx-library-split > separator:hover,
paned.lx-library-split > separator:focus {
  background-color: @SOFTBORDER@;
}
paned.lx-library-split > separator:active {
  background-color: @P@;
}
.lx-playlist-card {
  background: @SURFACESOFT@;
  border: none;
  border-radius: 0;
  padding: 12px 8px;
}
.lx-playlist-hero-art {
  min-width: 64px;
  min-height: 64px;
  border-radius: 20px;
  background: linear-gradient(135deg, @P@, @SOFT@);
  color: @ONACCENT@;
  font-size: 24px;
  font-weight: 600;
  box-shadow: none;
}
.lx-card-title {
  font-size: 11px;
  font-weight: 600;
  color: @SUBTLE@;
  padding: 6px 10px;
}
button.lx-playlist-item,
button.lx-board-item {
  background: transparent;
  border: none;
  border-radius: 8px;
  min-height: 36px;
  padding: 0 10px;
  margin: 1px 2px;
  color: @NAVFG@;
  font-size: 12px;
  font-weight: 400;
  box-shadow: none;
}
button.lx-playlist-item:hover,
button.lx-board-item:hover {
  background: @INSET@;
  color: @FONT@;
}
button.lx-playlist-item.active,
button.lx-board-item.active {
  background: @SOFT@;
  color: @ACCENTINK@;
  font-weight: 600;
}
button.lx-playlist-new {
  background: transparent;
  border: 1px dashed @BORDERSTRONG@;
  border-radius: 8px;
  color: @MUTED@;
  font-size: 11.5px;
  font-weight: 500;
  min-height: 34px;
  margin: 8px 2px 0;
  box-shadow: none;
}
button.lx-playlist-new:hover {
  background: @SOFT@;
  border-color: @SOFTBORDER@;
  color: @ACCENTINK@;
}
button.lx-card-menu,
menubutton.lx-card-menu,
menubutton.lx-card-menu > button {
  background: transparent;
  border: none;
  outline: none;
  border-radius: 6px;
  min-width: 28px;
  min-height: 28px;
  padding: 0;
  color: @SUBTLE@;
  box-shadow: none;
}
button.lx-card-menu:hover,
menubutton.lx-card-menu > button:hover {
  background: @INSET@;
  color: @FONT@;
}
.lx-board-badge {
  min-width: 22px;
  min-height: 22px;
  border-radius: 6px;
  font-size: 10px;
  font-weight: 700;
  color: #ffffff;
  padding: 0 4px;
}
.lx-board-badge.badge-red { background: #ef4444; }
.lx-board-badge.badge-blue { background: #3b82f6; }
.lx-board-badge.badge-orange { background: #f97316; }
.lx-board-badge.badge-pink { background: #ec4899; }
.lx-board-badge.badge-purple { background: #8b5cf6; }

/* ---------- Chips, Tabs, Segmented Controls, Songlist Cards ---------- */
.lx-chip-bar {
  background: transparent;
  border: none;
  padding: 0;
  margin-bottom: 10px;
}
button.lx-chip {
  background: @SURFACESOFT@;
  border: 1px solid @BORDER@;
  border-radius: 999px;
  color: @MUTED@;
  font-size: 11px;
  font-weight: 500;
  padding: 0 13px;
  min-height: 28px;
  box-shadow: none;
}
button.lx-chip:hover {
  background: @INSET@;
  border-color: @BORDERSTRONG@;
  color: @FONT@;
}
button.lx-chip.active {
  background: @SOFT@;
  border-color: @SOFTBORDER@;
  color: @ACCENTINK@;
  font-weight: 600;
}
button.lx-tab,
menubutton.lx-tab > button {
  min-height: 28px;
  padding: 0 10px;
  border-radius: 999px;
  border: 1px solid @BORDER@;
  background: @SURFACESOFT@;
  color: @MUTED@;
  font-size: 11px;
  font-weight: 500;
  box-shadow: none;
}
button.lx-tab:hover,
menubutton.lx-tab > button:hover {
  background: @INSET@;
  color: @FONT@;
}
menubutton.lx-tab > button:checked {
  background: @SOFT@;
  color: @ACCENTINK@;
  border-color: @SOFTBORDER@;
}

.lx-segmented {
  background: @INSET@;
  border: 1px solid @BORDER@;
  border-radius: 8px;
  padding: 2px;
  min-height: 30px;
  box-shadow: none;
}
.lx-segmented button,
.lx-segmented togglebutton {
  background: transparent;
  border: none;
  border-radius: 6px;
  color: @MUTED@;
  font-size: 11px;
  font-weight: 500;
  padding: 0 10px;
  min-height: 24px;
  box-shadow: none;
}
.lx-segmented button:hover,
.lx-segmented togglebutton:hover {
  color: @FONT@;
}
.lx-segmented button.active,
.lx-segmented button:checked,
.lx-segmented togglebutton:checked,
.lx-segmented togglebutton.active {
  background: @SOFT@;
  color: @ACCENTINK@;
  font-weight: 600;
  box-shadow: none;
}
menubutton.lx-seg-more > button {
  background: transparent;
  border: none;
  border-radius: 6px;
  color: @MUTED@;
  font-size: 11px;
  font-weight: 500;
  padding: 0 10px;
  min-height: 24px;
  box-shadow: none;
}
menubutton.lx-seg-more > button:hover {
  color: @FONT@;
}

.lx-card {
  background: @CARD@;
  border: 1px solid @BORDER@;
  border-radius: 12px;
  box-shadow: none;
}
.lx-card-tile {
  background: @SURFACESOFT@;
  border: 1px solid @BORDER@;
  border-radius: 12px;
  padding: 0;
  box-shadow: none;
}
.lx-card-tile:hover {
  border-color: @SOFTBORDER@;
  background: @INSET@;
}
.lx-tile-footer {
  padding: 10px 12px 12px;
  min-height: 48px;
}
.lx-tile-title {
  font-size: 11.5px;
  font-weight: 600;
  color: @FONT@;
}
.lx-tile-sub {
  font-size: 10.5px;
  color: @SUBTLE@;
}
.lx-tile-badge {
  background: rgba(15, 23, 42, 0.50);
  color: #ffffff;
  font-size: 9.5px;
  font-weight: 600;
  border-radius: 6px;
  padding: 2px 7px;
}

/* ---------- Inline Search & Table Header ---------- */
entry.lx-inline-search {
  min-height: 30px;
  border-radius: 8px;
  border: 1px solid @BORDER@;
  background: @SEARCHBG@;
  color: @FONT@;
  font-size: 11.5px;
  padding: 0 10px;
  box-shadow: none;
}
entry.lx-inline-search:focus,
entry.lx-inline-search:focus-within {
  border-color: @EQACCENT@;
  background: @CARD@;
}
.lx-table-head {
  background: transparent;
  border-radius: 0;
  border-bottom: 1px solid @BORDER@;
  min-height: 30px;
  padding: 0;
}
.lx-col-head {
  font-size: 10.5px;
  font-weight: 500;
  color: @SUBTLE@;
}
.lx-music-table-head {
  padding: 0 10px;
}
listview.lx-music-list > row {
  padding: 0;
  margin: 0;
  border: none;
}

/* ---------- Music Rows & Hover Actions ---------- */
.lx-row {
  background: transparent;
  border: none;
  border-radius: 8px;
  min-height: 46px;
  padding: 0 10px;
  margin: 1px 0;
}
.lx-row:hover {
  background: @SURFACESOFT@;
}
.lx-row.active {
  background: @SOFT@;
}
.lx-row-index {
  font-size: 11px;
  font-weight: 500;
  color: @SUBTLE@;
  min-width: 24px;
}
.lx-row-heart {
  font-size: 12px;
  color: @DANGERFG@;
}
.lx-row-cover {
  border-radius: 6px;
  min-width: 36px;
  min-height: 36px;
}
.lx-playing-dot {
  min-width: 8px;
  min-height: 8px;
  border-radius: 999px;
  background: @ACCENTINK@;
}
.lx-eq-bar {
  background: @ACCENTINK@;
  border-radius: 2px;
  min-width: 3px;
}
.lx-row-title {
  font-size: 12px;
  font-weight: 400;
  color: @FONT@;
}
.lx-row.active .lx-row-title {
  font-weight: 600;
  color: @ACCENTINK@;
}
.lx-row-sub {
  font-size: 10.5px;
  font-weight: 400;
  color: @MUTED@;
}
.lx-row-artist,
.lx-row-album {
  font-size: 11px;
  font-weight: 400;
  color: @MUTED@;
}
.lx-row-dur {
  font-size: 11px;
  color: @SUBTLE@;
  font-variant-numeric: tabular-nums;
}
.lx-sq-badge {
  background: @DANGERBG@;
  color: @DANGERFG@;
  font-size: 9px;
  font-weight: 600;
  border-radius: 4px;
  padding: 1px 5px;
  min-height: 14px;
}
.lx-hq-badge {
  background: @INFOBG@;
  color: @INFOFG@;
  font-size: 9px;
  font-weight: 600;
  border-radius: 4px;
  padding: 1px 5px;
  min-height: 14px;
}
.lx-rank {
  font-size: 12px;
  font-weight: 600;
  color: @SUBTLE@;
}
.lx-rank-gold { color: #e5a00d; font-size: 13px; font-weight: 700; }
.lx-rank-silver { color: @MUTED@; font-size: 13px; font-weight: 700; }
.lx-rank-bronze { color: #d97706; font-size: 13px; font-weight: 700; }

.lx-action-capsule {
  background: transparent;
  border: none;
  border-radius: 6px;
  padding: 0;
  min-height: 28px;
  opacity: 0.0;
}
.lx-row:hover .lx-action-capsule,
.lx-row.active .lx-action-capsule {
  opacity: 1.0;
}
.lx-action-capsule button.lx-row-play,
.lx-action-capsule button.lx-row-fav,
.lx-action-capsule button.lx-btn-download,
.lx-action-capsule button.lx-row-more,
.lx-action-capsule menubutton.lx-row-more > button {
  min-width: 28px;
  min-height: 28px;
  padding: 0;
  margin: 0;
  border: none;
  outline: none;
  border-radius: 6px;
  background: transparent;
  color: @MUTED@;
  box-shadow: none;
}
.lx-action-capsule button.lx-row-play:hover,
.lx-row.active .lx-action-capsule button.lx-row-play {
  background: @P@;
  color: @ONACCENT@;
}
.lx-action-capsule button.lx-btn-download:hover,
.lx-action-capsule button.lx-row-more:hover {
  background: @INSET@;
  color: @FONT@;
}
.lx-action-capsule button.lx-btn-download.done {
  color: @ACCENTINK@;
}
.lx-action-capsule button.lx-row-fav:hover,
.lx-action-capsule button.lx-row-fav.loved {
  background: @DANGERBG@;
  color: @DANGERFG@;
}
.lx-action-capsule button.lx-row-fav > label {
  font-size: 12px;
  line-height: 1;
}

/* ---------- Buttons, Pagination & Downloads ---------- */
button.lx-pill-primary,
menubutton.lx-pill-primary > button {
  background: @P@;
  color: @ONACCENT@;
  border: none;
  border-radius: 999px;
  font-size: 11.5px;
  font-weight: 600;
  padding: 0 16px;
  min-height: 32px;
  box-shadow: none;
}
button.lx-pill-primary:hover,
menubutton.lx-pill-primary > button:hover,
menubutton.lx-pill-primary > button:checked {
  background: @ACCENTHOVER@;
}
button.lx-pill-soft {
  background: @SOFT@;
  color: @ACCENTINK@;
  border: 1px solid @SOFTBORDER@;
  border-radius: 999px;
  font-size: 11.5px;
  font-weight: 600;
  padding: 0 14px;
  min-height: 32px;
  box-shadow: none;
}
button.lx-pill-soft:hover {
  background: @P@;
  color: @ONACCENT@;
  border-color: @P@;
}
button.lx-pill-white {
  background: @CARD@;
  color: @FONT@;
  border: 1px solid @BORDER@;
  border-radius: 999px;
  font-size: 11.5px;
  font-weight: 500;
  padding: 0 14px;
  min-height: 30px;
  box-shadow: none;
}
button.lx-pill-white:hover {
  background: @INSET@;
  border-color: @BORDERSTRONG@;
}
button.lx-pill-white:disabled {
  opacity: 0.45;
}
button.lx-secondary,
menubutton.lx-secondary > button {
  background: @CARD@;
  color: @FONT@;
  border: 1px solid @BORDER@;
  border-radius: 8px;
  font-size: 11.5px;
  font-weight: 500;
  padding: 4px 12px;
  min-height: 30px;
  box-shadow: none;
}
button.lx-secondary:hover,
menubutton.lx-secondary > button:hover {
  background: @INSET@;
  border-color: @BORDERSTRONG@;
}
menubutton.lx-secondary > button:checked {
  background: @SOFT@;
  color: @ACCENTINK@;
  border-color: @SOFTBORDER@;
}
.lx-lyric-offset separator {
  background: @BORDER@;
  min-height: 1px;
}
button.lx-btn-back {
  min-height: 30px;
  padding: 0 12px;
  font-size: 11.5px;
  font-weight: 500;
}
button.lx-menu-item,
button.flat {
  background: transparent;
  border: none;
  border-radius: 8px;
  padding: 6px 12px;
  font-size: 11.5px;
  font-weight: 400;
  color: @NAVFG@;
  box-shadow: none;
}
button.lx-menu-item:hover,
button.flat:hover {
  background: @INSET@;
  color: @FONT@;
}

.lx-pager button,
button.lx-page-nav,
button.lx-page-btn {
  min-width: 32px;
  min-height: 28px;
  padding: 0 8px;
  border-radius: 8px;
  background: @CARD@;
  border: 1px solid @BORDER@;
  color: @MUTED@;
  font-size: 11px;
  font-weight: 500;
  box-shadow: none;
}
.lx-pager button:hover,
button.lx-page-nav:hover,
button.lx-page-btn:hover {
  background: @INSET@;
  color: @FONT@;
}
.lx-pager button.active,
button.lx-page-btn.active {
  background: @P@;
  border-color: @P@;
  color: @ONACCENT@;
}
.lx-pager button:disabled,
button.lx-page-nav:disabled {
  opacity: 0.42;
}

.lx-storage-card {
  min-height: 60px;
  border-radius: 12px;
  background: @SURFACESOFT@;
  border: 1px solid @BORDER@;
  padding: 12px 16px;
  margin-bottom: 12px;
}
.lx-status {
  font-size: 10px;
  font-weight: 600;
  border-radius: 6px;
  padding: 2px 8px;
}
.lx-status.running { background: @SOFT@; color: @ACCENTINK@; }
.lx-status.done { background: @INSET@; color: @MUTED@; }
.lx-status.error { background: @DANGERBG@; color: @DANGERFG@; }
.lx-status.paused { background: @WARNINGBG@; color: @WARNINGFG@; }
button.lx-btn-play-pill {
  background: @SOFT@;
  color: @ACCENTINK@;
  border: none;
  border-radius: 999px;
  font-size: 11px;
  font-weight: 600;
  padding: 0 12px;
  min-height: 28px;
  box-shadow: none;
}
button.lx-btn-play-pill:hover {
  background: @P@;
  color: @ONACCENT@;
}

/* ---------- 2-Tier Modern Playbar Dock ---------- */
.lx-dock,
.lx-playbar {
  background: @CARD@;
  border: none;
  border-top: 1px solid @BORDER@;
  border-radius: 0;
  box-shadow: none;
  margin: 0;
  padding: 0;
  min-height: 82px;
}
.lx-dock-row {
  padding: 0;
}
.lx-cover {
  border-radius: 8px;
}
.lx-dock-title {
  font-size: 12.5px;
  font-weight: 600;
  color: @FONT@;
}
.lx-dock-sub {
  font-size: 11px;
  font-weight: 400;
  color: @MUTED@;
}
.lx-dock-lyric {
  color: @ACCENTINK@;
  font-size: 11.5px;
  font-weight: 500;
}
.lx-dock-time {
  font-size: 10.5px;
  font-weight: 500;
  color: @MUTED@;
  font-variant-numeric: tabular-nums;
}
.lx-dock-time-sub {
  font-size: 10.5px;
  font-weight: 400;
  color: @SUBTLE@;
  font-variant-numeric: tabular-nums;
}
button.lx-dock-play {
  min-width: 42px;
  min-height: 42px;
  padding: 0;
  border: none;
  border-radius: 999px;
  background: @P@;
  color: @ONACCENT@;
  box-shadow: none;
}
button.lx-dock-play:hover {
  background: @ACCENTHOVER@;
}
button.lx-dock-play > image {
  -gtk-icon-size: 18px;
}
button.lx-dock-ctrl,
menubutton.lx-dock-ctrl {
  min-width: 32px;
  min-height: 32px;
  padding: 0;
  border: none;
  border-radius: 8px;
  background: transparent;
  color: @MUTED@;
  box-shadow: none;
}
menubutton.lx-dock-ctrl > button {
  min-width: 32px;
  min-height: 32px;
  padding: 0;
  border: none;
  border-radius: 8px;
  background: transparent;
  color: @MUTED@;
  box-shadow: none;
}
button.lx-dock-ctrl:hover,
menubutton.lx-dock-ctrl:hover,
menubutton.lx-dock-ctrl > button:hover {
  background: @INSET@;
  color: @FONT@;
}
button.lx-dock-ctrl > image,
menubutton.lx-dock-ctrl > button > image {
  -gtk-icon-size: 16px;
}
button.lx-dock-fav {
  font-size: 15px;
  line-height: 1;
  color: @SUBTLE@;
  padding: 0;
  border: none;
  background: transparent;
  box-shadow: none;
  min-width: 30px;
  min-height: 30px;
}
button.lx-dock-fav:hover,
button.lx-dock-fav.loved {
  color: @DANGERFG@;
}

scale.lx-dock-progress trough {
  min-height: 4px;
  border-radius: 999px;
  background: @TRACK@;
}
scale.lx-dock-progress highlight {
  border-radius: 999px;
  background: @PLAYED@;
}
scale.lx-dock-progress slider {
  min-width: 11px;
  min-height: 11px;
  border-radius: 999px;
  background: @PLAYED@;
  border: 2px solid @CARD@;
  box-shadow: none;
}
.lx-volume {
  min-height: 120px;
  min-width: 28px;
  padding: 4px 0;
}
.lx-volume trough {
  min-width: 5px;
  border-radius: 999px;
  background: @TRACK@;
}
.lx-volume highlight {
  border-radius: 999px;
  background: @PLAYED@;
}
.lx-volume slider {
  min-width: 12px;
  min-height: 12px;
  border-radius: 999px;
  background: @PLAYED@;
  border: 2px solid @CARD@;
}

/* ---------- Echo Ambient Play Detail & Queue Drawer ---------- */
.lx-play-detail {
  background: transparent;
  padding: 18px 28px;
}
.lx-detail-cover-wrap {
  border-radius: 18px;
  box-shadow: 0 20px 44px rgba(0, 0, 0, 0.30);
}
.lx-detail-title {
  font-size: 18px;
  font-weight: 600;
  color: @FONT@;
}
.lx-detail-sub {
  font-size: 12px;
  color: @MUTED@;
}
button.lx-detail-lyric-btn {
  background: transparent;
  border: none;
  border-radius: 10px;
  padding: 7px 14px;
  color: @MUTED@;
  opacity: 0.62;
  box-shadow: none;
}
button.lx-detail-lyric-btn:hover {
  background: transparent;
  color: @FONT@;
  opacity: 0.90;
}
button.lx-detail-lyric-btn.active {
  background: transparent;
  color: @ACCENTINK@;
  font-weight: 700;
  opacity: 1.0;
}
button.lx-detail-lyric-btn.active-zoom {
  padding: 9px 16px;
}

.lx-queue-row {
  background: transparent;
  border: none;
  border-radius: 8px;
  padding: 6px 8px;
  color: @NAVFG@;
  font-size: 11.5px;
  box-shadow: none;
}
.lx-queue-row:hover {
  background: @INSET@;
  color: @FONT@;
}
.lx-queue-row.active {
  background: @SOFT@;
  color: @ACCENTINK@;
  font-weight: 600;
  box-shadow: inset 3px 0 0 @P@;
}

/* ---------- Settings Page ---------- */
.lx-page.lx-settings-page {
  background: transparent;
  padding: 0;
}
scrolledwindow.lx-setting-nav-scroll,
.lx-setting-nav-scroll {
  min-width: 176px;
  border: none;
  border-right: 1px solid @BORDER@;
  border-radius: 0;
  background: @SURFACESOFT@;
}
.lx-setting-nav {
  background: transparent;
  padding: 12px 8px;
}
.lx-setting-nav-group {
  color: @SUBTLE@;
  font-size: 10.5px;
  font-weight: 600;
  padding: 8px 10px 4px;
}
.lx-setting-nav button {
  border-radius: 8px;
  min-height: 34px;
  padding: 0 12px;
  margin: 1px 0;
  font-size: 11.5px;
  font-weight: 500;
  color: @NAVFG@;
  background: transparent;
  border: none;
  box-shadow: none;
}
.lx-setting-nav button:hover {
  background: @INSET@;
  color: @FONT@;
}
.lx-setting-nav button.active {
  background: @SOFT@;
  color: @ACCENTINK@;
  font-weight: 600;
}
.lx-setting-canvas {
  background: transparent;
}
.lx-setting-panel {
  padding: 16px 22px;
}
.lx-setting-heading {
  font-size: 16px;
  font-weight: 600;
  color: @FONT@;
  margin: 0 0 10px;
}
.lx-setting-card {
  background: @SURFACESOFT@;
  border: 1px solid @BORDER@;
  border-radius: 12px;
  padding: 14px 16px;
  margin-bottom: 12px;
  box-shadow: none;
}
.lx-setting-card-title {
  font-size: 13px;
  font-weight: 600;
  color: @FONT@;
  padding: 0 0 8px;
}
.lx-setting-hint {
  color: @MUTED@;
  font-size: 11px;
  padding: 0 0 8px;
}
.lx-setting-row {
  padding: 9px 0;
  border-bottom: 1px solid @BORDER@;
  min-height: 42px;
}
.lx-setting-card .lx-setting-row:last-child {
  border-bottom: none;
  padding-bottom: 0;
}
.lx-setting-label {
  font-size: 12px;
  font-weight: 500;
  color: @FONT@;
}
.lx-setting-dropdown > button {
  min-height: 30px;
  min-width: 150px;
  padding: 0 12px;
  border-radius: 8px;
  border: 1px solid @BORDER@;
  background: @CARD@;
  color: @FONT@;
  font-size: 11.5px;
  font-weight: 500;
  box-shadow: none;
}
.lx-setting-dropdown > button:hover {
  border-color: @P@;
}
.lx-setting-controls entry {
  min-height: 30px;
  min-width: 140px;
  border-radius: 8px;
  border: 1px solid @BORDER@;
  background: @CARD@;
  color: @FONT@;
  padding: 0 10px;
  font-size: 11.5px;
  box-shadow: none;
}
.lx-setting-controls entry:focus-within {
  border-color: @EQACCENT@;
  box-shadow: 0 0 0 2px @SOFT@;
}
button.lx-setting-theme {
  min-width: 128px;
  min-height: 38px;
  border-radius: 10px;
  border: 1px solid @BORDER@;
  background: @CARD@;
  font-size: 11.5px;
  font-weight: 500;
  color: @NAVFG@;
  padding: 0 12px;
  box-shadow: none;
}
button.lx-setting-theme:hover {
  border-color: @P@;
  color: @FONT@;
}
button.lx-setting-theme.active {
  border-color: @P@;
  background: @SOFT@;
  color: @ACCENTINK@;
  font-weight: 600;
}
switch {
  border-radius: 999px;
  min-width: 42px;
  min-height: 24px;
  background: @TRACK@;
  border: none;
  box-shadow: none;
}
switch:checked {
  background: @P@;
}
switch slider {
  border-radius: 999px;
  min-width: 18px;
  min-height: 18px;
  margin: 3px;
  background: #ffffff;
  box-shadow: none;
}
scale trough {
  min-height: 5px;
  border-radius: 999px;
  background: @TRACK@;
}
scale highlight {
  border-radius: 999px;
  background: @EQACCENT@;
}
scale slider {
  min-width: 16px;
  min-height: 16px;
  border-radius: 999px;
  background: #ffffff;
  border: 2px solid @EQACCENT@;
  box-shadow: none;
}

/* ---------- Toast & Lightweight Mode ---------- */
.lx-toast {
  background: @TOASTBG@;
  color: @TOASTFG@;
  font-size: 11.5px;
  font-weight: 500;
  padding: 7px 16px;
  border-radius: 999px;
  box-shadow: 0 8px 24px rgba(0, 0, 0, 0.22);
}

window.lx-lightweight * {
  box-shadow: none;
}
window.lx-lightweight .lx-action-capsule {
  opacity: 1.0;
}
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[test]
    fn theme_catalog_and_legacy_migration() {
        use std::collections::HashSet;
        let ids: HashSet<&str> = Theme::all().iter().map(|t| t.id).collect();
        assert_eq!(Theme::all().len(), 5);
        assert_eq!(ids.len(), 5);
        assert_eq!(Theme::all().iter().filter(|t| t.is_dark).count(), 1);

        assert_eq!(Theme::by_id("tianqing").id, "tianqing");
        assert_eq!(Theme::by_id("peach_soda").id, "peach_soda");
        assert_eq!(Theme::by_id("glacier_azure").id, "glacier_azure");
        assert_eq!(Theme::by_id("sunlit_apricot").id, "sunlit_apricot");
        assert_eq!(Theme::by_id("tianqing_dark").id, "tianqing_dark");

        // Retired light themes migrate cleanly.
        assert_eq!(Theme::by_id("morning_mint").id, "tianqing");
        assert_eq!(Theme::by_id("matcha_cream").id, "tianqing");
        assert_eq!(Theme::by_id("ios_alpine_light").id, "tianqing");
        assert_eq!(Theme::by_id("sakura_bloom").id, "peach_soda");
        assert_eq!(Theme::by_id("camellia").id, "peach_soda");
        assert_eq!(Theme::by_id("lavender_cloud").id, "glacier_azure");
        assert_eq!(Theme::by_id("quiet_paper").id, "glacier_azure");
        assert_eq!(Theme::by_id("oat_latte").id, "sunlit_apricot");

        // Retired dark themes migrate to the single dark theme.
        assert_eq!(Theme::by_id("nordic_mist_slate").id, "tianqing_dark");
        assert_eq!(Theme::by_id("midnight_indigo").id, "tianqing_dark");
        assert_eq!(Theme::by_id("obsidian_amber").id, "tianqing_dark");
        assert_eq!(Theme::by_id("velvet_plum").id, "tianqing_dark");
        assert_eq!(Theme::by_id("amoled_teal").id, "tianqing_dark");
        assert_eq!(Theme::by_id("deep_space").id, "tianqing_dark");
        assert_eq!(Theme::by_id("midnight_blue").id, "tianqing_dark");
        assert_eq!(Theme::by_id("mist_pine").id, "tianqing_dark");
        assert_eq!(Theme::by_id("unknown_id").id, "tianqing");
    }

    #[test]
    fn font_family_does_not_emit_css_line_breaks() {
        let family = css_font_family("a\n\r\u{000c}b\"c\\d");
        assert!(!family.chars().any(char::is_control));
        assert!(family.starts_with("\"ab\\\"c\\\\d\""));
    }

    /// Every theme must produce a stylesheet GTK can parse — a stray placeholder
    /// or missing brace would silently drop the whole provider at runtime.
    #[test]
    fn every_theme_css_parses() {
        let parsed = gtk::init().is_ok() || gtk::is_initialized();
        assert!(
            parsed || std::env::var_os("CI").is_none(),
            "CI 必须提供显示服务（例如 xvfb-run）来验证 GTK CSS"
        );
        eprintln!("gtk initialized: {parsed}");
        let errors: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        for theme in Theme::all() {
            for font_size in [14, 20, 26, 32] {
                let css = theme.css(font_size, "");
                assert!(
                    css.len() > 4000,
                    "{} @{}px produced suspiciously short css",
                    theme.id,
                    font_size
                );
                assert!(
                    !css.contains("{{") && !css.contains("}}"),
                    "{}: braces not escaped",
                    theme.id
                );
                assert!(!css.contains('@'), "{}: unresolved palette token", theme.id);
                assert!(!css.contains('{') || css.matches('{').count() == css.matches('}').count());
                if !parsed {
                    continue;
                }

                let provider = CssProvider::new();
                let sink = errors.clone();
                let id = theme.id;
                provider.connect_parsing_error(move |_, section, error| {
                    sink.borrow_mut().push(format!(
                        "{id} @{:?}: {}",
                        section.start_location(),
                        error.message()
                    ));
                });
                provider.load_from_string(&css);
            }
        }
        let errors = errors.borrow();
        assert!(
            errors.is_empty(),
            "css parse errors:\n{}",
            errors.join("\n")
        );
    }
}
