use crate::core::models::{LyricInfo, LyricLine, LyricWord};
use regex::Regex;
use std::sync::OnceLock;

pub fn parse_lrc(raw: &str) -> Vec<LyricLine> {
    parse_lrc_adjusted(raw, 0)
}

fn file_offset(raw: &str) -> i64 {
    raw.lines()
        .filter_map(|line| {
            line.trim()
                .strip_prefix("[offset:")?
                .strip_suffix(']')?
                .trim()
                .parse::<i64>()
                .ok()
        })
        .next_back()
        .unwrap_or(0)
        .clamp(-600_000, 600_000)
}

fn shift_lines(lines: &mut [LyricLine], shift: i64) {
    for line in lines {
        let shifted = i128::from(line.time_ms) + i128::from(shift);
        line.time_ms = shifted.clamp(0, i128::from(u64::MAX)) as u64;
        for word in &mut line.words {
            let start =
                (shifted + i128::from(word.offset_ms)).clamp(0, i128::from(u64::MAX)) as u64;
            let end = (shifted + i128::from(word.offset_ms) + i128::from(word.duration_ms))
                .clamp(0, i128::from(u64::MAX)) as u64;
            word.offset_ms = start.saturating_sub(line.time_ms);
            word.duration_ms = end.saturating_sub(start);
        }
    }
}

fn parse_lrc_adjusted(raw: &str, user_offset: i64) -> Vec<LyricLine> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"\[(\d{1,9}):([0-5]?\d)(?:[.:](\d{1,3}))?]").unwrap());
    let mut lines = Vec::new();
    for line in raw.lines() {
        let text = re.replace_all(line, "").trim().to_string();
        for cap in re.captures_iter(line) {
            let m: u64 = cap
                .get(1)
                .and_then(|m| m.as_str().parse().ok())
                .unwrap_or(0);
            let s: u64 = cap
                .get(2)
                .and_then(|m| m.as_str().parse().ok())
                .unwrap_or(0);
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
    // LRC positive offset means earlier lyrics; user positive offset means later.
    shift_lines(&mut lines, user_offset.saturating_sub(file_offset(raw)));
    lines
}

/// Parse lx-music `lxlyric` (kugou-style): `[mm:ss.ms]<off,dur>字<off,dur>符…`
///
/// Word offsets are relative to the line start. When `lxlyric` is empty, falls
/// back to plain [`parse_lrc`].
pub fn parse_lxlyric(raw: &str) -> Vec<LyricLine> {
    parse_lxlyric_adjusted(raw, 0)
}

fn parse_lxlyric_adjusted(raw: &str, user_offset: i64) -> Vec<LyricLine> {
    if raw.trim().is_empty() {
        return Vec::new();
    }
    static LINE_RE: OnceLock<Regex> = OnceLock::new();
    static WORD_RE: OnceLock<Regex> = OnceLock::new();
    let line_re = LINE_RE
        .get_or_init(|| Regex::new(r"\[(\d{1,9}):([0-5]?\d)(?:[.:](\d{1,3}))?](.*)").unwrap());
    let word_re = WORD_RE.get_or_init(|| Regex::new(r"<(\d+),(\d+)>([^<]*)").unwrap());

    let mut lines = Vec::new();
    for line in raw.lines() {
        let Some(cap) = line_re.captures(line) else {
            continue;
        };
        let m: u64 = cap
            .get(1)
            .and_then(|m| m.as_str().parse().ok())
            .unwrap_or(0);
        let s: u64 = cap
            .get(2)
            .and_then(|m| m.as_str().parse().ok())
            .unwrap_or(0);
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
        lines.push(LyricLine {
            time_ms: m * 60_000 + s * 1000 + ms,
            text: plain,
            words,
        });
    }
    lines.sort_by_key(|l| l.time_ms);
    if lines.is_empty() {
        parse_lrc_adjusted(raw, user_offset)
    } else {
        shift_lines(&mut lines, user_offset.saturating_sub(file_offset(raw)));
        lines
    }
}

/// Prefer lxlyric when enabled and present; otherwise plain LRC.
pub fn active_lines(info: &LyricInfo, prefer_lx: bool) -> Vec<LyricLine> {
    adjusted_lines(info, prefer_lx, 0)
}

pub fn adjusted_lines(info: &LyricInfo, prefer_lx: bool, offset: i64) -> Vec<LyricLine> {
    if prefer_lx {
        if let Some(lx) = info.lxlyric.as_deref() {
            let lines = parse_lxlyric_adjusted(lx, offset);
            if !lines.is_empty() {
                return lines;
            }
        }
    }
    parse_lrc_adjusted(&info.lyric, offset)
}

pub fn current_line(lines: &[LyricLine], pos_ms: u64) -> usize {
    lines
        .partition_point(|line| line.time_ms <= pos_ms)
        .saturating_sub(1)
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
        let end = w.offset_ms.saturating_add(w.duration_ms.max(1));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feature_offsets_combine_before_clamping_and_keep_word_timing() {
        let lyric = LyricInfo {
            lyric: "[offset:2000]\n[00:01.00]hello".into(),
            lxlyric: Some("[offset:2000]\n[00:01.00]<0,1500>你<1500,500>好".into()),
            ..Default::default()
        };
        assert_eq!(adjusted_lines(&lyric, false, 2000)[0].time_ms, 1000);
        let lines = adjusted_lines(&lyric, true, 0);
        assert_eq!(lines[0].time_ms, 0);
        assert_eq!(lines[0].words[0].duration_ms, 500);
        assert_eq!(lines[0].words[1].offset_ms, 500);
        assert_eq!(parse_lrc("[offset:bad]\n[00:01.00]ok")[0].time_ms, 1000);
    }

    #[test]
    fn timed_empty_lines_clear_previous_lyrics_and_long_tracks_parse() {
        let lines = parse_lrc("[00:01.00]hello\n[00:02.00]\n[123:01.234]long\n[00:99]invalid");
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[current_line(&lines, 2500)].text, "");
        assert_eq!(lines[2].time_ms, 7_381_234);
        assert_eq!(
            parse_lxlyric("[123:01.234]<0,500>long")[0].time_ms,
            7_381_234
        );
    }
}
