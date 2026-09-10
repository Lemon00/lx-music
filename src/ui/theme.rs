use crate::core::settings::Settings;
use gtk::CssProvider;
use std::cell::RefCell;

thread_local! {
    static APP_CSS: RefCell<Option<CssProvider>> = RefCell::new(None);
}

/// Design reference size. UI spacing was authored around this value.
const DESIGN_FONT_PX: f32 = 16.0;

#[derive(Debug, Clone)]
pub struct Theme {
    pub id: &'static str,
    pub name: &'static str,
    pub is_dark: bool,
    pub primary: (u8, u8, u8),
    pub font: (u8, u8, u8),
    pub main_bg: (u8, u8, u8, u8),
    pub badge_secondary: &'static str,
    pub badge_tertiary: &'static str,
}

impl Theme {
    pub fn all() -> &'static [Theme] {
        &THEMES
    }

    pub fn by_id(id: &str) -> &'static Theme {
        THEMES.iter().find(|t| t.id == id).unwrap_or(&THEMES[0])
    }

    pub fn primary_hex(&self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.primary.0, self.primary.1, self.primary.2)
    }

    pub fn font_hex(&self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.font.0, self.font.1, self.font.2)
    }

    pub fn app_bg_hex(&self) -> String {
        let (r, g, b) = if self.is_dark {
            (18, 18, 20)
        } else {
            lighten(self.primary, 0.94)
        };
        format!("#{:02x}{:02x}{:02x}", r, g, b)
    }

    pub fn main_bg_css(&self) -> String {
        if self.is_dark {
            "rgba(24,24,26,0.98)".into()
        } else {
            format!(
                "rgba({},{},{},{:.2})",
                self.main_bg.0,
                self.main_bg.1,
                self.main_bg.2,
                self.main_bg.3 as f32 / 255.0
            )
        }
    }

    pub fn primary_light(&self, amount: f32) -> String {
        let (r, g, b) = lighten(self.primary, amount);
        format!("#{:02x}{:02x}{:02x}", r, g, b)
    }

    pub fn hover(&self) -> String {
        if self.is_dark {
            "rgba(255,255,255,0.08)".into()
        } else {
            self.primary_light(0.92)
        }
    }

    pub fn css(&self, font_size: i32, font_family: &str) -> String {
        let p = self.primary_hex();
        let font = self.font_hex();
        let app = self.app_bg_hex();
        let main = self.main_bg_css();
        let hover = self.hover();
        let sidebar = if self.is_dark { "#141416" } else { "#f8faf9" };
        let playbar = if self.is_dark { "#1a1a1c" } else { "#ffffff" };
        let panel = if self.is_dark { "#222224" } else { "#ffffff" };
        let border = if self.is_dark { "rgba(255,255,255,0.08)" } else { "rgba(0,0,0,0.07)" };
        let muted = if self.is_dark { "#a8a8ad" } else { "#6b7280" };
        let subtle = if self.is_dark { "#6b6b70" } else { "#9ca3af" };
        let badge2 = self.badge_secondary;
        let badge3 = self.badge_tertiary;
        let family = css_font_family(font_family);
        let size = font_size.clamp(14, 32);
        // Content text tracks the chosen size 1:1 so 20/22 feels readable without
        // cranking the slider into layout-breaking territory.
        let fs = |ratio: f32| format!("{:.1}px", size as f32 * ratio);
        let space = |design: f32| scaled_space(design, size);
        let fs_body = fs(1.0);
        let fs_title = fs(1.0);
        let fs_nav = fs(0.95);
        let fs_sub = fs(0.85);
        let fs_cap = fs(0.78);
        let fs_tab = fs(0.88);
        let fs_heading = soft_px(22.0, size);
        let focus_ring = format!(
            "rgba({},{},{},0.16)",
            self.primary.0, self.primary.1, self.primary.2
        );
        let selected_bg = if self.is_dark {
            format!(
                "rgba({},{},{},0.14)",
                self.primary.0, self.primary.1, self.primary.2
            )
        } else {
            format!(
                "rgba({},{},{},0.09)",
                self.primary.0, self.primary.1, self.primary.2
            )
        };
        let active_bg = if self.is_dark {
            format!(
                "rgba({},{},{},0.22)",
                self.primary.0, self.primary.1, self.primary.2
            )
        } else {
            format!(
                "rgba({},{},{},0.14)",
                self.primary.0, self.primary.1, self.primary.2
            )
        };
        // Three radius tokens — Adwaita-like, no mixed kits.
        let r_sm = space(8.0);
        let r_md = space(12.0);
        let r_lg = space(16.0);
        let gap_xs = space(4.0);
        let gap_sm = space(8.0);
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
  background: {main};
  border-bottom: 1px solid {border};
  box-shadow: none;
  min-height: {mh_header};
}}
headerbar .title {{
  font-weight: 500;
  font-size: {fs_nav};
  color: {font};
}}
.lx-header-title {{
  font-weight: 500;
  font-size: {fs_nav};
  color: {font};
  letter-spacing: 0.2px;
}}
.lx-root {{ background: {app}; }}
.lx-body {{
  background: {app};
}}
.lx-main {{
  background: {main};
}}
.lx-sidebar {{
  background: {sidebar};
  min-width: {w_sidebar};
  padding: {pad_side};
  border-right: 1px solid {border};
}}
.lx-nav {{
  padding-top: {gap_sm};
}}
.lx-nav button {{
  background: transparent;
  border: none;
  border-radius: {r_md};
  color: {font};
  min-height: {mh_nav};
  padding: 0 {pad_nav_x};
  margin: {gap_nav} 0;
  font-size: {fs_nav};
  font-weight: 500;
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
  background: {active_bg};
  color: {p};
  font-weight: 500;
  box-shadow: inset 3px 0 0 {p};
}}
.lx-toolbar {{
  padding: {pad_toolbar};
  background: {main};
  border-bottom: 1px solid {border};
}}
.lx-search {{
  min-width: {w_search};
  min-height: {mh_search};
  padding: 0 {pad_search_x};
  border-radius: {r_lg};
  background: {panel};
  border: 1px solid {border};
  box-shadow: none;
  font-size: {fs_body};
}}
.lx-search:focus-within {{
  border-color: {p};
  box-shadow: 0 0 0 2px {focus_ring};
}}
.lx-content {{
  background: transparent;
  padding: 0;
}}
.lx-page {{
  padding: {pad_page};
  background: {main};
}}
.lx-chip-bar {{
  padding: 0 0 {gap_xs};
}}
.lx-chip-bar + .lx-chip-bar {{
  padding-top: {gap_xs};
}}
.lx-tab {{
  min-height: {mh_tab};
  padding: 0 {pad_tab_x};
  margin-right: {gap_xs};
  border-radius: {r_sm};
  border: 1px solid {border};
  background: {panel};
  color: {muted};
  font-size: {fs_tab};
  font-weight: 500;
}}
.lx-tab:hover {{
  border-color: {p};
  color: {p};
}}
.lx-tab:checked {{
  background: {active_bg};
  border-color: {p};
  color: {p};
  font-weight: 500;
}}
.lx-section-title {{
  color: {muted};
  font-size: {fs_sub};
  font-weight: 500;
  margin: {gap_xs} 0 {gap_xs};
}}
.lx-status {{
  color: {muted};
  font-size: {fs_sub};
  padding: {gap_sm} {gap_xs} {gap_sm};
  min-height: {mh_toast};
}}
.lx-playbar {{
  background: {playbar};
  padding: 0;
  min-height: {mh_playbar};
  border-top: 1px solid {border};
  box-shadow: none;
}}
.lx-playbar > scale.lx-progress {{
  margin: 0;
  padding: 0 {pad_play_x};
}}
.lx-progress-row {{
  padding: 0 {pad_play_x};
}}
.lx-time {{
  color: {muted};
  font-size: {fs_cap};
  font-variant-numeric: tabular-nums;
  min-width: 3.2em;
}}
.lx-volume {{
  min-height: 120px;
  min-width: 28px;
  padding: 4px 0;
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
  border-radius: {r_sm};
  padding: {pad_subnav_btn};
  color: {font};
  font-size: {fs_nav};
  min-height: {mh_nav};
}}
.lx-subnav button:hover,
.lx-list button:hover {{
  background: {hover};
}}
.lx-subnav button.active,
.lx-list button.active {{
  background: {active_bg};
  color: {p};
  font-weight: 500;
  box-shadow: inset 3px 0 0 {p};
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
  border-radius: {r_sm};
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
  border-radius: {r_sm};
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
  background: {active_bg};
}}
.lx-board-index {{
  color: {muted};
  font-size: {fs_cap};
  font-weight: 500;
  min-width: {w_index};
}}
.lx-board-row.active .lx-board-index,
.lx-board-row.active .lx-board-name {{
  color: {p};
  font-weight: 500;
}}
.lx-board-name {{
  color: {font};
  font-size: {fs_nav};
}}
.lx-cover {{
  min-width: {sz_cover};
  min-height: {sz_cover};
  border-radius: {r_md};
  border: 1px solid {border};
  background: {active_bg};
}}
.lx-title {{
  font-weight: 500;
  font-size: {fs_title};
  color: {font};
}}
.lx-sub {{
  color: {muted};
  font-size: {fs_sub};
  font-weight: 400;
  letter-spacing: 0.2px;
}}
.lx-playbar-lyric {{
  color: {p};
  font-size: {fs_title};
  font-weight: 500;
  min-width: 80px;
  padding-left: 8px;
  padding-right: 8px;
}}
.lx-play-main {{
  min-width: {sz_play};
  min-height: {sz_play};
  border-radius: {r_md};
  background: {p};
  color: white;
  padding: 0;
}}
.lx-play-main:hover {{
  background: {p};
}}
.lx-play-ctrl {{
  min-width: {sz_ctrl};
  min-height: {sz_ctrl};
  border-radius: {r_md};
  background: transparent;
}}
.lx-play-ctrl:hover {{
  background: {hover};
}}
.lx-progress {{
  min-height: 4px;
}}
.lx-progress scale trough {{
  min-height: 4px;
  border-radius: {r_sm};
  background: {border};
}}
.lx-progress scale highlight {{
  background: {p};
  border-radius: {r_sm};
}}
.lx-progress scale slider {{
  min-width: 12px;
  min-height: 12px;
  border-radius: {r_sm};
  background: {p};
  border: 2px solid {panel};
  box-shadow: none;
}}
.lx-row {{
  min-height: {mh_row};
  padding: {pad_row};
  margin: 1px 0;
  border-radius: {r_md};
  border: 1px solid transparent;
}}
/* Alternating rows. Deliberately a single class so `:hover` and `.active`
   (two classes) still win over it. */
.lx-row-alt {{
  background: {border};
}}
.lx-row:hover {{
  background: {hover};
  border-color: {border};
}}
.lx-row.active {{
  background: {active_bg};
  border-color: {p};
  box-shadow: inset 3px 0 0 {p};
}}
.lx-row.active .lx-row-title {{
  color: {p};
  font-weight: 500;
}}
.lx-row.active .lx-sub,
.lx-row.active .lx-row-index,
.lx-row.active .lx-row-dur {{
  color: {muted};
}}
.lx-row-index {{
  color: {subtle};
  font-size: {fs_cap};
  min-width: {w_row_index};
  /* Tabular figures: digits keep equal width so the column does not jitter. */
  font-variant-numeric: tabular-nums;
}}
.lx-row-title {{
  font-weight: 500;
  font-size: {fs_title};
  color: {font};
}}
.lx-row-dur {{
  color: {subtle};
  font-size: {fs_cap};
  min-width: {w_dur};
  font-variant-numeric: tabular-nums;
}}
.lx-row-actions button,
.lx-row > button {{
  min-height: {mh_btn};
  /* Don't force a wide min-width — at large font sizes four buttons
     overflow the row and the trailing 下载/移除 get clipped away. */
  min-width: 0;
  padding: 0 {pad_btn_x};
  font-size: {fs_sub};
  font-weight: 500;
  border-radius: {r_sm};
  background: transparent;
  border: 1px solid {border};
  color: {muted};
}}
.lx-row-actions button:hover,
.lx-row > button:hover {{
  border-color: {p};
  color: {p};
  background: {hover};
}}
.lx-badge {{
  background: {badge2};
  color: white;
  border-radius: 999px;
  padding: 2px 10px;
  font-size: {fs_cap};
  font-weight: 500;
}}
.lx-badge.alt {{ background: {badge3}; }}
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
  font-size: {fs_cap};
  font-weight: 500;
  padding: {gap_sm} {gap_sm} {gap_xs};
}}
.lx-setting-nav button {{
  background: transparent;
  border: none;
  box-shadow: none;
  border-radius: {r_sm};
  min-height: {mh_set_nav};
  padding: {gap_xs} {gap_sm};
  margin: 1px 0;
  color: {font};
  font-size: {fs_nav};
  font-weight: 500;
}}
.lx-setting-nav button:hover {{
  background: {hover};
  color: {p};
}}
.lx-setting-nav button.active {{
  background: {active_bg};
  color: {p};
  font-weight: 500;
  box-shadow: inset 3px 0 0 {p};
}}
.lx-setting-canvas {{
  background: {main};
}}
.lx-setting-panel {{
  padding: {pad_setting};
}}
.lx-setting-heading {{
  font-size: {fs_heading};
  font-weight: 500;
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
  font-weight: 500;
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
  padding: 0 12px;
  border-radius: {r_sm};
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
  min-height: {mh_tab};
  padding: 0 12px;
  border-radius: {r_sm};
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
  padding: {gap_xs} {pad_play_x};
  min-height: {mh_toast};
  border-top: 1px solid {border};
  border-left: 3px solid {p};
  background: {main};
}}
button {{
  border-radius: {r_sm};
  font-size: {fs_nav};
}}
entry {{
  border-radius: {r_sm};
  font-size: {fs_body};
}}
/* Square icon-only chrome button (toolbar search). Same height as the entry
   so the toolbar stays aligned. */
button.lx-icon-btn {{
  min-width: {mh_search};
  padding: 0;
}}
button.lx-secondary {{
  background: transparent;
  border: 1px solid {border};
  color: {muted};
  font-weight: 500;
  padding: 0 14px;
  min-height: {mh_search};
  font-size: {fs_nav};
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
  border-color: {p};
  box-shadow: inset 3px 0 0 {p};
  color: {font};
}}
listview row:selected .lx-row.active {{
  background: {active_bg};
}}
listview row:selected .lx-row .lx-row-title {{
  color: {font};
  font-weight: 500;
}}
listview row:selected .lx-row.active .lx-row-title {{
  color: {p};
}}
listview row:selected .lx-row .lx-sub,
listview row:selected .lx-row .lx-row-index,
listview row:selected .lx-row .lx-row-dur {{
  color: {muted};
}}
listview row:selected .lx-row button {{
  color: {muted};
  background: transparent;
  border: 1px solid {border};
}}
listview row:selected .lx-row button:hover {{
  border-color: {p};
  color: {p};
  background: {hover};
}}
listview .lx-row {{
  margin: 0 2px;
}}
listview .lx-row-title {{
  font-size: {fs_title};
  font-weight: 500;
}}
listview .lx-sub {{
  font-size: {fs_sub};
}}
scrollbar slider {{
  border-radius: {r_sm};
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
  color: white;
  border: none;
  font-weight: 500;
  padding: 0 16px;
  min-height: {mh_search};
  font-size: {fs_nav};
  border-radius: {r_sm};
}}
button.suggested-action:hover {{
  opacity: 0.92;
}}
"#,
            mh_header = space(40.0),
            w_sidebar = space(160.0),
            pad_side = format!("{} {}", space(10.0), space(8.0)),
            mh_nav = space(40.0),
            pad_nav_x = space(12.0),
            gap_nav = space(2.0),
            pad_toolbar = format!("{} {}", space(10.0), space(16.0)),
            w_search = space(280.0),
            mh_search = space(38.0),
            pad_search_x = space(14.0),
            pad_page = format!("{} {} {}", space(12.0), space(16.0), space(10.0)),
            mh_tab = space(32.0),
            pad_tab_x = space(12.0),
            mh_playbar = space(80.0),
            pad_play_x = space(16.0),
            pad_play_ctrl = format!("{} {} {}", space(8.0), space(16.0), space(10.0)),
            w_subnav = space(200.0),
            pad_subnav = format!("{} {}", space(10.0), space(8.0)),
            pad_subnav_btn = format!("{} {}", space(8.0), space(10.0)),
            mh_board = space(36.0),
            pad_board_row = format!("{} {}", space(8.0), space(10.0)),
            w_index = space(24.0),
            sz_cover = space(48.0),
            sz_play = space(42.0),
            sz_ctrl = space(36.0),
            mh_row = space(52.0),
            pad_row = format!("{} {}", space(8.0), space(12.0)),
            w_row_index = space(28.0),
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
            r_sm = r_sm,
            r_md = r_md,
            r_lg = r_lg,
            gap_xs = gap_xs,
            gap_sm = gap_sm,
        )
    }
}

/// Layout spacing scales with font size so large text keeps room to breathe.
fn scaled_space(design_px: f32, font_size: i32) -> String {
    let scale = (font_size.clamp(14, 32) as f32) / DESIGN_FONT_PX;
    // Cap extreme growth a bit so 28–32 doesn't inflate chrome too aggressively.
    let scale = if scale > 1.35 {
        1.35 + (scale - 1.35) * 0.65
    } else {
        scale
    };
    format!("{:.0}px", (design_px * scale).round())
}

/// Logo / page headings grow more gently than body text.
fn soft_px(design_px: f32, font_size: i32) -> String {
    let s = font_size.clamp(14, 32) as f32;
    let factor = if s <= 18.0 {
        s / DESIGN_FONT_PX
    } else {
        18.0 / DESIGN_FONT_PX + (s - 18.0) / DESIGN_FONT_PX * 0.45
    };
    format!("{:.1}px", design_px * factor)
}

fn css_font_family(user: &str) -> String {
    let user = user.trim();
    // Prefer already-installed system UI fonts. Do not ship a second CJK family;
    // Noto/Source Han remain last-resort fallbacks for CJK coverage only.
    let system = if cfg!(target_os = "windows") {
        "\"Segoe UI\", \"Microsoft YaHei UI\", \"Microsoft YaHei\", sans-serif"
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
    let theme = Theme::by_id(&settings.theme_id);
    let css = theme.css(settings.font_size, &settings.font);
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
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        *guard = Some(provider);
    });
}

fn lighten(c: (u8, u8, u8), amount: f32) -> (u8, u8, u8) {
    let mix = |v: u8| -> u8 {
        let v = v as f32;
        ((v + (255.0 - v) * amount).round() as u8).min(255)
    };
    if amount < 0.0 {
        let a = -amount;
        let d = |v: u8| ((v as f32) * (1.0 - a)).round() as u8;
        (d(c.0), d(c.1), d(c.2))
    } else {
        (mix(c.0), mix(c.1), mix(c.2))
    }
}

const THEMES: [Theme; 20] = [
    Theme { id: "green", name: "绿意盎然", is_dark: false, primary: (7, 197, 86), font: (31, 41, 55), main_bg: (255, 255, 255, 255), badge_secondary: "#0ea5e9", badge_tertiary: "#f59e0b" },
    Theme { id: "blue", name: "蓝田生玉", is_dark: false, primary: (52, 152, 219), font: (31, 41, 55), main_bg: (255, 255, 255, 255), badge_secondary: "#5cbf9b", badge_tertiary: "#5cbf9b" },
    Theme { id: "blue_plus", name: "蛋雅深蓝", is_dark: false, primary: (77, 131, 175), font: (31, 41, 55), main_bg: (255, 255, 255, 255), badge_secondary: "#4296ab", badge_tertiary: "#36c4e7" },
    Theme { id: "orange", name: "橙黄橘绿", is_dark: false, primary: (245, 159, 80), font: (31, 41, 55), main_bg: (255, 255, 255, 255), badge_secondary: "#e7aa36", badge_tertiary: "#4baed5" },
    Theme { id: "red", name: "热情似火", is_dark: false, primary: (214, 69, 69), font: (31, 41, 55), main_bg: (255, 255, 255, 255), badge_secondary: "#e7aa36", badge_tertiary: "#4baed5" },
    Theme { id: "pink", name: "粉装玉琢", is_dark: false, primary: (241, 130, 141), font: (31, 41, 55), main_bg: (255, 255, 255, 255), badge_secondary: "#e7aa36", badge_tertiary: "#4baed5" },
    Theme { id: "purple", name: "重帘不卷", is_dark: false, primary: (140, 116, 188), font: (31, 41, 55), main_bg: (255, 255, 255, 255), badge_secondary: "#b080db", badge_tertiary: "#4baed5" },
    Theme { id: "grey", name: "灰常美丽", is_dark: false, primary: (107, 114, 128), font: (31, 41, 55), main_bg: (255, 255, 255, 255), badge_secondary: "#4baed5", badge_tertiary: "#e7aa36" },
    Theme { id: "ming", name: "青出于黑", is_dark: false, primary: (51, 110, 123), font: (31, 41, 55), main_bg: (255, 255, 255, 255), badge_secondary: "#6376a2", badge_tertiary: "#6376a2" },
    Theme { id: "blue2", name: "清热板蓝", is_dark: false, primary: (79, 98, 208), font: (31, 41, 55), main_bg: (255, 255, 255, 255), badge_secondary: "#b080db", badge_tertiary: "#b080db" },
    Theme { id: "black", name: "黑灯瞎火", is_dark: true, primary: (7, 197, 86), font: (229, 231, 235), main_bg: (19, 19, 19, 230), badge_secondary: "#969696", badge_tertiary: "#6e6e6e" },
    Theme { id: "mid_autumn", name: "月里嫦娥", is_dark: false, primary: (74, 55, 82), font: (31, 41, 55), main_bg: (255, 255, 255, 255), badge_secondary: "#6376a2", badge_tertiary: "#e7aa36" },
    Theme { id: "harmonoid", name: "Harmonoid 浅色", is_dark: false, primary: (103, 80, 164), font: (28, 27, 31), main_bg: (255, 255, 255, 255), badge_secondary: "#958DA5", badge_tertiary: "#7D5260" },
    Theme { id: "harmonoid_dark", name: "Harmonoid 深色", is_dark: true, primary: (208, 188, 255), font: (230, 225, 229), main_bg: (19, 19, 19, 230), badge_secondary: "#CCC2DC", badge_tertiary: "#EFB8C8" },
    // Newer palettes — keep older entries above intact.
    Theme { id: "lemon", name: "柠檬清香", is_dark: false, primary: (122, 184, 42), font: (36, 48, 28), main_bg: (255, 255, 255, 255), badge_secondary: "#f0b429", badge_tertiary: "#5bb4d9" },
    Theme { id: "bamboo", name: "竹影清风", is_dark: false, primary: (86, 152, 105), font: (34, 48, 38), main_bg: (255, 255, 255, 255), badge_secondary: "#7aa8a0", badge_tertiary: "#c4a35a" },
    Theme { id: "mist", name: "晨雾微蓝", is_dark: false, primary: (90, 148, 186), font: (35, 45, 58), main_bg: (255, 255, 255, 255), badge_secondary: "#7eb8c9", badge_tertiary: "#a8b5c4" },
    Theme { id: "canghai", name: "沧海月明", is_dark: false, primary: (38, 158, 158), font: (28, 48, 48), main_bg: (255, 255, 255, 255), badge_secondary: "#4f9bb8", badge_tertiary: "#e0a45a" },
    Theme { id: "ink_night", name: "墨夜听雨", is_dark: true, primary: (232, 168, 72), font: (232, 230, 226), main_bg: (22, 22, 24, 240), badge_secondary: "#8f9bb3", badge_tertiary: "#c47a6a" },
    Theme { id: "jade_dark", name: "碧落静夜", is_dark: true, primary: (72, 196, 154), font: (226, 236, 232), main_bg: (18, 24, 22, 240), badge_secondary: "#6aa8c2", badge_tertiary: "#c9a86a" },
];
