use super::Theme;

/// Static color data only: palettes never own images, providers or widgets.
#[derive(Debug, Clone, Copy)]
pub(super) struct Palette {
    pub canvas: &'static str,
    pub surface: &'static str,
    pub raised: &'static str,
    pub inset: &'static str,
    pub border: &'static str,
    pub border_strong: &'static str,
    pub muted: &'static str,
    pub subtle: &'static str,
    pub accent_ink: &'static str,
    pub accent_soft: &'static str,
    pub accent_line: &'static str,
    pub on_accent: &'static str,
    pub track: &'static str,
    pub search: &'static str,
}

// Keep the default green. Deep Space and Quiet Paper use the B/C palettes from
// docs/ui-beautify-preview.html, with flat surfaces to keep rendering inexpensive.
pub(super) const THEMES: [Theme; 7] = [
    Theme {
        id: "ios_alpine_light", name: "苍岭绿 · 默认", is_dark: false,
        primary: (40, 167, 69), font: (22, 32, 46),
        palette: Palette {
            canvas: "#e9eef5", surface: "#ffffff", raised: "#f6f8fb", inset: "#eff3f8",
            border: "#e8ecf2", border_strong: "#d9e0e9", muted: "#5c6a7b", subtle: "#758398",
            accent_ink: "#15803d", accent_soft: "#e8f7ee", accent_line: "#c9ebd5",
            on_accent: "#ffffff", track: "#e3e9f0", search: "#ffffff",
        },
    },
    Theme {
        id: "deep_space", name: "深空 · 深色", is_dark: true,
        primary: (58, 220, 132), font: (237, 241, 246),
        palette: Palette {
            canvas: "#0d0f13", surface: "#1b1e24", raised: "#23262d", inset: "#282c34",
            border: "#2b2e33", border_strong: "#36393e", muted: "#98a3b2", subtle: "#8490a0",
            accent_ink: "#6ee7a8", accent_soft: "#1f372f", accent_line: "#24623f",
            on_accent: "#06240f", track: "#2e323a", search: "#1f2228",
        },
    },
    Theme {
        id: "quiet_paper", name: "静纸 · 雾蓝", is_dark: false,
        primary: (75, 110, 245), font: (31, 41, 51),
        palette: Palette {
            canvas: "#eceef3", surface: "#ffffff", raised: "#fafbfc", inset: "#f2f4f7",
            border: "#eceef1", border_strong: "#e1e4e9", muted: "#6b7785", subtle: "#778390",
            accent_ink: "#3a55ce", accent_soft: "#eef1fe", accent_line: "#dce4fe",
            on_accent: "#ffffff", track: "#e6e9ee", search: "#ffffff",
        },
    },
    Theme {
        id: "oat_latte", name: "燕麦拿铁 · 暖白", is_dark: false,
        primary: (154, 107, 69), font: (54, 45, 39),
        palette: Palette {
            canvas: "#eee8df", surface: "#fffcf7", raised: "#f8f3ec", inset: "#f1ebe2",
            border: "#e9e0d4", border_strong: "#d9cbbb", muted: "#776858", subtle: "#877765",
            accent_ink: "#7e5432", accent_soft: "#f3e7d8", accent_line: "#e6cfb5",
            on_accent: "#ffffff", track: "#e4d8c9", search: "#fffcf7",
        },
    },
    Theme {
        id: "camellia", name: "山茶花 · 柔粉", is_dark: false,
        primary: (176, 78, 107), font: (61, 42, 49),
        palette: Palette {
            canvas: "#f1e8ec", surface: "#fffafb", raised: "#faf2f5", inset: "#f4eaf0",
            border: "#ecdee5", border_strong: "#dec7d1", muted: "#816572", subtle: "#927481",
            accent_ink: "#983f59", accent_soft: "#f8e5ed", accent_line: "#edc6d4",
            on_accent: "#ffffff", track: "#e8d4de", search: "#fffafb",
        },
    },
    Theme {
        id: "midnight_blue", name: "午夜蓝 · 深色", is_dark: true,
        primary: (138, 180, 248), font: (230, 237, 248),
        palette: Palette {
            canvas: "#101622", surface: "#192231", raised: "#202c3e", inset: "#243247",
            border: "#2a374b", border_strong: "#3a4c65", muted: "#a0aec4", subtle: "#8496b0",
            accent_ink: "#b4d0ff", accent_soft: "#263b57", accent_line: "#395c86",
            on_accent: "#13253c", track: "#34445c", search: "#202c3e",
        },
    },
    Theme {
        id: "mist_pine", name: "雾松 · 深色", is_dark: true,
        primary: (163, 192, 167), font: (233, 239, 231),
        palette: Palette {
            canvas: "#131b18", surface: "#1d2923", raised: "#26352d", inset: "#2c3c33",
            border: "#324239", border_strong: "#455c4d", muted: "#a4b5a8", subtle: "#8a9e8f",
            accent_ink: "#c3dec7", accent_soft: "#30483a", accent_line: "#4c6b55",
            on_accent: "#192b20", track: "#3a5042", search: "#26352d",
        },
    },
];
