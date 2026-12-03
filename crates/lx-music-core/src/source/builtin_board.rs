use crate::core::http::HttpClient;
// Built-in leaderboard (排行榜) for Kuwo / Kugou / QQ / NetEase / Migu public endpoints.

use crate::core::http::BoundedResponse;
use crate::core::models::{Board, MusicInfo, Source};
use crate::source::platform_common::{
    http_client, http_get_bytes_with_headers, http_get_json_with_headers, parse_kg_item,
    parse_kw_item, parse_mg_rank_item, parse_tx_board_item, value_u64, wy_fetch_songs_by_ids,
    MG_HEADERS, MG_UA, TX_HEADERS, UA, WY_HEADERS,
};
use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, BlockEncryptMut, KeyInit};
use anyhow::{bail, Context, Result};
use base64::Engine as _;
use md5::Digest;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

const KW_WBD_KEY: [u8; 16] = [
    112, 87, 39, 61, 199, 250, 41, 191, 57, 68, 45, 114, 221, 94, 140, 228,
];
const KW_WBD_APP_ID: &str = "y67sprxhhpws";
const PAGE_LIMIT: u32 = 100;

pub fn supports(source: Source) -> bool {
    matches!(
        source,
        Source::Kw | Source::Kg | Source::Tx | Source::Wy | Source::Mg
    )
}

#[derive(Default)]
pub struct BoardCatalog {
    cache: Mutex<HashMap<Source, (Option<String>, Instant, Vec<Board>)>>,
}

impl BoardCatalog {
    pub fn boards(&self, http: &HttpClient, source: Source) -> Result<Vec<Board>> {
        match source {
            Source::Kw => Ok(KW_BOARDS
                .iter()
                .map(|(id, name)| Board {
                    id: format!("kw__{id}"),
                    name: (*name).into(),
                    source: Source::Kw,
                })
                .collect()),
            Source::Kg => Ok(KG_BOARDS
                .iter()
                .map(|(id, name)| Board {
                    id: format!("kg__{id}"),
                    name: (*name).into(),
                    source: Source::Kg,
                })
                .collect()),
            Source::Tx => self.cached_boards(http, Source::Tx, tx_boards),
            Source::Wy => self.cached_boards(http, Source::Wy, wy_boards),
            Source::Mg => self.cached_boards(http, Source::Mg, mg_boards),
            _ => bail!("该平台不支持榜单"),
        }
    }

    fn cached_boards(
        &self,
        http: &HttpClient,
        source: Source,
        fetch: fn(&HttpClient) -> Result<Vec<Board>>,
    ) -> Result<Vec<Board>> {
        let proxy = http.proxy_url()?;
        let cache = &self.cache;
        let guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        let ttl = crate::core::mem::BOARD_CACHE_TTL;
        if let Some((cached_proxy, at, boards)) = guard.get(&source) {
            if *cached_proxy == proxy && at.elapsed() < ttl {
                return Ok(boards.clone());
            }
        }
        drop(guard);
        let boards = fetch(http)?;
        if !boards.is_empty() {
            cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(source, (proxy, Instant::now(), boards.clone()));
        }
        Ok(boards)
    }
}

pub fn board_songs(http: &HttpClient, board: &Board, page: u32) -> Result<Vec<MusicInfo>> {
    match board.source {
        Source::Kw => kw_board_songs(&http, &board_bangid(board), page),
        Source::Kg => kg_board_songs(&http, &board_bangid(board), page),
        Source::Tx => tx_board_songs(&http, &board_bangid(board), page),
        Source::Wy => wy_board_songs(&http, &board_bangid(board), page),
        Source::Mg => mg_board_songs(&http, &board_bangid(board), page),
        _ => Ok(Vec::new()),
    }
}

fn board_bangid(board: &Board) -> String {
    board
        .id
        .split("__")
        .nth(1)
        .unwrap_or(board.id.as_str())
        .to_string()
}

fn wy_board_songs_page(http: &HttpClient, playlist_id: &str, page: u32) -> Result<Vec<MusicInfo>> {
    let page = page.max(1);
    let limit = crate::core::mem::DETAIL_SONG_LIMIT;
    let offset = (page - 1) as u64 * limit as u64;
    let url = format!("https://music.163.com/api/v6/playlist/detail?id={playlist_id}");
    let value = http_get_json_with_headers(&http, &url, WY_HEADERS)?;
    let ids = value
        .pointer("/playlist/trackIds")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .skip(usize::try_from(offset).unwrap_or(usize::MAX))
                .take(limit)
                .filter_map(|item| item.get("id").and_then(value_u64))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    wy_fetch_songs_by_ids(&http, &ids)
}

fn kw_board_songs(http: &HttpClient, bangid: &str, page: u32) -> Result<Vec<MusicInfo>> {
    let page = page.max(1);
    let body = json!({
        "uid": "",
        "devId": "",
        "sFrom": "kuwo_sdk",
        "user_type": "AP",
        "carSource": "kwplayercar_ar_6.0.1.0_apk_keluze.apk",
        "id": bangid,
        "pn": page - 1,
        "rn": PAGE_LIMIT,
    });
    let url = format!(
        "https://wbd.kuwo.cn/api/bd/bang/bang_info?{}",
        kw_wbd_build_param(&body)?
    );
    let text = http_client(&http)?
        .get(&url)
        .send()
        .context("酷我排行榜请求失败")?
        .error_for_status()
        .context("酷我排行榜服务返回错误")?
        .bounded_text()
        .context("酷我排行榜响应无效")?;
    let raw = kw_wbd_decode_json(&text)?;
    if raw.get("code").and_then(Value::as_i64) != Some(200) {
        bail!(
            "酷我排行榜失败: {}",
            raw.get("msg").and_then(Value::as_str).unwrap_or("未知错误")
        );
    }
    Ok(raw
        .pointer("/data/musiclist")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_kw_item).collect())
        .unwrap_or_default())
}

fn kg_board_songs(http: &HttpClient, bangid: &str, page: u32) -> Result<Vec<MusicInfo>> {
    let page = page.max(1);
    let url = format!(
        "http://mobilecdnbj.kugou.com/api/v3/rank/song?version=9108&ranktype=1&plat=0&pagesize={PAGE_LIMIT}&area_code=1&page={page}&rankid={bangid}&with_res_tag=0&show_portrait_mv=1"
    );
    let value: Value = http_client(&http)?
        .get(&url)
        .header("User-Agent", UA)
        .send()
        .context("酷狗排行榜请求失败")?
        .error_for_status()
        .context("酷狗排行榜服务返回错误")?
        .bounded_json()
        .context("酷狗排行榜响应无效")?;
    if value.get("errcode").and_then(Value::as_i64) != Some(0) {
        bail!(
            "酷狗排行榜失败: {}",
            value
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("未知错误")
        );
    }
    Ok(value
        .pointer("/data/info")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_kg_item).collect())
        .unwrap_or_default())
}

fn tx_boards(http: &HttpClient) -> Result<Vec<Board>> {
    let url = "https://c.y.qq.com/v8/fcg-bin/fcg_myqq_toplist.fcg?g_tk=5381&uin=0&format=json&platform=h5&needNewCode=1";
    let body = http_get_bytes_with_headers(&http, url, TX_HEADERS)?;
    let text = std::str::from_utf8(&body)?;
    let value = serde_json::from_str::<Value>(text)?;
    Ok(value
        .pointer("/data/topList")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let id = item.get("id").and_then(value_u64)?.to_string();
                    let name = item
                        .get("topTitle")
                        .and_then(Value::as_str)
                        .unwrap_or("排行榜")
                        .to_string();
                    Some(Board {
                        id: format!("tx__{id}"),
                        name,
                        source: Source::Tx,
                    })
                })
                .collect()
        })
        .unwrap_or_default())
}

fn tx_board_songs(http: &HttpClient, topid: &str, _page: u32) -> Result<Vec<MusicInfo>> {
    let url = format!(
        "https://c.y.qq.com/v8/fcg-bin/fcg_v8_toplist_cp.fcg?g_tk=5381&uin=0&format=json&platform=h5&needNewCode=1&tpl=3&page=detail&type=top&topid={topid}"
    );
    let body = http_get_bytes_with_headers(&http, &url, TX_HEADERS).context("QQ 排行榜请求失败")?;
    let text = std::str::from_utf8(&body).context("QQ 排行榜响应无效")?;
    let value: Value = serde_json::from_str(text).context("QQ 排行榜 JSON 无效")?;
    Ok(value
        .get("songlist")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .take(crate::core::mem::DETAIL_SONG_LIMIT)
                .filter_map(parse_tx_board_item)
                .collect()
        })
        .unwrap_or_default())
}

fn wy_boards(http: &HttpClient) -> Result<Vec<Board>> {
    let url = "https://music.163.com/api/toplist";
    let value = http_get_json_with_headers(&http, url, WY_HEADERS)?;
    Ok(value
        .get("list")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let id = item.get("id").and_then(value_u64)?.to_string();
                    let name = item.get("name").and_then(Value::as_str)?.to_string();
                    Some(Board {
                        id: format!("wy__{id}"),
                        name,
                        source: Source::Wy,
                    })
                })
                .collect()
        })
        .unwrap_or_default())
}

fn wy_board_songs(http: &HttpClient, playlist_id: &str, page: u32) -> Result<Vec<MusicInfo>> {
    wy_board_songs_page(&http, playlist_id, page).context("网易排行榜请求失败")
}

fn mg_boards(http: &HttpClient) -> Result<Vec<Board>> {
    let url = "https://app.c.nf.migu.cn/pc/bmw/rank/rank-index/v1.0";
    let client = http_client(&http)?;
    let mut req = client.get(url).header("User-Agent", MG_UA);
    for (key, value) in MG_HEADERS {
        req = req.header(*key, *value);
    }
    let resp = req.send()?;
    let value: Value = resp.bounded_json()?;
    let mut boards = Vec::new();
    collect_mg_boards(
        value.pointer("/data/contents").unwrap_or(&Value::Null),
        &mut boards,
    );
    Ok(boards)
}

fn collect_mg_boards(value: &Value, boards: &mut Vec<Board>) {
    match value {
        Value::Array(items) => {
            for item in items {
                if let (Some(id), Some(name)) = (
                    item.get("rankId").and_then(Value::as_str),
                    item.get("rankName").and_then(Value::as_str),
                ) {
                    boards.push(Board {
                        id: format!("mg__{id}"),
                        name: name.to_string(),
                        source: Source::Mg,
                    });
                }
                if let Some(nested) = item.get("contents") {
                    collect_mg_boards(nested, boards);
                }
            }
        }
        _ => {}
    }
}

fn mg_board_songs(http: &HttpClient, rank_id: &str, page: u32) -> Result<Vec<MusicInfo>> {
    let page = page.max(1);
    let url =
        format!("http://app.c.nf.migu.cn/bmw/rank/rank-info/v1.0?pageNo={page}&rankId={rank_id}");
    let mut req = http_client(&http)?.get(&url).header("User-Agent", MG_UA);
    for (key, value) in MG_HEADERS {
        req = req.header(*key, *value);
    }
    let value: Value = req
        .send()
        .context("咪咕排行榜请求失败")?
        .bounded_json()
        .context("咪咕排行榜 JSON 无效")?;
    if value.get("code").and_then(Value::as_str) != Some("000000") {
        bail!(
            "咪咕排行榜失败: {}",
            value
                .get("info")
                .and_then(Value::as_str)
                .unwrap_or("未知错误")
        );
    }
    Ok(value
        .pointer("/data/contents")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_mg_rank_item).collect())
        .unwrap_or_default())
}

fn kw_wbd_build_param(json_body: &Value) -> Result<String> {
    type Enc = ecb::Encryptor<aes::Aes128>;
    let plain = serde_json::to_vec(json_body)?;
    let encrypted = Enc::new_from_slice(&KW_WBD_KEY)
        .map_err(|_| anyhow::anyhow!("AES 密钥无效"))?
        .encrypt_padded_vec_mut::<Pkcs7>(&plain);
    let encode_data = base64::engine::general_purpose::STANDARD.encode(&encrypted);
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let sign = format!(
        "{:X}",
        md5::Md5::digest(format!("{KW_WBD_APP_ID}{encode_data}{time}"))
    );
    Ok(format!(
        "data={}&time={time}&appId={KW_WBD_APP_ID}&sign={sign}",
        urlencoding::encode(&encode_data)
    ))
}

fn kw_wbd_decode_json(body: &str) -> Result<Value> {
    let decoded = urlencoding::decode(body.trim())
        .map(|s| s.into_owned())
        .unwrap_or_else(|_| body.trim().to_string());
    type Dec = ecb::Decryptor<aes::Aes128>;
    let data = base64::engine::general_purpose::STANDARD
        .decode(decoded.trim())
        .context("酷我排行榜响应 base64 无效")?;
    let plain = Dec::new_from_slice(&KW_WBD_KEY)
        .map_err(|_| anyhow::anyhow!("AES 密钥无效"))?
        .decrypt_padded_vec_mut::<Pkcs7>(&data)
        .map_err(|e| anyhow::anyhow!("酷我排行榜解密失败: {e}"))?;
    serde_json::from_slice(&plain).context("酷我排行榜 JSON 无效")
}

const KW_BOARDS: &[(&str, &str)] = &[
    ("93", "飙升榜"),
    ("17", "新歌榜"),
    ("16", "热歌榜"),
    ("158", "抖音热歌榜"),
    ("292", "铃声榜"),
    ("284", "热评榜"),
    ("290", "ACG新歌榜"),
    ("286", "台湾KKBOX榜"),
    ("279", "冬日暖心榜"),
    ("281", "巴士随身听榜"),
    ("255", "KTV点唱榜"),
    ("280", "家务进行曲榜"),
    ("282", "熬夜修仙榜"),
    ("283", "枕边轻音乐榜"),
    ("278", "古风音乐榜"),
    ("264", "Vlog音乐榜"),
    ("242", "电音榜"),
    ("187", "流行趋势榜"),
    ("204", "现场音乐榜"),
    ("186", "ACG神曲榜"),
    ("185", "最强翻唱榜"),
    ("26", "经典怀旧榜"),
    ("104", "华语榜"),
    ("182", "粤语榜"),
    ("22", "欧美榜"),
    ("184", "韩语榜"),
    ("183", "日语榜"),
    ("145", "会员畅听榜"),
    ("153", "网红新歌榜"),
    ("64", "影视金曲榜"),
    ("176", "DJ嗨歌榜"),
    ("106", "真声音"),
    ("12", "Billboard榜"),
    ("49", "iTunes音乐榜"),
    ("180", "beatport电音榜"),
    ("13", "英国UK榜"),
    ("164", "百大DJ榜"),
    ("246", "YouTube音乐排行榜"),
    ("265", "韩国Genie榜"),
    ("14", "韩国M-net榜"),
    ("8", "香港电台榜"),
    ("15", "日本公信榜"),
    ("151", "腾讯音乐人原创榜"),
];

const KG_BOARDS: &[(&str, &str)] = &[
    ("8888", "TOP500"),
    ("6666", "飙升榜"),
    ("59703", "蜂鸟流行音乐榜"),
    ("52144", "抖音热歌榜"),
    ("52767", "快手热歌榜"),
    ("24971", "DJ热歌榜"),
    ("23784", "网络红歌榜"),
    ("44412", "说唱先锋榜"),
    ("31308", "内地榜"),
    ("33160", "电音榜"),
    ("31313", "香港地区榜"),
    ("51341", "民谣榜"),
    ("54848", "台湾地区榜"),
    ("31310", "欧美榜"),
    ("33162", "ACG新歌榜"),
    ("31311", "韩国榜"),
    ("31312", "日本榜"),
    ("49225", "80后热歌榜"),
    ("49223", "90后热歌榜"),
    ("49224", "00后热歌榜"),
    ("33165", "粤语金曲榜"),
    ("33166", "欧美金曲榜"),
    ("33163", "影视金曲榜"),
    ("51340", "伤感榜"),
    ("35811", "会员专享榜"),
    ("37361", "雷达榜"),
    ("21101", "分享榜"),
    ("46910", "综艺新歌榜"),
    ("30972", "酷狗音乐人原创榜"),
    ("60170", "闽南语榜"),
    ("65234", "儿歌榜"),
    ("4681", "美国BillBoard榜"),
    ("25028", "Beatport电子舞曲榜"),
    ("4680", "英国单曲榜"),
    ("38623", "韩国Melon音乐榜"),
    ("42807", "joox本地热歌榜"),
    ("36107", "小语种热歌榜"),
    ("4673", "日本公信榜"),
    ("46868", "日本SPACE SHOWER榜"),
    ("42808", "KKBOX风云榜"),
    ("60171", "越南语榜"),
    ("60172", "泰语榜"),
    ("59895", "R&B榜"),
    ("59896", "摇滚榜"),
    ("59897", "爵士榜"),
    ("59898", "乡村音乐榜"),
    ("59900", "纯音乐榜"),
    ("59899", "古典榜"),
    ("22603", "5sing音乐榜"),
    ("21335", "繁星音乐榜"),
    ("33161", "古风新歌榜"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kw_board_catalog_not_empty() {
        let http = HttpClient::new(std::sync::Arc::new(
            crate::core::runtime_settings::RuntimeSettings::new(
                crate::core::settings::Settings::default(),
            ),
        ));
        assert!(!BoardCatalog::default()
            .boards(&http, Source::Kw)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn kg_board_catalog_not_empty() {
        let http = HttpClient::new(std::sync::Arc::new(
            crate::core::runtime_settings::RuntimeSettings::new(
                crate::core::settings::Settings::default(),
            ),
        ));
        assert!(!BoardCatalog::default()
            .boards(&http, Source::Kg)
            .unwrap()
            .is_empty());
    }
}
