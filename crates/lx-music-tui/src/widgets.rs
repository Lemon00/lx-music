use crate::theme::TuiTheme;
use ratatui::{
    buffer::Buffer,
    layout::{Alignment, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, Widget},
};

const SPINNER_FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const BLOCKS: &[char] = &['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
const UPPER_BLOCKS: &[char] = &[' ', '▔', '▀', '▀', '█', '█', '█', '█'];
const PARTICLE_GLYPHS: &[char] = &['·', '∘', '✦', '✧', '♪', '♫'];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VizMode {
    Aurora,
    Mirror,
    Wave,
}

impl VizMode {
    pub fn next(self) -> Self {
        match self {
            Self::Aurora => Self::Mirror,
            Self::Mirror => Self::Wave,
            Self::Wave => Self::Aurora,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Aurora => "柱状频谱",
            Self::Mirror => "对称频谱",
            Self::Wave => "律动波纹",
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
}

pub struct FxState {
    pub viz_mode: VizMode,
    pub fx_enabled: bool,
    pub bass_energy: f32,
    pub beat_flash: f32,
    particles: Vec<Particle>,
    rng: u64,
}

impl FxState {
    pub fn with_enabled(fx_enabled: bool) -> Self {
        Self {
            viz_mode: VizMode::Aurora,
            fx_enabled,
            bass_energy: 0.0,
            beat_flash: 0.0,
            particles: Vec::with_capacity(24),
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
            self.beat_flash = 0.0;
            self.particles.clear();
            return;
        }

        let bass = (bands[0] + bands[1] + bands[2]) / 3.0;
        let prev = self.bass_energy;
        self.bass_energy = self.bass_energy * 0.6 + bass * 0.4;
        if playing && bass > prev + 0.08 && bass > 0.25 {
            self.beat_flash = 1.0;
        } else {
            self.beat_flash = (self.beat_flash - 0.12).max(0.0);
        }

        for p in &mut self.particles {
            p.x += p.vx;
            p.y += p.vy;
            p.life += 1;
        }
        self.particles
            .retain(|p| p.life < p.max_life && p.y >= 0.0 && p.y <= 1.0 && p.x >= 0.0 && p.x <= 1.0);

        let target = if playing {
            (8 + (self.bass_energy * 16.0) as usize).min(24)
        } else {
            4
        };
        while self.particles.len() < target {
            let x = self.next_rand();
            let y = 0.85 + self.next_rand() * 0.14;
            let vx = (self.next_rand() - 0.5) * 0.012;
            let vy = -(0.008 + self.next_rand() * (if playing { 0.02 } else { 0.006 }));
            let glyph_idx = ((self.next_rand() * 100.0) as usize)
                % if playing && self.beat_flash > 0.3 { 6 } else { 4 };
            let max_life = 35 + (self.next_rand() * 45.0) as u16;
            self.particles.push(Particle {
                x,
                y,
                vx,
                vy,
                glyph_idx,
                life: 0,
                max_life,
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
            let cell = buf.get_mut(px, py);
            if cell.symbol != " " {
                continue;
            }
            let age_ratio = p.life as f32 / p.max_life.max(1) as f32;
            let color = if !self.playing {
                self.theme.subtle
            } else if self.fx.beat_flash > 0.45 && p.glyph_idx >= 2 {
                self.theme.accent_ink
            } else if age_ratio < 0.45 {
                self.theme.accent
            } else {
                self.theme.subtle
            };
            let ch = PARTICLE_GLYPHS[p.glyph_idx % PARTICLE_GLYPHS.len()];
            cell.set_char(ch).set_style(Style::default().fg(color));
        }
    }
}

pub struct SpectrumWidget<'a> {
    pub bands: &'a [f32; 16],
    pub peaks: &'a [f32; 16],
    pub playing: bool,
    pub mode: VizMode,
    pub tick: u64,
    pub fx_enabled: bool,
    pub theme: &'a TuiTheme,
}

impl<'a> Widget for SpectrumWidget<'a> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.width < 4 || area.height < 2 {
            return;
        }
        if !self.fx_enabled {
            Paragraph::new("\n♪ 特效已关闭 (按 e 开启) ♪")
                .alignment(Alignment::Center)
                .style(Style::default().fg(self.theme.subtle))
                .render(area, buf);
            return;
        }

        let cols = area.width as usize;
        let rows = area.height as usize;

        for x in 0..cols {
            let pos = (x as f32 / cols.max(1) as f32) * 15.0;
            let idx = (pos.floor() as usize).min(15);
            let next = (idx + 1).min(15);
            let frac = pos - idx as f32;
            let raw = self.bands[idx] * (1.0 - frac) + self.bands[next] * frac;
            let peak_raw = self.peaks[idx] * (1.0 - frac) + self.peaks[next] * frac;

            let level = if self.playing { raw } else { raw * 0.18 }.clamp(0.0, 1.0);
            let peak = if self.playing { peak_raw } else { peak_raw * 0.18 }.clamp(0.0, 1.0);

            match self.mode {
                VizMode::Aurora => {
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
                VizMode::Mirror => {
                    let mid = rows / 2;
                    let half_rows = mid.max(1);
                    let total_eighths = (level * (half_rows * 8) as f32).round() as usize;
                    for d in 0..half_rows {
                        let ratio = (d + 1) as f32 / half_rows as f32;
                        let color = self.theme.spectrum_color(ratio);
                        let filled = total_eighths.saturating_sub(d * 8);
                        let cell_x = area.x + x as u16;

                        if filled > 0 {
                            let up_ch = if filled >= 8 { '█' } else { BLOCKS[filled - 1] };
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
                VizMode::Wave => {
                    let phase = (self.tick as f32 * 0.35) + (x as f32 * 0.28);
                    let amp = if self.playing {
                        (0.18 + level * 0.82).min(1.0)
                    } else {
                        0.08
                    };
                    let wave_val = (phase.sin() * 0.5 + 0.5) * amp + (1.0 - amp) * 0.5;
                    let target_row =
                        ((1.0 - wave_val) * (rows.saturating_sub(1)) as f32).round() as usize;
                    let cell_x = area.x + x as u16;
                    for r in 0..rows {
                        let dist = r.abs_diff(target_row);
                        let y = area.y + r as u16;
                        if dist == 0 {
                            let ch = if level > 0.5 { '◆' } else { '●' };
                            buf.get_mut(cell_x, y)
                                .set_char(ch)
                                .set_style(Style::default().fg(self.theme.accent_ink));
                        } else if dist == 1 && level > 0.25 {
                            buf.get_mut(cell_x, y)
                                .set_char('·')
                                .set_style(Style::default().fg(self.theme.accent));
                        }
                    }
                }
            }
        }
    }
}

pub struct VinylWidget<'a> {
    pub tick: u64,
    pub playing: bool,
    pub fx_enabled: bool,
    pub beat_flash: f32,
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

        let max_w = area.width.saturating_sub(2) as usize;
        let title_str = marquee_text(self.title, max_w, self.tick, self.playing && self.fx_enabled);
        let artist_str = truncate_chars(self.artist, max_w);

        let mut lines = vec![
            Line::from(vec![
                Span::styled("      ╭───────────╮  ", Style::default().fg(ring_color)),
                Span::styled("●", Style::default().fg(self.theme.accent_ink)),
            ]),
            Line::from(vec![
                Span::styled("    ╭─╯  ", Style::default().fg(ring_color)),
                Span::styled(tl, Style::default().fg(groove_color)),
                Span::styled("  ───  ", Style::default().fg(self.theme.subtle)),
                Span::styled(tr, Style::default().fg(groove_color)),
                Span::styled("  ╰─╮", Style::default().fg(ring_color)),
                Span::styled(arm, Style::default().fg(self.theme.muted)),
            ]),
            Line::from(vec![
                Span::styled("   │   ", Style::default().fg(ring_color)),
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
            ]),
            Line::from(vec![
                Span::styled("    ╰─╮  ", Style::default().fg(ring_color)),
                Span::styled(bl, Style::default().fg(groove_color)),
                Span::styled("  ───  ", Style::default().fg(self.theme.subtle)),
                Span::styled(br, Style::default().fg(groove_color)),
                Span::styled("  ╭─╯ ", Style::default().fg(ring_color)),
                Span::styled("┘", Style::default().fg(self.theme.accent_ink)),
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
            Line::from(Span::styled(artist_str, Style::default().fg(self.theme.accent_ink))),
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
    let knob = if playing { "●" } else { "◆" };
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

pub fn marquee_text(s: &str, max_chars: usize, tick: u64, active: bool) -> String {
    let chars: Vec<char> = s.chars().collect();
    if max_chars == 0 {
        return String::new();
    }
    if chars.len() <= max_chars || !active {
        return truncate_chars(s, max_chars);
    }
    let sep = [' ', ' ', '·', ' ', ' '];
    let loop_len = chars.len() + sep.len();
    let offset = ((tick / 3) as usize) % loop_len;
    (0..max_chars)
        .map(|i| {
            let idx = (offset + i) % loop_len;
            if idx < chars.len() {
                chars[idx]
            } else {
                sep[idx - chars.len()]
            }
        })
        .collect()
}

pub fn truncate_chars(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    if max_chars <= 1 {
        return "…".to_string();
    }
    let mut out: String = s.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}
