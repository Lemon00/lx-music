//! Built-in online music search compatible with the desktop musicSdk result shape.
//!
//! The user-api script resolves playback URLs; it deliberately does not search.
//! These public search endpoints supply the `MusicInfo` records the script needs.

use crate::core::models::{format_interval, MusicInfo, SearchResult, Source};
use anyhow::{bail, Context, Result};
use reqwest::blocking::{Client, ClientBuilder};
use serde_json::Value;
use std::io::Read;
use std::sync::OnceLock;
use std::time::Duration;

const LIMIT: u32 = 30;
const MAX_JSON_BYTES: u64 = 2 * 1024 * 1024;
pub(crate) const UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/124.0 Safari/537.36";

pub fn search(keyword: &str, source: &str, page: u32) -> Result<SearchResult> {
    if source == "all" {
        return search_all(keyword, page);
    }
    search_one(keyword, source, page)
}

fn search_one(keyword: &str, source: &str, page: u32) -> Result<SearchResult> {
    match source {
        "kw" => search_kw(keyword, page),
        "kg" => search_kg(keyword, page),
        "tx" => search_tx(keyword, page),
        "wy" => search_wy(keyword, page),
        "mg" => search_mg(keyword, page),
        _ => bail!("内置搜索暂不支持该平台"),
    }
}

fn search_all(keyword: &str, page: u32) -> Result<SearchResult> {
    use std::thread;

    let keyword = keyword.to_string();
    let page = page.max(1);
    let sources = Source::all_online();
    let mut merged = Vec::new();
    let mut total = 0u32;
    // Cap parallelism so we don't reserve 5×8MiB stacks + 5 JSON buffers at once.
    for chunk in sources.chunks(crate::core::mem::SEARCH_PARALLEL) {
        let handles: Vec<_> = chunk
            .iter()
            .map(|&src| {
                let kw = keyword.clone();
                thread::Builder::new()
                    .name(format!("lx-search-{}", src.id()))
                    .stack_size(crate::core::mem::WORKER_STACK)
                    .spawn(move || {
                        search_one(&kw, src.id(), page).unwrap_or_else(|_| SearchResult {
                            list: Vec::new(),
                            total: 0,
                            page,
                            limit: LIMIT,
                            source: src,
                        })
                    })
                    .expect("spawn search worker")
            })
            .collect();
        for handle in handles {
            if let Ok(result) = handle.join() {
                total = total.saturating_add(result.total);
                merged.extend(result.list);
            }
        }
    }
    merged = dedupe_music(merged);
    let count = merged.len() as u32;
    Ok(SearchResult {
        list: merged,
        total: total.max(count),
        page,
        limit: LIMIT,
        source: Source::Local, // aggregate; UI shows combined results
    })
}

fn dedupe_music(list: Vec<MusicInfo>) -> Vec<MusicInfo> {
    let mut seen = std::collections::HashSet::new();
    list.into_iter()
        .filter(|music| seen.insert(music.id.clone()))
        .collect()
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
    http_get_json_with_headers(url, &[])
}

pub(crate) fn http_get_json_with_headers(
    url: &str,
    extra_headers: &[(&str, &str)],
) -> Result<Value> {
    let body = http_get_bytes_with_headers(url, extra_headers)?;
    serde_json::from_slice(&body).context("JSON 格式无效")
}

pub(crate) fn http_get_bytes_with_headers(
    url: &str,
    extra_headers: &[(&str, &str)],
) -> Result<Vec<u8>> {
    let mut req = client()?.get(url);
    for (key, value) in extra_headers {
        req = req.header(*key, *value);
    }
    let resp = req.send().context("HTTP 请求失败")?;
    if !resp.status().is_success() {
        bail!("HTTP 服务返回错误: {}", resp.status());
    }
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
    Ok(body)
}

pub(crate) fn http_post_json(url: &str, payload: &Value, extra_headers: &[(&str, &str)]) -> Result<Value> {
    let mut req = client()?.post(url).json(payload);
    for (key, value) in extra_headers {
        req = req.header(*key, *value);
    }
    let resp = req.send().context("HTTP 请求失败")?;
    if !resp.status().is_success() {
        bail!("HTTP 服务返回错误: {}", resp.status());
    }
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

pub(crate) fn http_post_form(
    url: &str,
    form: &[(&str, &str)],
    extra_headers: &[(&str, &str)],
) -> Result<Value> {
    let mut req = client()?.post(url).form(form);
    for (key, value) in extra_headers {
        req = req.header(*key, *value);
    }
    let resp = req.send().context("HTTP 请求失败")?;
    if !resp.status().is_success() {
        bail!("HTTP 服务返回错误: {}", resp.status());
    }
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

/// NetEase Cloud Music `weapi` form body (same scheme as desktop `musicSdk/wy/utils/crypto.js`).
pub(crate) fn wy_weapi(payload: &Value) -> Result<(String, String)> {
    use aes::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
    use rsa::traits::PublicKeyParts;
    use rsa::{pkcs8::DecodePublicKey, BigUint, RsaPublicKey};

    const IV: &[u8] = b"0102030405060708";
    const PRESET_KEY: &[u8] = b"0CoJUm6Qyw8W8jud";
    const BASE62: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    // SPKI DER of the desktop weapi public key (avoids PEM base64 quirks).
    const PUBLIC_KEY_DER: &[u8] = &[
        0x30, 0x81, 0x9f, 0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01,
        0x01, 0x05, 0x00, 0x03, 0x81, 0x8d, 0x00, 0x30, 0x81, 0x89, 0x02, 0x81, 0x81, 0x00, 0xe0,
        0xb5, 0x09, 0xf6, 0x25, 0x9d, 0xf8, 0x64, 0x2d, 0xbc, 0x35, 0x66, 0x29, 0x01, 0x47, 0x7d,
        0xf2, 0x26, 0x77, 0xec, 0x15, 0x2b, 0x5f, 0xf6, 0x8a, 0xce, 0x61, 0x5b, 0xb7, 0xb7, 0x25,
        0x15, 0x2b, 0x3a, 0xb1, 0x7a, 0x87, 0x6a, 0xea, 0x8a, 0x5a, 0xa7, 0x6d, 0x2e, 0x41, 0x76,
        0x29, 0xec, 0x4e, 0xe3, 0x41, 0xf5, 0x61, 0x35, 0xfc, 0xcf, 0x69, 0x52, 0x80, 0x10, 0x4e,
        0x03, 0x12, 0xec, 0xbd, 0xa9, 0x25, 0x57, 0xc9, 0x38, 0x70, 0x11, 0x4a, 0xf6, 0xc9, 0xd0,
        0x5c, 0x4f, 0x7f, 0x0c, 0x36, 0x85, 0xb7, 0xa4, 0x6b, 0xee, 0x25, 0x59, 0x32, 0x57, 0x5c,
        0xce, 0x10, 0xb4, 0x24, 0xd8, 0x13, 0xcf, 0xe4, 0x87, 0x5d, 0x3e, 0x82, 0x04, 0x7b, 0x97,
        0xdd, 0xef, 0x52, 0x74, 0x1d, 0x54, 0x6b, 0x8e, 0x28, 0x9d, 0xc6, 0x93, 0x5b, 0x3e, 0xce,
        0x04, 0x62, 0xdb, 0x0a, 0x22, 0xb8, 0xe7, 0x02, 0x03, 0x01, 0x00, 0x01,
    ];

    let text = serde_json::to_string(payload).context("网易 weapi 参数序列化失败")?;
    let mut rand = [0u8; 16];
    getrandom::getrandom(&mut rand).context("网易 weapi 随机数失败")?;
    let secret_key: Vec<u8> = rand
        .iter()
        .map(|n| BASE62[(*n as usize) % 62])
        .collect();

    type Aes128Cbc = cbc::Encryptor<aes::Aes128>;
    let first = Aes128Cbc::new_from_slices(PRESET_KEY, IV)
        .map_err(|_| anyhow::anyhow!("网易 weapi AES 密钥无效"))?
        .encrypt_padded_vec_mut::<Pkcs7>(text.as_bytes());
    let first_b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &first);
    let params = Aes128Cbc::new_from_slices(&secret_key, IV)
        .map_err(|_| anyhow::anyhow!("网易 weapi AES 密钥无效"))?
        .encrypt_padded_vec_mut::<Pkcs7>(first_b64.as_bytes());
    let params = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &params);

    let mut rsa_src = secret_key;
    rsa_src.reverse();
    let key = RsaPublicKey::from_public_key_der(PUBLIC_KEY_DER)
        .map_err(|e| anyhow::anyhow!("网易 weapi RSA 公钥无效: {e}"))?;
    let size = key.size();
    let mut padded = vec![0u8; size.saturating_sub(rsa_src.len())];
    padded.extend_from_slice(&rsa_src);
    let cipher = BigUint::from_bytes_be(&padded).modpow(key.e(), key.n());
    let raw = cipher.to_bytes_be();
    let mut enc = vec![0u8; size.saturating_sub(raw.len())];
    enc.extend_from_slice(&raw);
    let enc_sec_key = hex::encode(enc);
    Ok((params, enc_sec_key))
}

pub(crate) fn wy_weapi_post(url: &str, payload: &Value) -> Result<Value> {
    let (params, enc_sec_key) = wy_weapi(payload)?;
    http_post_form(
        url,
        &[("params", params.as_str()), ("encSecKey", enc_sec_key.as_str())],
        WY_HEADERS,
    )
}

pub(crate) fn strip_jsonp(text: &str) -> Result<&str> {
    let trimmed = text.trim();
    if let Some(inner) = trimmed.strip_prefix("callback(").and_then(|s| s.strip_suffix(')')) {
        return Ok(inner);
    }
    if let Some(start) = trimmed.find('(') {
        if trimmed.ends_with(')') {
            return Ok(&trimmed[start + 1..trimmed.len() - 1]);
        }
    }
    Ok(trimmed)
}

pub(crate) const TX_HEADERS: &[(&str, &str)] = &[("Referer", "https://y.qq.com/")];
pub(crate) const WY_HEADERS: &[(&str, &str)] = &[("Referer", "https://music.163.com/")];
pub(crate) const MG_HEADERS: &[(&str, &str)] = &[
    ("Referer", "https://music.migu.cn/"),
    ("channel", "0146921"),
];
pub(crate) const MG_UA: &str = "Mozilla/5.0 (Linux; Android 10; Mobile) AppleWebKit/537.36 Chrome/124.0 Mobile Safari/537.36";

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
    let hash = string(item, &["FileHash", "Hash", "hash"]).unwrap_or_default();
    let song_id = string(
        item,
        &[
            "Audioid",
            "EMixSongID",
            "SongId",
            "audio_id",
            "album_audio_id",
            "albumAudioId",
        ],
    )
    .or_else(|| (!hash.is_empty()).then(|| hash.clone()))?;
    let filename = string(item, &["filename", "FileName"]).unwrap_or_default();
    let (file_singer, file_name) = split_kg_filename(&filename);
    let name = string(item, &["SongName", "songname", "name"]).unwrap_or(file_name);
    let singer = {
        let from_authors = singers(item);
        if from_authors.is_empty() {
            file_singer
        } else {
            from_authors
        }
    };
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
        "name": name,
        "singer": singer,
        "source": "kg",
        "interval": format_interval(seconds * 1000),
        "songmid": song_id,
        "hash": hash,
        "albumId": string(item, &["AlbumID", "album_id"]).unwrap_or_default(),
        "albumName": string(item, &["AlbumName", "remark", "album_name"]).unwrap_or_default(),
        "img": Value::Null,
        "meta": {
            "songId": song_id,
            "hash": hash,
            "albumId": string(item, &["AlbumID", "album_id"]).unwrap_or_default(),
            "albumName": string(item, &["AlbumName", "remark", "album_name"]).unwrap_or_default(),
            "qualitys": qualitys.iter().map(|q| serde_json::json!({"type": q, "size": null})).collect::<Vec<_>>(),
        }
    });
    Some(MusicInfo {
        id: format!("kg_{song_id}"),
        name,
        singer,
        album: string(item, &["AlbumName", "remark", "album_name"]).unwrap_or_default(),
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

fn split_kg_filename(filename: &str) -> (String, String) {
    filename
        .split_once(" - ")
        .map(|(singer, name)| (format_singer(singer), name.to_string()))
        .unwrap_or_else(|| (String::new(), filename.to_string()))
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

pub(crate) fn parse_tx_item(item: &Value) -> Option<MusicInfo> {
    let song_id = string(item, &["songmid", "mid"])?;
    let name = string(item, &["songname", "title", "name"]).unwrap_or_default();
    let singer = item
        .get("singer")
        .and_then(Value::as_array)
        .map(|singers| {
            singers
                .iter()
                .filter_map(|s| s.get("name").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("、")
        })
        .filter(|text| !text.is_empty())
        .unwrap_or_default();
    let album = string(item, &["albumname", "album"]).unwrap_or_default();
    let seconds = item.get("interval").and_then(value_u64).unwrap_or_default();
    let qualitys = [
        ("size128", "128k"),
        ("size320", "320k"),
        ("sizeflac", "flac"),
    ]
    .into_iter()
    .filter_map(|(field, quality)| {
        (item.get(field).and_then(value_u64).unwrap_or(0) > 0).then_some(quality.into())
    })
    .collect::<Vec<String>>();
    let qualitys = if qualitys.is_empty() {
        vec!["128k".into()]
    } else {
        qualitys
    };
    let album_id = string(item, &["albumid", "albumId"]).unwrap_or_default();
    let albummid = string(item, &["albummid"]).unwrap_or_default();
    let pic_url = if albummid.is_empty() {
        None
    } else {
        Some(format!(
            "https://y.qq.com/music/photo_new/T002R300x300M000{albummid}.jpg"
        ))
    };
    let meta = serde_json::json!({
        "id": format!("tx_{song_id}"),
        "name": name,
        "singer": singer,
        "source": "tx",
        "interval": format_interval(seconds * 1000),
        "songmid": song_id,
        "albumId": album_id,
        "albumName": album,
        "strMediaMid": string(item, &["strMediaMid", "media_mid"]).unwrap_or_default(),
        "meta": {
            "songId": song_id,
            "albumId": album_id,
            "albumName": album,
            "strMediaMid": string(item, &["strMediaMid", "media_mid"]).unwrap_or_default(),
            "qualitys": qualitys.iter().map(|q| serde_json::json!({"type": q, "size": null})).collect::<Vec<_>>(),
        }
    });
    Some(MusicInfo {
        id: format!("tx_{song_id}"),
        name,
        singer: format_singer(&singer),
        album,
        source: Source::Tx,
        interval: Some(format_interval(seconds * 1000)),
        duration_ms: seconds * 1000,
        pic_url,
        file_path: None,
        song_id: Some(song_id),
        qualitys,
        meta: Some(meta),
    })
}

pub(crate) fn parse_tx_board_item(item: &Value) -> Option<MusicInfo> {
    let data = item.get("data").unwrap_or(item);
    parse_tx_item(data)
}

pub(crate) fn parse_wy_item(item: &Value) -> Option<MusicInfo> {
    let song_id = string(item, &["id"])?;
    let name = string(item, &["name"]).unwrap_or_default();
    let singer = item
        .get("artists")
        .or_else(|| item.get("ar"))
        .and_then(Value::as_array)
        .map(|singers| {
            singers
                .iter()
                .filter_map(|s| s.get("name").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("、")
        })
        .unwrap_or_default();
    let album_obj = item.get("album").or_else(|| item.get("al"));
    let album = album_obj
        .and_then(|a| a.get("name").and_then(Value::as_str))
        .unwrap_or_default()
        .to_string();
    let album_id = album_obj
        .and_then(|a| string(a, &["id"]))
        .unwrap_or_default();
    let duration_ms = item.get("duration").and_then(value_u64).unwrap_or_default();
    let pic_url = album_obj.and_then(|a| string(a, &["picUrl", "picUrl_str"]));
    let meta = serde_json::json!({
        "id": format!("wy_{song_id}"),
        "name": name,
        "singer": singer,
        "source": "wy",
        "interval": format_interval(duration_ms),
        "songmid": song_id,
        "albumId": album_id,
        "albumName": album,
        "meta": {
            "songId": song_id,
            "albumId": album_id,
            "albumName": album,
            "qualitys": [{"type": "128k", "size": null}, {"type": "320k", "size": null}, {"type": "flac", "size": null}],
        }
    });
    Some(MusicInfo {
        id: format!("wy_{song_id}"),
        name,
        singer: format_singer(&singer),
        album,
        source: Source::Wy,
        interval: Some(format_interval(duration_ms)),
        duration_ms,
        pic_url,
        file_path: None,
        song_id: Some(song_id),
        qualitys: vec!["128k".into(), "320k".into(), "flac".into()],
        meta: Some(meta),
    })
}

pub(crate) fn parse_mg_item(item: &Value) -> Option<MusicInfo> {
    let song_id = string(item, &["copyrightId", "songId", "contentId"])?;
    let name = string(item, &["songName", "txt"]).unwrap_or_default();
    let singer = item
        .get("singerList")
        .and_then(Value::as_array)
        .map(|singers| {
            singers
                .iter()
                .filter_map(|s| s.get("name").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("、")
        })
        .or_else(|| string(item, &["txt2", "singerName"]))
        .unwrap_or_default();
    let album = string(item, &["album"]).unwrap_or_default();
    let album_id = string(item, &["albumId"]).unwrap_or_default();
    let seconds = item.get("duration").and_then(value_u64).unwrap_or_default();
    let duration_ms = if seconds > 10_000 {
        seconds
    } else {
        seconds * 1000
    };
    let pic_url = string(item, &["img1", "img", "img2"]);
    let meta = serde_json::json!({
        "id": format!("mg_{song_id}"),
        "name": name,
        "singer": singer,
        "source": "mg",
        "interval": format_interval(duration_ms),
        "songmid": song_id,
        "albumId": album_id,
        "albumName": album,
        "meta": {
            "songId": song_id,
            "albumId": album_id,
            "albumName": album,
            "copyrightId": song_id,
            "qualitys": [{"type": "128k", "size": null}, {"type": "320k", "size": null}, {"type": "flac", "size": null}],
        }
    });
    Some(MusicInfo {
        id: format!("mg_{song_id}"),
        name,
        singer: format_singer(&singer),
        album,
        source: Source::Mg,
        interval: Some(format_interval(duration_ms)),
        duration_ms,
        pic_url,
        file_path: None,
        song_id: Some(song_id),
        qualitys: vec!["128k".into(), "320k".into(), "flac".into()],
        meta: Some(meta),
    })
}

pub(crate) fn parse_mg_rank_item(item: &Value) -> Option<MusicInfo> {
    if let Some(song_data) = item.get("songData").and_then(Value::as_str) {
        if let Ok(parsed) = serde_json::from_str::<Value>(song_data) {
            if let Some(music) = parse_mg_item(&parsed) {
                return Some(music);
            }
        }
    }
    let mut merged = item.clone();
    if let Some(obj) = merged.as_object_mut() {
        if !obj.contains_key("songName") {
            if let Some(txt) = obj.get("txt").cloned() {
                obj.insert("songName".into(), txt);
            }
        }
        if !obj.contains_key("copyrightId") {
            if let Some(id) = obj.get("copyrightId").or_else(|| obj.get("resId")).cloned() {
                obj.insert("copyrightId".into(), id);
            }
        }
    }
    parse_mg_item(&merged)
}

fn search_tx(keyword: &str, page: u32) -> Result<SearchResult> {
    let page = page.max(1);
    let query = urlencoding::encode(keyword);
    let url = format!(
        "https://c.y.qq.com/soso/fcgi-bin/client_search_cp?aggr=1&cr=1&flag_qc=0&p={page}&n={LIMIT}&w={query}&format=json"
    );
    let body = http_get_bytes_with_headers(&url, TX_HEADERS)?;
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

fn search_wy(keyword: &str, page: u32) -> Result<SearchResult> {
    let page = page.max(1);
    let query = urlencoding::encode(keyword);
    let offset = (page - 1) * LIMIT;
    let url = format!(
        "https://music.163.com/api/search/get/web?s={query}&type=1&offset={offset}&limit={LIMIT}"
    );
    let value = http_get_json_with_headers(&url, WY_HEADERS).context("网易搜索失败")?;
    if value.get("code").and_then(value_u32) != Some(200) {
        bail!(
            "网易搜索失败: {}",
            value.get("msg").and_then(Value::as_str).unwrap_or("未知错误")
        );
    }
    let result_obj = value.get("result").unwrap_or(&Value::Null);
    let total = result_obj.get("songCount").and_then(value_u32).unwrap_or_default();
    let list = result_obj
        .get("songs")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_wy_item).collect())
        .unwrap_or_default();
    Ok(result(list, total, page, Source::Wy))
}

fn search_mg(keyword: &str, page: u32) -> Result<SearchResult> {
    let page = page.max(1);
    let query = urlencoding::encode(keyword);
    let url = format!(
        "http://app.c.nf.migu.cn/bmw/search/song/v1.0?pageNo={page}&text={query}"
    );
    let mut req = client()?.get(&url).header("User-Agent", MG_UA);
    for (key, value) in MG_HEADERS {
        req = req.header(*key, *value);
    }
    let value: Value = req.send().context("咪咕搜索失败")?.json().context("咪咕搜索 JSON 无效")?;
    if value.get("code").and_then(Value::as_str) != Some("000000") {
        bail!(
            "咪咕搜索失败: {}",
            value.get("info").and_then(Value::as_str).unwrap_or("未知错误")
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
        page * LIMIT + 1
    } else {
        (page - 1) * LIMIT + list.len() as u32
    };
    Ok(result(list, total, page, Source::Mg))
}

pub(crate) fn wy_fetch_songs_by_ids(ids: &[u64]) -> Result<Vec<MusicInfo>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let idstr = ids
        .iter()
        .map(|id| id.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let url = format!("https://music.163.com/api/song/detail/?ids=[{idstr}]");
    let value = http_get_json_with_headers(&url, WY_HEADERS)?;
    Ok(value
        .get("songs")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_wy_item).collect())
        .unwrap_or_default())
}

pub(crate) fn qq_musicu(payload: &Value) -> Result<Value> {
    http_post_json(
        "https://u.y.qq.com/cgi-bin/musicu.fcg",
        payload,
        TX_HEADERS,
    )
}

/// Find alternate platform copies of a track (desktop `musicSdk.findMusic`).
///
/// Searches every online source for `name + singer`, then keeps the best few
/// matches so the playbar “换源” UI can offer a short pick list.
pub fn find_music(music: &MusicInfo) -> Vec<MusicInfo> {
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
        let handles: Vec<_> = chunk
            .iter()
            .map(|&src| {
                let kw = keyword.clone();
                std::thread::Builder::new()
                    .name(format!("lx-find-{}", src.id()))
                    .stack_size(crate::core::mem::WORKER_STACK)
                    .spawn(move || {
                        search_one(&kw, src.id(), 1)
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
        .split(|c: char| {
            matches!(c, '、' | '&' | ';' | '；' | '/' | ',' | '，' | '|')
        })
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
    if interval.is_empty() {
        return 0;
    }
    let mut unit = 1i64;
    let mut total = 0i64;
    for part in interval.split(':').rev() {
        if let Ok(n) = part.parse::<i64>() {
            total += n * unit;
            unit *= 60;
        } else {
            return 0;
        }
    }
    total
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
