//! Built-in online songlist (歌单) for Kuwo public endpoints.

use crate::builtin_search::{http_get_json, parse_kw_item, string, value_u32, value_u64};
use crate::models::{MusicInfo, OnlineSongList, Source};
use anyhow::{bail, Result};
use serde_json::Value;

const LIST_LIMIT: u32 = 36;

pub fn supports(source: Source) -> bool {
    matches!(source, Source::Kw)
}

pub fn song_lists(source: Source, sort: &str, page: u32) -> Result<Vec<OnlineSongList>> {
    if source != Source::Kw {
        return Ok(Vec::new());
    }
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
        .map(|items| items.iter().filter_map(parse_songlist_item).collect())
        .unwrap_or_default())
}

pub fn song_list_detail(list: &OnlineSongList, page: u32) -> Result<Vec<MusicInfo>> {
    if list.source != Source::Kw {
        return Ok(Vec::new());
    }
    let (digest, pid) = parse_list_id(&list.id);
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

fn parse_list_id(id: &str) -> (String, String) {
    if let Some(rest) = id.strip_prefix("digest-") {
        if let Some((digest, pid)) = rest.split_once("__") {
            return (digest.to_string(), pid.to_string());
        }
    }
    ("8".into(), id.to_string())
}

fn parse_songlist_item(item: &Value) -> Option<OnlineSongList> {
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

fn format_play_count(num: u64) -> String {
    if num > 100_000_000 {
        format!("{:.1}亿", (num / 10_000_000) as f64 / 10.0)
    } else if num > 10_000 {
        format!("{:.1}万", (num / 1_000) as f64 / 10.0)
    } else {
        num.to_string()
    }
}
