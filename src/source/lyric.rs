use crate::core::models::{LyricInfo, LyricLine, LyricWord};
use regex::Regex;
use std::sync::OnceLock;

pub fn parse_lrc(raw: &str) -> Vec<LyricLine> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"\[(\d{1,2}):(\d{1,2})(?:[.:](\d{1,3}))?]").unwrap());
    let mut lines = Vec::new();
    for line in raw.lines() {
        let text = re.replace_all(line, "").trim().to_string();
        if text.is_empty() {
            continue;
        }
        for cap in re.captures_iter(line) {
            let m: u64 = cap.get(1).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
            let s: u64 = cap.get(2).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
            let frac = cap.get(3).map(|m| m.as_str()).unwrap_or("0");
            let ms = match frac.len() {
                1 => frac.parse::<u64>().unwrap_or(0) * 100,
                2 => frac.parse::<u64>().unwrap_or(0) * 10,
                _ => frac.parse::<u64>().unwrap_or(0),
            };
            lines.push(LyricLine {
                time_ms: m * 60_000 + s * 1000 + ms,
                text: text.clone(),
                words: Vec::new(),
            });
        }
    }
    lines.sort_by_key(|l| l.time_ms);
    lines
}

/// Parse lx-music `lxlyric` (kugou-style): `[mm:ss.ms]<off,dur>字<off,dur>符…`
///
/// Word offsets are relative to the line start. When `lxlyric` is empty, falls
/// back to plain [`parse_lrc`].
pub fn parse_lxlyric(raw: &str) -> Vec<LyricLine> {
    if raw.trim().is_empty() {
        return Vec::new();
    }
    static LINE_RE: OnceLock<Regex> = OnceLock::new();
    static WORD_RE: OnceLock<Regex> = OnceLock::new();
    let line_re = LINE_RE.get_or_init(|| {
        Regex::new(r"\[(\d{1,2}):(\d{1,2})(?:[.:](\d{1,3}))?](.*)").unwrap()
    });
    let word_re = WORD_RE.get_or_init(|| Regex::new(r"<(\d+),(\d+)>([^<]*)").unwrap());

    let mut lines = Vec::new();
    for line in raw.lines() {
        let Some(cap) = line_re.captures(line) else {
            continue;
        };
        let m: u64 = cap.get(1).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
        let s: u64 = cap.get(2).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
        let frac = cap.get(3).map(|m| m.as_str()).unwrap_or("0");
        let ms = match frac.len() {
            1 => frac.parse::<u64>().unwrap_or(0) * 100,
            2 => frac.parse::<u64>().unwrap_or(0) * 10,
            _ => frac.parse::<u64>().unwrap_or(0),
        };
        let rest = cap.get(4).map(|m| m.as_str()).unwrap_or("").trim();
        let mut words = Vec::new();
        let mut plain = String::new();
        for w in word_re.captures_iter(rest) {
            let off: u64 = w.get(1).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
            let dur: u64 = w.get(2).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
            let text = w.get(3).map(|m| m.as_str()).unwrap_or("").to_string();
            if text.is_empty() {
                continue;
            }
            plain.push_str(&text);
            words.push(LyricWord {
                offset_ms: off,
                duration_ms: dur,
                text,
            });
        }
        if plain.is_empty() {
            plain = word_re.replace_all(rest, "").to_string();
        }
        if plain.trim().is_empty() && words.is_empty() {
            continue;
        }
        lines.push(LyricLine {
            time_ms: m * 60_000 + s * 1000 + ms,
            text: plain,
            words,
        });
    }
    lines.sort_by_key(|l| l.time_ms);
    if lines.is_empty() {
        parse_lrc(raw)
    } else {
        lines
    }
}

/// Prefer lxlyric when enabled and present; otherwise plain LRC.
pub fn active_lines(info: &LyricInfo, prefer_lx: bool) -> Vec<LyricLine> {
    if prefer_lx {
        if let Some(lx) = info.lxlyric.as_deref() {
            let lines = parse_lxlyric(lx);
            if !lines.is_empty() {
                return lines;
            }
        }
    }
    parse_lrc(&info.lyric)
}

pub fn current_line(lines: &[LyricLine], pos_ms: u64) -> usize {
    match lines.iter().rposition(|l| l.time_ms <= pos_ms) {
        Some(i) => i,
        None => 0,
    }
}

/// Fraction 0..1 of how far through the current line's word timings we are.
pub fn line_word_progress(line: &LyricLine, pos_ms: u64) -> f64 {
    if line.words.is_empty() {
        return 0.0;
    }
    let rel = pos_ms.saturating_sub(line.time_ms);
    let mut done_chars = 0usize;
    let total: usize = line.words.iter().map(|w| w.text.chars().count()).sum();
    if total == 0 {
        return 0.0;
    }
    for w in &line.words {
        let end = w.offset_ms + w.duration_ms.max(1);
        let n = w.text.chars().count();
        if rel >= end {
            done_chars += n;
        } else if rel > w.offset_ms {
            let frac = (rel - w.offset_ms) as f64 / w.duration_ms.max(1) as f64;
            return (done_chars as f64 + n as f64 * frac.clamp(0.0, 1.0)) / total as f64;
        } else {
            break;
        }
    }
    (done_chars as f64 / total as f64).clamp(0.0, 1.0)
}

pub fn display_text(info: &LyricInfo, show_trans: bool, show_roma: bool) -> String {
    let mut out = info.lyric.clone();
    if show_trans {
        if let Some(t) = &info.tlyric {
            out.push('\n');
            out.push_str(t);
        }
    }
    if show_roma {
        if let Some(r) = &info.rlyric {
            out.push('\n');
            out.push_str(r);
        }
    }
    out
}
