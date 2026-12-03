use crate::core::http::HttpClient;
// Shared platform protocol helpers; no search or UI dependency.
use crate::core::models::{format_interval, MusicInfo, Source};
use anyhow::{bail, Context, Result};
use reqwest::blocking::Client;
use serde_json::Value;
use std::io::Read;
use std::time::Duration;
const MAX_JSON_BYTES: u64 = 2 * 1024 * 1024;
pub(crate) fn http_client(http: &HttpClient) -> Result<Client> {
    client(&http)
}

pub(crate) fn http_get_json(http: &HttpClient, url: &str) -> Result<Value> {
    http_get_json_with_headers(&http, url, &[])
}

pub(crate) fn http_get_json_with_headers(
    http: &HttpClient,
    url: &str,
    extra_headers: &[(&str, &str)],
) -> Result<Value> {
    let body = http_get_bytes_with_headers(&http, url, extra_headers)?;
    serde_json::from_slice(&body).context("JSON 格式无效")
}

pub(crate) fn http_get_bytes_with_headers(
    http: &HttpClient,
    url: &str,
    extra_headers: &[(&str, &str)],
) -> Result<Vec<u8>> {
    let mut req = client(&http)?.get(url);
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
    limited.read_to_end(&mut body).context("读取搜索响应失败")?;
    if body.len() as u64 > MAX_JSON_BYTES {
        bail!("搜索响应过大");
    }
    Ok(body)
}

pub(crate) fn http_post_json(
    http: &HttpClient,
    url: &str,
    payload: &Value,
    extra_headers: &[(&str, &str)],
) -> Result<Value> {
    let mut req = client(&http)?.post(url).json(payload);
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
    limited.read_to_end(&mut body).context("读取搜索响应失败")?;
    if body.len() as u64 > MAX_JSON_BYTES {
        bail!("搜索响应过大");
    }
    serde_json::from_slice(&body).context("JSON 格式无效")
}

pub(crate) fn http_post_form(
    http: &HttpClient,
    url: &str,
    form: &[(&str, &str)],
    extra_headers: &[(&str, &str)],
) -> Result<Value> {
    let mut req = client(&http)?.post(url).form(form);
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
    limited.read_to_end(&mut body).context("读取搜索响应失败")?;
    if body.len() as u64 > MAX_JSON_BYTES {
        bail!("搜索响应过大");
    }
    serde_json::from_slice(&body).context("JSON 格式无效")
}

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
    let secret_key: Vec<u8> = rand.iter().map(|n| BASE62[(*n as usize) % 62]).collect();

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

pub(crate) fn wy_weapi_post(http: &HttpClient, url: &str, payload: &Value) -> Result<Value> {
    let (params, enc_sec_key) = wy_weapi(payload)?;
    http_post_form(
        &http,
        url,
        &[
            ("params", params.as_str()),
            ("encSecKey", enc_sec_key.as_str()),
        ],
        WY_HEADERS,
    )
}

pub(crate) fn strip_jsonp(text: &str) -> Result<&str> {
    let trimmed = text.trim().trim_end_matches(';').trim_end();
    if let Some(inner) = trimmed
        .strip_prefix("callback(")
        .and_then(|s| s.strip_suffix(')'))
    {
        return Ok(inner);
    }
    if let Some(start) = trimmed.find('(') {
        if trimmed.ends_with(')') {
            return Ok(&trimmed[start + 1..trimmed.len() - 1]);
        }
    }
    Ok(trimmed)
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
        "interval": format_interval(seconds.saturating_mul(1000)),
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
        interval: Some(format_interval(seconds.saturating_mul(1000))),
        duration_ms: seconds.saturating_mul(1000),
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
        (item
            .get(field)
            .or_else(|| item.get(alt))
            .and_then(value_u64)
            .unwrap_or(0)
            > 0)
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
        "interval": format_interval(seconds.saturating_mul(1000)),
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
        interval: Some(format_interval(seconds.saturating_mul(1000))),
        duration_ms: seconds.saturating_mul(1000),
        pic_url: None,
        file_path: None,
        song_id: Some(song_id),
        qualitys,
        meta: Some(meta),
    })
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
        "interval": format_interval(seconds.saturating_mul(1000)),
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
        interval: Some(format_interval(seconds.saturating_mul(1000))),
        duration_ms: seconds.saturating_mul(1000),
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
    let duration_ms = item
        .get("duration")
        .or_else(|| item.get("dt"))
        .and_then(value_u64)
        .unwrap_or_default();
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
        seconds.saturating_mul(1000)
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
            "lrcUrl": item.get("lrcUrl").cloned().unwrap_or(Value::Null),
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

pub(crate) fn wy_fetch_songs_by_ids(http: &HttpClient, ids: &[u64]) -> Result<Vec<MusicInfo>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let idstr = ids
        .iter()
        .map(|id| id.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let url = format!("https://music.163.com/api/song/detail/?ids=[{idstr}]");
    let value = http_get_json_with_headers(&http, &url, WY_HEADERS)?;
    Ok(value
        .get("songs")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_wy_item).collect())
        .unwrap_or_default())
}

pub(crate) fn qq_musicu(http: &HttpClient, payload: &Value) -> Result<Value> {
    http_post_json(
        &http,
        "https://u.y.qq.com/cgi-bin/musicu.fcg",
        payload,
        TX_HEADERS,
    )
}

fn client(http: &HttpClient) -> Result<Client> {
    // Reuse the shared, proxy-aware client so built-in search / boards /
    // lyrics / covers honor the HTTP proxy setting and rebuild on change.
    Ok(http.client_with(UA, Duration::from_secs(12))?)
}

fn split_kg_filename(filename: &str) -> (String, String) {
    filename
        .split_once(" - ")
        .map(|(singer, name)| (format_singer(singer), name.to_string()))
        .unwrap_or_else(|| (String::new(), filename.to_string()))
}

pub(crate) const UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/124.0 Safari/537.36";

pub(crate) const TX_HEADERS: &[(&str, &str)] = &[("Referer", "https://y.qq.com/")];

pub(crate) const WY_HEADERS: &[(&str, &str)] = &[("Referer", "https://music.163.com/")];

pub(crate) const MG_HEADERS: &[(&str, &str)] = &[
    ("Referer", "https://music.migu.cn/"),
    ("channel", "0146921"),
];

pub(crate) const MG_UA: &str =
    "Mozilla/5.0 (Linux; Android 10; Mobile) AppleWebKit/537.36 Chrome/124.0 Mobile Safari/537.36";

#[cfg(test)]
mod review_tests {
    use super::*;

    #[test]
    fn json_with_parentheses_is_not_jsonp() {
        let raw = r#"{"name":"song (live)","suffix":")"}"#;
        assert_eq!(strip_jsonp(raw).unwrap(), raw);
        assert_eq!(strip_jsonp("callback({\"id\":1});").unwrap(), "{\"id\":1}");
        assert_eq!(
            strip_jsonp("callback_42({\"id\":1})").unwrap(),
            "{\"id\":1}"
        );
    }
}
