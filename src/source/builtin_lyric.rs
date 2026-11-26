use crate::core::http::HttpClient;
// Built-in lyric fetchers (desktop `musicSdk/*/lyric`), independent of JS user-api.

use crate::core::http::BoundedResponse;
use crate::core::models::{LyricInfo, MusicInfo, Source};
use crate::source::platform_common::{http_client, http_get_json, http_get_json_with_headers, UA};
use anyhow::{bail, Context, Result};
use base64::Engine as _;
use serde_json::Value;

pub fn lyric(http: &HttpClient, music: &MusicInfo) -> Result<LyricInfo> {
    match music.source {
        Source::Kw => lyric_kw(&http, music),
        Source::Wy => lyric_wy(&http, music),
        Source::Kg => lyric_kg(&http, music),
        Source::Tx => lyric_tx(&http, music),
        Source::Mg => lyric_mg(&http, music),
        Source::Local | Source::Custom => bail!("内置歌词不支持该来源"),
    }
}

fn song_id(music: &MusicInfo) -> Result<String> {
    if let Some(id) = music.song_id.as_deref().filter(|s| !s.is_empty()) {
        return Ok(id.trim_start_matches("MUSIC_").to_string());
    }
    let stripped = music
        .id
        .strip_prefix(&format!("{}_", music.source.id()))
        .unwrap_or(&music.id);
    if stripped.is_empty() {
        bail!("缺少歌曲 id");
    }
    Ok(stripped.to_string())
}

fn lyric_kw(http: &HttpClient, music: &MusicInfo) -> Result<LyricInfo> {
    let id = song_id(music)?;
    let url = format!("http://m.kuwo.cn/newh5/singles/songinfoandlrc?musicId={id}");
    let json = http_get_json(&http, &url).context("酷我歌词请求失败")?;
    let list = json
        .pointer("/data/lrclist")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if list.is_empty() {
        bail!("酷我无歌词");
    }
    let mut lines = Vec::with_capacity(list.len());
    for item in list {
        let time = item
            .get("time")
            .and_then(|v| {
                v.as_str()
                    .map(str::to_string)
                    .or_else(|| v.as_f64().map(|f| f.to_string()))
            })
            .unwrap_or_default();
        let text = item
            .get("lineLyric")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if time.is_empty() || text.is_empty() {
            continue;
        }
        let tag = kw_time_tag(&time);
        lines.push(format!("[{tag}]{text}"));
    }
    if lines.is_empty() {
        bail!("酷我歌词为空");
    }
    Ok(LyricInfo {
        lyric: sanitize_lyric(&lines.join("\n")),
        ..LyricInfo::default()
    })
}

fn kw_time_tag(time: &str) -> String {
    // API returns seconds as "12.34" or already "mm:ss.xx".
    if time.contains(':') {
        return time.to_string();
    }
    let secs = time.parse::<f64>().unwrap_or(0.0);
    let m = (secs as u64) / 60;
    let s = secs - (m as f64) * 60.0;
    format!("{m:02}:{s:05.2}")
}

fn lyric_wy(http: &HttpClient, music: &MusicInfo) -> Result<LyricInfo> {
    let id = song_id(music)?;
    let url = format!("https://music.163.com/api/song/lyric?id={id}&lv=-1&kv=-1&tv=-1&rv=-1");
    let json = http_get_json_with_headers(
        &http,
        &url,
        &[("Referer", "https://music.163.com"), ("User-Agent", UA)],
    )
    .context("网易歌词请求失败")?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(0);
    if code != 200 {
        bail!("网易歌词 code={code}");
    }
    let lyric = json
        .pointer("/lrc/lyric")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if lyric.trim().is_empty() {
        bail!("网易无歌词");
    }
    Ok(LyricInfo {
        lyric: sanitize_lyric(&fix_wy_time(&lyric)),
        tlyric: json
            .pointer("/tlyric/lyric")
            .and_then(Value::as_str)
            .map(|s| sanitize_lyric(&fix_wy_time(s))),
        rlyric: json
            .pointer("/romalrc/lyric")
            .and_then(Value::as_str)
            .map(|s| sanitize_lyric(&fix_wy_time(s))),
        lxlyric: None,
    })
}

fn fix_wy_time(lrc: &str) -> String {
    // Some lines use [mm:ss:xx] — normalize to [mm:ss.xx].
    lrc.lines()
        .map(|line| {
            if let Some(rest) = line.strip_prefix('[') {
                if let Some((tag, text)) = rest.split_once(']') {
                    let parts: Vec<_> = tag.split(':').collect();
                    if parts.len() == 3 {
                        return format!(
                            "[{}:{}{}]{}",
                            parts[0],
                            parts[1],
                            format!(".{}", parts[2]),
                            text
                        );
                    }
                }
            }
            line.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn lyric_kg(http: &HttpClient, music: &MusicInfo) -> Result<LyricInfo> {
    let hash = music
        .meta
        .as_ref()
        .and_then(|m| {
            m.get("hash")
                .or_else(|| m.pointer("/meta/hash"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_default();
    let time_ms = if music.duration_ms > 0 {
        music.duration_ms
    } else {
        parse_interval_ms(music.interval.as_deref().unwrap_or(""))
    };
    let keyword = format!("{} - {}", music.singer, music.name);
    let search_url = format!(
        "http://lyrics.kugou.com/search?ver=1&man=yes&client=pc&keyword={}&hash={}&timelength={}&lrctxt=1",
        urlencoding::encode(&keyword),
        urlencoding::encode(&hash),
        time_ms
    );
    let json = http_get_json_with_headers(
        &http,
        &search_url,
        &[
            ("KG-RC", "1"),
            ("User-Agent", "KuGou2012-9020-ExpandSearchManager"),
        ],
    )
    .context("酷狗歌词搜索失败")?;
    let cand = json
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .ok_or_else(|| anyhow::anyhow!("酷狗无歌词候选"))?;
    let id = cand
        .get("id")
        .and_then(|v| {
            v.as_u64()
                .map(|n| n.to_string())
                .or_else(|| v.as_str().map(str::to_string))
        })
        .ok_or_else(|| anyhow::anyhow!("酷狗歌词缺 id"))?;
    let access = cand.get("accesskey").and_then(Value::as_str).unwrap_or("");
    // Prefer plain LRC to avoid KRC decrypt.
    let dl = format!(
        "http://lyrics.kugou.com/download?ver=1&client=pc&id={id}&accesskey={}&fmt=lrc&charset=utf8",
        urlencoding::encode(access)
    );
    let body = http_get_json_with_headers(
        &http,
        &dl,
        &[
            ("KG-RC", "1"),
            ("User-Agent", "KuGou2012-9020-ExpandSearchManager"),
        ],
    )
    .context("酷狗歌词下载失败")?;
    let content = body
        .get("content")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("酷狗歌词内容为空"))?;
    let raw = base64::engine::general_purpose::STANDARD
        .decode(content)
        .context("酷狗歌词 base64 解码失败")?;
    let lyric = decode_lyric_bytes(&raw);
    if lyric.trim().is_empty() || !looks_like_lyric(&lyric) {
        bail!("酷狗歌词无效");
    }
    Ok(LyricInfo {
        lyric: sanitize_lyric(&lyric),
        ..LyricInfo::default()
    })
}

fn lyric_tx(http: &HttpClient, music: &MusicInfo) -> Result<LyricInfo> {
    let mid = music
        .meta
        .as_ref()
        .and_then(|m| {
            m.get("songmid")
                .or_else(|| m.pointer("/meta/songId"))
                .and_then(Value::as_str)
        })
        .map(str::to_string)
        .or_else(|| song_id(music).ok())
        .ok_or_else(|| anyhow::anyhow!("QQ 音乐缺少 songmid"))?;
    let url = format!(
        "https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg?songmid={}&g_tk=5381&loginUin=0&hostUin=0&format=json&inCharset=utf8&outCharset=utf-8&notice=0&platform=yqq&needNewCode=0",
        urlencoding::encode(&mid)
    );
    let json = http_get_json_with_headers(
        &http,
        &url,
        &[("Referer", "https://y.qq.com"), ("User-Agent", UA)],
    )
    .or_else(|_| {
        // Some gateways still wrap JSONP.
        let raw = http_get_text_referer(&http, &url, "https://y.qq.com")?;
        parse_maybe_jsonp(&raw)
    })
    .context("QQ 歌词请求失败")?;
    let lyric = decode_tx_field(json.get("lyric").and_then(Value::as_str))?;
    if lyric.trim().is_empty() || !looks_like_lyric(&lyric) {
        bail!("QQ 无有效歌词");
    }
    let tlyric = decode_tx_field(json.get("trans").and_then(Value::as_str)).ok();
    Ok(LyricInfo {
        lyric: sanitize_lyric(&lyric),
        tlyric: tlyric
            .filter(|s| !s.trim().is_empty())
            .map(|s| sanitize_lyric(&s)),
        ..LyricInfo::default()
    })
}

fn decode_tx_field(raw: Option<&str>) -> Result<String> {
    let raw = raw.unwrap_or("");
    if raw.is_empty() {
        return Ok(String::new());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(raw)
        .context("QQ 歌词 base64 解码失败")?;
    Ok(decode_lyric_bytes(&bytes))
}

/// Decode lyric payloads that may be UTF-8 or GBK (QQ / 酷狗 common).
fn decode_lyric_bytes(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if let Ok(utf8) = std::str::from_utf8(bytes) {
        // Valid UTF-8 that still looks like mojibake from mislabeled GBK → re-decode.
        if !looks_like_mojibake(utf8) {
            return utf8.to_string();
        }
    }
    let (cow, _, had_errors) = encoding_rs::GBK.decode(bytes);
    if !had_errors || looks_like_lyric(cow.as_ref()) {
        return cow.into_owned();
    }
    // Last resort: lossy UTF-8.
    String::from_utf8_lossy(bytes).into_owned()
}

fn looks_like_lyric(s: &str) -> bool {
    let sample: String = s.chars().take(800).collect();
    sample.contains('[')
        && (sample.contains(':') || sample.contains('.'))
        && sample.chars().filter(|c| !c.is_control()).count() > 8
}

fn looks_like_mojibake(s: &str) -> bool {
    // Typical GBK-read-as-UTF8 patterns: lots of U+FFFD or rare CJK punctuation clusters.
    let replacement = s.chars().filter(|&c| c == '\u{FFFD}').count();
    if replacement >= 3 {
        return true;
    }
    false
}

fn sanitize_lyric(s: &str) -> String {
    s.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
}

fn lyric_mg(http: &HttpClient, music: &MusicInfo) -> Result<LyricInfo> {
    // Prefer sidecar LRC URL when present in meta; otherwise fail soft.
    let lrc_url = music.meta.as_ref().and_then(|m| {
        m.get("lrcUrl")
            .or_else(|| m.pointer("/meta/lrcUrl"))
            .and_then(Value::as_str)
            .map(str::to_string)
    });
    let Some(url) = lrc_url.filter(|u| !u.is_empty()) else {
        bail!("咪咕缺少 lrcUrl（需脚本或详情接口）");
    };
    let text = http_get_text(&http, &url).context("咪咕歌词下载失败")?;
    if text.trim().is_empty() {
        bail!("咪咕歌词为空");
    }
    Ok(LyricInfo {
        lyric: sanitize_lyric(&text),
        ..LyricInfo::default()
    })
}

fn http_get_text(http: &HttpClient, url: &str) -> Result<String> {
    let resp = http_client(&http)?
        .get(url)
        .header("User-Agent", UA)
        .header("Referer", "https://app.c.nf.migu.cn/")
        .send()
        .with_context(|| format!("GET {url}"))?;
    if !resp.status().is_success() {
        bail!("HTTP {}", resp.status());
    }
    Ok(resp.bounded_text()?)
}

fn http_get_text_referer(http: &HttpClient, url: &str, referer: &str) -> Result<String> {
    let resp = http_client(&http)?
        .get(url)
        .header("User-Agent", UA)
        .header("Referer", referer)
        .send()
        .with_context(|| format!("GET {url}"))?;
    if !resp.status().is_success() {
        bail!("HTTP {}", resp.status());
    }
    Ok(resp.bounded_text()?)
}

fn parse_maybe_jsonp(raw: &str) -> Result<Value> {
    let trimmed = raw.trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        return Ok(v);
    }
    if let Some(start) = trimmed.find('(') {
        if let Some(end) = trimmed.rfind(')') {
            if end > start + 1 {
                return serde_json::from_str(&trimmed[start + 1..end]).context("JSONP 解析失败");
            }
        }
    }
    bail!("无法解析歌词响应")
}

fn parse_interval_ms(interval: &str) -> u64 {
    let parsed = (|| {
        let mut unit = 1u64;
        let mut total = 0u64;
        for (index, part) in interval.split(':').rev().enumerate() {
            if index >= 3 {
                return None;
            }
            // Keep support for decimal durations from older source metadata.
            let seconds = if let Ok(value) = part.parse::<u64>() {
                value.checked_mul(unit)?
            } else {
                let value = part.parse::<f64>().ok()? * unit as f64;
                if !value.is_finite() || value < 0.0 || value >= u64::MAX as f64 {
                    return None;
                }
                value as u64
            };
            total = total.checked_add(seconds)?;
            unit = unit.checked_mul(60)?;
        }
        total.checked_mul(1000)
    })();
    parsed.unwrap_or(0)
}

#[cfg(test)]
mod duration_tests {
    use super::parse_interval_ms;

    #[test]
    fn preserves_decimal_metadata_and_rejects_overflow() {
        assert_eq!(parse_interval_ms("03:04.75"), 184_000);
        assert_eq!(parse_interval_ms("184"), 184_000);
        for invalid in ["NaN", "inf", "-1", "18446744073709551615", "1:2:3:4"] {
            assert_eq!(parse_interval_ms(invalid), 0, "{invalid}");
        }
    }
}

/// Built-in cover URL when search did not embed one.
pub fn pic_url(http: &HttpClient, music: &MusicInfo) -> Option<String> {
    if let Some(pic) = music.pic_url.as_deref().filter(|u| !u.is_empty()) {
        return Some(pic.to_string());
    }
    match music.source {
        Source::Kw => {
            let id = song_id(music).ok()?;
            let url = format!(
                "http://artistpicserver.kuwo.cn/pic.web?corp=kuwo&type=rid_pic&pictype=500&size=500&rid={id}"
            );
            let body = http_client(&http)
                .ok()?
                .get(&url)
                .header("User-Agent", UA)
                .send()
                .ok()?
                .bounded_text()
                .ok()?;
            let body = body.trim();
            body.starts_with("http").then(|| body.to_string())
        }
        Source::Tx => {
            let mid = music.meta.as_ref().and_then(|m| {
                m.get("albumId")
                    .or_else(|| m.pointer("/meta/albumId"))
                    .and_then(Value::as_str)
            })?;
            // Prefer album mid style used by search when available in pic_url path;
            // fall back to album id placeholder is unreliable — skip.
            let _ = mid;
            None
        }
        _ => None,
    }
}
