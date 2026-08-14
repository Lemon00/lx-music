//! Built-in online music search compatible with the desktop musicSdk result shape.
//!
//! The user-api script resolves playback URLs; it deliberately does not search.
//! These public search endpoints supply the `MusicInfo` records the script needs.

use crate::models::{format_interval, MusicInfo, SearchResult, Source};
use anyhow::{bail, Context, Result};
use reqwest::blocking::{Client, ClientBuilder};
use serde_json::Value;
use std::io::Read;
use std::sync::OnceLock;
use std::time::Duration;

const LIMIT: u32 = 30;
const MAX_JSON_BYTES: u64 = 8 * 1024 * 1024;
pub(crate) const UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/124.0 Safari/537.36";

pub fn search(keyword: &str, source: &str, page: u32) -> Result<SearchResult> {
    match source {
        "kw" => search_kw(keyword, page),
        "kg" => search_kg(keyword, page),
        _ => bail!("内置搜索暂不支持该平台"),
    }
}

fn client() -> Result<Client> {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c.clone());
    }
    let built = ClientBuilder::new()
        .user_agent(UA)
        .timeout(Duration::from_secs(12))
        .pool_max_idle_per_host(2)
        .build()
        .context("创建内置搜索客户端失败")?;
    Ok(CLIENT.get_or_init(|| built).clone())
}

pub(crate) fn http_client() -> Result<Client> {
    client()
}

pub(crate) fn http_get_json(url: &str) -> Result<Value> {
    let resp = client()?
        .get(url)
        .send()
        .context("HTTP 请求失败")?
        .error_for_status()
        .context("HTTP 服务返回错误")?;
    if resp
        .content_length()
        .is_some_and(|size| size > MAX_JSON_BYTES)
    {
        bail!("搜索响应过大");
    }
    let mut body = Vec::new();
    let mut limited = resp.take(MAX_JSON_BYTES + 1);
    limited
        .read_to_end(&mut body)
        .context("读取搜索响应失败")?;
    if body.len() as u64 > MAX_JSON_BYTES {
        bail!("搜索响应过大");
    }
    serde_json::from_slice(&body).context("JSON 格式无效")
}

pub(crate) fn string(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        value.get(*key).and_then(|v| match v {
            Value::String(text) if !text.is_empty() => Some(text.clone()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        })
    })
}

pub(crate) fn value_u64(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

pub(crate) fn value_u32(value: &Value) -> Option<u32> {
    value_u64(value).and_then(|number| number.try_into().ok())
}

pub(crate) fn format_singer(text: &str) -> String {
    text.replace('&', "、")
}

pub(crate) fn singers(item: &Value) -> String {
    item.get("Singers")
        .or_else(|| item.get("authors"))
        .and_then(Value::as_array)
        .map(|singers| {
            singers
                .iter()
                .filter_map(|singer| {
                    singer
                        .get("name")
                        .or_else(|| singer.get("author_name"))
                        .and_then(Value::as_str)
                })
                .collect::<Vec<_>>()
                .join("、")
        })
        .filter(|text| !text.is_empty())
        .or_else(|| string(item, &["SingerName", "SINGERNAME", "artist", "ARTIST"]))
        .map(|text| format_singer(&text))
        .unwrap_or_default()
}

pub(crate) fn parse_kw_qualitys(item: &Value) -> Vec<String> {
    let text = item
        .get("N_MINFO")
        .or_else(|| item.get("n_minfo"))
        .or_else(|| item.get("MINFO"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mut result = Vec::new();
    for entry in text.split(';') {
        let bitrate = entry
            .split(',')
            .find_map(|part| part.strip_prefix("bitrate:"));
        let quality = match bitrate {
            Some("4000") => Some("flac24bit"),
            Some("2000") => Some("flac"),
            Some("320") | Some("300") => Some("320k"),
            Some("128") | Some("100") => Some("128k"),
            _ => None,
        };
        if let Some(quality) = quality {
            if !result.iter().any(|existing| existing == quality) {
                result.push(quality.into());
            }
        }
    }
    if result.is_empty() {
        result.push("128k".into());
    }
    result
}

pub(crate) fn parse_kw_item(item: &Value) -> Option<MusicInfo> {
    let song_id = string(item, &["MUSICRID", "DC_TARGETID", "id"])?
        .trim_start_matches("MUSIC_")
        .to_string();
    let qualitys = parse_kw_qualitys(item);
    let seconds = item
        .get("DURATION")
        .or_else(|| item.get("duration"))
        .and_then(value_u64)
        .unwrap_or_default();
    let meta = serde_json::json!({
        "id": format!("kw_{song_id}"),
        "name": string(item, &["SONGNAME", "NAME", "name"]).unwrap_or_default(),
        "singer": string(item, &["ARTIST", "artist"]).unwrap_or_default(),
        "source": "kw",
        "interval": format_interval(seconds * 1000),
        "songmid": song_id,
        "albumId": string(item, &["ALBUMID", "albumId"]).unwrap_or_default(),
        "albumName": string(item, &["ALBUM", "album"]).unwrap_or_default(),
        "img": Value::Null,
        "meta": {
            "songId": song_id,
            "albumId": string(item, &["ALBUMID", "albumId"]).unwrap_or_default(),
            "albumName": string(item, &["ALBUM", "album"]).unwrap_or_default(),
            "qualitys": qualitys.iter().map(|q| serde_json::json!({"type": q, "size": null})).collect::<Vec<_>>(),
        }
    });
    Some(MusicInfo {
        id: format!("kw_{song_id}"),
        name: string(item, &["SONGNAME", "NAME", "name"]).unwrap_or_default(),
        singer: format_singer(&string(item, &["ARTIST", "artist"]).unwrap_or_default()),
        album: string(item, &["ALBUM", "album"]).unwrap_or_default(),
        source: Source::Kw,
        interval: Some(format_interval(seconds * 1000)),
        duration_ms: seconds * 1000,
        pic_url: string(item, &["pic", "img"]),
        file_path: None,
        song_id: Some(song_id),
        qualitys,
        meta: Some(meta),
    })
}

pub(crate) fn parse_kg_item(item: &Value) -> Option<MusicInfo> {
    let song_id = string(item, &["Audioid", "EMixSongID", "SongId", "audio_id"])?;
    let hash = string(item, &["FileHash", "Hash", "hash"]).unwrap_or_default();
    let qualitys = [
        ("FileSize", "filesize", "128k"),
        ("HQFileSize", "320filesize", "320k"),
        ("SQFileSize", "sqfilesize", "flac"),
        ("ResFileSize", "filesize_high", "flac24bit"),
    ]
    .into_iter()
    .filter_map(|(field, alt, quality)| {
        (item.get(field).or_else(|| item.get(alt)).and_then(value_u64).unwrap_or(0) > 0)
            .then_some(quality.into())
    })
    .collect::<Vec<String>>();
    let seconds = item
        .get("Duration")
        .or_else(|| item.get("duration"))
        .and_then(value_u64)
        .unwrap_or_default();
    let meta = serde_json::json!({
        "id": format!("kg_{song_id}"),
        "name": string(item, &["SongName", "songname"]).unwrap_or_default(),
        "singer": singers(item),
        "source": "kg",
        "interval": format_interval(seconds * 1000),
        "songmid": song_id,
        "hash": hash,
        "albumId": string(item, &["AlbumID", "album_id"]).unwrap_or_default(),
        "albumName": string(item, &["AlbumName", "remark"]).unwrap_or_default(),
        "img": Value::Null,
        "meta": {
            "songId": song_id,
            "hash": hash,
            "albumId": string(item, &["AlbumID", "album_id"]).unwrap_or_default(),
            "albumName": string(item, &["AlbumName", "remark"]).unwrap_or_default(),
            "qualitys": qualitys.iter().map(|q| serde_json::json!({"type": q, "size": null})).collect::<Vec<_>>(),
        }
    });
    Some(MusicInfo {
        id: format!("kg_{song_id}"),
        name: string(item, &["SongName", "songname"]).unwrap_or_default(),
        singer: singers(item),
        album: string(item, &["AlbumName", "remark"]).unwrap_or_default(),
        source: Source::Kg,
        interval: Some(format_interval(seconds * 1000)),
        duration_ms: seconds * 1000,
        pic_url: None,
        file_path: None,
        song_id: Some(song_id),
        qualitys,
        meta: Some(meta),
    })
}

fn search_kw(keyword: &str, page: u32) -> Result<SearchResult> {
    let page = page.max(1);
    let query = urlencoding::encode(keyword);
    let url = format!(
        "http://search.kuwo.cn/r.s?client=kt&all={query}&pn={}&rn={LIMIT}&uid=794762570&ver=kwplayer_ar_9.2.2.1&vipver=1&show_copyright_off=1&newver=1&ft=music&cluster=0&strategy=2012&encoding=utf8&rformat=json&vermerge=1&mobi=1&issubtitle=1",
        page - 1
    );
    let value = http_get_json(&url).context("酷我搜索失败")?;
    let total = value.get("TOTAL").and_then(value_u32).unwrap_or_default();
    let list = value
        .get("abslist")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_kw_item).collect())
        .unwrap_or_default();
    Ok(result(list, total, page, Source::Kw))
}

fn search_kg(keyword: &str, page: u32) -> Result<SearchResult> {
    let page = page.max(1);
    let query = urlencoding::encode(keyword);
    let url = format!(
        "https://songsearch.kugou.com/song_search_v2?keyword={query}&page={page}&pagesize={LIMIT}&userid=0&clientver=&platform=WebFilter&filter=2&iscorrection=1&privilege_filter=0&area_code=1"
    );
    let value = http_get_json(&url).context("酷狗搜索失败")?;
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
        .chain(item.get("Grp").and_then(Value::as_array).into_iter().flatten())
        .filter_map(parse_kg_item)
        .collect()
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
}
