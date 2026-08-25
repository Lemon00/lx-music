//! Built-in online songlist (歌单) for Kuwo / Kugou / QQ / NetEase / Migu public endpoints.

use crate::source::builtin_search::{
    http_get_bytes_with_headers, http_get_json, http_get_json_with_headers, parse_kg_item,
    parse_kw_item, parse_mg_item, parse_tx_item, qq_musicu, string, strip_jsonp,
    value_u32, value_u64, wy_fetch_songs_by_ids, MG_HEADERS, MG_UA, TX_HEADERS, WY_HEADERS,
};
use crate::core::models::{MusicInfo, OnlineSongList, Source};
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

const LIST_LIMIT: u32 = 36;
const MG_HOT_TAG: &str = "1001076096";
const MG_NEW_TAG: &str = "1000001672";

pub fn supports(source: Source) -> bool {
    matches!(
        source,
        Source::Kw | Source::Kg | Source::Tx | Source::Wy | Source::Mg
    )
}

pub fn song_lists(source: Source, sort: &str, page: u32) -> Result<Vec<OnlineSongList>> {
    match source {
        Source::Kw => kw_song_lists(sort, page),
        Source::Kg => kg_song_lists(sort, page),
        Source::Tx => tx_song_lists(sort, page),
        Source::Wy => wy_song_lists(sort, page),
        Source::Mg => mg_song_lists(sort, page),
        _ => Ok(Vec::new()),
    }
}

pub fn song_list_detail(list: &OnlineSongList, page: u32) -> Result<Vec<MusicInfo>> {
    match list.source {
        Source::Kw => kw_song_list_detail(list, page),
        Source::Kg => kg_song_list_detail(list, page),
        Source::Tx => tx_song_list_detail(list, page),
        Source::Wy => wy_song_list_detail(list, page),
        Source::Mg => mg_song_list_detail(list, page),
        _ => Ok(Vec::new()),
    }
}

fn kw_song_lists(sort: &str, page: u32) -> Result<Vec<OnlineSongList>> {
    let page = page.max(1);
    let order = match sort {
        "hot" | "recommend" => "hot",
        _ => "new",
    };
    let url = format!(
        "http://wapi.kuwo.cn/api/pc/classify/playlist/getRcmPlayList?loginUid=0&loginSid=0&appUid=76039576&pn={page}&rn={LIST_LIMIT}&order={order}"
    );
    let body = http_get_json(&url)?;
    if body.get("code").and_then(value_u32) != Some(200) {
        bail!(
            "酷我歌单列表失败: {}",
            body.get("msg")
                .and_then(Value::as_str)
                .unwrap_or("未知错误")
        );
    }
    Ok(body
        .pointer("/data/data")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_kw_songlist_item).collect())
        .unwrap_or_default())
}

fn kw_song_list_detail(list: &OnlineSongList, page: u32) -> Result<Vec<MusicInfo>> {
    let (digest, pid) = parse_kw_list_id(&list.id);
    if digest != "8" {
        bail!("暂不支持打开该类型歌单，请尝试最新/最热列表中的歌单");
    }
    let page = page.max(1);
    let url = format!(
        "http://nplserver.kuwo.cn/pl.svc?op=getlistinfo&pid={pid}&pn={}&rn=1000&encode=utf8&keyset=pl2012&identity=kuwo&pcmp4=1&vipver=MUSIC_9.0.5.0_W1&newver=1",
        page - 1
    );
    let body = http_get_json(&url)?;
    if body.get("result").and_then(Value::as_str) != Some("ok") {
        bail!(
            "酷我歌单详情失败: {}",
            body.get("msg")
                .and_then(Value::as_str)
                .unwrap_or("未知错误")
        );
    }
    Ok(body
        .get("musiclist")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_kw_item).collect())
        .unwrap_or_default())
}

fn kg_song_lists(sort: &str, page: u32) -> Result<Vec<OnlineSongList>> {
    let page = page.max(1);
    let sort_id = match sort {
        "new" => 1,
        _ => 2,
    };
    let url = format!(
        "http://mobilecdnbj.kugou.com/api/v3/tag/specialList?plat=0&page={page}&tagid=0&pagesize={LIST_LIMIT}&ugc=1&id=0&sort={sort_id}&version=9108"
    );
    let body = http_get_json(&url)?;
    if body.get("errcode").and_then(Value::as_i64).unwrap_or(-1) != 0
        && body.get("status").and_then(Value::as_i64) != Some(1)
    {
        bail!(
            "酷狗歌单列表失败: {}",
            body.get("error")
                .or_else(|| body.get("errmsg"))
                .and_then(Value::as_str)
                .unwrap_or("未知错误")
        );
    }
    let items = body
        .pointer("/data/info")
        .or_else(|| body.pointer("/data/special_list"))
        .or_else(|| body.pointer("/data/lists"))
        .and_then(Value::as_array);
    Ok(items
        .map(|items| items.iter().filter_map(parse_kg_songlist_item).collect())
        .unwrap_or_default())
}

fn kg_song_list_detail(list: &OnlineSongList, page: u32) -> Result<Vec<MusicInfo>> {
    let special_id = list
        .id
        .strip_prefix("kg__")
        .unwrap_or(list.id.as_str())
        .to_string();
    let page = page.max(1);
    let url = format!(
        "http://mobilecdnbj.kugou.com/api/v3/special/song?version=9108&specialid={special_id}&page={page}&plat=2&pagesize=100&area_code=1&with_res_tag=0"
    );
    let body = http_get_json(&url)?;
    if body.get("errcode").and_then(Value::as_i64).unwrap_or(-1) != 0
        && body.get("status").and_then(Value::as_i64) != Some(1)
    {
        bail!(
            "酷狗歌单详情失败: {}",
            body.get("error")
                .or_else(|| body.get("errmsg"))
                .and_then(Value::as_str)
                .unwrap_or("未知错误")
        );
    }
    Ok(body
        .pointer("/data/info")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_kg_item).collect())
        .unwrap_or_default())
}

fn parse_kw_list_id(id: &str) -> (String, String) {
    if let Some(rest) = id.strip_prefix("digest-") {
        if let Some((digest, pid)) = rest.split_once("__") {
            return (digest.to_string(), pid.to_string());
        }
    }
    ("8".into(), id.to_string())
}

fn parse_kw_songlist_item(item: &Value) -> Option<OnlineSongList> {
    let digest = string(item, &["digest"]).unwrap_or_else(|| "8".into());
    let id = string(item, &["id"])?;
    let listen = item.get("listencnt").and_then(value_u64).unwrap_or(0);
    Some(OnlineSongList {
        id: format!("digest-{digest}__{id}"),
        name: string(item, &["name"]).unwrap_or_default(),
        author: string(item, &["uname"]).unwrap_or_default(),
        desc: string(item, &["desc"]).unwrap_or_default(),
        img: string(item, &["img"]).unwrap_or_default(),
        source: Source::Kw,
        play_count: format_play_count(listen),
        total: item.get("total").and_then(value_u32).unwrap_or(0),
    })
}

fn parse_kg_songlist_item(item: &Value) -> Option<OnlineSongList> {
    let id = string(item, &["specialid", "specialId", "gid", "id"])?;
    let listen = item
        .get("play_count")
        .or_else(|| item.get("playcount"))
        .or_else(|| item.get("heat"))
        .and_then(value_u64)
        .unwrap_or(0);
    Some(OnlineSongList {
        id: format!("kg__{id}"),
        name: string(item, &["specialname", "specialName", "name"]).unwrap_or_default(),
        author: string(item, &["nickname", "username", "suid"]).unwrap_or_default(),
        desc: string(item, &["intro", "desc"]).unwrap_or_default(),
        img: string(item, &["imgurl", "img_url", "img"])
            .unwrap_or_default()
            .replace("{size}", "240"),
        source: Source::Kg,
        play_count: format_play_count(listen),
        total: item
            .get("songcount")
            .or_else(|| item.get("song_count"))
            .and_then(value_u32)
            .unwrap_or(0),
    })
}

fn format_play_count(num: u64) -> String {
    if num > 100_000_000 {
        format!("{:.1}亿", (num / 10_000_000) as f64 / 10.0)
    } else if num > 10_000 {
        format!("{:.1}万", (num / 1_000) as f64 / 10.0)
    } else {
        num.to_string()
    }
}

fn tx_song_lists(sort: &str, page: u32) -> Result<Vec<OnlineSongList>> {
    let page = page.max(1);
    let body = if sort == "new" {
        json!({
            "comm": {"ct": 24, "format": "json"},
            "playlist": {
                "module": "playlist.PlayListPlazaServer",
                "method": "get_playlist_by_category",
                "param": {
                    "id": 3317,
                    "curPage": page,
                    "size": LIST_LIMIT,
                    "order": 2,
                    "titleid": 3317
                }
            }
        })
    } else {
        json!({
            "comm": {"ct": 24, "format": "json"},
            "recommend": {
                "module": "music.playlist.PlaylistSquare",
                "method": "GetRecommendFeed",
                "param": {"From": (page - 1) * LIST_LIMIT, "Size": LIST_LIMIT}
            }
        })
    };
    let value = qq_musicu(&body)?;
    if sort == "new" {
        if value.pointer("/playlist/code").and_then(value_u32) != Some(0) {
            bail!(
                "QQ 歌单列表失败: {}",
                value
                    .pointer("/playlist/data")
                    .and_then(|v| v.as_str())
                    .unwrap_or("未知错误")
            );
        }
        Ok(value
            .pointer("/playlist/data/v_playlist")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(parse_tx_songlist_item).collect())
            .unwrap_or_default())
    } else {
        if value.pointer("/recommend/code").and_then(value_u32) != Some(0) {
            bail!("QQ 推荐歌单失败");
        }
        Ok(value
            .pointer("/recommend/data/List")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(parse_tx_feed_songlist_item).collect())
            .unwrap_or_default())
    }
}

fn tx_song_list_detail(list: &OnlineSongList, _page: u32) -> Result<Vec<MusicInfo>> {
    let disstid = list
        .id
        .strip_prefix("tx__")
        .unwrap_or(list.id.as_str());
    let url = format!(
        "https://c.y.qq.com/qzone/fcg-bin/fcg_ucc_getcdinfo_byids_cp.fcg?type=1&json=1&utf8=1&onlysong=0&disstid={disstid}&format=json&g_tk=5381&loginUin=0&hostUin=0&platform=yqq&needNewCode=0"
    );
    let body = http_get_bytes_with_headers(&url, TX_HEADERS)?;
    let text = std::str::from_utf8(&body).context("QQ 歌单详情响应无效")?;
    let value: Value = serde_json::from_str(strip_jsonp(text)?).context("QQ 歌单详情 JSON 无效")?;
    Ok(value
        .pointer("/cdlist/0/songlist")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .take(crate::core::mem::DETAIL_SONG_LIMIT)
                .filter_map(parse_tx_item)
                .collect()
        })
        .unwrap_or_default())
}

fn wy_song_lists(sort: &str, page: u32) -> Result<Vec<OnlineSongList>> {
    let page = page.max(1);
    let order = if sort == "new" { "new" } else { "hot" };
    let offset = (page - 1) * LIST_LIMIT;
    let url = format!(
        "https://music.163.com/api/playlist/list?cat=%E5%85%A8%E9%83%A8&order={order}&limit={LIST_LIMIT}&offset={offset}"
    );
    let value = http_get_json_with_headers(&url, WY_HEADERS)?;
    if value.get("code").and_then(value_u32) != Some(200) {
        bail!(
            "网易歌单列表失败: {}",
            value.get("msg").and_then(Value::as_str).unwrap_or("未知错误")
        );
    }
    Ok(value
        .get("playlists")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_wy_songlist_item).collect())
        .unwrap_or_default())
}

fn wy_song_list_detail(list: &OnlineSongList, page: u32) -> Result<Vec<MusicInfo>> {
    let id = list.id.strip_prefix("wy__").unwrap_or(list.id.as_str());
    let page = page.max(1);
    let limit = crate::core::mem::DETAIL_SONG_LIMIT;
    let offset = (page - 1) as u64 * limit as u64;
    let url = format!("https://music.163.com/api/v6/playlist/detail?id={id}");
    let value = http_get_json_with_headers(&url, WY_HEADERS)?;
    let ids = value
        .pointer("/playlist/trackIds")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .skip(offset as usize)
                .take(limit)
                .filter_map(|item| item.get("id").and_then(value_u64))
                .map(u64::from)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    wy_fetch_songs_by_ids(&ids)
}

fn mg_song_lists(sort: &str, page: u32) -> Result<Vec<OnlineSongList>> {
    let page = page.max(1);
    if sort == "new" || sort == "hot" {
        let tag_id = if sort == "new" { MG_NEW_TAG } else { MG_HOT_TAG };
        let url = format!(
            "http://app.c.nf.migu.cn/MIGUM3.0/v1.0/template/musiclistplaza-listbytag?templateVersion=1&tagId={tag_id}&pageNumber={page}"
        );
        let mut req = crate::source::builtin_search::http_client()?.get(&url).header("User-Agent", MG_UA);
        for (key, value) in MG_HEADERS {
            req = req.header(*key, *value);
        }
        let value: Value = req.send()?.json()?;
        if value.get("code").and_then(Value::as_str) != Some("000000") {
            bail!(
                "咪咕歌单列表失败: {}",
                value.get("info").and_then(Value::as_str).unwrap_or("未知错误")
            );
        }
        Ok(value
            .pointer("/data/contentItemList/itemList")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(parse_mg_songlist_item).collect())
            .unwrap_or_default())
    } else {
        let url = "https://app.c.nf.migu.cn/pc/bmw/playlist-square/recommend-playlist/v1.0?templateVersion=2";
        let mut req = crate::source::builtin_search::http_client()?.get(url).header("User-Agent", MG_UA);
        for (key, value) in MG_HEADERS {
            req = req.header(*key, *value);
        }
        let value: Value = req.send()?.json()?;
        Ok(value
            .pointer("/data/playLists")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(parse_mg_recommend_songlist_item).collect())
            .unwrap_or_default())
    }
}

fn mg_song_list_detail(list: &OnlineSongList, page: u32) -> Result<Vec<MusicInfo>> {
    let page = page.max(1);
    let playlist_id = list.id.strip_prefix("mg__").unwrap_or(list.id.as_str());
    let url = format!(
        "https://app.c.nf.migu.cn/MIGUM3.0/resource/playlist/song/v2.0?pageNo={page}&pageSize=100&playlistId={playlist_id}"
    );
    let mut req = crate::source::builtin_search::http_client()?.get(&url).header("User-Agent", MG_UA);
    for (key, value) in MG_HEADERS {
        req = req.header(*key, *value);
    }
    let value: Value = req.send()?.json()?;
    if value.get("code").and_then(Value::as_str) != Some("000000") {
        bail!(
            "咪咕歌单详情失败: {}",
            value.get("info").and_then(Value::as_str).unwrap_or("未知错误")
        );
    }
    Ok(value
        .pointer("/data/songList")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_mg_item).collect())
        .unwrap_or_default())
}

fn parse_tx_songlist_item(item: &Value) -> Option<OnlineSongList> {
    let id = string(item, &["dissid", "disstid", "tid", "content_id"])?;
    let listen = item
        .get("access_num")
        .or_else(|| item.get("play_cnt"))
        .and_then(value_u64)
        .unwrap_or(0);
    Some(OnlineSongList {
        id: format!("tx__{id}"),
        name: string(item, &["dissname", "title"]).unwrap_or_default(),
        author: string(item, &["creator_name", "nick"]).unwrap_or_default(),
        desc: string(item, &["desc", "introduction"]).unwrap_or_default(),
        img: string(item, &["cover_url", "logo"]).unwrap_or_default(),
        source: Source::Tx,
        play_count: format_play_count(listen),
        total: item.get("song_cnt").and_then(value_u32).unwrap_or(0),
    })
}

fn parse_tx_feed_songlist_item(item: &Value) -> Option<OnlineSongList> {
    let basic = item.pointer("/Playlist/basic")?;
    let id = string(basic, &["tid", "id"])?;
    let listen = basic.get("play_cnt").and_then(value_u64).unwrap_or(0);
    let img = basic
        .pointer("/cover/medium_url")
        .or_else(|| basic.pointer("/cover/big_url"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    Some(OnlineSongList {
        id: format!("tx__{id}"),
        name: string(basic, &["title", "name"]).unwrap_or_default(),
        author: basic
            .pointer("/creator/nick")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        desc: string(basic, &["desc"]).unwrap_or_default(),
        img,
        source: Source::Tx,
        play_count: format_play_count(listen),
        total: basic.get("song_cnt").and_then(value_u32).unwrap_or(0),
    })
}

fn parse_wy_songlist_item(item: &Value) -> Option<OnlineSongList> {
    let id = string(item, &["id"])?;
    let listen = item.get("playCount").and_then(value_u64).unwrap_or(0);
    Some(OnlineSongList {
        id: format!("wy__{id}"),
        name: string(item, &["name"]).unwrap_or_default(),
        author: item
            .pointer("/creator/nickname")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        desc: string(item, &["description"]).unwrap_or_default(),
        img: string(item, &["coverImgUrl"]).unwrap_or_default(),
        source: Source::Wy,
        play_count: format_play_count(listen),
        total: item.get("trackCount").and_then(value_u32).unwrap_or(0),
    })
}

fn parse_mg_songlist_item(item: &Value) -> Option<OnlineSongList> {
    let action = string(item, &["actionUrl"])?;
    let id = action
        .split("id=")
        .nth(1)?
        .split('&')
        .next()?
        .to_string();
    Some(OnlineSongList {
        id: format!("mg__{id}"),
        name: string(item, &["title"]).unwrap_or_default(),
        author: string(item, &["subTitle"]).unwrap_or_default(),
        desc: String::new(),
        img: string(item, &["img"]).unwrap_or_default(),
        source: Source::Mg,
        play_count: string(item, &["playNum"]).unwrap_or_default(),
        total: 0,
    })
}

fn parse_mg_recommend_songlist_item(item: &Value) -> Option<OnlineSongList> {
    let action = string(item, &["action"])?;
    let id = action
        .split("id=")
        .nth(1)?
        .split('&')
        .next()?
        .to_string();
    Some(OnlineSongList {
        id: format!("mg__{id}"),
        name: string(item, &["txt"]).unwrap_or_default(),
        author: string(item, &["txt2"]).unwrap_or_default(),
        desc: String::new(),
        img: string(item, &["img"]).unwrap_or_default(),
        source: Source::Mg,
        play_count: String::new(),
        total: 0,
    })
}

const SEARCH_LIMIT: u32 = 20;

pub fn search(keyword: &str, source: &str, page: u32) -> Result<Vec<OnlineSongList>> {
    match Source::from_id(source) {
        Source::Kw => search_kw(keyword, page),
        Source::Kg => search_kg(keyword, page),
        Source::Tx => search_tx(keyword, page),
        Source::Wy => search_wy(keyword, page),
        Source::Mg => search_mg(keyword, page),
        _ => Ok(Vec::new()),
    }
}

pub fn search_all(keyword: &str, page: u32) -> Result<Vec<OnlineSongList>> {
    use std::thread;

    let keyword = keyword.to_string();
    let page = page.max(1);
    let handles: Vec<_> = Source::all_online()
        .iter()
        .map(|&src| {
            let kw = keyword.clone();
            thread::spawn(move || search(&kw, src.id(), page).unwrap_or_default())
        })
        .collect();
    let mut merged = Vec::new();
    for handle in handles {
        if let Ok(mut lists) = handle.join() {
            merged.append(&mut lists);
        }
    }
    Ok(merged)
}

fn search_kw(keyword: &str, page: u32) -> Result<Vec<OnlineSongList>> {
    let page = page.max(1);
    let query = urlencoding::encode(keyword);
    let url = format!(
        "http://search.kuwo.cn/r.s?all={query}&pn={}&rn={SEARCH_LIMIT}&rformat=json&encoding=utf8&ver=mbox&vipver=MUSIC_8.7.7.0_BCS37&plat=pc&devid=28156413&ft=playlist&pay=0&needliveshow=0",
        page - 1
    );
    let body = http_get_bytes_with_headers(&url, &[])?;
    let value = parse_kw_loose_json(&body)?;
    Ok(value
        .get("abslist")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_kw_search_songlist_item).collect())
        .unwrap_or_default())
}

fn search_kg(keyword: &str, page: u32) -> Result<Vec<OnlineSongList>> {
    let page = page.max(1);
    let query = urlencoding::encode(keyword);
    let url = format!(
        "http://msearchretry.kugou.com/api/v3/search/special?keyword={query}&page={page}&pagesize={SEARCH_LIMIT}&showtype=10&filter=0&version=7910&sver=2"
    );
    let body = http_get_json(&url)?;
    if body.get("errcode").and_then(Value::as_i64).unwrap_or(-1) != 0 {
        bail!(
            "酷狗歌单搜索失败: {}",
            body.get("errmsg")
                .and_then(Value::as_str)
                .unwrap_or("未知错误")
        );
    }
    Ok(body
        .pointer("/data/info")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_kg_songlist_item).collect())
        .unwrap_or_default())
}

fn search_tx(keyword: &str, page: u32) -> Result<Vec<OnlineSongList>> {
    let page = page.max(1);
    let query = urlencoding::encode(keyword);
    let url = format!(
        "http://c.y.qq.com/soso/fcgi-bin/client_music_search_songlist?page_no={}&num_per_page={SEARCH_LIMIT}&format=json&query={query}&remoteplace=txt.yqq.playlist&inCharset=utf8&outCharset=utf-8",
        page - 1
    );
    let body = http_get_bytes_with_headers(&url, TX_HEADERS)?;
    let text = std::str::from_utf8(&body).context("QQ 歌单搜索响应无效")?;
    let value: Value =
        serde_json::from_str(strip_jsonp(text)?).context("QQ 歌单搜索 JSON 无效")?;
    if value.get("code").and_then(value_u32) != Some(0) {
        bail!(
            "QQ 歌单搜索失败: {}",
            value.get("message")
                .and_then(Value::as_str)
                .unwrap_or("未知错误")
        );
    }
    Ok(value
        .pointer("/data/list")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_tx_songlist_item).collect())
        .unwrap_or_default())
}

fn search_wy(keyword: &str, page: u32) -> Result<Vec<OnlineSongList>> {
    let page = page.max(1);
    let query = urlencoding::encode(keyword);
    let offset = (page - 1) * SEARCH_LIMIT;
    let url = format!(
        "https://music.163.com/api/search/get/web?s={query}&type=1000&offset={offset}&limit={SEARCH_LIMIT}"
    );
    let value = http_get_json_with_headers(&url, WY_HEADERS)?;
    if value.get("code").and_then(value_u32) != Some(200) {
        bail!(
            "网易歌单搜索失败: {}",
            value.get("msg").and_then(Value::as_str).unwrap_or("未知错误")
        );
    }
    Ok(value
        .pointer("/result/playlists")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_wy_songlist_item).collect())
        .unwrap_or_default())
}

fn search_mg(keyword: &str, page: u32) -> Result<Vec<OnlineSongList>> {
    let page = page.max(1);
    let query = urlencoding::encode(keyword);
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis().to_string())
        .unwrap_or_else(|_| "0".into());
    let (sign, device_id) = mg_search_signature(&time, keyword);
    let url = format!(
        "https://jadeite.migu.cn/music_search/v3/search/searchAll?isCorrect=1&isCopyright=1&searchSwitch=%7B%22song%22%3A0%2C%22album%22%3A0%2C%22singer%22%3A0%2C%22tagSong%22%3A0%2C%22mvSong%22%3A0%2C%22bestShow%22%3A0%2C%22songlist%22%3A1%2C%22lyricSong%22%3A0%7D&pageSize={SEARCH_LIMIT}&text={query}&pageNo={page}&sort=0&sid=USS"
    );
    let mut req = crate::source::builtin_search::http_client()?.get(&url).header("User-Agent", MG_UA);
    for (key, value) in [
        ("uiVersion", "A_music_3.6.1"),
        ("deviceId", device_id.as_str()),
        ("timestamp", time.as_str()),
        ("sign", sign.as_str()),
        ("channel", "0146921"),
    ] {
        req = req.header(key, value);
    }
    let value: Value = req.send()?.json()?;
    Ok(value
        .pointer("/songListResultData/result")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_mg_search_songlist_item).collect())
        .unwrap_or_default())
}

fn parse_kw_loose_json(bytes: &[u8]) -> Result<Value> {
    if let Ok(value) = serde_json::from_slice(bytes) {
        return Ok(value);
    }
    let text = std::str::from_utf8(bytes).context("酷我歌单搜索响应无效")?;
    let fixed = regex::Regex::new(r"('(?=(,\s*')))|('(?=:))|((?<=([:,\s*]))')|((?<={)')|('(?=}))")
        .context("正则编译失败")?
        .replace_all(text, "\"");
    serde_json::from_str(&fixed).context("酷我歌单搜索 JSON 无效")
}

fn parse_kw_search_songlist_item(item: &Value) -> Option<OnlineSongList> {
    let id = string(item, &["playlistid"])?;
    let listen = item.get("playcnt").and_then(value_u64).unwrap_or(0);
    Some(OnlineSongList {
        id: id.clone(),
        name: string(item, &["name"]).unwrap_or_default(),
        author: string(item, &["nickname"]).unwrap_or_default(),
        desc: string(item, &["intro"]).unwrap_or_default(),
        img: string(item, &["pic"]).unwrap_or_default(),
        source: Source::Kw,
        play_count: format_play_count(listen),
        total: item.get("songnum").and_then(value_u32).unwrap_or(0),
    })
}

fn parse_mg_search_songlist_item(item: &Value) -> Option<OnlineSongList> {
    let id = string(item, &["id"])?;
    let listen = item
        .get("playNum")
        .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()))
        .unwrap_or(0);
    Some(OnlineSongList {
        id: format!("mg__{id}"),
        name: string(item, &["name"]).unwrap_or_default(),
        author: string(item, &["userName"]).unwrap_or_default(),
        desc: String::new(),
        img: string(item, &["musicListPicUrl"]).unwrap_or_default(),
        source: Source::Mg,
        play_count: format_play_count(listen),
        total: item.get("musicNum").and_then(value_u32).unwrap_or(0),
    })
}

fn mg_search_signature(time: &str, text: &str) -> (String, String) {
    use md5::{Digest, Md5};
    const DEVICE_ID: &str = "963B7AA0D21511ED807EE5846EC87D20";
    const SIGNATURE_MD5: &str = "6cdc72a439cef99a3418d2a78aa28c73";
    let raw = format!("{text}{SIGNATURE_MD5}yyapp2d16148780a1dcc7408e06336b98cfd50{DEVICE_ID}{time}");
    let sign = format!("{:x}", Md5::digest(raw.as_bytes()));
    (sign, DEVICE_ID.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_songlist_sources() {
        assert!(supports(Source::Kw));
        assert!(supports(Source::Kg));
        assert!(supports(Source::Tx));
        assert!(supports(Source::Wy));
        assert!(supports(Source::Mg));
    }
}
