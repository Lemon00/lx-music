use lx_music_core::core::models::Source;
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders},
};

#[derive(Debug, Clone, Copy)]
pub struct TuiTheme {
    pub id: &'static str,
    pub name: &'static str,
    pub canvas: Color,
    pub surface: Color,
    pub row_alt: Color,
    pub raised: Color,
    pub border: Color,
    pub text: Color,
    pub muted: Color,
    pub subtle: Color,
    pub accent: Color,
    pub accent_ink: Color,
    pub accent_soft: Color,
    pub on_accent: Color,
    pub track: Color,
    pub heart: Color,
    pub danger: Color,
    pub warn: Color,
}

// Clean, breathable terminal palettes aligned with the 8 desktop themes.
// Avoid near-black backgrounds so long listening sessions stay crisp yet comfortable.
pub const TUI_THEMES: [TuiTheme; 8] = [
    TuiTheme {
        id: "tianqing",
        name: "天青色",
        canvas: Color::Rgb(16, 32, 31),
        surface: Color::Rgb(24, 44, 43),
        row_alt: Color::Rgb(28, 51, 49),
        raised: Color::Rgb(30, 53, 51),
        border: Color::Rgb(41, 68, 66),
        text: Color::Rgb(228, 242, 240),
        muted: Color::Rgb(166, 195, 192),
        subtle: Color::Rgb(138, 170, 167),
        accent: Color::Rgb(156, 207, 204),
        accent_ink: Color::Rgb(169, 214, 211),
        accent_soft: Color::Rgb(39, 67, 64),
        on_accent: Color::Rgb(15, 36, 35),
        track: Color::Rgb(42, 70, 68),
        heart: Color::Rgb(244, 114, 138),
        danger: Color::Rgb(244, 113, 116),
        warn: Color::Rgb(234, 179, 98),
    },
    TuiTheme {
        id: "morning_mint",
        name: "晨露青瓷 · 浅绿",
        canvas: Color::Rgb(24, 34, 31),
        surface: Color::Rgb(32, 45, 41),
        row_alt: Color::Rgb(36, 51, 46),
        raised: Color::Rgb(42, 60, 54),
        border: Color::Rgb(64, 92, 83),
        text: Color::Rgb(234, 245, 241),
        muted: Color::Rgb(168, 194, 185),
        subtle: Color::Rgb(120, 148, 139),
        accent: Color::Rgb(16, 185, 129),
        accent_ink: Color::Rgb(110, 231, 183),
        accent_soft: Color::Rgb(32, 74, 59),
        on_accent: Color::Rgb(255, 255, 255),
        track: Color::Rgb(58, 82, 74),
        heart: Color::Rgb(244, 114, 138),
        danger: Color::Rgb(244, 113, 116),
        warn: Color::Rgb(234, 179, 98),
    },
    TuiTheme {
        id: "glacier_azure",
        name: "晴空蔚蓝 · 明蓝",
        canvas: Color::Rgb(24, 32, 46),
        surface: Color::Rgb(32, 43, 61),
        row_alt: Color::Rgb(37, 50, 70),
        raised: Color::Rgb(44, 59, 82),
        border: Color::Rgb(68, 90, 122),
        text: Color::Rgb(234, 242, 252),
        muted: Color::Rgb(168, 188, 214),
        subtle: Color::Rgb(120, 140, 168),
        accent: Color::Rgb(59, 148, 255),
        accent_ink: Color::Rgb(138, 196, 255),
        accent_soft: Color::Rgb(38, 66, 108),
        on_accent: Color::Rgb(255, 255, 255),
        track: Color::Rgb(60, 80, 108),
        heart: Color::Rgb(244, 114, 138),
        danger: Color::Rgb(244, 113, 116),
        warn: Color::Rgb(234, 179, 98),
    },
    TuiTheme {
        id: "sunlit_apricot",
        name: "暖阳杏桃 · 奶油",
        canvas: Color::Rgb(38, 31, 27),
        surface: Color::Rgb(49, 40, 35),
        row_alt: Color::Rgb(55, 45, 39),
        raised: Color::Rgb(65, 53, 46),
        border: Color::Rgb(96, 78, 67),
        text: Color::Rgb(248, 238, 229),
        muted: Color::Rgb(204, 182, 165),
        subtle: Color::Rgb(156, 134, 118),
        accent: Color::Rgb(238, 128, 68),
        accent_ink: Color::Rgb(253, 178, 132),
        accent_soft: Color::Rgb(92, 58, 40),
        on_accent: Color::Rgb(255, 255, 255),
        track: Color::Rgb(84, 68, 58),
        heart: Color::Rgb(244, 114, 138),
        danger: Color::Rgb(244, 113, 116),
        warn: Color::Rgb(242, 186, 104),
    },
    TuiTheme {
        id: "sakura_bloom",
        name: "早春樱绯 · 粉霞",
        canvas: Color::Rgb(39, 28, 34),
        surface: Color::Rgb(51, 36, 44),
        row_alt: Color::Rgb(58, 41, 50),
        raised: Color::Rgb(68, 48, 59),
        border: Color::Rgb(102, 72, 88),
        text: Color::Rgb(250, 237, 243),
        muted: Color::Rgb(208, 176, 191),
        subtle: Color::Rgb(160, 128, 143),
        accent: Color::Rgb(236, 92, 134),
        accent_ink: Color::Rgb(252, 158, 186),
        accent_soft: Color::Rgb(94, 46, 66),
        on_accent: Color::Rgb(255, 255, 255),
        track: Color::Rgb(88, 62, 76),
        heart: Color::Rgb(250, 122, 152),
        danger: Color::Rgb(244, 113, 116),
        warn: Color::Rgb(234, 179, 98),
    },
    TuiTheme {
        id: "lavender_cloud",
        name: "紫霞云雾 · 鸢尾",
        canvas: Color::Rgb(31, 28, 46),
        surface: Color::Rgb(41, 37, 61),
        row_alt: Color::Rgb(47, 42, 70),
        raised: Color::Rgb(56, 50, 82),
        border: Color::Rgb(84, 76, 122),
        text: Color::Rgb(241, 238, 252),
        muted: Color::Rgb(186, 178, 218),
        subtle: Color::Rgb(138, 130, 172),
        accent: Color::Rgb(138, 110, 252),
        accent_ink: Color::Rgb(184, 166, 255),
        accent_soft: Color::Rgb(64, 52, 112),
        on_accent: Color::Rgb(255, 255, 255),
        track: Color::Rgb(74, 66, 108),
        heart: Color::Rgb(244, 114, 138),
        danger: Color::Rgb(244, 113, 116),
        warn: Color::Rgb(234, 179, 98),
    },
    TuiTheme {
        id: "tianqing_dark",
        name: "天青色 · 深色",
        canvas: Color::Rgb(13, 25, 24),
        surface: Color::Rgb(20, 38, 37),
        row_alt: Color::Rgb(24, 44, 43),
        raised: Color::Rgb(28, 50, 48),
        border: Color::Rgb(47, 82, 80),
        text: Color::Rgb(228, 242, 240),
        muted: Color::Rgb(166, 195, 192),
        subtle: Color::Rgb(127, 163, 160),
        accent: Color::Rgb(140, 197, 194),
        accent_ink: Color::Rgb(176, 218, 215),
        accent_soft: Color::Rgb(35, 62, 60),
        on_accent: Color::Rgb(15, 36, 35),
        track: Color::Rgb(42, 70, 68),
        heart: Color::Rgb(244, 114, 138),
        danger: Color::Rgb(244, 113, 116),
        warn: Color::Rgb(234, 179, 98),
    },
    TuiTheme {
        id: "nordic_mist_slate",
        name: "夜林薄荷 · 柔和深绿",
        canvas: Color::Rgb(23, 31, 28),
        surface: Color::Rgb(32, 42, 37),
        row_alt: Color::Rgb(36, 48, 42),
        raised: Color::Rgb(38, 53, 45),
        border: Color::Rgb(53, 70, 62),
        text: Color::Rgb(237, 245, 238),
        muted: Color::Rgb(177, 194, 184),
        subtle: Color::Rgb(161, 177, 166),
        accent: Color::Rgb(145, 214, 176),
        accent_ink: Color::Rgb(172, 229, 197),
        accent_soft: Color::Rgb(42, 67, 55),
        on_accent: Color::Rgb(18, 38, 28),
        track: Color::Rgb(53, 75, 63),
        heart: Color::Rgb(244, 114, 138),
        danger: Color::Rgb(244, 113, 116),
        warn: Color::Rgb(234, 179, 98),
    },
];

pub fn by_id(id: &str) -> &'static TuiTheme {
    let normalized = match id {
        "deep_space" | "midnight_blue" | "mist_pine" => "nordic_mist_slate",
        "quiet_paper" => "glacier_azure",
        "oat_latte" => "sunlit_apricot",
        "camellia" => "sakura_bloom",
        "ios_alpine_light" => "morning_mint",
        other => other,
    };
    TUI_THEMES
        .iter()
        .find(|t| t.id == normalized)
        .unwrap_or(&TUI_THEMES[0])
}

pub fn next_theme_id(current: &str) -> &'static TuiTheme {
    let resolved = by_id(current).id;
    let idx = TUI_THEMES
        .iter()
        .position(|t| t.id == resolved)
        .unwrap_or(0);
    &TUI_THEMES[(idx + 1) % TUI_THEMES.len()]
}

pub fn prev_theme_id(current: &str) -> &'static TuiTheme {
    let resolved = by_id(current).id;
    let idx = TUI_THEMES
        .iter()
        .position(|t| t.id == resolved)
        .unwrap_or(0);
    &TUI_THEMES[(idx + TUI_THEMES.len() - 1) % TUI_THEMES.len()]
}

impl TuiTheme {
    pub fn panel_block<'a>(&self, title: impl Into<String>, focused: bool) -> Block<'a> {
        let border_color = if focused { self.accent } else { self.border };
        let title_style = if focused {
            Style::default()
                .fg(self.accent_ink)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(self.muted)
        };
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(border_color))
            .title(Line::from(Span::styled(
                format!(" {} ", title.into()),
                title_style,
            )))
            .style(Style::default().bg(self.surface).fg(self.text))
    }

    pub fn modal_block<'a>(&self, title: impl Into<String>) -> Block<'a> {
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(self.accent))
            .title(Line::from(Span::styled(
                format!(" {} ", title.into()),
                Style::default()
                    .fg(self.accent_ink)
                    .add_modifier(Modifier::BOLD),
            )))
            .style(Style::default().bg(self.raised).fg(self.text))
    }

    pub fn selected_row_style(&self, focused: bool) -> Style {
        if focused {
            Style::default()
                .bg(self.accent_soft)
                .fg(self.accent_ink)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .bg(self.raised)
                .fg(self.text)
                .add_modifier(Modifier::BOLD)
        }
    }

    pub fn source_color(&self, source: Source) -> Color {
        match source {
            Source::Kw => self.accent_ink,
            Source::Kg => Color::Rgb(108, 192, 232),
            Source::Tx => Color::Rgb(112, 162, 238),
            Source::Wy => self.heart,
            Source::Mg => self.warn,
            Source::Local => self.muted,
            Source::Custom => self.accent,
        }
    }

    pub fn spectrum_color(&self, height_ratio: f32) -> Color {
        if height_ratio > 0.78 {
            self.accent_ink
        } else if height_ratio > 0.45 {
            self.accent
        } else {
            self.subtle
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn theme_ids_are_unique_and_cycle_round_trip() {
        let ids: HashSet<&str> = TUI_THEMES.iter().map(|t| t.id).collect();
        assert_eq!(ids.len(), TUI_THEMES.len());
        assert_eq!(TUI_THEMES.len(), 8);

        // Fallback on unknown id
        assert_eq!(by_id("nonexistent").id, "tianqing");

        // Active & legacy id lookup
        assert_eq!(by_id("tianqing").id, "tianqing");
        assert_eq!(by_id("tianqing_dark").id, "tianqing_dark");
        assert_eq!(by_id("morning_mint").id, "morning_mint");
        assert_eq!(by_id("nordic_mist_slate").id, "nordic_mist_slate");
        assert_eq!(by_id("ios_alpine_light").id, "morning_mint");
        assert_eq!(by_id("deep_space").id, "nordic_mist_slate");

        // Next and prev round-trip across all themes
        let mut cur = TUI_THEMES[0].id;
        for _ in 0..TUI_THEMES.len() {
            cur = next_theme_id(cur).id;
        }
        assert_eq!(cur, TUI_THEMES[0].id);

        for _ in 0..TUI_THEMES.len() {
            cur = prev_theme_id(cur).id;
        }
        assert_eq!(cur, TUI_THEMES[0].id);
        assert_eq!(
            prev_theme_id(next_theme_id("tianqing_dark").id).id,
            "tianqing_dark"
        );
    }
}
