use crate::core::settings::Settings;
use gtk::CssProvider;
use std::cell::RefCell;

thread_local! {
    static APP_CSS: RefCell<Option<CssProvider>> = RefCell::new(None);
}

const BASE_FONT_PX: f32 = 16.0;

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
        let border = if self.is_dark { "rgba(255,255,255,0.08)" } else { "rgba(0,0,0,0.08)" };
        let muted = if self.is_dark { "#a8a8ad" } else { "#6b7280" };
        let subtle = if self.is_dark { "#6b6b70" } else { "#9ca3af" };
        let badge2 = self.badge_secondary;
        let badge3 = self.badge_tertiary;
        let family = css_font_family(font_family);
        let px = |n: f32| scaled_px(n, font_size);
        let fs11 = px(11.0);
        let fs12 = px(12.0);
        let fs13 = px(13.0);
        let fs14 = px(14.0);
        let fs15 = px(15.0);
        let fs20 = px(20.0);
        let fs26 = px(26.0);
        let base = format!("{}px", font_size.clamp(12, 28));
        let selected_bg = if self.is_dark {
            format!(
                "rgba({},{},{},0.16)",
                self.primary.0, self.primary.1, self.primary.2
            )
        } else {
            format!(
                "rgba({},{},{},0.10)",
                self.primary.0, self.primary.1, self.primary.2
            )
        };
        let active_bg = if self.is_dark {
            format!(
                "rgba({},{},{},0.26)",
                self.primary.0, self.primary.1, self.primary.2
            )
        } else {
            format!(
                "rgba({},{},{},0.16)",
                self.primary.0, self.primary.1, self.primary.2
            )
        };
        format!(
            r#"
* {{
  font-family: {family};
}}
window {{
  background: {app};
  color: {font};
  font-size: {base};
}}
headerbar {{
  background: {main};
  border-bottom: 1px solid {border};
  box-shadow: none;
  min-height: 40px;
}}
headerbar .title {{
  font-weight: 700;
  font-size: {fs15};
  color: {font};
}}
.lx-header-title {{
  font-weight: 700;
  font-size: {fs15};
  color: {font};
  letter-spacing: 0.5px;
}}
.lx-root {{ background: {app}; }}
.lx-body {{
  background: {app};
  border-top: 1px solid {border};
}}
.lx-main {{
  background: {main};
  border-left: 1px solid {border};
}}
.lx-sidebar {{
  background: {sidebar};
  min-width: 148px;
  padding: 12px 10px 16px;
  border-right: 1px solid {border};
}}
.lx-logo {{
  color: {p};
  font-weight: 800;
  font-size: {fs20};
  letter-spacing: 6px;
  padding: 8px 0 20px;
}}
.lx-nav button {{
  background: transparent;
  border: none;
  border-radius: 10px;
  color: {font};
  min-height: 40px;
  padding: 0 14px;
  margin: 2px 0;
  font-size: {fs13};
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
  font-weight: 700;
  box-shadow: inset 3px 0 0 {p};
}}
.lx-toolbar {{
  padding: 12px 18px;
  background: {main};
  border-bottom: 1px solid {border};
}}
.lx-search {{
  min-width: 320px;
  min-height: 36px;
  padding: 0 12px;
  border-radius: 18px;
  background: {panel};
  border: 1px solid {border};
  box-shadow: inset 0 1px 2px rgba(0,0,0,0.03);
}}
.lx-search:focus-within {{
  border-color: {p};
  box-shadow: 0 0 0 2px rgba(0,0,0,0.04), 0 0 0 1px {p};
}}
.lx-content {{
  background: transparent;
  padding: 0;
}}
.lx-page {{
  padding: 16px 18px 12px;
  background: {main};
}}
.lx-chip-bar {{
  padding: 0 0 4px;
}}
.lx-tab {{
  min-height: 30px;
  padding: 0 12px;
  margin-right: 6px;
  border-radius: 15px;
  border: 1px solid {border};
  background: {panel};
  color: {muted};
  font-size: {fs12};
  font-weight: 500;
}}
.lx-tab:hover {{
  border-color: {p};
  color: {p};
}}
.lx-tab:checked {{
  background: {p};
  border-color: {p};
  color: white;
  font-weight: 600;
}}
.lx-section-title {{
  color: {muted};
  font-size: {fs13};
  font-weight: 600;
  margin: 4px 0 4px;
}}
.lx-status {{
  color: {muted};
  font-size: {fs13};
  padding: 2px 2px 6px;
}}
.lx-playbar {{
  background: {playbar};
  padding: 10px 18px 12px;
  min-height: 88px;
  border-top: 1px solid {border};
  box-shadow: 0 -6px 24px rgba(0,0,0,0.06);
}}
.lx-playbar-controls {{
  padding-top: 8px;
}}
.lx-subnav {{
  min-width: 168px;
  padding: 12px 10px;
  border-right: 1px solid {border};
  background: {sidebar};
}}
.lx-subnav button {{
  background: transparent;
  border: none;
  border-radius: 8px;
  padding: 10px 12px;
  color: {font};
}}
.lx-subnav button:hover,
.lx-list button:hover {{
  background: {hover};
}}
.lx-subnav button.active,
.lx-list button.active {{
  background: {active_bg};
  color: {p};
  font-weight: 700;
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
  border-radius: 8px;
  padding: 8px 10px;
}}
.lx-board-nav {{
  min-width: 220px;
  padding: 10px 8px 12px;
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
  border-radius: 8px;
}}
.lx-board-row {{
  min-height: 34px;
}}
.lx-board-row > box {{
  padding: 7px 10px;
}}
.lx-board-row:hover {{
  background: {hover};
}}
.lx-board-row.active {{
  background: {active_bg};
}}
.lx-board-index {{
  color: {muted};
  font-size: {fs11};
  font-weight: 600;
  min-width: 22px;
}}
.lx-board-row.active .lx-board-index,
.lx-board-row.active .lx-board-name {{
  color: {p};
  font-weight: 700;
}}
.lx-board-name {{
  color: {font};
  font-size: {fs13};
}}
.lx-cover {{
  background: linear-gradient(135deg, {p}, {active_bg});
  color: white;
  font-weight: 800;
  font-size: {fs13};
  min-width: 56px;
  min-height: 56px;
  border-radius: 12px;
  box-shadow: 0 4px 12px rgba(0,0,0,0.12);
}}
.lx-title {{
  font-weight: 700;
  font-size: {fs14};
  color: {font};
}}
.lx-sub {{
  color: {muted};
  font-size: {fs12};
  font-weight: 400;
}}
.lx-play-main {{
  min-width: 44px;
  min-height: 44px;
  border-radius: 999px;
  background: {p};
  color: white;
  padding: 0;
}}
.lx-play-main:hover {{
  background: {p};
}}
.lx-play-ctrl {{
  min-width: 36px;
  min-height: 36px;
  border-radius: 999px;
  background: transparent;
}}
.lx-play-ctrl:hover {{
  background: {hover};
}}
.lx-progress {{
  min-height: 6px;
}}
.lx-progress scale trough {{
  min-height: 6px;
  border-radius: 999px;
  background: {border};
}}
.lx-progress scale highlight {{
  background: linear-gradient(90deg, {p}, {active_bg});
  border-radius: 999px;
}}
.lx-progress scale slider {{
  min-width: 14px;
  min-height: 14px;
  border-radius: 999px;
  background: {p};
  border: 2px solid white;
  box-shadow: 0 1px 4px rgba(0,0,0,0.18);
}}
.lx-row {{
  min-height: 48px;
  padding: 6px 10px;
  margin: 1px 0;
  border-radius: 10px;
  border: 1px solid transparent;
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
  font-weight: 600;
}}
.lx-row.active .lx-sub,
.lx-row.active .lx-row-index,
.lx-row.active .lx-row-dur {{
  color: {muted};
}}
.lx-row-index {{
  color: {subtle};
  font-size: {fs12};
  min-width: 28px;
}}
.lx-row-title {{
  font-weight: 500;
  font-size: {fs14};
  color: {font};
}}
.lx-row-dur {{
  color: {subtle};
  font-size: {fs12};
  min-width: 44px;
}}
.lx-row-actions button,
.lx-row > button {{
  min-height: 28px;
  min-width: 52px;
  padding: 0 10px;
  font-size: {fs12};
  font-weight: 500;
  border-radius: 8px;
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
  padding: 2px 8px;
  font-size: {fs11};
  font-weight: 600;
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
  min-width: 212px;
  border-right: 1px solid {border};
}}
.lx-setting-nav {{
  padding: 12px 10px 20px;
}}
.lx-setting-nav-group {{
  color: {subtle};
  font-size: {fs11};
  font-weight: 600;
  padding: 12px 10px 3px;
}}
.lx-setting-nav button {{
  background: transparent;
  border: none;
  box-shadow: none;
  border-radius: 8px;
  min-height: 28px;
  padding: 2px 10px;
  margin: 1px 0;
  color: {font};
  font-size: {fs13};
  font-weight: 500;
}}
.lx-setting-nav button:hover {{
  background: {hover};
  color: {p};
}}
.lx-setting-nav button.active {{
  background: {active_bg};
  color: {p};
  font-weight: 700;
  box-shadow: inset 3px 0 0 {p};
}}
.lx-setting-canvas {{
  background: {main};
}}
.lx-setting-panel {{
  padding: 22px 24px 40px;
}}
.lx-setting-heading {{
  font-size: {fs26};
  font-weight: 700;
  color: {font};
  letter-spacing: -0.4px;
  margin: 4px 4px 18px;
}}
.lx-setting-card {{
  background: {panel};
  border: 1px solid {border};
  border-radius: 12px;
  padding: 2px 0;
  margin: 0 0 16px;
  box-shadow: none;
}}
.lx-setting-card-title {{
  font-size: {fs12};
  font-weight: 500;
  color: {muted};
  padding: 14px 4px 6px;
}}
.lx-setting-hint {{
  color: {muted};
  font-size: {fs12};
  line-height: 1.4;
  padding: 0 4px 10px;
}}
.lx-setting-card .lx-setting-hint {{
  padding: 2px 16px 10px;
}}
.lx-setting-actions {{
  padding: 8px 12px 10px;
}}
.lx-setting-actions button {{
  min-height: 28px;
  padding: 0 12px;
  border-radius: 8px;
}}
.lx-setting-row {{
  padding: 8px 0;
  margin: 0 16px;
  border-bottom: 1px solid {border};
  min-height: 40px;
}}
.lx-setting-card .lx-setting-row:last-child {{
  border-bottom: none;
}}
.lx-setting-label {{
  color: {font};
  font-size: {fs13};
  font-weight: 400;
  min-width: 168px;
}}
.lx-setting-controls {{
  min-width: 0;
}}
.lx-setting-controls entry {{
  min-width: 120px;
}}
.lx-setting-row dropdown {{
  min-width: 140px;
}}
.lx-setting-source-row button {{
  min-width: 64px;
}}
.lx-setting-theme {{
  padding: 10px 12px 12px;
}}
.lx-setting-theme button {{
  min-height: 28px;
  padding: 0 12px;
  border-radius: 14px;
  font-size: {fs12};
}}
.lx-card .lx-row-title {{
  font-size: {fs14};
}}
.lx-card {{
  background: {panel};
  border: 1px solid {border};
  border-radius: 14px;
  padding: 14px;
  margin: 6px;
  min-width: 180px;
  box-shadow: 0 2px 10px rgba(0,0,0,0.04);
}}
.lx-card:hover {{
  box-shadow: 0 6px 18px rgba(0,0,0,0.08);
}}
.lx-toast {{
  color: {muted};
  font-size: {fs12};
  padding: 2px 18px 8px;
  min-height: 18px;
}}
button {{
  border-radius: 10px;
}}
entry {{
  border-radius: 10px;
}}
listview {{
  background: transparent;
}}
listview row {{
  padding: 0;
  border: none;
  background: transparent;
}}
listview row:selected {{
  background: transparent;
  color: {font};
}}
listview row:selected .lx-row {{
  background: {selected_bg};
  border-color: {p};
  box-shadow: inset 3px 0 0 {p};
}}
listview row:selected .lx-row.active {{
  background: {active_bg};
}}
listview row:selected .lx-row .lx-row-title {{
  color: {font};
  font-weight: 600;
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
  background-color: transparent;
}}
listview .lx-row {{
  margin: 0 2px;
}}
listview .lx-row-title {{
  font-size: {fs14};
  font-weight: 500;
}}
listview .lx-sub {{
  font-size: {fs12};
}}
scrollbar slider {{
  border-radius: 999px;
  min-width: 6px;
  min-height: 6px;
  background: {subtle};
}}
scrollbar slider:hover {{
  min-width: 10px;
  background: {p};
}}
progressbar > trough > progress {{ background-color: {p}; }}
scale > trough > highlight {{ background-color: {p}; }}
button.suggested-action {{
  background: {p};
  color: white;
  border: none;
  font-weight: 600;
  padding: 0 16px;
  min-height: 36px;
}}
button.suggested-action:hover {{
  opacity: 0.92;
}}
"#
        )
    }
}

fn scaled_px(design_px: f32, font_size: i32) -> String {
    let scale = (font_size.clamp(12, 28) as f32) / BASE_FONT_PX;
    format!("{:.1}px", design_px * scale)
}

fn css_font_family(user: &str) -> String {
    let user = user.trim();
    if user.is_empty() {
        "\"Microsoft YaHei UI\", \"Segoe UI\", \"Noto Sans CJK SC\", sans-serif".into()
    } else {
        let escaped = user.replace('\\', "\\\\").replace('"', "\\\"");
        format!(
            "\"{escaped}\", \"Microsoft YaHei UI\", \"Segoe UI\", \"Noto Sans CJK SC\", sans-serif"
        )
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

const THEMES: [Theme; 14] = [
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
    // Optional MD3 / Harmonoid-inspired accents; shared chrome colors stay unchanged.
    Theme { id: "harmonoid", name: "Harmonoid 浅色", is_dark: false, primary: (103, 80, 164), font: (28, 27, 31), main_bg: (255, 255, 255, 255), badge_secondary: "#958DA5", badge_tertiary: "#7D5260" },
    Theme { id: "harmonoid_dark", name: "Harmonoid 深色", is_dark: true, primary: (208, 188, 255), font: (230, 225, 229), main_bg: (19, 19, 19, 230), badge_secondary: "#CCC2DC", badge_tertiary: "#EFB8C8" },
];
