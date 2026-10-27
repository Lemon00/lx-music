use crate::core::settings::Settings;
use gtk::CssProvider;
use std::cell::RefCell;

thread_local! {
    static APP_CSS: RefCell<Option<CssProvider>> = RefCell::new(None);
}

/// Design reference size. The mock-ups are authored 1:1 for this font size, which
/// is also the default `font_size`, so the shipped default matches the design and
/// every other size scales linearly from it.
const DESIGN_FONT_PX: f32 = 20.0;

/// The mock-up type reads small on a real 1200×800 window (CJK faces sit tighter
/// than the SVG mock-ups suggest), so every type size is nudged up while paddings
/// keep the design geometry.
const TYPE_BOOST: f32 = 1.22;

/// Which mock-up a theme follows. The design package ships two families:
/// Apple "Liquid Glass" and Android 17 Material Expressive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    /// Flat translucent sidebar, segmented control, glass dock, round transport.
    Ios,
    /// Floating nav rail, tonal chips, squircle art, fluid media card.
    Android,
}

#[derive(Debug, Clone)]
pub struct Theme {
    pub id: &'static str,
    pub name: &'static str,
    pub is_dark: bool,
    pub primary: (u8, u8, u8),
    pub font: (u8, u8, u8),
    pub family: Family,
}

impl Theme {
    pub fn all() -> &'static [Theme] {
        &THEMES
    }

    pub fn by_id(id: &str) -> &'static Theme {
        let normalized = match id {
            "green" => "ios_alpine_light",
            "black" => "ios_alpine_dark",
            "lemon" | "bamboo" => "android_m3e_light",
            "jade_dark" => "android_m3e_dark",
            // Legacy dark themes stay dark after the pool was trimmed.
            "harmonoid_dark" => "ios_alpine_dark",
            "blue2" | "mist" => "blue",
            other => other,
        };
        THEMES.iter().find(|t| t.id == normalized).unwrap_or(&THEMES[0])
    }

    pub fn primary_hex(&self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.primary.0, self.primary.1, self.primary.2)
    }

    pub fn font_hex(&self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.font.0, self.font.1, self.font.2)
    }

    pub fn css(&self, font_size: i32, font_family: &str) -> String {
        let android = self.family == Family::Android;
        let dark = self.is_dark;
        let p = self.primary_hex();
        let font = self.font_hex();
        let family = css_font_family(font_family);
        let size = font_size.clamp(14, 26);
        let type_scale = (size as f32) / DESIGN_FONT_PX;
        // Type and spacing share one scale factor so the layout never drifts from
        // the design proportions.
        let fs = |design_px: f32| format!("{:.1}px", design_px * type_scale * TYPE_BOOST);
        let space = |design: f32| scaled_space(design, size);

        let fs_body = fs(14.0);
        let fs_title = fs(if android { 15.0 } else { 14.0 });
        let fs_nav = fs(if android { 13.5 } else { 13.0 });
        let fs_sub = fs(if android { 12.5 } else { 12.0 });
        let fs_cap = fs(11.0);
        let fs_tab = fs(if android { 12.5 } else { 11.5 });
        let fs_badge = fs(if android { 10.5 } else { 9.0 });
        let fs_pill = fs(if android { 12.0 } else { 11.5 });
        let fs_logo = fs(if android { 16.5 } else { 14.5 });
        let fs_section = fs(if android { 11.0 } else { 10.5 });
        let fs_lyric = fs(if android { 13.5 } else { 13.0 });
        let fs_dock_title = fs(if android { 16.0 } else { 14.5 });
        let fs_glyph = fs(if android { 14.0 } else { 13.0 });
        let fs_time = fs(if android { 11.0 } else { 11.0 });
        let fs_heading = soft_px(if android { 24.0 } else { 22.0 }, size, TYPE_BOOST);

        // ---------------------------------------------------------------- colours
        // Straight from the four mock-ups: Cupertino greys for iOS, the Material
        // tone ladder for Android.
        let (app, chrome, sidebar, main, border, divider) = if android {
            if dark {
                ("#111317", "#111317", "#171920", "#171920", "#262b34", "transparent")
            } else {
                ("#f4f7f2", "#f4f7f2", "#e9eee6", "#ffffff", "#e2e8df", "transparent")
            }
        } else if dark {
            ("#161618", "#1c1c1e", "#121214", "#161618", "#2c2c2e", "#242426")
        } else {
            ("#f2f2f7", "#f2f2f7", "#f8f8fa", "#ffffff", "#e5e5ea", "#e5e5ea")
        };

        let panel = match (android, dark) {
            (true, true) => "#20232a",
            (true, false) => "#f0f4ee",
            (false, true) => "#242426",
            (false, false) => "#f2f2f7",
        };
        let muted = match (android, dark) {
            (true, true) => "#90939b",
            (true, false) => "#5f6960",
            (false, _) => "#8e8e93",
        };
        let subtle = match (android, dark) {
            (true, true) => "#90939b",
            (true, false) => "#5f6960",
            (false, true) => "#636366",
            (false, false) => "#a1a1aa",
        };
        let nav_fg = match (android, dark) {
            (true, true) => "#c2c6d2",
            (true, false) => "#404941",
            (false, true) => "#aeaeb2",
            (false, false) => "#48484a",
        };
        let section_fg = match (android, dark) {
            (true, true) => "#90939b",
            (true, false) => "#5f6960",
            (false, true) => "#636366",
            (false, false) => "#8e8e93",
        };
        let chip_bg = match (android, dark) {
            (true, true) => "#20232a",
            (true, false) => "#f0f4ee",
            (false, true) => "#242426",
            (false, false) => "#e5e5ea",
        };
        let chip_fg = nav_fg;
        let chip_bar_bg = if android { "transparent" } else { chip_bg };
        let search_bg = match (android, dark) {
            (true, true) => "#1b1e24",
            (true, false) => "#e5eae2",
            (false, true) => "#2c2c2e",
            (false, false) => "#e5e5ea",
        };
        let icon_btn = match (android, dark) {
            (true, true) => "#252932",
            (true, false) => "#f0f4ee",
            (false, true) => "#2c2c2e",
            (false, false) => "#f2f2f7",
        };
        let (badge_bg, badge_fg) = match (android, dark) {
            (true, true) => ("#252932", "#c2c6d2"),
            (true, false) => ("#f0f4ee", "#5f6960"),
            (false, true) => ("#2c2c2e", "#aeaeb2"),
            (false, false) => ("#f2f2f7", "#48484a"),
        };
        let (pill_idle_bg, pill_idle_fg) = match (android, dark) {
            (true, true) => ("#252932", "#c2c6d2"),
            (true, false) => ("#f0f4ee", "#404941"),
            (false, true) => ("#2c2c2e", "#aeaeb2"),
            (false, false) => ("#f2f2f7", "#48484a"),
        };

        let alpha = |a: f32| {
            format!(
                "rgba({},{},{},{:.2})",
                self.primary.0, self.primary.1, self.primary.2, a
            )
        };
        let focus_ring = alpha(0.18);
        let selected_bg = alpha(0.12);
        // Tonal accents: Material uses a fixed tone pair, Apple uses primary alpha.
        let (tone_bg, tone_fg) = if android {
            if dark {
                ("#233a2e".to_string(), p.clone())
            } else {
                ("#bbf7d0".to_string(), "#065f46".to_string())
            }
        } else if dark {
            (alpha(0.16), p.clone())
        } else {
            (alpha(0.14), p.clone())
        };
        let (chip_sel_bg, chip_sel_fg) = if android {
            (tone_bg.clone(), tone_fg.clone())
        } else if dark {
            ("#636366".to_string(), "#ffffff".to_string())
        } else {
            ("#ffffff".to_string(), "#1c1c1e".to_string())
        };
        let (pill_active_bg, pill_active_fg, pill_active_border) = if android {
            if dark {
                ("#2a3f33".to_string(), p.clone(), alpha(0.40))
            } else {
                ("#dcfce7".to_string(), "#047857".to_string(), "#10b981".to_string())
            }
        } else {
            (alpha(0.14), p.clone(), alpha(0.30))
        };
        let row_active = if android {
            if dark { "#1f2722".to_string() } else { "#eaf7ee".to_string() }
        } else {
            alpha(0.08)
        };
        let nav_active = if android {
            tone_bg.clone()
        } else if dark {
            alpha(0.15)
        } else {
            alpha(0.14)
        };
        let hover = if dark { "rgba(255,255,255,0.06)" } else { "rgba(0,0,0,0.035)" };
        let row_cover_bg = if android {
            if dark { "#262a32" } else { "#e9eee6" }
        } else if dark {
            "#1c1c1e"
        } else {
            "#f2f2f7"
        };
        // Active-state accents: Material keeps a darker "on-container" tone,
        // Apple simply uses the primary colour.
        let title_active_fg = if android {
            if dark { p.clone() } else { "#047857".to_string() }
        } else {
            p.clone()
        };
        let nav_active_fg = if android { tone_fg.clone() } else { p.clone() };
        let (badge_active_bg, badge_active_fg) = if android {
            (tone_bg.clone(), tone_fg.clone())
        } else {
            (badge_bg.to_string(), badge_fg.to_string())
        };
        let row_cover_active_bg = if android {
            tone_bg.clone()
        } else {
            row_cover_bg.to_string()
        };
        let (lyric_bg, lyric_fg) = if android {
            if dark {
                ("#1f2722".to_string(), p.clone())
            } else {
                ("#eaf7ee".to_string(), "#047857".to_string())
            }
        } else {
            (alpha(0.12), p.clone())
        };
        let play_fg = if android && dark { "#0c2317" } else { "#ffffff" };
        let heart_fg = if android {
            if dark { "#ff5370" } else { "#e11d48" }
        } else {
            p.as_str()
        };
        let progress_track = if android {
            if dark { "#262b34" } else { "#e2e8df" }
        } else if dark {
            "#3a3a3c"
        } else {
            "#e5e5ea"
        };
        let (dock_bg, dock_border, dock_shadow) = if android {
            if dark {
                (
                    "#171920",
                    "#262b34",
                    "0 16px 32px rgba(0, 0, 0, 0.45), 0 2px 8px rgba(0, 0, 0, 0.3)",
                )
            } else {
                (
                    "#ffffff",
                    "#e2e8df",
                    "0 12px 20px rgba(0, 0, 0, 0.08), 0 2px 6px rgba(0, 0, 0, 0.04)",
                )
            }
        } else if dark {
            (
                "linear-gradient(to bottom, #242426, #1c1c1e)",
                "#3a3a3c",
                "0 16px 32px rgba(0, 0, 0, 0.55), 0 2px 8px rgba(0, 0, 0, 0.35)",
            )
        } else {
            (
                "linear-gradient(to bottom, #ffffff, #f8f8fa)",
                "#d1d1d6",
                "0 16px 24px rgba(0, 0, 0, 0.08), 0 2px 6px rgba(40, 167, 69, 0.18)",
            )
        };
        let page_bg = if android { "transparent" } else { main };
        let thumb_border = if android { border } else if dark { "#1c1c1e" } else { "#ffffff" };

        // ---------------------------------------------------------------- geometry
        let (r_sm, r_md, r_lg) = if android {
            (space(8.0), space(14.0), space(20.0))
        } else {
            (space(6.0), space(10.0), space(18.0))
        };
        let (mh_nav, r_nav, pad_nav, gap_nav) = if android {
            (space(48.0), space(24.0), format!("0 {}", space(14.0)), space(3.0))
        } else {
            (space(34.0), space(8.0), format!("0 {}", space(12.0)), space(2.0))
        };
        let mh_header = if android { space(70.0) } else { space(52.0) };
        // GTK's CSS min-width/min-height describe the *content* box, so paddings are
        // subtracted here to land on the mock-up's outer dimensions.
        let w_sidebar = if android { space(160.0) } else { space(166.0) };
        let pad_side = if android {
            format!("{} {}", space(16.0), space(12.0))
        } else {
            format!("{} {}", space(12.0), space(12.0))
        };
        let (w_search, mh_search, pad_search, r_search) = if android {
            (space(400.0), space(46.0), space(20.0), space(23.0))
        } else {
            (space(328.0), space(32.0), space(16.0), space(16.0))
        };
        let (mh_chip, r_chip, pad_chip) = if android {
            (space(36.0), space(18.0), space(16.0))
        } else {
            (space(26.0), space(6.0), space(10.0))
        };
        // "播放全部" is a standalone capsule, a touch taller than a segment.
        let mh_play_all = if android { space(34.0) } else { space(30.0) };
        // Band under the title bar that carries the chips and the actions.
        let (band_pad, band_border, band_gap) = if android {
            (space(14.0), "none".to_string(), space(16.0))
        } else {
            (
                space(11.0),
                format!("1px solid {divider}"),
                space(14.0),
            )
        };
        let (r_chip_bar, chip_bar_pad) = if android {
            ("0".to_string(), "0".to_string())
        } else {
            (space(8.0), space(2.0))
        };
        let (mh_row, r_row, pad_row, row_margin, sz_cover, r_cover) = if android {
            (
                space(46.0),
                space(18.0),
                format!("{} {}", space(10.0), space(12.0)),
                format!("{} 0", space(4.0)),
                space(46.0),
                space(14.0),
            )
        } else {
            (
                space(45.0),
                space(10.0),
                format!("{} {}", space(8.0), space(12.0)),
                format!("{} {}", space(3.0), space(6.0)),
                space(42.0),
                space(8.0),
            )
        };
        let (r_badge, badge_pad) = if android {
            (space(6.0), format!("2px {}", space(8.0)))
        } else {
            (space(4.0), format!("2px {}", space(8.0)))
        };
        // Row tail: download pill height matches the circular fav/more (28), so the
        // heart / download / overflow cluster shares one visual scale.
        let (mh_pill, pad_pill, sz_icon) = if android {
            (space(34.0), space(14.0), space(34.0))
        } else {
            // 30 matches Adwaita's default button floor once padding is cleared.
            (space(30.0), space(14.0), space(30.0))
        };
        let (mh_playbar, r_dock, dock_margin, dock_pad) = if android {
            (
                space(88.0),
                space(26.0),
                format!("{} {} {} {}", space(4.0), space(18.0), space(18.0), space(18.0)),
                format!("0 0 {}", space(6.0)),
            )
        } else {
            (
                space(82.0),
                space(22.0),
                format!("{} {} {} {}", space(2.0), space(20.0), space(18.0), space(20.0)),
                format!("0 0 {}", space(4.0)),
            )
        };
        let (sz_play, r_play, sz_ctrl) = if android {
            (space(46.0), space(18.0), space(36.0))
        } else {
            (space(44.0), "999px".to_string(), space(32.0))
        };
        // Dock accessory sizes: heart/volume are smaller than the transport buttons,
        // and the lyric toggle is a compact pill.
        // Keep compact dock controls ≥ Adwaita's ~30px effective button floor
        // (24px content min + padding). Smaller CSS mins trigger measure warnings.
        let (sz_ctrl_sm, w_lyric_btn, mh_lyric_btn, r_lyric_btn) = if android {
            (space(30.0), space(34.0), space(30.0), space(15.0))
        } else {
            (space(30.0), space(30.0), space(30.0), space(15.0))
        };
        let lyric_btn_bg = alpha(0.16);
        let cover_dot = if dark { "#2c2c2e" } else { "#e5e5ea" };
        let badge_h = space(if android { 16.0 } else { 14.0 });
        let (mh_lyric, r_lyric) = if android {
            (space(38.0), space(19.0))
        } else {
            (space(36.0), space(18.0))
        };
        // The dock artwork is bigger than the list artwork in both mock-ups.
        let (sz_dock_cover, r_dock_cover) = if android {
            (space(54.0), space(18.0))
        } else {
            (space(48.0), space(10.0))
        };
        let (progress_h, r_progress, thumb_w, thumb_h, r_thumb) = if android {
            (
                space(2.0),
                "999px".to_string(),
                space(10.0),
                space(12.0),
                space(6.0),
            )
        } else {
            (
                space(1.0),
                "0".to_string(),
                space(10.0),
                space(10.0),
                "999px".to_string(),
            )
        };
        let pad_play_ctrl = format!("{} {} {}", space(4.0), space(12.0), space(6.0));
        let pad_page = if android {
            format!("{} {} {}", space(16.0), space(20.0), space(16.0))
        } else {
            format!("{} {} {}", space(10.0), space(24.0), space(12.0))
        };
        let gap_xs = space(4.0);
        let gap_sm = space(8.0);

        // Weights: Apple relies on medium/regular, Material on bold display text.
        let logo_weight = if android { "800" } else { "700" };
        let nav_weight = if android { "600" } else { "500" };
        let nav_active_weight = if android { "800" } else { "700" };
        let title_weight = if android { "600" } else { "600" };
        let sub_weight_dock = if android { "500" } else { "500" };
        let title_active_weight = if android { "800" } else { "700" };
        let sub_weight = if android { "500" } else { "400" };
        let tab_weight = if android { "600" } else { "500" };
        let tab_active_weight = if android { "800" } else { "700" };
        let pill_weight = if android { "700" } else { "600" };
        let pill_active_weight = if android { "800" } else { "700" };
        let dock_title_weight = if android { "800" } else { "700" };
        let section_weight = if android { "500" } else { "700" };

        // Structural rules that differ per family.
        let header_rule = if android {
            "border-bottom: none;".to_string()
        } else {
            format!("border-bottom: 1px solid {border};")
        };
        let sidebar_rule = if android {
            format!(
                "border-radius: {}; margin: {} {} {} {};",
                space(24.0),
                space(18.0),
                0,
                space(18.0),
                space(18.0)
            )
        } else {
            format!("border-right: 1px solid {border};")
        };
        let main_rule = if android {
            format!(
                "border-radius: {}; border: 1px solid {border}; margin: {} {} {} {};",
                space(24.0),
                space(14.0),
                space(18.0),
                space(18.0),
                space(16.0)
            )
        } else {
            String::new()
        };
        // The iOS family follows the shipped mock-ups pixel for pixel; Android keeps
        // its own Material layout. Tokens below are the mock-ups' design values.
        let spec = if android {
            String::new()
        } else if dark {
            IOS_SPEC
                .replace("@P@", &p)
                .replace("@BORDER@", "#2c2c2e")
                .replace("@CANVAS@", "#161618")
                .replace("@CARD@", "#1e1e20")
                .replace("@SIDEBARBG@", "#121214")
                .replace("@HEADERBG@", "#1c1c1e")
                .replace("@SOFT@", "rgba(52, 199, 89, 0.16)")
                .replace("@SOFTBORDER@", "rgba(52, 199, 89, 0.32)")
                .replace("@FONT@", &font)
                .replace("@SUBTLE@", "#636366")
                .replace("@MUTED@", "#8e8e93")
                .replace("@NAVFG@", "#aeaeb2")
                .replace("@SEARCHBG@", "#2c2c2e")
                .replace("@ICONBTN@", "#2c2c2e")
        } else {
            IOS_SPEC
                .replace("@P@", &p)
                .replace("@BORDER@", "#e2e8f0")
                .replace("@CANVAS@", "#f8fafc")
                .replace("@CARD@", "#ffffff")
                .replace("@SIDEBARBG@", "#fcfcfd")
                .replace("@HEADERBG@", "#ffffff")
                .replace("@SOFT@", "#e8f5e9")
                .replace("@SOFTBORDER@", "#bbf7d0")
                .replace("@FONT@", &font)
                .replace("@SUBTLE@", "#94a3b8")
                .replace("@MUTED@", "#64748b")
                .replace("@NAVFG@", "#475569")
                .replace("@SEARCHBG@", "#f1f5f9")
                .replace("@ICONBTN@", "#f1f5f9")
        };
        // The spec layer hard-codes the mock-up's pixel type sizes; scale them with
        // the same factor the generated layer uses so one knob resizes everything.
        let spec = scale_font_sizes(&spec, type_scale * TYPE_BOOST);
        format!(
            r#"
* {{
  font-family: {family};
  /* Stay on Regular: use weight≤500 (GTK has no font-synthesis; ≥600 loads CJK Bold). */
}}
window {{
  background: {app};
  color: {font};
  font-size: {fs_body};
}}
headerbar {{
  background: {chrome};
  {header_rule}
  box-shadow: none;
  min-height: {mh_header};
}}
headerbar .title {{
  font-weight: {nav_weight};
  font-size: {fs_nav};
  color: {font};
}}
.lx-header-title {{
  font-weight: {logo_weight};
  font-size: {fs_logo};
  color: {font};
  letter-spacing: 0.2px;
}}
.lx-root {{ background: {app}; }}
.lx-body {{ background: {app}; }}
.lx-main {{
  background: {main};
  {main_rule}
}}
.lx-sidebar {{
  background: {sidebar};
  min-width: {w_sidebar};
  padding: {pad_side};
  {sidebar_rule}
}}
.lx-nav {{
  padding-top: {gap_sm};
}}
.lx-sidebar-group-title {{
  color: {section_fg};
  font-size: {fs_section};
  font-weight: {section_weight};
  letter-spacing: 0.6px;
  padding: {gap_sm} {gap_xs} {gap_xs};
  text-transform: uppercase;
}}
.lx-nav button {{
  background: transparent;
  border: none;
  border-radius: {r_nav};
  color: {nav_fg};
  min-height: {mh_nav};
  padding: {pad_nav};
  margin: {gap_nav} 0;
  font-size: {fs_nav};
  font-weight: {nav_weight};
}}
.lx-nav button:hover {{
  background: {hover};
  color: {p};
}}
.lx-nav button:focus {{
  outline: 2px solid {p};
  outline-offset: 1px;
}}
.lx-nav button.active {{
  background: {nav_active};
  color: {nav_active_fg};
  font-weight: {nav_active_weight};
  box-shadow: none;
}}
.lx-search {{
  min-width: {w_search};
  min-height: {mh_search};
  padding: 0 {pad_search};
  border-radius: {r_search};
  background: {search_bg};
  border: none;
  outline: none;
  box-shadow: none;
  font-size: {fs_body};
  color: {font};
}}
.lx-search:focus,
.lx-search:focus-within {{
  outline: none;
  box-shadow: none;
}}
/* Review keyword suggestions hanging under the search field. */
.lx-suggest-pop {{
  background: transparent;
  border: none;
  box-shadow: none;
  padding: 0;
}}
.lx-suggest {{
  background: {panel};
  border: 1px solid {border};
  border-radius: 12px;
  padding: 6px;
  box-shadow: 0 10px 26px rgba(15, 23, 42, 0.14);
}}
.lx-suggest-head {{
  font-size: {fs_cap};
  font-weight: 700;
  color: {muted};
  padding: 2px 8px 4px 8px;
}}
button.lx-suggest-row {{
  background: transparent;
  border: none;
  border-radius: 8px;
  padding: 6px 10px;
  min-height: 30px;
  color: {font};
  font-size: {fs_sub};
  font-weight: 500;
  box-shadow: none;
}}
button.lx-suggest-row:hover {{ background: {hover}; color: {p}; }}
.lx-content {{
  background: transparent;
  padding: 0;
}}
.lx-page {{
  padding: {pad_page};
  background: {page_bg};
}}
/* Band under the title bar: chips on the left, actions on the right, then a hairline. */
.lx-page-band {{
  padding-bottom: {band_pad};
  border-bottom: {band_border};
}}
.lx-page-body {{
  margin-top: {band_gap};
}}
.lx-chip-bar {{
  background: {chip_bar_bg};
  border-radius: {r_chip_bar};
  padding: {chip_bar_pad};
  margin-bottom: {gap_xs};
}}
.lx-tab {{
  min-height: {mh_chip};
  padding: 0 {pad_chip};
  border-radius: {r_chip};
  border: none;
  background: transparent;
  color: {chip_fg};
  font-size: {fs_tab};
  font-weight: {tab_weight};
  box-shadow: none;
}}
.lx-tab:hover {{
  color: {p};
}}
.lx-tab:checked,
.lx-tab.active {{
  background: {chip_sel_bg};
  color: {chip_sel_fg};
  font-weight: {tab_active_weight};
}}
.lx-section-title {{
  color: {muted};
  font-size: {fs_sub};
  font-weight: {tab_weight};
  margin: {gap_xs} 0 {gap_xs};
}}
.lx-status {{
  color: {muted};
  font-size: {fs_sub};
  padding: {gap_sm} {gap_xs} {gap_sm};
  min-height: {mh_toast};
}}
.lx-playbar {{
  background: {dock_bg};
  border-radius: {r_dock};
  border: 1px solid {dock_border};
  box-shadow: {dock_shadow};
  padding: {dock_pad};
  margin: {dock_margin};
  min-height: {mh_playbar};
}}
.lx-progress-row {{
  padding: 2px {gap_sm} 0;
  margin: 0;
  min-height: {progress_row_h};
}}
scrolledwindow,
scrolledwindow > viewport {{
  background: transparent;
}}
.lx-time {{
  color: {muted};
  font-size: {fs_time};
  font-weight: 600;
  font-variant-numeric: tabular-nums;
  min-width: 2.8em;
}}
.lx-volume {{
  min-height: 120px;
  min-width: 28px;
  padding: 4px 0;
}}
/* Volume track matches the progress bar: pill trough, pill slider. */
.lx-volume trough {{
  min-width: 6px;
  border-radius: 999px;
  background: {progress_track};
}}
.lx-volume highlight {{
  border-radius: 999px;
  background: {p};
}}
.lx-volume slider {{
  min-width: 14px;
  min-height: 14px;
  border-radius: 999px;
  background: {p};
  border: 2px solid {panel};
}}
.lx-playbar-controls {{
  padding: {pad_play_ctrl};
}}
.lx-subnav {{
  min-width: {w_subnav};
  padding: {pad_subnav};
  border-right: 1px solid {border};
  background: {sidebar};
}}
.lx-subnav button {{
  background: transparent;
  border: none;
  border-radius: {r_nav};
  padding: {pad_subnav_btn};
  color: {nav_fg};
  font-size: {fs_nav};
  font-weight: {nav_weight};
  min-height: {mh_nav};
}}
.lx-subnav button:hover,
.lx-list button:hover {{
  background: {hover};
}}
.lx-subnav button.active,
.lx-list button.active {{
  background: {nav_active};
  color: {nav_active_fg};
  font-weight: {nav_active_weight};
  box-shadow: none;
}}
.lx-list {{
  background: transparent;
}}
.lx-list row {{
  padding: 0;
  border: none;
  background: transparent;
}}
.lx-list button {{
  background: transparent;
  border: none;
  border-radius: {r_nav};
  padding: {gap_sm} {gap_sm};
  font-size: {fs_nav};
}}
.lx-board-nav {{
  min-width: {w_subnav};
  padding: {pad_subnav};
}}
.lx-board-scroll {{
  min-height: 0;
}}
.lx-board-list {{
  background: transparent;
}}
.lx-board-list row {{
  padding: 0;
  margin: 1px 0;
  border: none;
  border-radius: {r_nav};
}}
.lx-board-row {{
  min-height: {mh_board};
}}
.lx-board-row > box {{
  padding: {pad_board_row};
}}
.lx-board-row:hover {{
  background: {hover};
}}
.lx-board-row.active {{
  background: {nav_active};
}}
.lx-board-index {{
  color: {muted};
  font-size: {fs_cap};
  font-weight: 500;
  min-width: {w_index};
}}
.lx-board-row.active .lx-board-index,
.lx-board-row.active .lx-board-name {{
  color: {nav_active_fg};
  font-weight: {nav_active_weight};
}}
.lx-board-name {{
  color: {font};
  font-size: {fs_nav};
}}
.lx-cover {{
  min-width: {sz_dock_cover};
  min-height: {sz_dock_cover};
  border-radius: {r_dock_cover};
  border: none;
  /* Placeholder art: a 36px grey disc on the 48px squircle, like the mock-up. */
  background: radial-gradient(circle, {cover_dot} 18px, {row_cover_bg} 18px);
  color: {p};
}}
.lx-title {{
  font-weight: {dock_title_weight};
  font-size: {fs_dock_title};
  color: {font};
}}
.lx-sub {{
  color: {muted};
  font-size: {fs_sub};
  font-weight: {sub_weight};
  letter-spacing: 0.2px;
}}
.lx-playbar-lyric {{
  color: {lyric_fg};
  background: {lyric_bg};
  font-size: {fs_lyric};
  font-weight: {pill_weight};
  min-height: {mh_lyric};
  min-width: 80px;
  padding: 0 {pad_lyric_x};
  border-radius: {r_lyric};
}}
.lx-play-main {{
  min-width: {sz_play};
  min-height: {sz_play};
  border-radius: {r_play};
  background: {p};
  color: {play_fg};
  border: none;
  padding: 0;
  box-shadow: 0 2px 8px {focus_ring};
}}
.lx-play-main:hover {{
  background: {p};
  opacity: 0.92;
}}
/* MenuButtons wrap an inner button node, so both levels need the circle. */
.lx-play-ctrl,
.lx-play-ctrl > button {{
  min-width: {sz_ctrl};
  min-height: {sz_ctrl};
  border-radius: 999px;
  background: {icon_btn};
  color: {nav_fg};
  border: none;
  padding: 0;
  box-shadow: none;
}}
.lx-play-ctrl:hover,
.lx-play-ctrl > button:hover {{
  background: {hover};
  color: {p};
}}
/* Secondary dock controls: 28px hearts/volume and the compact lyric pill. */
.lx-play-ctrl.lx-ctrl-sm {{
  min-width: {sz_ctrl_sm};
  min-height: {sz_ctrl_sm};
}}
.lx-play-ctrl.lx-ctrl-pill,
.lx-play-ctrl.lx-ctrl-pill > button {{
  min-width: {w_lyric_btn};
  min-height: {mh_lyric_btn};
  border-radius: {r_lyric_btn};
  background: {lyric_btn_bg};
  color: {p};
  padding: 0;
}}
.lx-playbar .lx-sub {{
  font-weight: {sub_weight_dock};
}}
/* The trough stays a hairline; the thumb is allowed to overflow it. */
.lx-progress {{
  min-height: {progress_h};
  padding: 0;
  margin: 0;
}}
/* `.lx-progress` is the scale itself, so the parts are direct descendants. */
/* GTK stretches the trough to the scale's height; painting a 3px stripe through a
   vertical gradient keeps the mock-up's hairline without clipping the thumb. */
.lx-progress trough {{
  min-height: {progress_h};
  padding: 0;
  border: none;
  border-radius: {r_progress};
  background: linear-gradient(to bottom, transparent 25%, {progress_track} 25%, {progress_track} 75%, transparent 75%);
}}
.lx-progress highlight {{
  background: linear-gradient(to bottom, transparent 25%, {p} 25%, {p} 75%, transparent 75%);
  border-radius: {r_progress};
}}
.lx-progress slider {{
  min-width: {thumb_w};
  min-height: {thumb_h};
  /* Negative margin keeps the 3px trough from being inflated by the thumb. */
  margin: -4px 0;
  padding: 0;
  border-radius: {r_thumb};
  background: {p};
  border: 2px solid {thumb_border};
  box-shadow: 0 1px 4px rgba(0, 0, 0, 0.18);
}}
.lx-row {{
  min-height: {mh_row};
  padding: {pad_row};
  margin: {row_margin};
  /* Square corners keep the divider a straight hairline; the tinted hover/active
     states below round themselves off like the mock-up. */
  border-radius: 0;
  border: none;
  border-bottom: 1px solid {divider};
}}
.lx-row-cover {{
  min-width: {sz_cover};
  min-height: {sz_cover};
  border-radius: {r_cover};
  background: {row_cover_bg};
  color: {muted};
  padding: 0;
}}
.lx-row.active .lx-row-cover {{
  background: {row_cover_active_bg};
  color: {tone_fg};
}}
/* Alternating stripes are gone in the mock-ups; hover/active tint replaces them. */
.lx-row:hover {{
  background: {hover};
  border-radius: {r_row};
  border-bottom-color: transparent;
}}
.lx-row.active {{
  background: {row_active};
  border-radius: {r_row};
  border-bottom-color: transparent;
}}
.lx-row.active .lx-row-title {{
  color: {title_active_fg};
  font-weight: {title_active_weight};
}}
.lx-row.active .lx-sub,
.lx-row.active .lx-row-dur {{
  color: {muted};
}}
.lx-row-title {{
  font-weight: {title_weight};
  font-size: {fs_title};
  color: {font};
}}
.lx-row-dur {{
  color: {muted};
  font-size: {fs_sub};
  font-weight: {tab_weight};
  min-width: {w_dur};
  font-variant-numeric: tabular-nums;
}}
/* Only the download pill uses horizontal padding — never the circular fav/more. */
.lx-row-actions button.lx-btn-download {{
  min-height: {mh_pill};
  min-width: 0;
  padding: 0 {pad_pill};
  font-size: {fs_pill};
  font-weight: {pill_weight};
  border-radius: 999px;
  background: {pill_idle_bg};
  border: none;
  outline: none;
  box-shadow: none;
  color: {pill_idle_fg};
}}
.lx-row-actions button.lx-btn-download:hover {{
  background: {p};
  color: {play_fg};
}}
.lx-row.active .lx-row-actions button.lx-btn-download {{
  background: {pill_active_bg};
  color: {pill_active_fg};
  box-shadow: inset 0 0 0 1px {pill_active_border};
  font-weight: {pill_active_weight};
}}
.lx-row-actions button.lx-row-fav,
.lx-row-actions button.lx-row-more,
.lx-row-actions button.lx-btn-icon {{
  min-width: {sz_icon};
  min-height: {sz_icon};
  border-radius: 999px;
  background: {icon_btn};
  /* `border: none` — a 1px transparent border adds 2px and fights set sizes
     (Adwaita 24 content + pad → 30; warning: adjusted 24/28 below 30). */
  border: none;
  outline: none;
  box-shadow: none;
  color: {nav_fg};
  font-size: {fs_glyph};
  padding: 0;
  margin: 0;
}}
.lx-row-actions button.lx-row-fav {{
  background: transparent;
  color: #cbd5e1;
}}
.lx-row-actions button.lx-row-fav > label {{
  /* Font size comes from the spec layer (15px); only clear GTK button padding. */
  padding: 0;
}}
.lx-row-actions button.lx-row-fav:hover {{
  background: #fee2e2;
  color: #ef4444;
}}
.lx-row-actions button.lx-row-fav.loved,
.lx-row-actions button.lx-btn-icon.active {{
  color: {heart_fg};
  background: #fee2e2;
}}
.lx-row-actions button.lx-row-more:hover,
.lx-row-actions button.lx-btn-icon:hover {{
  background: {hover};
  color: {p};
}}
.lx-badge {{
  background: {badge_bg};
  color: {badge_fg};
  border-radius: {r_badge};
  padding: {badge_pad};
  min-height: {badge_h};
  font-size: {fs_badge};
  font-weight: {tab_active_weight};
  border: none;
}}
.lx-row.active .lx-badge {{
  background: {badge_active_bg};
  color: {badge_active_fg};
}}
.lx-page.lx-settings-page {{
  padding: 0;
  background: {main};
}}
.lx-setting-nav-scroll,
scrolledwindow.lx-setting-nav-scroll,
scrolledwindow.lx-setting-nav-scroll > viewport,
.lx-setting-nav {{
  background: {sidebar};
  background-color: {sidebar};
  color: {font};
}}
.lx-setting-nav-scroll {{
  min-width: {w_subnav};
  border-right: 1px solid {border};
}}
.lx-setting-nav {{
  padding: {pad_subnav};
}}
.lx-setting-nav-group {{
  color: {subtle};
  font-size: {fs_badge};
  font-weight: 500;
  padding: {gap_sm} {gap_sm} {gap_xs};
}}
.lx-setting-nav button {{
  background: transparent;
  border: none;
  box-shadow: none;
  border-radius: {r_nav};
  min-height: {mh_set_nav};
  padding: {gap_xs} {gap_sm};
  margin: 1px 0;
  color: {nav_fg};
  font-size: {fs_nav};
  font-weight: {nav_weight};
}}
.lx-setting-nav button:hover {{
  background: {hover};
  color: {p};
}}
.lx-setting-nav button.active {{
  background: {nav_active};
  color: {nav_active_fg};
  font-weight: {nav_active_weight};
}}
.lx-setting-canvas {{
  background: {main};
}}
.lx-setting-panel {{
  padding: {pad_setting};
}}
.lx-setting-heading {{
  font-size: {fs_heading};
  font-weight: {logo_weight};
  color: {font};
  letter-spacing: -0.2px;
  margin: {gap_xs} {gap_xs} {gap_sm};
}}
.lx-setting-card {{
  background: {panel};
  border: 1px solid {border};
  border-radius: {r_md};
  padding: 2px 0;
  margin: 0 0 {gap_sm};
  box-shadow: none;
}}
.lx-setting-card-title {{
  font-size: {fs_sub};
  font-weight: {tab_weight};
  color: {muted};
  padding: {gap_sm} {gap_xs} {gap_xs};
}}
.lx-setting-hint {{
  color: {muted};
  font-size: {fs_sub};
  line-height: 1.4;
  padding: 0 {gap_xs} {gap_sm};
}}
.lx-setting-card .lx-setting-hint {{
  padding: 2px 16px 10px;
}}
.lx-setting-actions {{
  padding: {gap_sm};
}}
.lx-setting-actions button {{
  min-height: {mh_btn};
  padding: 0 {pad_btn_x};
  border-radius: 999px;
  font-size: {fs_sub};
}}
.lx-setting-row {{
  padding: {gap_sm} 0;
  margin: 0 16px;
  border-bottom: 1px solid {border};
  min-height: {mh_set_row};
}}
.lx-setting-card .lx-setting-row:last-child {{
  border-bottom: none;
}}
.lx-setting-label {{
  color: {font};
  font-size: {fs_nav};
  font-weight: 400;
  min-width: {w_set_label};
}}
.lx-setting-controls {{
  min-width: 0;
}}
.lx-setting-controls entry {{
  min-width: 120px;
  font-size: {fs_body};
  min-height: {mh_search};
}}
.lx-setting-row dropdown {{
  min-width: 140px;
}}
.lx-setting-source-row button {{
  min-width: 64px;
}}
.lx-setting-theme {{
  padding: {gap_sm};
}}
.lx-setting-theme button {{
  min-height: {mh_chip};
  padding: 0 {pad_chip};
  border-radius: {r_chip};
  font-size: {fs_tab};
}}
.lx-card .lx-row-title {{
  font-size: {fs_title};
}}
.lx-card {{
  background: {panel};
  border: 1px solid {border};
  border-radius: {r_md};
  padding: {pad_card};
  margin: {gap_xs};
  min-width: {w_card};
  box-shadow: none;
}}
.lx-card:hover {{
  background: {hover};
  border-color: {p};
}}
.lx-toast {{
  color: {muted};
  font-size: {fs_sub};
  padding: 0;
  min-height: 0;
  border: none;
  background: transparent;
}}
button {{
  border-radius: {r_sm};
  font-size: {fs_nav};
}}
entry {{
  border-radius: {r_sm};
  font-size: {fs_body};
}}
button.lx-icon-btn,
menubutton.lx-icon-btn,
menubutton.lx-icon-btn > button {{
  min-width: {mh_search};
  min-height: {mh_search};
  padding: 0;
  margin: 0;
  border-radius: 999px;
  background: {icon_btn};
  color: {nav_fg};
  border: none;
  outline: none;
  box-shadow: none;
}}
button.lx-icon-btn:hover,
menubutton.lx-icon-btn:hover,
menubutton.lx-icon-btn > button:hover {{
  background: {hover};
  color: {p};
}}
button.lx-secondary {{
  background: transparent;
  border: 1px solid {border};
  color: {nav_fg};
  font-weight: {tab_weight};
  padding: 0 {pad_secondary_x};
  min-height: {mh_chip};
  font-size: {fs_nav};
  border-radius: 999px;
}}
button.lx-secondary:hover {{
  border-color: {p};
  color: {p};
  background: {hover};
}}
listview {{
  background: transparent;
}}
listview row {{
  padding: 0;
  border: none;
  background: transparent;
}}
/* Avoid relying on :selected — Adwaita forces accent_fg (white) on children
   and GTK CSS has no !important. Music lists use NoSelection; keep a soft
   tint here only if some other ListView still selects. */
listview row:selected,
listview row:selected:focus,
listview row:selected:hover {{
  background: transparent;
  color: {font};
}}
listview row:selected .lx-row {{
  background: {selected_bg};
  color: {font};
}}
listview row:selected .lx-row.active {{
  background: {row_active};
}}
listview row:selected .lx-row .lx-row-title {{
  color: {font};
  font-weight: {title_weight};
}}
listview row:selected .lx-row.active .lx-row-title {{
  color: {title_active_fg};
}}
listview row:selected .lx-row .lx-sub,
listview row:selected .lx-row .lx-row-dur {{
  color: {muted};
}}
listview row:selected .lx-row .lx-badge {{
  background: {badge_bg};
  color: {badge_fg};
}}
listview row:selected .lx-row button.lx-btn-download {{
  background: {pill_idle_bg};
  color: {pill_idle_fg};
  font-weight: {pill_weight};
  border-radius: 999px;
}}
listview row:selected .lx-row button.lx-btn-download:hover {{
  background: {p};
  color: {play_fg};
}}
listview row:selected .lx-row button.lx-row-fav {{
  background: transparent;
  color: #cbd5e1;
}}
listview row:selected .lx-row button.lx-row-fav.loved {{
  color: {heart_fg};
  background: #fee2e2;
}}
listview row:selected .lx-row button.lx-row-more,
listview row:selected .lx-row button.lx-btn-icon {{
  border-radius: 999px;
  background: {icon_btn};
  color: {nav_fg};
}}
listview row:selected .lx-row button.lx-btn-icon.active {{
  color: {heart_fg};
  background: #fee2e2;
}}
listview .lx-row {{
  margin: {row_margin};
}}
listview .lx-row-title {{
  font-size: {fs_title};
  font-weight: {title_weight};
}}
listview .lx-sub {{
  font-size: {fs_sub};
}}
scrollbar slider {{
  border-radius: 999px;
  min-width: 5px;
  min-height: 5px;
  background: {subtle};
}}
scrollbar slider:hover {{
  min-width: 7px;
  background: {p};
}}
progressbar > trough > progress {{ background-color: {p}; }}
scale > trough > highlight {{ background-color: {p}; }}
button.suggested-action {{
  background: {p};
  color: {play_fg};
  border: none;
  font-weight: {tab_active_weight};
  padding: 0 {pad_suggested_x};
  min-height: {mh_play_all};
  font-size: {fs_tab};
  border-radius: 999px;
}}
button.suggested-action:hover {{
  opacity: 0.92;
}}
popover {{
  padding: 0;
  background: transparent;
}}
popover contents {{
  background: {panel};
  border: 1px solid {border};
  border-radius: {r_lg};
  box-shadow: 0 4px 16px rgba(0, 0, 0, 0.14);
  padding: 6px;
}}
popover contents button {{
  border-radius: {r_sm};
}}
{spec}"#,
            spec = spec,
            family = family,
            p = p,
            font = font,
            app = app,
            chrome = chrome,
            sidebar = sidebar,
            main = main,
            border = border,
            divider = divider,
            panel = panel,
            muted = muted,
            subtle = subtle,
            nav_fg = nav_fg,
            section_fg = section_fg,
            chip_fg = chip_fg,
            chip_sel_bg = chip_sel_bg,
            chip_sel_fg = chip_sel_fg,
            chip_bar_bg = chip_bar_bg,
            search_bg = search_bg,
            icon_btn = icon_btn,
            badge_bg = badge_bg,
            badge_fg = badge_fg,
            tone_fg = tone_fg,
            pill_idle_bg = pill_idle_bg,
            pill_idle_fg = pill_idle_fg,
            pill_active_bg = pill_active_bg,
            pill_active_fg = pill_active_fg,
            pill_active_border = pill_active_border,
            row_active = row_active,
            nav_active = nav_active,
            nav_active_fg = nav_active_fg,
            title_active_fg = title_active_fg,
            badge_active_bg = badge_active_bg,
            badge_active_fg = badge_active_fg,
            row_cover_active_bg = row_cover_active_bg,
            lyric_bg = lyric_bg,
            lyric_fg = lyric_fg,
            selected_bg = selected_bg,
            focus_ring = focus_ring,
            hover = hover,
            row_cover_bg = row_cover_bg,
            play_fg = play_fg,
            heart_fg = heart_fg,
            progress_track = progress_track,
            dock_bg = dock_bg,
            dock_border = dock_border,
            dock_shadow = dock_shadow,
            page_bg = page_bg,
            thumb_border = thumb_border,
            header_rule = header_rule,
            sidebar_rule = sidebar_rule,
            main_rule = main_rule,
            fs_body = fs_body,
            fs_title = fs_title,
            fs_nav = fs_nav,
            fs_sub = fs_sub,
            fs_cap = fs_cap,
            fs_tab = fs_tab,
            fs_badge = fs_badge,
            fs_pill = fs_pill,
            fs_logo = fs_logo,
            fs_section = fs_section,
            fs_lyric = fs_lyric,
            fs_dock_title = fs_dock_title,
            fs_time = fs_time,
            fs_glyph = fs_glyph,
            fs_heading = fs_heading,
            r_sm = r_sm,
            r_md = r_md,
            r_lg = r_lg,
            r_nav = r_nav,
            r_chip = r_chip,
            r_chip_bar = r_chip_bar,
            r_row = r_row,
            r_cover = r_cover,
            r_badge = r_badge,
            r_dock = r_dock,
            r_play = r_play,
            r_lyric = r_lyric,
            r_progress = r_progress,
            mh_header = mh_header,
            w_sidebar = w_sidebar,
            pad_side = pad_side,
            mh_nav = mh_nav,
            pad_nav = pad_nav,
            gap_nav = gap_nav,
            w_search = w_search,
            mh_search = mh_search,
            pad_search = pad_search,
            r_search = r_search,
            mh_chip = mh_chip,
            mh_play_all = mh_play_all,
            pad_chip = pad_chip,
            chip_bar_pad = chip_bar_pad,
            pad_page = pad_page,
            mh_row = mh_row,
            pad_row = pad_row,
            row_margin = row_margin,
            sz_cover = sz_cover,
            sz_dock_cover = sz_dock_cover,
            r_dock_cover = r_dock_cover,
            mh_pill = mh_pill,
            pad_pill = pad_pill,
            sz_icon = sz_icon,
            mh_playbar = mh_playbar,
            dock_margin = dock_margin,
            dock_pad = dock_pad,
            sz_play = sz_play,
            sz_ctrl = sz_ctrl,
            mh_lyric = mh_lyric,
            progress_h = progress_h,
            thumb_w = thumb_w,
            thumb_h = thumb_h,
            r_thumb = r_thumb,
            pad_play_ctrl = pad_play_ctrl,
            progress_row_h = space(14.0),
            sz_ctrl_sm = sz_ctrl_sm,
            w_lyric_btn = w_lyric_btn,
            mh_lyric_btn = mh_lyric_btn,
            r_lyric_btn = r_lyric_btn,
            lyric_btn_bg = lyric_btn_bg,
            cover_dot = cover_dot,
            badge_h = badge_h,
            sub_weight_dock = sub_weight_dock,
            band_pad = band_pad,
            band_border = band_border,
            band_gap = band_gap,
            logo_weight = logo_weight,
            nav_weight = nav_weight,
            nav_active_weight = nav_active_weight,
            title_weight = title_weight,
            title_active_weight = title_active_weight,
            sub_weight = sub_weight,
            tab_weight = tab_weight,
            tab_active_weight = tab_active_weight,
            pill_weight = pill_weight,
            pill_active_weight = pill_active_weight,
            dock_title_weight = dock_title_weight,
            section_weight = section_weight,
            gap_xs = gap_xs,
            gap_sm = gap_sm,
            w_subnav = space(200.0),
            pad_subnav = format!("{} {}", space(10.0), space(8.0)),
            pad_subnav_btn = format!("{} {}", space(8.0), space(10.0)),
            mh_board = space(36.0),
            pad_board_row = format!("{} {}", space(8.0), space(10.0)),
            w_index = space(24.0),
            w_dur = space(48.0),
            mh_btn = space(30.0),
            pad_btn_x = space(10.0),
            mh_set_nav = space(32.0),
            mh_set_row = space(42.0),
            w_set_label = space(160.0),
            pad_setting = format!("{} {} {}", space(18.0), space(20.0), space(32.0)),
            pad_card = space(12.0),
            w_card = space(168.0),
            mh_toast = space(22.0),
            pad_secondary_x = space(14.0),
            pad_suggested_x = space(16.0),
            pad_lyric_x = space(18.0),
        )
    }
}

/// Layout spacing uses the same gentle growth curve as the font sizes, so the
/// ratio between chrome and text stays constant — the shell never inflates past
/// the mock-up proportions just because the user picked a larger font.
fn scaled_space(design_px: f32, font_size: i32) -> String {
    let scale = (font_size.clamp(14, 32) as f32) / DESIGN_FONT_PX;
    let factor = 0.85 + 0.15 * scale;
    format!("{:.0}px", (design_px * factor).round())
}

/// Effective multiplier applied to every design px at `font_size`.
pub fn type_scale(font_size: i32) -> f32 {
    (font_size.clamp(14, 26) as f32 / DESIGN_FONT_PX) * TYPE_BOOST
}

/// Largest `max_width_chars` that keeps a label inside `budget_px` at the current
/// type size — ~0.6 em per character for this face. Keeps fixed-width tiles from
/// growing (and dropping a grid column) when the type gets bigger.
pub fn char_cap(budget_px: f32, design_font_px: f32, font_size: i32) -> i32 {
    let char_px = 0.6 * design_font_px * type_scale(font_size);
    ((budget_px / char_px).round() as i32).max(4)
}

/// Rewrites every `font-size: <n>px` declaration in a hand-written spec layer so
/// its mock-up pixel sizes follow the user's font scale instead of pinning the
/// type back to the design size.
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
        // Preserve the whitespace between the property name and the value.
        let value_start = rest.len() - rest.trim_start().len();
        out.push_str(&rest[..value_start]);
        rest = &rest[value_start..];
        let digits: String = rest
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        let Some(value) = digits.parse::<f32>().ok() else {
            // No number after `font-size:` — copy one character so the outer
            // `while let Some(pos)` always advances (an empty value used to make
            // this loop spin forever and hang the UI thread).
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
        let scaled = (value * factor * 10.0).round() / 10.0;
        if (scaled.fract()).abs() < f32::EPSILON {
            out.push_str(&format!("{}px", scaled as i32));
        } else {
            out.push_str(&format!("{scaled:.1}px"));
        }
    }
    out.push_str(rest);
    out
}

/// Logo / page headings grow more gently than body text.
fn soft_px(design_px: f32, font_size: i32, boost: f32) -> String {
    let base = font_size.clamp(14, 32) as f32 / DESIGN_FONT_PX;
    // Headings and the wordmark grow a little slower than the rest.
    let factor = if base <= 1.0 {
        base
    } else {
        1.0 + (base - 1.0) * 0.6
    };
    format!("{:.1}px", design_px * factor * boost)
}

fn css_font_family(user: &str) -> String {
    let user = user.trim();
    // Prefer already-installed system UI fonts. Do not ship a second CJK family;
    // Noto/Source Han remain last-resort fallbacks for CJK coverage only.
    let system = if cfg!(target_os = "windows") {
        "\"Microsoft YaHei UI\", \"Microsoft YaHei\", \"Segoe UI\", sans-serif"
    } else if cfg!(target_os = "macos") {
        "\".AppleSystemUIFont\", \"PingFang SC\", \"Hiragino Sans GB\", sans-serif"
    } else {
        // Linux: let fontconfig pick the desktop default (`sans-serif`) first so we
        // share whatever CJK face other GTK apps already mapped.
        "sans-serif, \"Noto Sans CJK SC\", \"Source Han Sans SC\", \"WenQuanYi Micro Hei\""
    };
    if user.is_empty() {
        system.into()
    } else {
        let escaped = user.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{escaped}\", {system}")
    }
}

pub fn apply_from_settings(settings: &Settings) {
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
    let css = theme.css(settings.font_size, &settings.font);
    if let Ok(path) = std::env::var("LX_DUMP_CSS") {
        let _ = std::fs::write(&path, &css);
    }
    APP_CSS.with(|slot| {
        let mut guard = slot.borrow_mut();
        if let Some(provider) = guard.as_ref() {
            provider.load_from_string(&css);
            return;
        }
        let provider = CssProvider::new();
        provider.load_from_string(&css);
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_USER,
        );
        *guard = Some(provider);
    });
}

/// Pixel spec taken 1:1 from `themm-target/*.svg` (canvas 1200×800).
/// `@TOKEN@` placeholders are filled with the active theme's palette so the
/// geometry stays identical across themes.
const IOS_SPEC: &str = r#"
/* ================= mock-up spec layer (iOS family 1:1 from themm-target) ================= */

/* ---------- window chrome: 58px bar, traffic lights, pill search ---------- */
.lx-header {
  background: @HEADERBG@;
  border-bottom: 1px solid @BORDER@;
  min-height: 58px;
}
button.lx-dot {
  min-width: 12px; min-height: 12px;
  padding: 0; margin: 0;
  border: none; outline: none; border-radius: 999px;
  box-shadow: none;
  background: #cbd5e1;
}
button.lx-dot:hover { background: #94a3b8; }
button.lx-dot-red { background: #ff5f56; }
button.lx-dot-red:hover { background: #ff5f56; }
button.lx-dot-yellow { background: #ffbd2e; }
button.lx-dot-yellow:hover { background: #ffbd2e; }
button.lx-dot-green { background: #27c93f; }
button.lx-dot-green:hover { background: #27c93f; }
.lx-app-title {
  font-size: 16px;
  font-weight: 700;
  color: @FONT@;
  letter-spacing: -0.3px;
}
.lx-gtk-badge {
  background: @SOFT@;
  color: @P@;
  font-size: 10px;
  font-weight: 700;
  border-radius: 8.5px;
  padding: 1px 7px;
  min-height: 17px;
}
.lx-root,
.lx-body { background: @CANVAS@; }
.lx-main { background: @CANVAS@; }
.lx-search-capsule {
  background: @SEARCHBG@;
  border: 1px solid @BORDER@;
  border-radius: 18px;
  min-width: 480px;
  min-height: 36px;
  padding: 0;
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
  font-size: 13px;
  font-weight: 500;
  color: @FONT@;
}
entry.lx-search-field:focus,
entry.lx-search-field:focus-within {
  background: transparent;
  box-shadow: none;
  outline: none;
}
entry.lx-search-field > text > placeholder {
  color: #94a3b8;
  font-weight: 500;
}
button.lx-search-clear {
  min-width: 16px; min-height: 16px;
  padding: 0;
  margin: 0;
  border: none;
  outline: none;
  border-radius: 999px;
  background: #cbd5e1;
  color: #ffffff;
  box-shadow: none;
}
button.lx-search-clear:hover { background: #94a3b8; }
button.lx-icon-btn,
menubutton.lx-icon-btn,
menubutton.lx-icon-btn > button {
  min-width: 30px; min-height: 30px;
  padding: 0;
  margin: 0;
  border: none;
  outline: none;
  border-radius: 999px;
  background: @ICONBTN@;
  color: #64748b;
  box-shadow: none;
}
button.lx-icon-btn:hover,
menubutton.lx-icon-btn:hover,
menubutton.lx-icon-btn > button:hover { background: @SOFT@; color: @P@; }

/* ---------- sidebar: 200px, text rows, dot marker, count capsule ---------- */
.lx-sidebar {
  background: @SIDEBARBG@;
  min-width: 200px;
  padding: 24px 0 12px 0;
  border-right: 1px solid @BORDER@;
}
.lx-nav { padding: 0; }
.lx-sidebar-group-title {
  color: #94a3b8;
  font-size: 11px;
  font-weight: 600;
  letter-spacing: 0.5px;
  padding: 0 0 8px 24px;
  min-height: 0;
  text-transform: uppercase;
}
.lx-nav button {
  background: transparent;
  border: none;
  border-radius: 10px;
  min-height: 36px;
  padding: 0;
  margin: 0 12px 4px 12px;
  color: @NAVFG@;
  font-size: 13px;
  font-weight: 500;
  box-shadow: none;
}
.lx-nav button:hover { background: @SOFT@; color: @P@; }
.lx-nav button.active { background: @SOFT@; color: @P@; font-weight: 600; }
.lx-nav-dot {
  min-width: 6px; min-height: 6px;
  border-radius: 999px;
  background: @P@;
  padding: 0;
}
.lx-nav-badge {
  background: @ICONBTN@;
  color: #64748b;
  font-size: 11px;
  font-weight: 600;
  border-radius: 9px;
  min-width: 28px;
  min-height: 18px;
  padding: 0;
}
.lx-nav button.active .lx-nav-badge { background: @P@; color: #ffffff; }

/* ---------- content canvas ---------- */
.lx-content { background: transparent; padding: 0; }
.lx-page {
  background: transparent;
  padding: 22px 40px 120px 30px;
}
.lx-page-title {
  font-size: 22px;
  font-weight: 700;
  color: @FONT@;
  letter-spacing: -0.5px;
}
.lx-page-count {
  font-size: 13px;
  font-weight: 500;
  color: #94a3b8;
}
.lx-table-head {
  background: #f8fafc;
  border-radius: 8px;
  min-height: 32px;
  padding: 0;
}
.lx-col-head {
  font-size: 11px;
  font-weight: 600;
  color: #94a3b8;
}

/* ---------- song rows: 56px, 12px radius, fixed columns ---------- */
.lx-row {
  background: @CARD@;
  border: 1px solid transparent;
  border-radius: 12px;
  min-height: 56px;
  padding: 0 16px;
  margin-bottom: 6px;
}
.lx-row:hover {
  background: @CARD@;
  border-color: @BORDER@;
}
.lx-row.active {
  background: @SOFT@;
  border-color: @SOFTBORDER@;
}
.lx-row-index {
  font-size: 13px;
  font-weight: 600;
  color: #94a3b8;
  min-width: 28px;
}
.lx-row-cover {
  border-radius: 8px;
  min-width: 44px;
  min-height: 44px;
}
.lx-row-title {
  font-size: 14px;
  font-weight: 600;
  color: @FONT@;
}
.lx-row.active .lx-row-title { font-weight: 700; }
.lx-row-sub {
  font-size: 12px;
  font-weight: 400;
  color: #64748b;
}
.lx-row-dur {
  font-size: 13px;
  color: #64748b;
  font-variant-numeric: tabular-nums;
}
.lx-row-artist {
  font-size: 13px;
  font-weight: 500;
  color: @FONT@;
}
.lx-row-album {
  font-size: 13px;
  color: #64748b;
}
.lx-eq-bar {
  background: @P@;
  border-radius: 2px;
  min-width: 3px;
}
.lx-sq-badge {
  background: #fee2e2;
  color: #ef4444;
  font-size: 9px;
  font-weight: 700;
  border-radius: 3px;
  padding: 1px 5px;
  min-height: 15px;
}
.lx-hq-badge {
  background: #e0f2fe;
  color: #0284c7;
  font-size: 9px;
  font-weight: 700;
  border-radius: 3px;
  padding: 1px 5px;
  min-height: 15px;
}
button.lx-btn-download {
  /* ~44px label/icon + 14px pad each side ≈ 72px outer, height matches fav (28). */
  min-width: 44px;
  min-height: 28px;
  padding: 0 14px;
  border: none;
  border-radius: 999px;
  background: @SOFT@;
  color: @P@;
  font-size: 12px;
  font-weight: 600;
  box-shadow: none;
}
button.lx-btn-download:hover {
  background-image: linear-gradient(to bottom right, #34c759, #28a745);
  color: #ffffff;
}
.lx-row.active button.lx-btn-download,
button.lx-btn-download.done {
  background-image: linear-gradient(to bottom right, #34c759, #28a745);
  color: #ffffff;
}
button.lx-row-more,
menubutton.lx-row-more,
menubutton.lx-row-more > button {
  min-width: 30px;
  min-height: 30px;
  padding: 0;
  margin: 0;
  border: none;
  outline: none;
  border-radius: 999px;
  background: @ICONBTN@;
  color: #94a3b8;
  box-shadow: none;
}
button.lx-row-more:hover,
menubutton.lx-row-more:hover,
menubutton.lx-row-more > button:hover {
  background: @SOFT@;
  color: @P@;
}
/* Per-row 收藏: same circle as the overflow button. */
button.lx-row-fav {
  min-width: 30px;
  min-height: 30px;
  padding: 0;
  margin: 0;
  border: none;
  outline: none;
  border-radius: 999px;
  background: transparent;
  color: #cbd5e1;
  box-shadow: none;
}
button.lx-row-fav:hover { background: #fee2e2; color: #ef4444; }
button.lx-row-fav.loved { color: #ef4444; background: #fee2e2; }
/* Glyph from the label («♡» / «♥») — keep weight with the 28px hit target. */
button.lx-row-fav > label { font-size: 15px; line-height: 1; }

/* ---------- shared pills / segments / chips ---------- */
button.lx-pill-primary {
  background-image: linear-gradient(to bottom right, #34c759, #28a745);
  color: #ffffff;
  border: none;
  border-radius: 999px;
  font-size: 13px;
  font-weight: 700;
  padding: 0 20px;
  min-height: 38px;
  box-shadow: none;
}
button.lx-pill-primary:hover {
  background-image: linear-gradient(to bottom right, #2fbe52, #228b3b);
}
button.lx-pill-soft {
  background: @SOFT@;
  color: @P@;
  border: 1px solid @SOFTBORDER@;
  border-radius: 999px;
  font-size: 13px;
  font-weight: 700;
  padding: 0 20px;
  min-height: 38px;
  box-shadow: none;
}
button.lx-pill-soft:hover {
  background: @P@;
  color: #ffffff;
  border-color: @P@;
}
button.lx-pill-white {
  background: @CARD@;
  color: #334155;
  border: 1px solid @BORDER@;
  border-radius: 999px;
  font-size: 13px;
  font-weight: 600;
  padding: 0 18px;
  min-height: 38px;
  box-shadow: none;
}
button.lx-pill-white:hover { border-color: @P@; color: @P@; }
.lx-segmented {
  background: #e2e8f0;
  border-radius: 16px;
  padding: 2px;
  min-height: 32px;
}
.lx-segmented button {
  background: transparent;
  border: none;
  border-radius: 14px;
  color: #64748b;
  font-size: 12px;
  font-weight: 500;
  padding: 0 18px;
  min-height: 28px;
  box-shadow: none;
}
.lx-segmented button.active {
  background: #ffffff;
  color: @FONT@;
  font-weight: 600;
  box-shadow: 0 2px 6px rgba(15, 23, 42, 0.06);
}
.lx-segmented menubutton button { padding: 0 10px; color: @MUTED@; }
button.lx-menu-item {
  background: transparent;
  border: none;
  border-radius: 8px;
  padding: 6px 14px;
  font-size: 12px;
  color: @NAVFG@;
  box-shadow: none;
}
button.lx-menu-item:hover { background: @SOFT@; color: @P@; }

/* Pagination */
.lx-pager button {
  min-width: 36px;
  min-height: 32px;
  padding: 0;
  border-radius: 8px;
  background: @CARD@;
  border: 1px solid @BORDER@;
  color: @NAVFG@;
  font-size: 12px;
  font-weight: 600;
  box-shadow: none;
}
.lx-pager button:hover { background: @SOFT@; color: @P@; border-color: @SOFTBORDER@; }
.lx-pager button.active { background: @P@; border-color: @P@; color: #ffffff; }
.lx-pager button:disabled { opacity: 0.45; }

/* Category Chips */
button.lx-chip {
  background: @CARD@;
  border: 1px solid @BORDER@;
  border-radius: 999px;
  color: #475569;
  font-size: 12px;
  font-weight: 500;
  padding: 0 16px;
  min-height: 32px;
  box-shadow: none;
}
button.lx-chip:hover { border-color: @P@; color: @P@; }
button.lx-chip.active {
  background: @P@;
  border-color: @P@;
  color: #ffffff;
  font-weight: 600;
}
.lx-card {
  background: @CARD@;
  border: 1px solid @BORDER@;
  border-radius: 16px;
  box-shadow: 0 4px 12px rgba(15, 23, 42, 0.04);
}
.lx-banner {
  min-height: 120px;
  border-radius: 20px;
  background-image: linear-gradient(135deg, #ecfdf5 0%, #d1fae5 100%);
  border: 1px solid #bbf7d0;
  padding: 24px 32px;
}

/* ---------- 我喜欢 / 我的媒体库 / 排行榜 ---------- */
.lx-list-page { padding: 12px 40px 120px 0; }
.lx-playlist-card {
  background: @CARD@;
  border: 1px solid @BORDER@;
  border-radius: 16px;
  padding: 8px;
}
.lx-card-title {
  font-size: 12px;
  font-weight: 700;
  color: @SUBTLE@;
  padding: 8px 12px;
}
button.lx-playlist-item {
  background: transparent;
  border: none;
  border-radius: 10px;
  min-height: 40px;
  padding: 0 12px;
  margin: 0 4px 2px 4px;
  color: @NAVFG@;
  font-size: 13px;
  font-weight: 500;
  box-shadow: none;
}
button.lx-playlist-item:hover { background: @SOFT@; color: @P@; }
button.lx-playlist-item.active { background: @SOFT@; color: @P@; font-weight: 600; }
button.lx-playlist-new {
  background: transparent;
  border: 1px dashed @P@;
  border-radius: 10px;
  color: @P@;
  font-size: 12px;
  font-weight: 600;
  min-height: 36px;
  margin: 8px 4px;
  box-shadow: none;
}
button.lx-playlist-new:hover { background: @SOFT@; }
.lx-list-title {
  font-size: 24px;
  font-weight: 800;
  color: @FONT@;
}
.lx-row-heart {
  font-size: 16px;
  color: #ef4444;
}
.lx-board-rail {
  min-width: 180px;
  border-radius: 16px;
  background: @CARD@;
  border: 1px solid @BORDER@;
  padding: 12px;
}
button.lx-board-item {
  background: transparent;
  border: none;
  border-radius: 10px;
  min-height: 38px;
  padding: 0 10px;
  color: @NAVFG@;
  font-size: 13px;
  font-weight: 500;
  box-shadow: none;
}
button.lx-board-item:hover { background: @SOFT@; color: @P@; }
button.lx-board-item.active { background: @SOFT@; color: @P@; font-weight: 600; }
.lx-board-badge {
  min-width: 22px;
  min-height: 22px;
  padding: 0;
  border-radius: 6px;
  font-size: 11px;
  font-weight: 700;
  color: #ffffff;
}
.lx-board-badge.badge-red { background: #ef4444; }
.lx-board-badge.badge-blue { background: #3b82f6; }
.lx-board-badge.badge-orange { background: #f97316; }
.lx-board-badge.badge-pink { background: #ec4899; }
.lx-board-badge.badge-purple { background: #8b5cf6; }
button.lx-card-menu,
menubutton.lx-card-menu,
menubutton.lx-card-menu > button {
  background: transparent;
  border: none;
  outline: none;
  border-radius: 8px;
  min-width: 30px;
  min-height: 30px;
  padding: 0;
  margin: 0;
  color: @SUBTLE@;
  box-shadow: none;
}
.lx-rank {
  font-size: 14px;
  font-weight: 700;
  color: @SUBTLE@;
}
.lx-rank-gold { color: #fbbf24; font-size: 24px; font-weight: 900; }
.lx-rank-silver { color: #94a3b8; font-size: 24px; font-weight: 900; }
.lx-rank-bronze { color: #f97316; font-size: 24px; font-weight: 900; }

/* ---------- download manager & storage card ---------- */
.lx-storage-card {
  min-height: 64px;
  border-radius: 16px;
  background: @CARD@;
  border: 1px solid @BORDER@;
  padding: 14px 20px;
  margin-bottom: 16px;
}
.lx-status {
  font-size: 11px;
  font-weight: 600;
  border-radius: 8px;
  padding: 2px 8px;
}
.lx-status.running { background: #e8f5e9; color: @P@; }
.lx-status.done { background: #f1f5f9; color: #64748b; }
.lx-status.error { background: #fee2e2; color: #ef4444; }
.lx-status.paused { background: #fef3c7; color: #d97706; }
button.lx-btn-play-pill {
  background: #e8f5e9;
  color: @P@;
  border: none;
  border-radius: 16px;
  font-size: 12px;
  font-weight: 600;
  padding: 0 14px;
  min-height: 32px;
  box-shadow: none;
}
button.lx-btn-play-pill:hover { background: @P@; color: #ffffff; }

/* ---------- settings inset grouped cards & toggles ---------- */
.lx-setting-card {
  background: @CARD@;
  border: 1px solid @BORDER@;
  border-radius: 16px;
  padding: 20px;
  margin-bottom: 16px;
  box-shadow: 0 2px 8px rgba(15, 23, 42, 0.03);
}
.lx-setting-theme {
  min-width: 128px;
  min-height: 40px;
  border-radius: 12px;
  border: 1px solid @BORDER@;
  background: #f8fafc;
  font-size: 13px;
  font-weight: 600;
  color: @NAVFG@;
  padding: 0 12px;
}
.lx-setting-theme:hover { border-color: @P@; }
.lx-setting-theme.active {
  border: 2px solid @P@;
  background: @SOFT@;
  color: @P@;
  font-weight: 700;
}
switch {
  border-radius: 14px;
  min-width: 50px;
  min-height: 28px;
  background: #e2e8f0;
  border: none;
  box-shadow: none;
}
switch:checked {
  background: #34c759;
}
switch slider {
  border-radius: 999px;
  min-width: 24px;
  min-height: 24px;
  margin: 2px;
  background: #ffffff;
  box-shadow: 0 2px 4px rgba(15, 23, 42, 0.15);
}
scale trough {
  min-height: 6px;
  border-radius: 999px;
  background: #e2e8f0;
}
scale highlight {
  border-radius: 999px;
  background: @P@;
}
scale slider {
  min-width: 18px;
  min-height: 18px;
  border-radius: 999px;
  background: #ffffff;
  border: 2px solid @P@;
  box-shadow: 0 2px 6px rgba(15, 23, 42, 0.12);
}

/* ---------- docked player bar: full width of the content column ---------- */
.lx-dock,
.lx-playbar {
  background: @CARD@;
  border: none;
  border-top: 1px solid @BORDER@;
  border-radius: 0;
  box-shadow: none;
  padding: 0;
  min-height: 84px;
}
.lx-dock-cover { border-radius: 10px; min-width: 52px; min-height: 52px; }
.lx-dock-title {
  font-size: 15px;
  font-weight: 700;
  color: @FONT@;
}
.lx-dock-sub {
  font-size: 12px;
  font-weight: 400;
  color: #64748b;
}
.lx-dock-lyric {
  color: @P@;
  font-size: 13px;
  font-weight: 600;
  padding: 0;
}
button.lx-dock-ctrl {
  min-width: 36px;
  min-height: 36px;
  padding: 0;
  border: none;
  border-radius: 999px;
  background: #f8fafc;
  color: #334155;
  box-shadow: none;
}
button.lx-dock-ctrl:hover { background: @SOFT@; color: @P@; }
/* Docked 收藏: hollow heart by default, red once collected. */
button.lx-dock-fav {
  font-size: 18px;
  font-weight: 600;
  line-height: 1;
  color: #94a3b8;
  padding: 0;
  margin: 0;
  border: none;
  outline: none;
  box-shadow: none;
  /* Stay at/above Adwaita's effective 30px floor once padding is cleared. */
  min-width: 30px;
  min-height: 30px;
}
button.lx-dock-fav:hover { color: #ef4444; }
button.lx-dock-fav.loved { color: #ef4444; }
/* MenuButton wraps a real button node; flatten it so every dock control matches. */
menubutton.lx-dock-ctrl {
  min-width: 32px;
  min-height: 32px;
  padding: 0;
  border: none;
  border-radius: 999px;
  background: #f8fafc;
}
menubutton.lx-dock-ctrl > button {
  min-width: 0;
  min-height: 0;
  padding: 0;
  border: none;
  border-radius: 999px;
  background: transparent;
  box-shadow: none;
  color: #334155;
}
menubutton.lx-dock-ctrl > button:hover { background: transparent; color: @P@; }
menubutton.lx-dock-ctrl > button > image { -gtk-icon-size: 18px; }
button.lx-dock-play {
  min-width: 52px;
  min-height: 52px;
  padding: 0;
  border: none;
  border-radius: 999px;
  background-image: linear-gradient(to bottom right, #34c759, #28a745);
  color: #ffffff;
  box-shadow: 0 4px 10px rgba(40, 167, 69, 0.3);
}
button.lx-dock-play:hover {
  background-image: linear-gradient(to bottom right, #2fbe52, #228b3b);
}
button.lx-dock-ctrl.lx-dock-ctrl-sm {
  min-width: 32px;
  min-height: 32px;
}
button.lx-dock-play > image { -gtk-icon-size: 22px; }
button.lx-dock-ctrl > image { -gtk-icon-size: 18px; }
.lx-dock-time {
  font-size: 12px;
  font-weight: 600;
  color: @FONT@;
  font-variant-numeric: tabular-nums;
}
.lx-dock-time-sub {
  font-size: 12px;
  font-weight: 500;
  color: #94a3b8;
  font-variant-numeric: tabular-nums;
}
scale.lx-dock-progress trough {
  min-height: 5px;
  border-radius: 999px;
  background: #e2e8f0;
}
scale.lx-dock-progress highlight {
  border-radius: 999px;
  background: @P@;
}
scale.lx-dock-progress slider {
  min-width: 14px;
  min-height: 14px;
  border-radius: 999px;
  background: #ffffff;
  border: 2px solid @P@;
  box-shadow: 0 2px 4px rgba(15, 23, 42, 0.1);
}
.lx-toast {
  color: #64748b;
  font-size: 12px;
  padding: 0;
  min-height: 0;
  background: transparent;
  border: none;
}

/* ============ mock-up alignment overrides (kept last so they win) ============ */
.lx-dock,
.lx-playbar {
  background: @CARD@;
  border: none;
  border-top: 1px solid @BORDER@;
  border-radius: 0;
  box-shadow: none;
  padding: 0;
  min-height: 84px;
  min-width: 0;
}
.lx-page { padding: 22px 40px 20px 30px; }
.lx-list-page { padding: 12px 40px 20px 0; }
.lx-table-head { padding: 0; }
button.lx-btn-download {
  min-width: 44px;
  min-height: 30px;
  padding: 0 14px;
  border: none;
  outline: none;
  box-shadow: none;
}
.lx-row-actions button.lx-row-fav,
.lx-row-actions button.lx-row-more,
.lx-row-actions menubutton.lx-row-more,
.lx-row-actions menubutton.lx-row-more > button {
  min-width: 30px;
  min-height: 30px;
  padding: 0;
  margin: 0;
  border: none;
  outline: none;
  box-shadow: none;
}

/* songlist tiles (界面 02) */
.lx-card-tile {
  background: @CARD@;
  border: 1px solid @BORDER@;
  border-radius: 12px;
  padding: 0;
}
.lx-card-tile:hover { border-color: @P@; }
.lx-tile-footer { padding: 10px 12px 12px 12px; min-height: 50px; }
.lx-tile-title { font-size: 13px; font-weight: 700; color: @FONT@; }
.lx-tile-sub { font-size: 11px; color: @SUBTLE@; }
.lx-tile-badge {
  background: rgba(15, 23, 42, 0.55);
  color: #ffffff;
  font-size: 10px;
  font-weight: 700;
  border-radius: 8px;
  padding: 2px 7px;
}
.lx-banner {
  background: #e8f5e9;
  background-image: none;
  border: 1px solid #bbf7d0;
  border-radius: 16px;
  padding: 22px 24px;
  min-height: 96px;
  margin-top: 14px;
}
.lx-banner-kicker { font-size: 11px; font-weight: 700; color: @P@; }
.lx-banner-title { font-size: 22px; font-weight: 800; color: @FONT@; }
.lx-banner-sub { font-size: 12px; color: @MUTED@; }
.lx-section-title { font-size: 15px; font-weight: 700; color: @FONT@; }

/* leaderboard card (界面 04) */
.lx-board-badge {
  min-width: 22px;
  min-height: 22px;
  border-radius: 6px;
  font-size: 11px;
  font-weight: 700;
  color: #ffffff;
  padding: 0 4px;
}
.lx-board-badge.badge-red { background: #ef4444; }
.lx-board-badge.badge-blue { background: #3b82f6; }
.lx-board-badge.badge-orange { background: #f97316; }
.lx-board-badge.badge-pink { background: #ec4899; }
.lx-board-badge.badge-purple { background: #8b5cf6; }
button.lx-card-menu,
menubutton.lx-card-menu,
menubutton.lx-card-menu > button {
  background: transparent;
  border: none;
  outline: none;
  border-radius: 8px;
  min-width: 30px;
  min-height: 30px;
  padding: 0;
  margin: 0;
  color: @SUBTLE@;
  box-shadow: none;
}
.lx-row-heart { font-size: 14px; color: #ef4444; }
.lx-rank { font-size: 20px; font-weight: 800; color: @SUBTLE@; }
.lx-rank-gold { color: #f59e0b; }
.lx-rank-silver { color: #94a3b8; }
.lx-rank-bronze { color: #d97706; }

/* download page (界面 06) */
.lx-status {
  font-size: 11px;
  font-weight: 600;
  border-radius: 8px;
  padding: 2px 8px;
}
.lx-status.running { background: #e8f5e9; color: @P@; }
.lx-status.done { background: #f1f5f9; color: #64748b; }
.lx-status.error { background: #fee2e2; color: #ef4444; }
.lx-status.paused { background: #fef3c7; color: #d97706; }
button.lx-btn-play-pill {
  background: #e8f5e9;
  color: @P@;
  border: none;
  border-radius: 16px;
  font-size: 12px;
  font-weight: 600;
  padding: 0;
  min-height: 32px;
  box-shadow: none;
}
button.lx-btn-play-pill:hover { background: @P@; color: #ffffff; }

/* pager + platform menu */
.lx-pager button {
  min-width: 36px;
  min-height: 32px;
  padding: 0;
  border-radius: 8px;
  background: @CARD@;
  border: 1px solid @BORDER@;
  color: @NAVFG@;
  font-size: 12px;
  font-weight: 600;
  box-shadow: none;
}
.lx-pager button:hover { background: @SOFT@; color: @P@; }
.lx-pager button.active { background: @P@; border-color: @P@; color: #ffffff; }
.lx-pager button:disabled { opacity: 0.45; }
button.lx-menu-item {
  background: transparent;
  border: none;
  border-radius: 8px;
  padding: 6px 14px;
  font-size: 12px;
  color: @NAVFG@;
  box-shadow: none;
}
button.lx-menu-item:hover { background: @SOFT@; color: @P@; }
"#;

const THEMES: [Theme; 10] = [
    Theme { id: "ios_alpine_light", name: "苍岭绿 (浅色)", is_dark: false, primary: (40, 167, 69), font: (28, 28, 30), family: Family::Ios },
    Theme { id: "ios_alpine_dark", name: "苍岭绿 (深色)", is_dark: true, primary: (48, 209, 88), font: (245, 245, 247), family: Family::Ios },
    Theme { id: "android_m3e_light", name: "草木绿 (浅色)", is_dark: false, primary: (16, 185, 129), font: (24, 28, 25), family: Family::Android },
    Theme { id: "android_m3e_dark", name: "曜石绿 (深色)", is_dark: true, primary: (128, 241, 176), font: (240, 241, 245), family: Family::Android },
    Theme { id: "blue", name: "晴空湛蓝", is_dark: false, primary: (0, 122, 255), font: (28, 28, 30), family: Family::Ios },
    Theme { id: "orange", name: "暮色落日", is_dark: false, primary: (245, 158, 11), font: (31, 31, 36), family: Family::Ios },
    Theme { id: "purple", name: "星河鸢尾", is_dark: false, primary: (139, 92, 246), font: (28, 28, 32), family: Family::Ios },
    Theme { id: "pink", name: "浅樱珊瑚", is_dark: false, primary: (244, 63, 94), font: (30, 27, 29), family: Family::Ios },
    Theme { id: "canghai", name: "沧海碧澜", is_dark: false, primary: (13, 148, 136), font: (25, 33, 33), family: Family::Ios },
    Theme { id: "ink_night", name: "墨夜金粟 (深色)", is_dark: true, primary: (245, 158, 11), font: (245, 245, 247), family: Family::Ios },
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    /// Every theme must produce a stylesheet GTK can parse — a stray placeholder
    /// or missing brace would silently drop the whole provider at runtime.
    #[test]
    fn every_theme_css_parses() {
        // CssProvider requires an initialized GTK; headless CI just skips the parse.
        let parsed = gtk::init().is_ok() || gtk::is_initialized();
        eprintln!("gtk initialized: {parsed}");
        let errors: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        for theme in Theme::all() {
            for font_size in [16, 22] {
                let css = theme.css(font_size, "");
                assert!(
                    css.len() > 4000,
                    "{} @{}px produced suspiciously short css",
                    theme.id,
                    font_size
                );
                assert!(!css.contains("{{") && !css.contains("}}"), "{}: braces not escaped", theme.id);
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
        assert!(errors.is_empty(), "css parse errors:\n{}", errors.join("\n"));
    }
}
