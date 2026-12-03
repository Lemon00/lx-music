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

// Terminal-native low-glare palettes aligned with LX Music desktop themes.
// Avoid stark white backgrounds so long listening sessions stay easy on the eyes.
pub const TUI_THEMES: [TuiTheme; 7] = [
    TuiTheme {
        id: "ios_alpine_light",
        name: "苍岭绿 · 护眼暗色",
        canvas: Color::Rgb(14, 18, 23),
        surface: Color::Rgb(20, 25, 32),
        row_alt: Color::Rgb(23, 29, 37),
        raised: Color::Rgb(28, 35, 45),
        border: Color::Rgb(42, 52, 65),
        text: Color::Rgb(214, 222, 232),
        muted: Color::Rgb(138, 150, 166),
        subtle: Color::Rgb(92, 105, 122),
        accent: Color::Rgb(52, 199, 119),
        accent_ink: Color::Rgb(108, 224, 158),
        accent_soft: Color::Rgb(24, 48, 37),
        on_accent: Color::Rgb(10, 26, 16),
        track: Color::Rgb(42, 51, 63),
        heart: Color::Rgb(236, 108, 130),
        danger: Color::Rgb(235, 105, 105),
        warn: Color::Rgb(224, 154, 82),
    },
    TuiTheme {
        id: "deep_space",
        name: "深空 · 翠绿",
        canvas: Color::Rgb(13, 15, 19),
        surface: Color::Rgb(20, 23, 29),
        row_alt: Color::Rgb(23, 27, 34),
        raised: Color::Rgb(30, 34, 42),
        border: Color::Rgb(44, 48, 56),
        text: Color::Rgb(216, 223, 233),
        muted: Color::Rgb(142, 153, 168),
        subtle: Color::Rgb(95, 106, 122),
        accent: Color::Rgb(58, 210, 128),
        accent_ink: Color::Rgb(110, 231, 168),
        accent_soft: Color::Rgb(27, 50, 40),
        on_accent: Color::Rgb(8, 28, 14),
        track: Color::Rgb(46, 50, 58),
        heart: Color::Rgb(236, 108, 130),
        danger: Color::Rgb(235, 105, 105),
        warn: Color::Rgb(224, 154, 82),
    },
    TuiTheme {
        id: "midnight_blue",
        name: "午夜蓝 · 深色",
        canvas: Color::Rgb(15, 20, 31),
        surface: Color::Rgb(22, 30, 44),
        row_alt: Color::Rgb(26, 35, 51),
        raised: Color::Rgb(32, 43, 61),
        border: Color::Rgb(50, 66, 89),
        text: Color::Rgb(212, 222, 238),
        muted: Color::Rgb(144, 160, 184),
        subtle: Color::Rgb(98, 114, 138),
        accent: Color::Rgb(122, 168, 242),
        accent_ink: Color::Rgb(168, 200, 250),
        accent_soft: Color::Rgb(33, 52, 79),
        on_accent: Color::Rgb(14, 24, 40),
        track: Color::Rgb(48, 63, 85),
        heart: Color::Rgb(236, 108, 130),
        danger: Color::Rgb(235, 105, 105),
        warn: Color::Rgb(224, 154, 82),
    },
    TuiTheme {
        id: "mist_pine",
        name: "雾松 · 深色",
        canvas: Color::Rgb(17, 24, 21),
        surface: Color::Rgb(24, 34, 29),
        row_alt: Color::Rgb(28, 39, 34),
        raised: Color::Rgb(35, 48, 41),
        border: Color::Rgb(55, 74, 63),
        text: Color::Rgb(214, 223, 215),
        muted: Color::Rgb(146, 163, 150),
        subtle: Color::Rgb(102, 119, 106),
        accent: Color::Rgb(146, 186, 152),
        accent_ink: Color::Rgb(186, 216, 190),
        accent_soft: Color::Rgb(40, 61, 49),
        on_accent: Color::Rgb(18, 31, 23),
        track: Color::Rgb(52, 70, 58),
        heart: Color::Rgb(236, 108, 130),
        danger: Color::Rgb(235, 105, 105),
        warn: Color::Rgb(224, 154, 82),
    },
    TuiTheme {
        id: "quiet_paper",
        name: "静纸 · 雾蓝暗色",
        canvas: Color::Rgb(17, 20, 28),
        surface: Color::Rgb(24, 28, 39),
        row_alt: Color::Rgb(28, 33, 46),
        raised: Color::Rgb(35, 41, 56),
        border: Color::Rgb(54, 62, 82),
        text: Color::Rgb(214, 220, 232),
        muted: Color::Rgb(142, 152, 174),
        subtle: Color::Rgb(98, 108, 130),
        accent: Color::Rgb(110, 140, 246),
        accent_ink: Color::Rgb(158, 180, 252),
        accent_soft: Color::Rgb(35, 46, 82),
        on_accent: Color::Rgb(15, 22, 42),
        track: Color::Rgb(50, 58, 78),
        heart: Color::Rgb(236, 108, 130),
        danger: Color::Rgb(235, 105, 105),
        warn: Color::Rgb(224, 154, 82),
    },
    TuiTheme {
        id: "oat_latte",
        name: "燕麦拿铁 · 暖棕",
        canvas: Color::Rgb(22, 19, 17),
        surface: Color::Rgb(30, 26, 23),
        row_alt: Color::Rgb(35, 30, 26),
        raised: Color::Rgb(43, 37, 32),
        border: Color::Rgb(66, 57, 49),
        text: Color::Rgb(224, 215, 204),
        muted: Color::Rgb(162, 148, 134),
        subtle: Color::Rgb(115, 103, 92),
        accent: Color::Rgb(198, 148, 104),
        accent_ink: Color::Rgb(222, 180, 140),
        accent_soft: Color::Rgb(61, 46, 35),
        on_accent: Color::Rgb(28, 20, 14),
        track: Color::Rgb(62, 53, 45),
        heart: Color::Rgb(228, 112, 124),
        danger: Color::Rgb(228, 105, 100),
        warn: Color::Rgb(224, 154, 82),
    },
    TuiTheme {
        id: "camellia",
        name: "山茶花 · 柔粉暗色",
        canvas: Color::Rgb(22, 17, 20),
        surface: Color::Rgb(31, 24, 28),
        row_alt: Color::Rgb(36, 28, 33),
        raised: Color::Rgb(45, 35, 41),
        border: Color::Rgb(68, 52, 61),
        text: Color::Rgb(226, 214, 220),
        muted: Color::Rgb(166, 144, 155),
        subtle: Color::Rgb(118, 99, 109),
        accent: Color::Rgb(216, 114, 145),
        accent_ink: Color::Rgb(236, 156, 180),
        accent_soft: Color::Rgb(66, 37, 50),
        on_accent: Color::Rgb(32, 14, 22),
        track: Color::Rgb(64, 48, 57),
        heart: Color::Rgb(236, 108, 138),
        danger: Color::Rgb(235, 105, 105),
        warn: Color::Rgb(224, 154, 82),
    },
];

pub fn by_id(id: &str) -> &'static TuiTheme {
    TUI_THEMES
        .iter()
        .find(|t| t.id == id)
        .unwrap_or(&TUI_THEMES[0])
}

pub fn next_theme_id(current: &str) -> &'static TuiTheme {
    let idx = TUI_THEMES
        .iter()
        .position(|t| t.id == current)
        .unwrap_or(0);
    &TUI_THEMES[(idx + 1) % TUI_THEMES.len()]
}

pub fn prev_theme_id(current: &str) -> &'static TuiTheme {
    let idx = TUI_THEMES
        .iter()
        .position(|t| t.id == current)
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
        assert_eq!(TUI_THEMES.len(), 7);

        // Fallback on unknown id
        assert_eq!(by_id("nonexistent").id, TUI_THEMES[0].id);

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
            prev_theme_id(next_theme_id("midnight_blue").id).id,
            "midnight_blue"
        );
    }
}
