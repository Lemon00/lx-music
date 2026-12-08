//! Playlist (.m3u / .m3u8 / .pls / .asx) and HLS media playlist resolution.

use super::models::{RadioStation, ResolvedStream, StreamKind};
use once_cell::sync::Lazy;
use regex::Regex;
use reqwest::blocking::Client;
use std::collections::HashSet;
use std::time::Duration;

const STREAM_UA: &str = "LXMusicRadio/1.0 (compatible; VLC/3.0)";
const PLAYLIST_FETCH_LIMIT: usize = 512 * 1024;
const MAX_CANDIDATES: usize = 32;

static ASX_HREF_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"(?i)href\s*=\s*["']([^"']+)["']"#).unwrap());

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HlsSegment {
    pub url: String,
    pub sequence: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HlsMediaPlaylist {
    pub target_duration_secs: u64,
    pub media_sequence: u64,
    pub segments: Vec<HlsSegment>,
}

pub fn collect_candidates(station: &RadioStation, client: &Client) -> Vec<ResolvedStream> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in [&station.url_resolved, &station.url]
        .into_iter()
        .chain(station.alternate_urls.iter())
    {
        let raw = raw.trim();
        if !reqwest::Url::parse(raw).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
            || !seen.insert(raw.to_string())
        {
            continue;
        }
        let resolved = resolve_url_to_streams(raw, client, 0);
        for item in resolved {
            if seen.insert(item.url.clone()) {
                out.push(item);
            } else if out.iter().all(|existing| existing.url != item.url) {
                out.push(item);
            }
            if out.len() >= MAX_CANDIDATES {
                return out;
            }
        }
        // Keep the original URL as a fallback if it wasn't an HLS/playlist or if
        // probing returned nothing.
        if out.iter().all(|existing| existing.url != raw) {
            let kind = if looks_like_hls_url(raw) {
                StreamKind::Hls
            } else {
                StreamKind::Progressive
            };
            out.push(ResolvedStream {
                url: raw.to_string(),
                kind,
            });
        }
        if out.len() >= MAX_CANDIDATES {
            break;
        }
    }
    out
}

fn resolve_url_to_streams(url: &str, client: &Client, depth: u8) -> Vec<ResolvedStream> {
    if depth >= 2 || !looks_like_playlist_url(url) {
        return Vec::new();
    }
    let Ok(resp) = client
        .get(url)
        .header("User-Agent", STREAM_UA)
        .header("Accept", "*/*")
        .timeout(Duration::from_secs(12))
        .send()
    else {
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let final_url = resp.url().to_string();
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_lowercase();
    let Ok(text) = read_bounded_text(resp, PLAYLIST_FETCH_LIMIT) else {
        return Vec::new();
    };

    if is_hls_master(&text) {
        if let Some(variant) = select_hls_variant(&text, &final_url) {
            return vec![ResolvedStream {
                url: variant,
                kind: StreamKind::Hls,
            }];
        }
    }
    if is_hls_media(&text) {
        return vec![ResolvedStream {
            url: final_url,
            kind: StreamKind::Hls,
        }];
    }

    let path_lower = reqwest::Url::parse(&final_url)
        .map(|u| u.path().to_lowercase())
        .unwrap_or_default();
    let trimmed = text.trim_start();
    let entries = if content_type.contains("mpegurl")
        || path_lower.ends_with(".m3u")
        || path_lower.ends_with(".m3u8")
        || trimmed.starts_with("#EXTM3U")
        || trimmed.starts_with("#EXTINF")
    {
        parse_m3u(&text, &final_url)
    } else if content_type.contains("scpls")
        || content_type.contains("pls")
        || path_lower.ends_with(".pls")
        || trimmed.to_ascii_lowercase().contains("[playlist]")
    {
        parse_pls(&text, &final_url)
    } else if content_type.contains("asx") || path_lower.ends_with(".asx") {
        parse_asx(&text, &final_url)
    } else {
        Vec::new()
    };

    let mut out = Vec::new();
    for entry in entries {
        if looks_like_playlist_url(&entry) && entry != final_url {
            let nested = resolve_url_to_streams(&entry, client, depth + 1);
            if !nested.is_empty() {
                out.extend(nested);
                continue;
            }
        }
        out.push(ResolvedStream {
            kind: if looks_like_hls_url(&entry) {
                StreamKind::Hls
            } else {
                StreamKind::Progressive
            },
            url: entry,
        });
    }
    out
}

fn looks_like_playlist_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let path = reqwest::Url::parse(&lower)
        .map(|u| u.path().to_string())
        .unwrap_or(lower.clone());
    [".m3u", ".m3u8", ".pls", ".asx"]
        .iter()
        .any(|ext| path.ends_with(ext) || lower.contains(&format!("{ext}?")))
}

pub fn looks_like_hls_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let path = reqwest::Url::parse(&lower)
        .map(|u| u.path().to_string())
        .unwrap_or(lower.clone());
    path.ends_with(".m3u8") || lower.contains(".m3u8?")
}

pub fn is_hls_master(text: &str) -> bool {
    text.contains("#EXT-X-STREAM-INF")
}

pub fn is_hls_media(text: &str) -> bool {
    text.contains("#EXT-X-TARGETDURATION") || text.contains("#EXT-X-MEDIA-SEQUENCE")
}

pub fn select_hls_variant(text: &str, base_url: &str) -> Option<String> {
    let mut best: Option<(u64, String)> = None;
    let mut pending_bw: Option<u64> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(attrs) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            let mut bw = 128_000u64;
            for part in attrs.split(',') {
                if let Some(val) = part.trim().strip_prefix("BANDWIDTH=") {
                    if let Ok(parsed) = val.trim().parse::<u64>() {
                        bw = parsed;
                    }
                }
            }
            pending_bw = Some(bw);
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if let Some(bw) = pending_bw.take() {
            if let Some(abs) = join_http_url(base_url, line) {
                // Prefer moderate audio-friendly bitrate (64k-256k), else highest up to a cap.
                let score = if (64_000..=320_000).contains(&bw) {
                    1_000_000_000 + bw
                } else {
                    bw
                };
                if best
                    .as_ref()
                    .is_none_or(|(best_score, _)| score > *best_score)
                {
                    best = Some((score, abs));
                }
            }
        }
    }
    best.map(|(_, url)| url)
}

pub fn parse_hls_segments(text: &str, base_url: &str) -> HlsMediaPlaylist {
    let mut target_duration_secs = 4u64;
    let mut media_sequence = 0u64;
    let mut next_seq = 0u64;
    let mut segments = Vec::new();
    let mut expect_segment = false;

    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(val) = line.strip_prefix("#EXT-X-TARGETDURATION:") {
            if let Ok(secs) = val.trim().parse::<f64>() {
                target_duration_secs = secs.ceil().max(1.0) as u64;
            }
            continue;
        }
        if let Some(val) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            if let Ok(seq) = val.trim().parse::<u64>() {
                media_sequence = seq;
                next_seq = seq;
            }
            continue;
        }
        if line.starts_with("#EXTINF:") {
            expect_segment = true;
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if expect_segment {
            expect_segment = false;
            if let Some(url) = join_http_url(base_url, line) {
                segments.push(HlsSegment {
                    url,
                    sequence: next_seq,
                });
                next_seq = next_seq.saturating_add(1);
            }
        }
    }

    HlsMediaPlaylist {
        target_duration_secs,
        media_sequence,
        segments,
    }
}

pub fn parse_m3u(text: &str, base_url: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(url) = join_http_url(base_url, line) {
            out.push(url);
            if out.len() >= 5 {
                break;
            }
        }
    }
    out
}

pub fn parse_pls(text: &str, base_url: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if !line.to_ascii_lowercase().starts_with("file") {
            continue;
        }
        let Some((_, value)) = line.split_once('=') else {
            continue;
        };
        if let Some(url) = join_http_url(base_url, value.trim()) {
            out.push(url);
            if out.len() >= 5 {
                break;
            }
        }
    }
    out
}

pub fn parse_asx(text: &str, base_url: &str) -> Vec<String> {
    let mut out = Vec::new();
    for caps in ASX_HREF_RE.captures_iter(text) {
        if let Some(url) = join_http_url(base_url, caps[1].trim()) {
            out.push(url);
            if out.len() >= 5 {
                break;
            }
        }
    }
    out
}

pub fn join_http_url(base_url: &str, raw: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(raw)
        .ok()
        .or_else(|| reqwest::Url::parse(base_url).ok()?.join(raw).ok())?;
    matches!(parsed.scheme(), "http" | "https").then(|| parsed.to_string())
}

fn read_bounded_text(resp: reqwest::blocking::Response, limit: usize) -> anyhow::Result<String> {
    use std::io::Read;
    let mut buf = Vec::new();
    resp.take((limit + 1) as u64).read_to_end(&mut buf)?;
    anyhow::ensure!(buf.len() <= limit, "播放列表响应过大");
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_m3u_pls_and_asx_with_relative_urls() {
        let m3u = "#EXTM3U\n#EXTINF:-1,Test\n/stream/aac\nhttps://cdn.example.com/alt.mp3\n";
        assert_eq!(
            parse_m3u(m3u, "https://radio.example.com/list.m3u"),
            vec![
                "https://radio.example.com/stream/aac",
                "https://cdn.example.com/alt.mp3"
            ]
        );

        let pls = "[playlist]\nNumberOfEntries=2\nFile1=http://a.example.com/1\nFile2=/2.mp3\n";
        assert_eq!(
            parse_pls(pls, "http://a.example.com/play.pls"),
            vec!["http://a.example.com/1", "http://a.example.com/2.mp3"]
        );

        let asx =
            r#"<ASX version="3.0"><Entry><Ref href="https://b.example.com/live"/></Entry></ASX>"#;
        assert_eq!(
            parse_asx(asx, "https://b.example.com/x.asx"),
            vec!["https://b.example.com/live"]
        );
    }

    #[test]
    fn detects_and_parses_hls_master_and_media_playlists() {
        let master = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=64000\nlow.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=192000\nhigh.m3u8\n";
        assert!(is_hls_master(master));
        assert_eq!(
            select_hls_variant(master, "https://live.example.com/master.m3u8").as_deref(),
            Some("https://live.example.com/high.m3u8")
        );

        let media = "#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:42\n#EXTINF:6.0,\nseg42.aac\n#EXTINF:6.0,\nseg43.aac\n";
        assert!(is_hls_media(media));
        let parsed = parse_hls_segments(media, "https://live.example.com/ch1/index.m3u8");
        assert_eq!(parsed.target_duration_secs, 6);
        assert_eq!(parsed.media_sequence, 42);
        assert_eq!(parsed.segments.len(), 2);
        assert_eq!(parsed.segments[0].sequence, 42);
        assert_eq!(
            parsed.segments[1].url,
            "https://live.example.com/ch1/seg43.aac"
        );
    }
}
#[test]
fn backup_lines_are_ordered_deduplicated_and_limited_to_http() {
    let station = RadioStation {
        url: "https://example.test/primary.mp3".into(),
        alternate_urls: vec![
            "https://example.test/primary.mp3".into(),
            "mms://example.test/old".into(),
            "https://example.test/backup.mp3".into(),
        ],
        ..Default::default()
    };
    let streams = collect_candidates(&station, &Client::new());
    assert_eq!(streams.len(), 2);
    assert_eq!(streams[0].url, station.url);
    assert_eq!(streams[1].url, "https://example.test/backup.mp3");
}
