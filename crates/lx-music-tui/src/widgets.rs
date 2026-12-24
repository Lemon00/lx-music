use crate::theme::TuiTheme;
use ratatui::{
    buffer::Buffer,
    layout::{Alignment, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, Widget},
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const SPINNER_FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const BLOCKS: &[char] = &['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
const UPPER_BLOCKS: &[char] = &[' ', '▔', '▀', '▀', '█', '█', '█', '█'];
const PARTICLE_GLYPHS: &[char] = &['·', '∘', '✦', '✧', '♪', '♫'];
const MATRIX_GLYPHS: &[char] = &['♪', '♫', '♩', '♬', '✦', '◈', '░', '▒', '0', '1'];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VizMode {
    Aurora,
    Mirror,
    Wave,
    Matrix,
    Pulse,
}

impl VizMode {
    pub fn next(self) -> Self {
        match self {
            Self::Aurora => Self::Mirror,
            Self::Mirror => Self::Wave,
            Self::Wave => Self::Matrix,
            Self::Matrix => Self::Pulse,
            Self::Pulse => Self::Aurora,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Aurora => Self::Pulse,
            Self::Mirror => Self::Aurora,
            Self::Wave => Self::Mirror,
            Self::Matrix => Self::Wave,
            Self::Pulse => Self::Matrix,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Aurora => "柱状频谱",
            Self::Mirror => "对称蝶翼",
            Self::Wave => "双轨波纹",
            Self::Matrix => "音符矩阵",
            Self::Pulse => "星环脉冲",
        }
    }
}

#[derive(Clone, Copy)]
struct Particle {
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    glyph_idx: usize,
    life: u16,
    max_life: u16,
    shooting: bool,
}

pub struct FxState {
    pub viz_mode: VizMode,
    pub fx_enabled: bool,
    pub bass_energy: f32,
    pub treble_energy: f32,
    pub beat_flash: f32,
    particles: Vec<Particle>,
    matrix_drops: [f32; 128],
    ring_phase: f32,
    rng: u64,
}

impl FxState {
    pub fn with_enabled(fx_enabled: bool) -> Self {
        Self {
            viz_mode: VizMode::Aurora,
            fx_enabled,
            bass_energy: 0.0,
            treble_energy: 0.0,
            beat_flash: 0.0,
            particles: Vec::with_capacity(40),
            matrix_drops: [0.0; 128],
            ring_phase: 0.0,
            rng: 0x9E37_79B9_7F4A_7C15,
        }
    }

    fn next_rand(&mut self) -> f32 {
        let mut x = self.rng;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng = x;
        let v = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
        ((v >> 40) as f32) / ((1u64 << 24) as f32)
    }

    pub fn update(&mut self, bands: &[f32; 16], playing: bool) {
        if !self.fx_enabled {
            self.bass_energy = 0.0;
            self.treble_energy = 0.0;
            self.beat_flash = 0.0;
            self.particles.clear();
            return;
        }

        let bass = (bands[0] + bands[1] + bands[2]) / 3.0;
        let treble = (bands[11] + bands[12] + bands[13] + bands[14]) / 4.0;
        let prev = self.bass_energy;
        self.bass_energy = self.bass_energy * 0.58 + bass * 0.42;
        self.treble_energy = self.treble_energy * 0.6 + treble * 0.4;
        if playing && bass > prev + 0.07 && bass > 0.22 {
            self.beat_flash = 1.0;
        } else {
            self.beat_flash = (self.beat_flash - 0.11).max(0.0);
        }

        let speed = if playing {
            0.06 + self.bass_energy * 0.14
        } else {
            0.015
        };
        self.ring_phase = (self.ring_phase + speed) % 1.0;

        for i in 0..self.matrix_drops.len() {
            let band = bands[i % 16];
            let step = if playing { 0.035 + band * 0.09 } else { 0.012 };
            self.matrix_drops[i] += step;
            if self.matrix_drops[i] > 1.35 {
                self.matrix_drops[i] = -(self.next_rand() * 0.4);
            }
        }

        for p in &mut self.particles {
            p.x += p.vx;
            p.y += p.vy;
            p.life += 1;
        }
        self.particles.retain(|p| {
            p.life < p.max_life && p.y >= 0.0 && p.y <= 1.0 && p.x >= 0.0 && p.x <= 1.0
        });

        let target = if playing {
            (14 + (self.bass_energy * 22.0) as usize).min(38)
        } else {
            6
        };
        while self.particles.len() < target {
            let shooting = playing && self.beat_flash > 0.55 && self.next_rand() > 0.72;
            let (x, y, vx, vy, max_life) = if shooting {
                (
                    self.next_rand() * 0.6,
                    self.next_rand() * 0.35,
                    0.028 + self.next_rand() * 0.02,
                    0.014 + self.next_rand() * 0.012,
                    18 + (self.next_rand() * 14.0) as u16,
                )
            } else {
                (
                    self.next_rand(),
                    0.82 + self.next_rand() * 0.16,
                    (self.next_rand() - 0.5) * 0.014,
                    -(0.008 + self.next_rand() * (if playing { 0.024 } else { 0.007 })),
                    32 + (self.next_rand() * 44.0) as u16,
                )
            };
            let glyph_idx = ((self.next_rand() * 100.0) as usize)
                % if playing && self.beat_flash > 0.25 {
                    6
                } else {
                    4
                };
            self.particles.push(Particle {
                x,
                y,
                vx,
                vy,
                glyph_idx,
                life: 0,
                max_life,
                shooting,
            });
        }
    }
}

pub fn spinner_frame(tick: u64) -> &'static str {
    SPINNER_FRAMES[(tick as usize) % SPINNER_FRAMES.len()]
}

pub struct StarfieldWidget<'a> {
    pub fx: &'a FxState,
    pub playing: bool,
    pub theme: &'a TuiTheme,
}

impl<'a> Widget for StarfieldWidget<'a> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if !self.fx.fx_enabled || area.width < 6 || area.height < 4 {
            return;
        }
        for p in &self.fx.particles {
            let px = area.x + ((p.x * (area.width.saturating_sub(1)) as f32).round() as u16);
            let py = area.y + ((p.y * (area.height.saturating_sub(1)) as f32).round() as u16);
            if px >= area.x + area.width || py >= area.y + area.height {
                continue;
            }
            let cell = buf.get(px, py);
            if cell.symbol != " " {
                continue;
            }
            // Skip trailing cell of a 2-column CJK glyph so particles never corrupt lyric text.
            if px > area.x && buf.get(px - 1, py).symbol.width() > 1 {
                continue;
            }
            let age_ratio = p.life as f32 / p.max_life.max(1) as f32;
            let color = if !self.playing {
                self.theme.subtle
            } else if p.shooting || (self.fx.beat_flash > 0.45 && p.glyph_idx >= 2) {
                self.theme.accent_ink
            } else if age_ratio < 0.45 {
                self.theme.accent
            } else {
                self.theme.subtle
            };
            let ch = if p.shooting {
                '★'
            } else {
                PARTICLE_GLYPHS[p.glyph_idx % PARTICLE_GLYPHS.len()]
            };
            buf.get_mut(px, py)
                .set_char(ch)
                .set_style(Style::default().fg(color));
            if p.shooting && px > area.x {
                let can_tail = buf.get(px - 1, py).symbol == " "
                    && (px - 1 == area.x || buf.get(px - 2, py).symbol.width() <= 1);
                if can_tail {
                    buf.get_mut(px - 1, py)
                        .set_char('─')
                        .set_style(Style::default().fg(self.theme.accent));
                }
            }
        }
    }
}

pub struct SpectrumWidget<'a> {
    pub bands: &'a [f32; 16],
    pub peaks: &'a [f32; 16],
    pub fx: &'a FxState,
    pub playing: bool,
    pub tick: u64,
    pub theme: &'a TuiTheme,
}

impl<'a> Widget for SpectrumWidget<'a> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.width < 4 || area.height < 2 {
            return;
        }
        if !self.fx.fx_enabled {
            Paragraph::new("\n♪ 特效已关闭 (按 e 开启) ♪")
                .alignment(Alignment::Center)
                .style(Style::default().fg(self.theme.subtle))
                .render(area, buf);
            return;
        }

        let cols = area.width as usize;
        let rows = area.height as usize;

        match self.fx.viz_mode {
            VizMode::Aurora => {
                for x in 0..cols {
                    let (level, peak) = sample_band(self.bands, self.peaks, x, cols, self.playing);
                    let total_eighths = (level * (rows * 8) as f32).round() as usize;
                    let peak_row =
                        ((1.0 - peak) * (rows.saturating_sub(1)) as f32).round() as usize;

                    for r in 0..rows {
                        let y = area.y + (rows - 1 - r) as u16;
                        let cell_x = area.x + x as u16;
                        let row_ratio = (r + 1) as f32 / rows as f32;
                        let color = self.theme.spectrum_color(row_ratio);

                        let filled_eighths = total_eighths.saturating_sub(r * 8);
                        let ch = if filled_eighths >= 8 {
                            '█'
                        } else if filled_eighths > 0 {
                            BLOCKS[filled_eighths - 1]
                        } else if (rows - 1 - r) == peak_row && peak > 0.04 {
                            '▔'
                        } else {
                            ' '
                        };
                        if ch != ' ' {
                            let style = if ch == '▔' {
                                Style::default().fg(self.theme.text)
                            } else {
                                Style::default().fg(color)
                            };
                            buf.get_mut(cell_x, y).set_char(ch).set_style(style);
                        }
                    }
                }
            }
            VizMode::Mirror => {
                let mid = rows / 2;
                let half_rows = mid.max(1);
                for x in 0..cols {
                    let (level, _) = sample_band(self.bands, self.peaks, x, cols, self.playing);
                    let total_eighths = (level * (half_rows * 8) as f32).round() as usize;
                    let cell_x = area.x + x as u16;
                    for d in 0..half_rows {
                        let ratio = (d + 1) as f32 / half_rows as f32;
                        let color = self.theme.spectrum_color(ratio);
                        let filled = total_eighths.saturating_sub(d * 8);
                        if filled > 0 {
                            let up_ch = if filled >= 8 {
                                '█'
                            } else {
                                BLOCKS[filled - 1]
                            };
                            let down_ch = if filled >= 8 {
                                '█'
                            } else {
                                UPPER_BLOCKS[filled - 1]
                            };
                            if let Some(y_up) = mid.checked_sub(1 + d) {
                                buf.get_mut(cell_x, area.y + y_up as u16)
                                    .set_char(up_ch)
                                    .set_style(Style::default().fg(color));
                            }
                            let y_down = mid + d;
                            if y_down < rows {
                                buf.get_mut(cell_x, area.y + y_down as u16)
                                    .set_char(down_ch)
                                    .set_style(Style::default().fg(color));
                            }
                        }
                    }
                }
            }
            VizMode::Wave => {
                for x in 0..cols {
                    let (level, _) = sample_band(self.bands, self.peaks, x, cols, self.playing);
                    let amp = if self.playing {
                        (0.18 + level * 0.82).min(1.0)
                    } else {
                        0.08
                    };
                    let p1 = (self.tick as f32 * 0.34) + (x as f32 * 0.25);
                    let p2 = -(self.tick as f32 * 0.22) + (x as f32 * 0.38);
                    let y1 = (((1.0 - ((p1.sin() * 0.5 + 0.5) * amp + (1.0 - amp) * 0.5))
                        * (rows.saturating_sub(1)) as f32)
                        .round() as usize)
                        .min(rows - 1);
                    let y2 = (((1.0
                        - ((p2.cos() * 0.5 + 0.5) * (amp * 0.75) + (1.0 - amp * 0.75) * 0.5))
                        * (rows.saturating_sub(1)) as f32)
                        .round() as usize)
                        .min(rows - 1);
                    let cell_x = area.x + x as u16;
                    buf.get_mut(cell_x, area.y + y2 as u16)
                        .set_char('·')
                        .set_style(Style::default().fg(self.theme.muted));
                    let ch = if level > 0.5 { '◆' } else { '●' };
                    buf.get_mut(cell_x, area.y + y1 as u16)
                        .set_char(ch)
                        .set_style(Style::default().fg(self.theme.accent_ink));
                }
            }
            VizMode::Matrix => {
                for x in 0..cols {
                    let head = self.fx.matrix_drops[x % 128];
                    let head_row = (head * rows as f32) as isize;
                    let cell_x = area.x + x as u16;
                    let trail = if self.playing { 5 } else { 3 };
                    for r in 0..rows {
                        let dist = head_row - r as isize;
                        if dist >= 0 && dist < trail {
                            let glyph = MATRIX_GLYPHS
                                [(x + r + (self.tick as usize / 2)) % MATRIX_GLYPHS.len()];
                            let color = if dist == 0 {
                                self.theme.accent_ink
                            } else if dist <= 2 {
                                self.theme.accent
                            } else {
                                self.theme.subtle
                            };
                            buf.get_mut(cell_x, area.y + r as u16)
                                .set_char(glyph)
                                .set_style(Style::default().fg(color));
                        }
                    }
                }
            }
            VizMode::Pulse => {
                let cx = cols as f32 / 2.0;
                let cy = rows as f32 / 2.0;
                let max_r = (cx / 2.0).min(cy).max(1.5);
                let energy = if self.playing {
                    0.35 + self.fx.bass_energy * 0.65
                } else {
                    0.2
                };
                for r in 0..rows {
                    for x in 0..cols {
                        let dx = (x as f32 - cx) / 2.0;
                        let dy = r as f32 - cy;
                        let dist = (dx * dx + dy * dy).sqrt() / max_r;
                        let ring_dist = ((dist - self.fx.ring_phase).rem_euclid(0.45)) * 2.2;
                        let ch = if dist < 0.22 * energy {
                            if self.fx.beat_flash > 0.4 {
                                '★'
                            } else {
                                '◉'
                            }
                        } else if ring_dist < 0.14 {
                            '○'
                        } else if ring_dist < 0.24 && self.playing {
                            '·'
                        } else {
                            continue;
                        };
                        let color = if dist < 0.28 {
                            self.theme.accent_ink
                        } else if ring_dist < 0.14 {
                            self.theme.accent
                        } else {
                            self.theme.subtle
                        };
                        buf.get_mut(area.x + x as u16, area.y + r as u16)
                            .set_char(ch)
                            .set_style(Style::default().fg(color));
                    }
                }
            }
        }
    }
}

/// Draw the selected effect across the lyric panel, with a quiet gap around text.
pub struct LyricEffectsWidget<'a>(pub SpectrumWidget<'a>);

impl Widget for LyricEffectsWidget<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if !self.0.fx.fx_enabled || area.width == 0 || area.height == 0 {
            return;
        }
        let theme = self.0.theme;
        let mut effects = Buffer::empty(area);
        StarfieldWidget {
            fx: self.0.fx,
            playing: self.0.playing,
            theme,
        }
        .render(area, &mut effects);
        self.0.render(area, &mut effects);

        for y in area.y..area.bottom() {
            // Keep whole lyric lines clear, including spaces between words and
            // the trailing cells of wide CJK characters, with two cells of padding.
            let mut text_range = None;
            for x in area.x..area.right() {
                let symbol = &buf.get(x, y).symbol;
                if !symbol.trim().is_empty() {
                    let left = x.saturating_sub(2).max(area.x);
                    let right = x
                        .saturating_add(symbol.width() as u16 + 2)
                        .min(area.right());
                    text_range = Some(match text_range {
                        Some((start, _)) => (start, right),
                        None => (left, right),
                    });
                }
            }
            for x in area.x..area.right() {
                if text_range.is_some_and(|(start, end)| x >= start && x < end) {
                    continue;
                }
                let effect = effects.get(x, y);
                if effect.symbol == " " || effect.symbol.width() != 1 {
                    continue;
                }
                let color = match (effect.fg, theme.surface) {
                    (Color::Rgb(r, g, b), Color::Rgb(br, bg, bb)) => {
                        let dim = |fg: u8, bg: u8| ((fg as u16 + bg as u16 * 2) / 3) as u8;
                        Color::Rgb(dim(r, br), dim(g, bg), dim(b, bb))
                    }
                    _ => theme.subtle,
                };
                buf.get_mut(x, y).set_symbol(&effect.symbol).set_fg(color);
            }
        }
    }
}

fn sample_band(
    bands: &[f32; 16],
    peaks: &[f32; 16],
    x: usize,
    cols: usize,
    playing: bool,
) -> (f32, f32) {
    let pos = (x as f32 / cols.max(1) as f32) * 15.0;
    let idx = (pos.floor() as usize).min(15);
    let next = (idx + 1).min(15);
    let frac = pos - idx as f32;
    let raw = bands[idx] * (1.0 - frac) + bands[next] * frac;
    let peak_raw = peaks[idx] * (1.0 - frac) + peaks[next] * frac;
    let level = if playing { raw } else { raw * 0.18 }.clamp(0.0, 1.0);
    let peak = if playing { peak_raw } else { peak_raw * 0.18 }.clamp(0.0, 1.0);
    (level, peak)
}

pub struct VinylWidget<'a> {
    pub tick: u64,
    pub playing: bool,
    pub fx_enabled: bool,
    pub beat_flash: f32,
    pub bass_energy: f32,
    pub treble_energy: f32,
    pub title: &'a str,
    pub artist: &'a str,
    pub album: &'a str,
    pub badge: &'a str,
    pub theme: &'a TuiTheme,
}

impl<'a> Widget for VinylWidget<'a> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let phase = if self.playing && self.fx_enabled {
            (self.tick / 2) % 4
        } else {
            0
        };
        let (tl, tr, bl, br) = match phase {
            0 => ("╲", "╱", "╱", "╲"),
            1 => ("│", "─", "─", "│"),
            2 => ("╱", "╲", "╲", "╱"),
            _ => ("─", "│", "│", "─"),
        };
        let center = if self.playing {
            if self.fx_enabled && self.beat_flash > 0.5 {
                "✦"
            } else {
                "◉"
            }
        } else {
            "⏸"
        };
        let ring_color = if !self.playing {
            self.theme.subtle
        } else if self.fx_enabled && self.beat_flash > 0.5 {
            self.theme.accent_ink
        } else {
            self.theme.accent
        };
        let groove_color = if self.playing {
            self.theme.muted
        } else {
            self.theme.border
        };
        let arm = if self.playing { "╲" } else { "│" };
        let vu_l = vu_char(self.bass_energy, self.playing && self.fx_enabled);
        let vu_r = vu_char(self.treble_energy, self.playing && self.fx_enabled);

        let max_w = area.width.saturating_sub(2) as usize;
        let title_str = marquee_text(
            self.title,
            max_w,
            self.tick,
            self.playing && self.fx_enabled,
        );
        let artist_str = truncate_chars(self.artist, max_w);

        let mut lines = vec![
            Line::from(vec![
                Span::styled("      ╭───────────╮  ", Style::default().fg(ring_color)),
                Span::styled("●", Style::default().fg(self.theme.accent_ink)),
            ]),
            Line::from(vec![
                Span::styled(vu_l.to_string(), Style::default().fg(self.theme.accent)),
                Span::styled("   ╭─╯  ", Style::default().fg(ring_color)),
                Span::styled(tl, Style::default().fg(groove_color)),
                Span::styled("  ───  ", Style::default().fg(self.theme.subtle)),
                Span::styled(tr, Style::default().fg(groove_color)),
                Span::styled("  ╰─╮", Style::default().fg(ring_color)),
                Span::styled(arm, Style::default().fg(self.theme.muted)),
                Span::raw(" "),
                Span::styled(vu_r.to_string(), Style::default().fg(self.theme.accent)),
            ]),
            Line::from(vec![
                Span::styled(vu_l.to_string(), Style::default().fg(self.theme.accent_ink)),
                Span::styled("  │   ", Style::default().fg(ring_color)),
                Span::styled("╭───", Style::default().fg(groove_color)),
                Span::styled(
                    center,
                    Style::default()
                        .fg(self.theme.accent_ink)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled("───╮", Style::default().fg(groove_color)),
                Span::styled("   │ ", Style::default().fg(ring_color)),
                Span::styled(arm, Style::default().fg(self.theme.muted)),
                Span::raw(" "),
                Span::styled(vu_r.to_string(), Style::default().fg(self.theme.accent_ink)),
            ]),
            Line::from(vec![
                Span::styled(vu_l.to_string(), Style::default().fg(self.theme.accent)),
                Span::styled("   ╰─╮  ", Style::default().fg(ring_color)),
                Span::styled(bl, Style::default().fg(groove_color)),
                Span::styled("  ───  ", Style::default().fg(self.theme.subtle)),
                Span::styled(br, Style::default().fg(groove_color)),
                Span::styled("  ╭─╯ ", Style::default().fg(ring_color)),
                Span::styled("┘", Style::default().fg(self.theme.accent_ink)),
                Span::raw(" "),
                Span::styled(vu_r.to_string(), Style::default().fg(self.theme.accent)),
            ]),
            Line::from(Span::styled(
                "      ╰───────────╯      ",
                Style::default().fg(ring_color),
            )),
            Line::from(""),
            Line::from(Span::styled(
                title_str,
                Style::default()
                    .fg(self.theme.text)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                artist_str,
                Style::default().fg(self.theme.accent_ink),
            )),
        ];
        if !self.album.is_empty() {
            lines.push(Line::from(Span::styled(
                truncate_chars(self.album, max_w),
                Style::default().fg(self.theme.subtle),
            )));
        }
        if !self.badge.is_empty() {
            lines.push(Line::from(Span::styled(
                format!(" {} ", self.badge),
                Style::default()
                    .bg(self.theme.accent_soft)
                    .fg(self.theme.accent_ink)
                    .add_modifier(Modifier::BOLD),
            )));
        }

        Paragraph::new(lines)
            .alignment(Alignment::Center)
            .render(area, buf);
    }
}

fn vu_char(energy: f32, active: bool) -> char {
    if !active {
        return ' ';
    }
    let idx = ((energy.clamp(0.0, 1.0) * 7.0).round() as usize).min(7);
    BLOCKS[idx]
}

pub fn progress_line(
    width: usize,
    ratio: f64,
    playing: bool,
    tick: u64,
    fx_enabled: bool,
    theme: &TuiTheme,
) -> Line<'static> {
    if width < 6 {
        return Line::from("");
    }
    let ratio = ratio.clamp(0.0, 1.0);
    let filled = ((width as f64) * ratio).round() as usize;
    let filled = filled.min(width.saturating_sub(1));
    let pulse_pos = if playing && fx_enabled && filled > 2 {
        Some(((tick as usize) / 2) % filled)
    } else {
        None
    };

    let mut spans = Vec::with_capacity(filled + 2);
    for i in 0..filled {
        let is_pulse = pulse_pos.is_some_and(|p| i.abs_diff(p) <= 1);
        let color = if is_pulse {
            theme.accent_ink
        } else {
            theme.accent
        };
        spans.push(Span::styled("━", Style::default().fg(color)));
    }
    let knob = if playing {
        if fx_enabled && (tick / 4).is_multiple_of(2) {
            "◉"
        } else {
            "●"
        }
    } else {
        "◆"
    };
    spans.push(Span::styled(
        knob,
        Style::default()
            .fg(theme.accent_ink)
            .add_modifier(Modifier::BOLD),
    ));
    let right_len = width.saturating_sub(filled + 1);
    if right_len > 0 {
        spans.push(Span::styled(
            "─".repeat(right_len),
            Style::default().fg(theme.track),
        ));
    }
    Line::from(spans)
}

pub fn mini_eq_spans(
    bands: &[f32; 16],
    playing: bool,
    fx_enabled: bool,
    theme: &TuiTheme,
) -> Vec<Span<'static>> {
    if !fx_enabled {
        let icon = if playing { "♪" } else { "⏸" };
        return vec![Span::styled(icon, Style::default().fg(theme.accent_ink))];
    }
    let mut spans = Vec::with_capacity(8);
    for idx in (0..16).step_by(2) {
        let level = if playing {
            ((bands[idx] + bands[idx + 1]) * 0.5).clamp(0.0, 1.0)
        } else {
            0.05
        };
        let block_idx = ((level * 7.0).round() as usize).min(7);
        let color = theme.spectrum_color(level);
        spans.push(Span::styled(
            BLOCKS[block_idx].to_string(),
            Style::default().fg(color),
        ));
    }
    spans
}

pub fn marquee_text(s: &str, max_cols: usize, tick: u64, active: bool) -> String {
    if max_cols == 0 {
        return String::new();
    }
    if s.width() <= max_cols || !active {
        return truncate_chars(s, max_cols);
    }
    let chars: Vec<char> = s.chars().collect();
    let sep = [' ', ' ', '·', ' ', ' '];
    let loop_len = chars.len() + sep.len();
    let offset = ((tick / 3) as usize) % loop_len;
    let mut out = String::new();
    let mut used = 0;
    for i in 0..loop_len {
        let idx = (offset + i) % loop_len;
        let ch = if idx < chars.len() {
            chars[idx]
        } else {
            sep[idx - chars.len()]
        };
        let cw = ch.width().unwrap_or(0);
        if used + cw > max_cols {
            break;
        }
        out.push(ch);
        used += cw;
    }
    out
}

pub fn truncate_chars(s: &str, max_cols: usize) -> String {
    if max_cols == 0 {
        return String::new();
    }
    if s.width() <= max_cols {
        return s.to_string();
    }
    if max_cols == 1 {
        return "…".to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    let budget = max_cols - 1;
    for ch in s.chars() {
        let cw = ch.width().unwrap_or(0);
        if used + cw > budget {
            break;
        }
        out.push(ch);
        used += cw;
    }
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::TUI_THEMES;

    #[test]
    fn truncate_and_marquee_respect_display_width_on_cjk() {
        let s = "晴天 - 周杰伦 (Live 版)";
        for max_cols in [0usize, 1, 2, 3, 4, 8, 12, 20, 40] {
            let truncated = truncate_chars(s, max_cols);
            assert!(
                truncated.width() <= max_cols,
                "truncated width {} exceeded max_cols {} ({:?})",
                truncated.width(),
                max_cols,
                truncated
            );
            for tick in [0u64, 3, 9, 27] {
                let mq = marquee_text(s, max_cols, tick, true);
                assert!(
                    mq.width() <= max_cols,
                    "marquee width {} exceeded max_cols {} at tick {} ({:?})",
                    mq.width(),
                    max_cols,
                    tick,
                    mq
                );
            }
        }
        assert_eq!(truncate_chars(s, 0), "");
        assert_eq!(truncate_chars(s, 1), "…");
        assert_eq!(truncate_chars("abc", 3), "abc");
    }

    #[test]
    fn viz_mode_cycles_all_five_modes() {
        let mut m = VizMode::Aurora;
        for _ in 0..5 {
            m = m.next();
        }
        assert_eq!(m, VizMode::Aurora);
        for _ in 0..5 {
            m = m.prev();
        }
        assert_eq!(m, VizMode::Aurora);
        assert_ne!(VizMode::Aurora.next(), VizMode::Aurora.prev());
    }

    #[test]
    fn starfield_preserves_cjk_trailing_cells() {
        let theme = &TUI_THEMES[0];
        let mut fx = FxState::with_enabled(true);
        let bands = [0.85_f32; 16];
        for _ in 0..24 {
            fx.update(&bands, true);
        }

        let area = Rect::new(0, 0, 20, 8);
        let mut buf = Buffer::empty(area);
        // Fill every even/odd pair with a double-width CJK glyph ("你") + trailing space.
        for y in 0..area.height {
            for x in (0..area.width).step_by(2) {
                buf.get_mut(x, y).set_symbol("你");
                buf.get_mut(x + 1, y).set_symbol(" ");
            }
        }

        StarfieldWidget {
            fx: &fx,
            playing: true,
            theme,
        }
        .render(area, &mut buf);

        for y in 0..area.height {
            for x in (0..area.width).step_by(2) {
                assert_eq!(buf.get(x, y).symbol, "你");
                assert_eq!(
                    buf.get(x + 1, y).symbol,
                    " ",
                    "trailing CJK cell corrupted at ({}, {})",
                    x + 1,
                    y
                );
            }
        }
    }

    #[test]
    fn lyric_effects_cover_panel_without_overwriting_text_or_word_spaces() {
        let theme = &TUI_THEMES[0];
        let area = Rect::new(3, 2, 48, 14);
        let bands = [1.0; 16];
        let mut fx = FxState::with_enabled(true);
        for _ in 0..12 {
            fx.update(&bands, true);
        }
        for mode in [
            VizMode::Aurora,
            VizMode::Mirror,
            VizMode::Wave,
            VizMode::Matrix,
            VizMode::Pulse,
        ] {
            fx.viz_mode = mode;
            let mut buf = Buffer::empty(area);
            Paragraph::new("\n\n\n晴天 hello world\n这是翻译 lyrics")
                .alignment(Alignment::Center)
                .style(Style::default().fg(theme.text).bg(theme.surface))
                .render(area, &mut buf);
            let before = buf.clone();
            LyricEffectsWidget(SpectrumWidget {
                bands: &bands,
                peaks: &bands,
                fx: &fx,
                playing: true,
                tick: 12,
                theme,
            })
            .render(area, &mut buf);

            for y in [area.y + 3, area.y + 4] {
                // Both centered lyric lines (including CJK trailing cells and
                // spaces between words) fit inside this protected center region.
                for x in area.x + 16..area.x + 32 {
                    assert_eq!(buf.get(x, y), before.get(x, y), "{mode:?} at {x},{y}");
                }
            }
            assert_ne!(buf, before, "{mode:?} must render an effect");
            if matches!(mode, VizMode::Aurora | VizMode::Mirror) {
                for y in area.y..area.bottom() {
                    for x in [area.x, area.right() - 1] {
                        assert_ne!(
                            buf.get(x, y).symbol,
                            " ",
                            "{mode:?} must fill the panel edges"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn lyric_bars_and_mirror_respond_to_audio_without_particles() {
        let area = Rect::new(3, 2, 48, 15);
        let theme = &TUI_THEMES[0];
        // Do not update FxState: keep particles absent so they cannot make a
        // broken audio-driven effect pass this test.
        let mut fx = FxState::with_enabled(true);
        for mode in [VizMode::Aurora, VizMode::Mirror] {
            fx.viz_mode = mode;
            let render = |level| {
                let mut buf = Buffer::empty(area);
                Paragraph::new("\n\n晴天 hello world")
                    .alignment(Alignment::Center)
                    .render(area, &mut buf);
                LyricEffectsWidget(SpectrumWidget {
                    bands: &[level; 16],
                    peaks: &[level; 16],
                    fx: &fx,
                    playing: true,
                    tick: 12,
                    theme,
                })
                .render(area, &mut buf);
                buf
            };
            let silent = render(0.0);
            let quiet = render(0.25);
            let loud = render(0.85);
            assert_ne!(silent, quiet, "{mode:?} must respond to audio");
            let effect_rows = |buf: &Buffer| {
                (area.y..area.bottom())
                    .filter(|y| buf.get(area.x, *y).symbol != " ")
                    .count()
            };
            assert!(
                effect_rows(&loud) > effect_rows(&quiet),
                "{mode:?} must grow with audio amplitude"
            );
        }
    }

    #[test]
    fn disabled_lyric_effects_leave_the_buffer_unchanged() {
        let theme = &TUI_THEMES[0];
        let area = Rect::new(0, 0, 50, 15);
        let mut buf = Buffer::empty(area);
        Paragraph::new("晴天 hello world").render(area, &mut buf);
        let before = buf.clone();
        LyricEffectsWidget(SpectrumWidget {
            bands: &[1.0; 16],
            peaks: &[1.0; 16],
            fx: &FxState::with_enabled(false),
            playing: true,
            tick: 12,
            theme,
        })
        .render(area, &mut buf);
        assert_eq!(buf, before);
    }

    #[test]
    fn spectrum_and_vinyl_render_safely_across_sizes() {
        let theme = &TUI_THEMES[1];
        let mut fx = FxState::with_enabled(true);
        let bands = [0.6_f32; 16];
        let peaks = [0.8_f32; 16];
        fx.update(&bands, true);

        let modes = [
            VizMode::Aurora,
            VizMode::Mirror,
            VizMode::Wave,
            VizMode::Matrix,
            VizMode::Pulse,
        ];
        for area in [
            Rect::new(0, 0, 0, 0),
            Rect::new(2, 3, 0, 4),
            Rect::new(2, 3, 4, 0),
            Rect::new(2, 3, 1, 1),
            Rect::new(0, 0, 3, 1),
            Rect::new(0, 0, 6, 2),
            Rect::new(2, 3, 41, 13),
            Rect::new(0, 0, 40, 12),
        ] {
            for mode in modes {
                fx.viz_mode = mode;
                let mut buf = Buffer::empty(area);
                SpectrumWidget {
                    bands: &bands,
                    peaks: &peaks,
                    fx: &fx,
                    playing: true,
                    tick: 12,
                    theme,
                }
                .render(area, &mut buf);
                LyricEffectsWidget(SpectrumWidget {
                    bands: &bands,
                    peaks: &peaks,
                    fx: &fx,
                    playing: true,
                    tick: 12,
                    theme,
                })
                .render(area, &mut Buffer::empty(area));
            }

            let mut vbuf = Buffer::empty(area);
            VinylWidget {
                tick: 12,
                playing: true,
                fx_enabled: true,
                beat_flash: fx.beat_flash,
                bass_energy: fx.bass_energy,
                treble_energy: fx.treble_energy,
                title: "夜曲 - 周杰伦",
                artist: "周杰伦",
                album: "十一月的萧邦",
                badge: "FLAC",
                theme,
            }
            .render(area, &mut vbuf);
        }
    }
}
