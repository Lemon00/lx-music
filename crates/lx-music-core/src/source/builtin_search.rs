use crate::core::http::{BoundedResponse, HttpClient};
// Built-in online music search compatible with the desktop musicSdk result shape.
//
// The user-api script resolves playback URLs; it deliberately does not search.
// These public search endpoints supply the `MusicInfo` records the script needs.

use crate::core::models::{MusicInfo, SearchResult, Source};
use crate::source::platform_common::*;
use anyhow::{bail, Context, Result};
use serde_json::Value;

const LIMIT: u32 = 30;

/// Page count is separate from the persistent SearchResult shape: aggregate
/// requests advance all platforms together, including those with fewer hits.
pub fn search(
    http: &HttpClient,
    keyword: &str,
    source: &str,
    page: u32,
) -> Result<(SearchResult, u32)> {
    if source == "all" {
        return search_all(&http, keyword, page);
    }
    let result = search_one(&http, keyword, source, page.max(1))?;
    let pages = result.total.div_ceil(result.limit.max(1));
    Ok((result, pages))
}

fn search_one(http: &HttpClient, keyword: &str, source: &str, page: u32) -> Result<SearchResult> {
    match source {
        "kw" => search_kw(&http, keyword, page),
        "kg" => search_kg(&http, keyword, page),
        "tx" => search_tx(&http, keyword, page),
        "wy" => search_wy(&http, keyword, page),
        "mg" => search_mg(&http, keyword, page),
        _ => bail!("内置搜索暂不支持该平台"),
    }
}

fn search_all(http: &HttpClient, keyword: &str, page: u32) -> Result<(SearchResult, u32)> {
    use std::thread;

    let keyword = keyword.to_string();
    let page = page.max(1);
    let sources = Source::all_online();
    let mut merged = Vec::new();
    let mut total = 0u32;
    let mut pages = 0u32;
    let mut successes = 0;
    let mut errors = Vec::new();
    // Cap parallelism so we don't reserve 5×8MiB stacks + 5 JSON buffers at once.
    for chunk in sources.chunks(crate::core::mem::SEARCH_PARALLEL) {
        let handles: Vec<_> = chunk
            .iter()
            .map(|&src| {
                let kw = keyword.clone();
                let http = http.clone();
                thread::Builder::new()
                    .name(format!("lx-search-{}", src.id()))
                    .stack_size(crate::core::mem::WORKER_STACK)
                    .spawn(move || search_one(&http, &kw, src.id(), page))
                    .map_err(|error| anyhow::anyhow!("无法启动搜索: {error}"))
            })
            .collect::<Result<Vec<_>>>()?;
        for handle in handles {
            match handle.join() {
                Ok(Ok(result)) => {
                    successes += 1;
                    total = total.saturating_add(result.total);
                    pages = pages.max(result.total.div_ceil(result.limit.max(1)));
                    merged.extend(result.list);
                }
                Ok(Err(error)) => errors.push(error.to_string()),
                Err(_) => errors.push("搜索任务意外终止".into()),
            }
        }
    }
    if successes == 0 {
        bail!("所有平台搜索失败: {}", errors.join("; "));
    }
    merged = dedupe_music(merged);
    let count = merged.len() as u32;
    Ok((
        SearchResult {
            list: merged,
            total: total.max(count),
            page,
            limit: LIMIT,
            source: Source::Local, // aggregate; UI shows combined results
        },
        pages,
    ))
}

fn dedupe_music(list: Vec<MusicInfo>) -> Vec<MusicInfo> {
    let mut seen = std::collections::HashSet::new();
    list.into_iter()
        .filter(|music| seen.insert(music.id.clone()))
        .collect()
}

/// NetEase Cloud Music `weapi` form body (same scheme as desktop `musicSdk/wy/utils/crypto.js`).

fn search_kw(http: &HttpClient, keyword: &str, page: u32) -> Result<SearchResult> {
    let page = page.max(1);
    let query = urlencoding::encode(keyword);
    let url = format!(
        "http://search.kuwo.cn/r.s?client=kt&all={query}&pn={}&rn={LIMIT}&uid=794762570&ver=kwplayer_ar_9.2.2.1&vipver=1&show_copyright_off=1&newver=1&ft=music&cluster=0&strategy=2012&encoding=utf8&rformat=json&vermerge=1&mobi=1&issubtitle=1",
        page - 1
    );
    let value = http_get_json(&http, &url).context("酷我搜索失败")?;
    let total = value.get("TOTAL").and_then(value_u32).unwrap_or_default();
    let list = value
        .get("abslist")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_kw_item).collect())
        .unwrap_or_default();
    Ok(result(list, total, page, Source::Kw))
}

fn search_kg(http: &HttpClient, keyword: &str, page: u32) -> Result<SearchResult> {
    let page = page.max(1);
    let query = urlencoding::encode(keyword);
    let url = format!(
        "https://songsearch.kugou.com/song_search_v2?keyword={query}&page={page}&pagesize={LIMIT}&userid=0&clientver=&platform=WebFilter&filter=2&iscorrection=1&privilege_filter=0&area_code=1"
    );
    let value = http_get_json(&http, &url).context("酷狗搜索失败")?;
    if value.get("error_code").and_then(Value::as_i64) != Some(0) {
        bail!(
            "酷狗搜索失败: {}",
            value
                .get("error_msg")
                .and_then(Value::as_str)
                .unwrap_or("未知错误")
        );
    }
    let data = value.get("data").unwrap_or(&Value::Null);
    let total = data.get("total").and_then(value_u32).unwrap_or_default();
    let list = data
        .get("lists")
        .and_then(Value::as_array)
        .map(|items| items.iter().flat_map(parse_kg_group).collect())
        .unwrap_or_default();
    Ok(result(list, total, page, Source::Kg))
}

fn result(list: Vec<MusicInfo>, total: u32, page: u32, source: Source) -> SearchResult {
    SearchResult {
        list,
        total,
        page,
        limit: LIMIT,
        source,
    }
}

fn parse_kg_group(item: &Value) -> Vec<MusicInfo> {
    std::iter::once(item)
        .chain(
            item.get("Grp")
                .and_then(Value::as_array)
                .into_iter()
                .flatten(),
        )
        .filter_map(parse_kg_item)
        .collect()
}

fn search_tx(http: &HttpClient, keyword: &str, page: u32) -> Result<SearchResult> {
    let page = page.max(1);
    let query = urlencoding::encode(keyword);
    let url = format!(
        "https://c.y.qq.com/soso/fcgi-bin/client_search_cp?aggr=1&cr=1&flag_qc=0&p={page}&n={LIMIT}&w={query}&format=json"
    );
    let body = http_get_bytes_with_headers(&http, &url, TX_HEADERS)?;
    let text = std::str::from_utf8(&body).context("QQ 搜索响应无效")?;
    let value: Value = serde_json::from_str(strip_jsonp(text)?).context("QQ 搜索 JSON 无效")?;
    if value.get("code").and_then(value_u32) != Some(0) {
        bail!(
            "QQ 搜索失败: {}",
            value
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("未知错误")
        );
    }
    let song = value.pointer("/data/song").unwrap_or(&Value::Null);
    let total = song.get("totalnum").and_then(value_u32).unwrap_or_default();
    let list = song
        .get("list")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_tx_item).collect())
        .unwrap_or_default();
    Ok(result(list, total, page, Source::Tx))
}

fn search_wy(http: &HttpClient, keyword: &str, page: u32) -> Result<SearchResult> {
    let page = page.max(1);
    let query = urlencoding::encode(keyword);
    let offset = (page - 1).saturating_mul(LIMIT);
    let url = format!(
        "https://music.163.com/api/search/get/web?s={query}&type=1&offset={offset}&limit={LIMIT}"
    );
    let value = http_get_json_with_headers(&http, &url, WY_HEADERS).context("网易搜索失败")?;
    if value.get("code").and_then(value_u32) != Some(200) {
        bail!(
            "网易搜索失败: {}",
            value
                .get("msg")
                .and_then(Value::as_str)
                .unwrap_or("未知错误")
        );
    }
    let result_obj = value.get("result").unwrap_or(&Value::Null);
    let total = result_obj
        .get("songCount")
        .and_then(value_u32)
        .unwrap_or_default();
    let list = result_obj
        .get("songs")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_wy_item).collect())
        .unwrap_or_default();
    Ok(result(list, total, page, Source::Wy))
}

fn search_mg(http: &HttpClient, keyword: &str, page: u32) -> Result<SearchResult> {
    let page = page.max(1);
    let query = urlencoding::encode(keyword);
    let url = format!("http://app.c.nf.migu.cn/bmw/search/song/v1.0?pageNo={page}&text={query}");
    let mut req = http_client(&http)?.get(&url).header("User-Agent", MG_UA);
    for (key, value) in MG_HEADERS {
        req = req.header(*key, *value);
    }
    let value: Value = req
        .send()
        .context("咪咕搜索失败")?
        .bounded_json()
        .context("咪咕搜索 JSON 无效")?;
    if value.get("code").and_then(Value::as_str) != Some("000000") {
        bail!(
            "咪咕搜索失败: {}",
            value
                .get("info")
                .and_then(Value::as_str)
                .unwrap_or("未知错误")
        );
    }
    let items = value
        .pointer("/data/items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let list: Vec<MusicInfo> = items
        .iter()
        .filter_map(|item| item.get("song"))
        .filter_map(parse_mg_item)
        .collect();
    let total = if value
        .pointer("/data/hasNext")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        page.saturating_mul(LIMIT).saturating_add(1)
    } else {
        (page - 1)
            .saturating_mul(LIMIT)
            .saturating_add(list.len() as u32)
    };
    Ok(result(list, total, page, Source::Mg))
}

/// Find alternate platform copies of a track (desktop `musicSdk.findMusic`).
///
/// Searches every online source for `name + singer`, then keeps the best few
/// matches so the playbar “换源” UI can offer a short pick list.
pub fn find_music(http: &HttpClient, music: &MusicInfo) -> Vec<MusicInfo> {
    find_music_cancellable(http, music, &|| false)
}

pub fn find_music_cancellable(
    http: &HttpClient,
    music: &MusicInfo,
    cancelled: &dyn Fn() -> bool,
) -> Vec<MusicInfo> {
    let keyword = format!("{} {}", music.name.trim(), music.singer.trim());
    let keyword = keyword.trim();
    if keyword.is_empty() {
        return Vec::new();
    }

    let target = MatchTarget::from_music(music);
    let keyword = keyword.to_string();
    let sources = Source::all_online();
    let mut per_source: Vec<(Source, Vec<MusicInfo>)> = Vec::new();

    for chunk in sources.chunks(crate::core::mem::SEARCH_PARALLEL) {
        if cancelled() {
            return Vec::new();
        }
        let handles: Vec<_> = chunk
            .iter()
            .map(|&src| {
                let kw = keyword.clone();
                let http = http.clone();
                std::thread::Builder::new()
                    .name(format!("lx-find-{}", src.id()))
                    .stack_size(crate::core::mem::WORKER_STACK)
                    .spawn(move || {
                        search_one(&http, &kw, src.id(), 1)
                            .map(|r| (src, r.list))
                            .unwrap_or((src, Vec::new()))
                    })
                    .ok()
            })
            .flatten()
            .collect();
        for handle in handles {
            if let Ok(pair) = handle.join() {
                per_source.push(pair);
            }
        }
    }

    let mut ranked = Vec::new();
    if cancelled() {
        return Vec::new();
    }
    for (src, list) in per_source {
        let _ = src;
        let mut best: Vec<(i32, MusicInfo)> = list
            .into_iter()
            .filter(|m| m.id != music.id)
            .filter_map(|m| {
                let score = target.score(&m);
                (score > 0).then_some((score, m))
            })
            .collect();
        best.sort_by(|a, b| b.0.cmp(&a.0));
        // One strong hit per source keeps the popover short.
        if let Some((_, m)) = best.into_iter().next() {
            ranked.push(m);
        }
    }
    ranked.sort_by(|a, b| {
        target
            .score(b)
            .cmp(&target.score(a))
            .then_with(|| a.source.id().cmp(b.source.id()))
    });
    ranked
}

struct MatchTarget {
    name: String,
    singer: String,
    album: String,
    interval_sec: i64,
}

impl MatchTarget {
    fn from_music(music: &MusicInfo) -> Self {
        Self {
            name: filter_str(&music.name),
            singer: filter_str(&sort_singers(&music.singer)),
            album: filter_str(&music.album),
            interval_sec: parse_interval_secs(music.interval.as_deref().unwrap_or("")),
        }
    }

    fn score(&self, cand: &MusicInfo) -> i32 {
        let name = filter_str(&cand.name);
        let singer = filter_str(&sort_singers(&cand.singer));
        let album = filter_str(&cand.album);
        let intv = parse_interval_secs(cand.interval.as_deref().unwrap_or(""));
        if self.interval_sec > 0 && intv > 0 && (self.interval_sec - intv).abs() >= 5 {
            return 0;
        }
        let mut score = 0;
        if !name.is_empty() && name == self.name {
            score += 40;
        } else if includes_str(&self.name, &name) {
            score += 20;
        } else {
            return 0;
        }
        if !singer.is_empty() && singer == self.singer {
            score += 30;
        } else if includes_str(&self.singer, &singer) {
            score += 15;
        }
        if !album.is_empty() && album == self.album {
            score += 10;
        }
        if self.interval_sec > 0 && intv > 0 && (self.interval_sec - intv).abs() < 5 {
            score += 5;
        }
        score
    }
}

fn sort_singers(singer: &str) -> String {
    let parts: Vec<_> = singer
        .split(|c: char| matches!(c, '、' | '&' | ';' | '；' | '/' | ',' | '，' | '|'))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() <= 1 {
        return singer.trim().to_string();
    }
    let mut parts = parts;
    parts.sort();
    parts.join("、")
}

fn filter_str(s: &str) -> String {
    s.chars()
        .filter(|c| {
            !matches!(
                c,
                ' ' | '\''
                    | '.'
                    | ','
                    | '，'
                    | '&'
                    | '"'
                    | '、'
                    | '('
                    | ')'
                    | '（'
                    | '）'
                    | '`'
                    | '~'
                    | '-'
                    | '<'
                    | '>'
                    | '|'
                    | '/'
                    | ']'
                    | '['
                    | '!'
                    | '！'
            )
        })
        .collect::<String>()
        .to_lowercase()
}

fn includes_str(a: &str, b: &str) -> bool {
    if a.is_empty() || b.is_empty() {
        return a.is_empty() && b.is_empty();
    }
    a.contains(b) || b.contains(a)
}

fn parse_interval_secs(interval: &str) -> i64 {
    (crate::core::models::parse_interval(interval) / 1000) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_kugou_result() {
        let item = serde_json::json!({
            "Audioid": 123, "FileHash": "abc", "SongName": "歌", "SingerName": "歌手",
            "AlbumName": "专辑", "Duration": 120, "FileSize": 1, "HQFileSize": 1
        });
        let music = parse_kg_item(&item).unwrap();
        assert_eq!(music.id, "kg_123");
        assert_eq!(music.qualitys, ["128k", "320k"]);
        assert_eq!(music.meta.unwrap()["hash"], "abc");
    }

    #[test]
    fn scores_exact_title_match() {
        let target = MatchTarget {
            name: "海阔天空".into(),
            singer: "beyond".into(),
            album: String::new(),
            interval_sec: 326,
        };
        let cand = MusicInfo {
            id: "wy_1".into(),
            name: "海阔天空".into(),
            singer: "Beyond".into(),
            album: String::new(),
            source: Source::Wy,
            interval: Some("05:26".into()),
            duration_ms: 326_000,
            pic_url: None,
            file_path: None,
            song_id: None,
            qualitys: vec![],
            meta: None,
        };
        assert!(target.score(&cand) >= 70);
    }
}
