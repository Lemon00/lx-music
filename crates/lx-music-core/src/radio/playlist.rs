//! Playlist (.m3u / .m3u8 / .pls / .asx) and HLS media playlist resolution.

use super::models::{RadioStation, ResolvedStream, StreamKind};
use once_cell::sync::Lazy;
use regex::Regex;
use reqwest::blocking::Client;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;

const PLAYLIST_FETCH_LIMIT: usize = 512 * 1024;
pub(crate) const MAX_CANDIDATES: usize = 33;

static ASX_HREF_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"(?i)href\s*=\s*["']([^"']+)["']"#).unwrap());

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HlsKey {
    pub url: String,
    pub iv: Option<[u8; 16]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HlsInitMap {
    pub key: Option<Arc<HlsKey>>,
    pub url: String,
    pub byte_range: Option<Range<u64>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HlsSegment {
    pub key: Option<Arc<HlsKey>>,
    pub url: String,
    pub sequence: u64,
    /// Partial segments share the media sequence of their eventual parent.
    pub part: Option<u32>,
    pub independent: bool,
    pub gap: bool,
    /// A local cut, or an absolute period change when the tag slid out of view.
    pub discontinuity: bool,
    pub discontinuity_sequence: u64,
    /// Absolute byte offsets in `url`, with an exclusive end.
    pub byte_range: Option<Range<u64>>,
    /// Shared by all segments in the scope of the same EXT-X-MAP tag.
    pub init_map: Option<Arc<HlsInitMap>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HlsMediaPlaylist {
    pub target_duration_secs: u64,
    pub part_target_ms: Option<u64>,
    pub media_sequence: u64,
    pub has_media_sequence: bool,
    pub has_discontinuity_sequence: bool,
    pub end_list: bool,
    pub segments: Vec<HlsSegment>,
}

/// Keep the public resolver compatible with callers that already supply a client.
/// Network resolution now happens only when a route is actually attempted.
pub fn collect_candidates(station: &RadioStation, _client: &Client) -> Vec<ResolvedStream> {
    station_routes(station)
}

pub(crate) fn station_routes(station: &RadioStation) -> Vec<ResolvedStream> {
    let mut seen = HashSet::new();
    [&station.url_resolved, &station.url]
        .into_iter()
        .chain(&station.alternate_urls)
        .map(|url| url.trim())
        .filter(|url| is_supported_route_url(url) && seen.insert(*url))
        .take(MAX_CANDIDATES)
        .map(|url| route(url.to_owned()))
        .collect()
}

/// Build one playback candidate from an already validated station URL.
pub fn route(url: String) -> ResolvedStream {
    let kind = if looks_like_hls_url(&url) {
        StreamKind::Hls
    } else {
        StreamKind::Progressive
    };
    ResolvedStream { url, kind }
}

pub(crate) fn parse_station_playlist(
    text: &str,
    final_url: &str,
    content_type: &str,
) -> Vec<String> {
    let path_lower = reqwest::Url::parse(final_url)
        .map(|u| u.path().to_lowercase())
        .unwrap_or_default();
    let trimmed = text.trim_start();
    if content_type.contains("mpegurl")
        || path_lower.ends_with(".m3u")
        || path_lower.ends_with(".m3u8")
        || trimmed.starts_with("#EXTM3U")
        || trimmed.starts_with("#EXTINF")
    {
        parse_m3u(text, final_url)
    } else if content_type.contains("scpls")
        || content_type.contains("pls")
        || path_lower.ends_with(".pls")
        || trimmed.to_ascii_lowercase().contains("[playlist]")
    {
        parse_pls(text, final_url)
    } else if content_type.contains("asx")
        || content_type.contains("x-ms-asf")
        || path_lower.ends_with(".asx")
        || trimmed.to_ascii_lowercase().contains("<asx")
    {
        parse_asx(text, final_url)
    } else {
        Vec::new()
    }
}

pub(crate) fn is_supported_route_url(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|parsed| matches!(parsed.scheme(), "http" | "https"))
}

pub(crate) fn looks_like_playlist_url(url: &str) -> bool {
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
    text.contains("#EXT-X-ENDLIST")
        || text.contains("#EXT-X-TARGETDURATION")
        || text.contains("#EXT-X-MEDIA-SEQUENCE")
        || text.contains("#EXT-X-BYTERANGE:")
        || text.contains("#EXT-X-MAP:")
        || text.contains("#EXT-X-KEY:")
        || text.contains("#EXT-X-GAP")
        || text.contains("#EXT-X-PART:")
        || text.contains("#EXT-X-DISCONTINUITY")
}

pub fn select_hls_variant(text: &str, base_url: &str) -> Option<String> {
    let mut best = None;
    let mut pending = None;
    for line in text.lines().map(str::trim) {
        if let Some(attrs) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            pending = Attributes::parse(attrs);
        } else if !line.is_empty() && !line.starts_with('#') {
            let Some(attrs) = pending.take() else {
                continue;
            };
            let Some(url) = join_http_url(base_url, line) else {
                continue;
            };
            let bw = attrs
                .get("BANDWIDTH")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(128_000);
            // Our native AAC decoder does not reconstruct SBR/PS. Prefer a
            // declared LC variant over HE-AAC rather than losing the high band.
            let codecs = attrs.quoted("CODECS").unwrap_or_default();
            let core_only = codecs.split(',').map(str::trim).any(|codec| {
                codec.eq_ignore_ascii_case("mp4a.40.5") || codec.eq_ignore_ascii_case("mp4a.40.29")
            });
            let score = (!core_only, (64_000..=320_000).contains(&bw), bw);
            if best.as_ref().is_none_or(|(old, _, _)| score > *old) {
                best = Some((score, url, attrs.quoted("AUDIO")));
            }
        }
    }
    let (_, variant, group) = best?;
    let Some(group) = group else {
        return Some(variant);
    };
    // Renditions may follow the variants. An omitted URI means the audio is
    // carried in the variant itself, not in an unrelated audio group.
    let mut audio = None;
    for line in text.lines() {
        let Some(attrs) = line
            .trim()
            .strip_prefix("#EXT-X-MEDIA:")
            .and_then(Attributes::parse)
        else {
            continue;
        };
        if attrs.get("TYPE") != Some("AUDIO") || attrs.quoted("GROUP-ID") != Some(group) {
            continue;
        }
        let url = match attrs.get("URI") {
            Some(_) => {
                let Some(url) = attrs.quoted("URI").and_then(|s| join_http_url(base_url, s)) else {
                    continue;
                };
                Some(url)
            }
            None => None,
        };
        let rank = (
            attrs.get("DEFAULT") == Some("YES"),
            attrs.get("AUTOSELECT") == Some("YES"),
        );
        if audio.as_ref().is_none_or(|(old, _)| rank > *old) {
            audio = Some((rank, url));
        }
    }
    Some(audio.and_then(|(_, url)| url).unwrap_or(variant))
}

fn parse_byte_range(spec: &str, url: &str, previous: Option<&HlsSegment>) -> Option<Range<u64>> {
    fn decimal(s: &str) -> Option<u64> {
        if !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse().ok()
    }
    let (length, start) = match spec.split_once('@') {
        Some((length, offset)) => (length, decimal(offset)?),
        None => {
            // RFC 8216 §4.3.2.2: no offset means the immediately preceding
            // segment must itself be a range of this same resource.
            let previous = previous.filter(|segment| segment.url == url)?;
            (spec, previous.byte_range.as_ref()?.end)
        }
    };
    let length = decimal(length).filter(|&n| n > 0)?;
    Some(start..start.checked_add(length)?)
}

// Preserve quotes so callers can distinguish enumerations from quoted strings.
// A quoted URI or CODECS value may itself contain commas.
struct Attributes<'a>(HashMap<&'a str, &'a str>);

impl<'a> Attributes<'a> {
    fn parse(mut attrs: &'a str) -> Option<Self> {
        let mut fields = HashMap::new();
        loop {
            let (name, raw) = attrs.split_once('=')?;
            let name = name.trim();
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
            {
                return None;
            }
            let raw = raw.trim_start();
            let end = match raw.strip_prefix('"') {
                Some(quoted) => quoted.find('"')? + 2,
                None => raw.find(',').unwrap_or(raw.len()),
            };
            let value = raw[..end].trim_end();
            if value.is_empty() || fields.insert(name, value).is_some() {
                return None;
            }
            let tail = raw[end..].trim_start();
            if tail.is_empty() {
                return Some(Self(fields));
            }
            attrs = tail.strip_prefix(',')?;
        }
    }

    fn get(&self, name: &str) -> Option<&'a str> {
        self.0.get(name).copied()
    }

    fn quoted(&self, name: &str) -> Option<&'a str> {
        let value = self.get(name)?.strip_prefix('"')?.strip_suffix('"')?;
        (!value.trim().is_empty()).then_some(value)
    }

    fn resource(
        &self,
        base_url: &str,
        previous: Option<&HlsSegment>,
    ) -> Option<(String, Option<Range<u64>>)> {
        let url = join_http_url(base_url, self.quoted("URI")?)?;
        let range = match self.get("BYTERANGE") {
            Some(_) => Some(parse_byte_range(self.quoted("BYTERANGE")?, &url, previous)?),
            None => None,
        };
        Some((url, range))
    }
}

fn parse_key(attrs: &str, base_url: &str) -> Result<Option<Arc<HlsKey>>, &'static str> {
    const INVALID: &str = "HLS 密钥描述无效";
    let attrs = Attributes::parse(attrs).ok_or(INVALID)?;
    match attrs.get("METHOD") {
        Some("NONE") if attrs.0.len() == 1 => return Ok(None),
        Some("AES-128") if matches!(attrs.get("KEYFORMAT"), None | Some("\"identity\"")) => (),
        _ => return Err("不支持的 HLS 加密方式"),
    }
    let url = join_http_url(base_url, attrs.quoted("URI").ok_or(INVALID)?).ok_or(INVALID)?;
    let iv = if let Some(value) = attrs.get("IV") {
        let digits = value
            .strip_prefix("0x")
            .or_else(|| value.strip_prefix("0X"))
            .ok_or(INVALID)?;
        if digits.len() > 32 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(INVALID);
        }
        Some(
            u128::from_str_radix(digits, 16)
                .map_err(|_| INVALID)?
                .to_be_bytes(),
        )
    } else {
        None
    };
    Ok(Some(Arc::new(HlsKey { url, iv })))
}

/// Keep the public parser infallible, but never expose part of a malformed
/// playlist as a list of playable whole resources.
pub fn parse_hls_segments(text: &str, base_url: &str) -> HlsMediaPlaylist {
    try_parse_hls_segments(text, base_url).unwrap_or_default()
}

pub(crate) fn try_parse_hls_segments(
    text: &str,
    base_url: &str,
) -> Result<HlsMediaPlaylist, &'static str> {
    parse_hls_window(text, base_url, None)
}

fn part_duration(value: Option<&str>) -> Result<u64, &'static str> {
    let secs = value
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|s| s.is_finite() && *s > 0.0)
        .ok_or("HLS 部分分片时长无效")?;
    Ok((secs * 1000.0).ceil() as u64)
}

pub(crate) fn parse_hls_window(
    text: &str,
    base_url: &str,
    previous: Option<&HlsSegment>,
) -> Result<HlsMediaPlaylist, &'static str> {
    const INVALID_RANGE: &str = "HLS 分片字节范围无效";
    let mut target_duration_secs = 4u64;
    let mut media_sequence = 0u64;
    let mut has_media_sequence = false;
    let mut next_seq = 0u64;
    let mut discontinuity = false;
    let mut discontinuity_sequence = 0u64;
    let mut has_discontinuity_sequence = false;
    let mut end_list = false;
    let mut segments: Vec<HlsSegment> = Vec::new();
    let mut parts = Vec::new();
    let mut part_index = 0;
    let mut part_target_ms = None;
    let mut part_gap = false;
    let mut gap = false;
    let mut expect_segment = false;
    let mut pending_range = None;
    let mut init_map = None;
    let mut key = None;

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
                has_media_sequence = true;
                next_seq = seq;
            }
            continue;
        }
        if let Some(val) = line.strip_prefix("#EXT-X-DISCONTINUITY-SEQUENCE:") {
            if has_discontinuity_sequence
                || discontinuity
                || !segments.is_empty()
                || !parts.is_empty()
            {
                return Err("HLS 断点序号位置无效");
            }
            discontinuity_sequence = val.trim().parse().map_err(|_| "HLS 断点序号无效")?;
            has_discontinuity_sequence = true;
            continue;
        }
        if line == "#EXT-X-ENDLIST" {
            end_list = true;
            continue;
        }
        if line == "#EXT-X-DISCONTINUITY" {
            discontinuity_sequence = discontinuity_sequence
                .checked_add(1)
                .ok_or("HLS 断点序号溢出")?;
            discontinuity = true;
            continue;
        }
        if let Some(tag) = line.strip_prefix("#EXT-X-KEY") {
            key = parse_key(tag.strip_prefix(':').ok_or("HLS 密钥描述无效")?, base_url)?;
            continue;
        }
        if let Some(tag) = line.strip_prefix("#EXT-X-MAP") {
            if key.as_ref().is_some_and(|k| k.iv.is_none()) {
                return Err("加密的 HLS 初始化片段必须指定 IV");
            }
            let (url, byte_range) = tag
                .strip_prefix(':')
                .and_then(Attributes::parse)
                .and_then(|attrs| attrs.resource(base_url, segments.last()))
                .ok_or("HLS 初始化片段描述无效")?;
            init_map = Some(Arc::new(HlsInitMap {
                url,
                byte_range,
                key: key.clone(),
            }));
            continue;
        }
        if let Some(tag) = line.strip_prefix("#EXT-X-PART-INF:") {
            let attrs = Attributes::parse(tag).ok_or("HLS 部分分片描述无效")?;
            part_target_ms = Some(part_duration(attrs.get("PART-TARGET"))?);
            continue;
        }
        if let Some(tag) = line.strip_prefix("#EXT-X-PART:") {
            let attrs = Attributes::parse(tag).ok_or("HLS 部分分片描述无效")?;
            part_target_ms.get_or_insert(part_duration(attrs.get("DURATION"))?);
            let (url, byte_range) = attrs
                .resource(base_url, parts.last())
                .ok_or("HLS 部分分片地址或范围无效")?;
            let part = part_index;
            part_index += 1;
            if attrs.get("GAP") == Some("YES") {
                part_gap = true;
                continue;
            }
            parts.push(HlsSegment {
                url,
                byte_range,
                sequence: next_seq,
                part: Some(part),
                gap: false,
                independent: attrs.get("INDEPENDENT") == Some("YES"),
                key: key.clone(),
                init_map: init_map.clone(),
                discontinuity: (discontinuity && part == 0) || part_gap,
                discontinuity_sequence,
            });
            part_gap = false;
            continue;
        }
        if let Some(tag) = line.strip_prefix("#EXT-X-BYTERANGE") {
            if pending_range.is_some() {
                return Err(INVALID_RANGE);
            }
            pending_range = Some(tag.strip_prefix(':').ok_or(INVALID_RANGE)?);
            continue;
        }
        if line == "#EXT-X-GAP" {
            gap = true;
            continue;
        }
        if line.starts_with("#EXTINF:") {
            expect_segment = true;
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if !expect_segment {
            if pending_range.is_some() {
                return Err(INVALID_RANGE);
            }
            continue;
        }
        expect_segment = false;
        let missing = std::mem::take(&mut gap);
        let Some(url) = join_http_url(base_url, line) else {
            // Skipping a URI must not link implicit offsets across resources.
            if pending_range.is_some() || segments.last().is_some_and(|s| s.byte_range.is_some()) {
                return Err(INVALID_RANGE);
            }
            continue;
        };
        let byte_range = pending_range
            .take()
            .map(|spec| parse_byte_range(spec, &url, segments.last()).ok_or(INVALID_RANGE))
            .transpose()?;
        // Prefer a single completed parent, unless this decoder has already
        // started its parts. In that case finish the remaining parts instead
        // of fetching the overlapping parent as a second copy of the audio.
        let continuing = previous
            .filter(|prev| prev.part.is_some())
            .is_some_and(|prev| {
                if has_media_sequence {
                    prev.sequence == next_seq
                } else {
                    parts
                        .iter()
                        .any(|p| p.url == prev.url && p.byte_range == prev.byte_range)
                }
            });
        if continuing && !parts.is_empty() {
            segments.append(&mut parts);
        } else {
            parts.clear();
            segments.push(HlsSegment {
                url,
                sequence: next_seq,
                part: None,
                independent: true,
                gap: missing,
                key: key.clone(),
                discontinuity,
                discontinuity_sequence,
                byte_range,
                init_map: init_map.clone(),
            });
        }
        part_index = 0;
        part_gap = false;
        discontinuity = false;
        next_seq = next_seq.saturating_add(1);
    }
    if pending_range.is_some() {
        return Err(INVALID_RANGE);
    }

    segments.append(&mut parts);
    Ok(HlsMediaPlaylist {
        target_duration_secs,
        part_target_ms,
        media_sequence,
        has_media_sequence,
        has_discontinuity_sequence,
        end_list,
        segments,
    })
}

// Count usable, distinct child endpoints, not comments, empty fields or
// duplicates. Keep the same five-entry limit for every playlist format.
fn playlist_urls<'a>(base: &str, entries: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut urls = Vec::new();
    for raw in entries.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(url) = join_http_url(base, raw).filter(|url| !urls.contains(url)) {
            urls.push(url);
            if urls.len() == 5 {
                break;
            }
        }
    }
    urls
}

pub fn parse_m3u(text: &str, base_url: &str) -> Vec<String> {
    playlist_urls(
        base_url,
        text.lines().filter(|l| !l.trim_start().starts_with('#')),
    )
}

pub fn parse_pls(text: &str, base_url: &str) -> Vec<String> {
    playlist_urls(
        base_url,
        text.lines().filter_map(|line| {
            let (key, value) = line.trim_start().split_once('=')?;
            key.get(..4)?.eq_ignore_ascii_case("file").then_some(value)
        }),
    )
}

pub fn parse_asx(text: &str, base_url: &str) -> Vec<String> {
    playlist_urls(
        base_url,
        ASX_HREF_RE
            .captures_iter(text)
            .filter_map(|c| Some(c.get(1)?.as_str())),
    )
}

pub fn join_http_url(base_url: &str, raw: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(raw)
        .ok()
        .or_else(|| reqwest::Url::parse(base_url).ok()?.join(raw).ok())?;
    matches!(parsed.scheme(), "http" | "https").then(|| parsed.to_string())
}

pub(crate) fn read_playlist(
    mut resp: impl std::io::Read,
    deadline: Instant,
    cancelled: &dyn Fn() -> bool,
) -> Result<String, String> {
    // A per-read idle timeout alone cannot bound a slow drip.
    let mut buf = Vec::new();
    let mut chunk = [0; 8192];
    let check = || -> Result<(), String> {
        if cancelled() {
            return Err("播放已取消".into());
        }
        if Instant::now() >= deadline {
            return Err("读取播放列表超时".into());
        }
        Ok(())
    };
    check()?;
    loop {
        let n = resp.read(&mut chunk).map_err(|_| "读取播放列表失败")?;
        check()?;
        if n == 0 {
            break;
        }
        if buf.len() + n > PLAYLIST_FETCH_LIMIT {
            return Err("播放列表响应过大".into());
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    Ok(String::from_utf8_lossy(buf.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&buf)).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlist_read_bounds_total_time_and_bytes_including_the_prefix() {
        use std::time::Duration;
        let deadline = Instant::now() + Duration::from_secs(2);
        let full = vec![b'x'; PLAYLIST_FETCH_LIMIT];
        assert_eq!(
            read_playlist(full.as_slice(), deadline, &|| false)
                .unwrap()
                .len(),
            full.len()
        );
        assert!(read_playlist(vec![0; full.len() + 1].as_slice(), deadline, &|| false).is_err());
        assert!(read_playlist(&b"#EXTM3U"[..], Instant::now(), &|| false).is_err());
    }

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
    fn playlist_limits_count_distinct_nonempty_endpoints() {
        let base = "http://127.0.0.1/list";
        let paths = ["", "a", "./a", "a", "a", "a", "b", "c", "d", "e", "f"];
        let expected: Vec<_> = ["a", "b", "c", "d", "e"]
            .map(|name| format!("http://127.0.0.1/{name}"))
            .into();
        let pls = paths
            .iter()
            .enumerate()
            .map(|(i, p)| format!("File{i}={p}\n"))
            .collect::<String>();
        let asx = paths
            .iter()
            .map(|p| format!(r#"<Ref href="{p}"/>"#))
            .collect::<String>();
        assert_eq!(parse_m3u(&paths.join("\n"), base), expected);
        assert_eq!(parse_pls(&pls, base), expected);
        assert_eq!(parse_asx(&asx, base), expected);
    }

    #[test]
    fn detects_asx_from_dynamic_endpoint_mime_and_body() {
        let asx = r#"<?xml version="1.0"?><ASX version="3.0"><Entry><Ref href="/live.mp3"/></Entry></ASX>"#;
        assert_eq!(
            parse_station_playlist(
                asx,
                "http://radio.example.com/asx.php?id=1",
                "video/x-ms-asf"
            ),
            vec!["http://radio.example.com/live.mp3"]
        );
        assert_eq!(
            parse_station_playlist(asx, "http://radio.example.com/asx.php?id=1", ""),
            vec!["http://radio.example.com/live.mp3"]
        );
    }

    #[test]
    fn supports_the_imported_primary_plus_thirty_two_backup_routes() {
        let station = RadioStation {
            url: "https://example.test/0".into(),
            alternate_urls: (1..=32)
                .map(|n| format!("https://example.test/{n}"))
                .collect(),
            ..Default::default()
        };
        assert_eq!(station_routes(&station).len(), 33);
    }

    #[test]
    fn hls_map_invalid_attributes_must_not_play_uninitialized_media() {
        for attributes in [
            r#"BYTERANGE="8@0""#,
            r#"URI="""#,
            r#"URI="bad"tail"#,
            r#"URI="missing-quote"#,
            r#"URI="file:///not-http""#,
            r#"URI="one",URI="two""#,
            r#"URI="one",BROKEN,BYTERANGE="4@0""#,
            r#"URI="one",BYTERANGE="4@0",BYTERANGE="4@4""#,
            r#"URI="init",BYTERANGE="4""#,
            r#"URI="init",BYTERANGE="0@2""#,
            r#"URI="init",BYTERANGE="5@18446744073709551615""#,
        ] {
            let text = format!(
                "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MAP:{attributes}\n#EXTINF:1,\n1.m4s\n"
            );
            assert!(
                try_parse_hls_segments(&text, "https://example.test/index.m3u8").is_err(),
                "accepted {attributes}"
            );
        }
    }

    #[test]
    fn hls_byterange_rejects_invalid_or_ambiguous_offsets_instead_of_playing_whole_files() {
        for entries in [
            "#EXT-X-BYTERANGE:4\naudio",
            "#EXT-X-BYTERANGE:4@0\naudio\n#EXTINF:1,\n#EXT-X-BYTERANGE:4\nother",
            "audio\n#EXTINF:1,\n#EXT-X-BYTERANGE:4\naudio",
            "#EXT-X-BYTERANGE:0@2\naudio",
            "#EXT-X-BYTERANGE:2@18446744073709551615\naudio",
            "#EXT-X-BYTERANGE:2@\naudio",
            "#EXT-X-BYTERANGE:4@0@1\naudio",
            "#EXT-X-BYTERANGE:+4@0\naudio",
            "#EXT-X-BYTERANGE:2@0\n#EXT-X-BYTERANGE:2@1\naudio",
        ] {
            let text = format!("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:1,\n{entries}\n");
            let list = parse_hls_segments(&text, "https://example.test/live.m3u8");
            assert!(list.segments.is_empty(), "accepted {entries}");
        }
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
        assert!(parsed.has_media_sequence);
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
