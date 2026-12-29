use crate::core::http::HttpClient;
// Built-in online songlist (歌单) for Kuwo / Kugou / QQ / NetEase / Migu public endpoints.

use crate::core::http::BoundedResponse;
use crate::core::models::{
    MusicInfo, MusicPage, OnlineSongList, SongListTag, SongListTagGroup, SongListTags, Source,
};
use crate::source::platform_common::{
    http_get_bytes_with_headers, http_get_json, http_get_json_with_headers, parse_kg_item,
    parse_kw_item, parse_mg_item, parse_tx_item, qq_musicu, string, strip_jsonp, value_u32,
    value_u64, wy_fetch_songs_by_ids, wy_weapi_post, MG_HEADERS, MG_UA, TX_HEADERS, WY_HEADERS,
};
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

pub fn song_lists(
    http: &HttpClient,
    source: Source,
    sort: &str,
    tag_id: &str,
    page: u32,
) -> Result<Vec<OnlineSongList>> {
    match source {
        Source::Kw => kw_song_lists(http, sort, tag_id, page),
        Source::Kg => kg_song_lists(http, sort, tag_id, page),
        Source::Tx => tx_song_lists(http, sort, tag_id, page),
        Source::Wy => wy_song_lists(http, sort, tag_id, page),
        Source::Mg => mg_song_lists(http, sort, tag_id, page),
        _ => Ok(Vec::new()),
    }
}

pub fn song_list_tags(http: &HttpClient, source: Source) -> Result<SongListTags> {
    match source {
        Source::Kw => kw_tags(http),
        Source::Kg => kg_tags(http),
        Source::Tx => tx_tags(http),
        Source::Wy => wy_tags(http),
        Source::Mg => mg_tags(http),
        _ => Ok(SongListTags::default()),
    }
}

pub fn song_list_detail(
    http: &HttpClient,
    list: &OnlineSongList,
    page: u32,
    cache: &super::detail::DetailCache,
) -> Result<MusicPage> {
    anyhow::ensure!((1..=100_000).contains(&page), "歌单页码超出范围");
    match list.source {
        Source::Kw => kw_song_list_detail(http, list, page),
        Source::Kg => kg_song_list_detail(http, list, page),
        Source::Tx => tx_song_list_detail(http, list, page, cache),
        Source::Wy => wy_song_list_detail(http, list, page, cache),
        Source::Mg => mg_song_list_detail(http, list, page),
        _ => Ok(MusicPage::default()),
    }
}

fn music_page(
    items: Option<&Vec<Value>>,
    page: u32,
    remote_page: bool,
    parse: fn(&Value) -> Option<MusicInfo>,
) -> MusicPage {
    let Some(items) = items else {
        return MusicPage::default();
    };
    let limit = crate::core::mem::DETAIL_SONG_LIMIT;
    let offset = if remote_page {
        0
    } else {
        (page.saturating_sub(1) as usize).saturating_mul(limit)
    };
    MusicPage {
        songs: items
            .iter()
            .skip(offset)
            .take(limit)
            .filter_map(parse)
            .collect(),
        // Full remote pages may need one empty request to establish the end.
        has_more: if remote_page {
            items.len() >= limit
        } else {
            items.len() > offset.saturating_add(limit)
        },
    }
}

fn kw_song_lists(
    http: &HttpClient,
    sort: &str,
    tag_id: &str,
    page: u32,
) -> Result<Vec<OnlineSongList>> {
    let page = page.max(1);
    if !tag_id.is_empty() {
        let (id, digest) = match tag_id.split_once('-') {
            Some((id, digest)) => (id, digest),
            None => (tag_id, "10000"),
        };
        if digest == "10000" {
            let url = format!(
                "http://wapi.kuwo.cn/api/pc/classify/playlist/getTagPlayList?loginUid=0&loginSid=0&appUid=76039576&pn={page}&id={id}&rn={LIST_LIMIT}"
            );
            let body = http_get_json(http, &url)?;
            if body.get("code").and_then(value_u32) != Some(200) {
                bail!(
                    "酷我分类歌单失败: {}",
                    body.get("msg")
                        .and_then(Value::as_str)
                        .unwrap_or("未知错误")
                );
            }
            return Ok(body
                .pointer("/data/data")
                .and_then(Value::as_array)
                .map(|items| items.iter().filter_map(parse_kw_songlist_item).collect())
                .unwrap_or_default());
        }
        let url = format!(
            "http://mobileinterfaces.kuwo.cn/er.s?type=get_pc_qz_data&f=web&id={id}&prod=pc"
        );
        let body = http_get_json(http, &url)?;
        let items = body
            .as_array()
            .cloned()
            .or_else(|| body.get("data").and_then(Value::as_array).cloned())
            .unwrap_or_default();
        return Ok(items.iter().filter_map(parse_kw_songlist_item).collect());
    }
    let order = match sort {
        "hot" | "recommend" => "hot",
        _ => "new",
    };
    let url = format!(
        "http://wapi.kuwo.cn/api/pc/classify/playlist/getRcmPlayList?loginUid=0&loginSid=0&appUid=76039576&pn={page}&rn={LIST_LIMIT}&order={order}"
    );
    let body = http_get_json(http, &url)?;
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

fn kw_tags(http: &HttpClient) -> Result<SongListTags> {
    let tags_url = "http://wapi.kuwo.cn/api/pc/classify/playlist/getTagList?cmd=rcm_keyword_playlist&user=0&prod=kwplayer_pc_9.0.5.0&vipver=9.0.5.0&source=kwplayer_pc_9.0.5.0&loginUid=0&loginSid=0&appUid=76039576";
    let hot_url = "http://wapi.kuwo.cn/api/pc/classify/playlist/getRcmTagList?loginUid=0&loginSid=0&appUid=76039576";
    let tags_body = http_get_json(http, tags_url)?;
    let hot_body = http_get_json(http, hot_url)?;
    let hot = hot_body
        .pointer("/data/0/data")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let id = string(item, &["id"])?;
                    let digest = string(item, &["digest"]).unwrap_or_else(|| "10000".into());
                    Some(SongListTag {
                        id: format!("{id}-{digest}"),
                        name: string(item, &["name"]).unwrap_or_default(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let groups = tags_body
        .pointer("/data")
        .and_then(Value::as_array)
        .map(|types| {
            types
                .iter()
                .filter_map(|ty| {
                    let name = string(ty, &["name"])?;
                    let tags = ty
                        .get("data")
                        .and_then(Value::as_array)
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(|item| {
                                    let id = string(item, &["id"])?;
                                    let digest =
                                        string(item, &["digest"]).unwrap_or_else(|| "10000".into());
                                    Some(SongListTag {
                                        id: format!("{id}-{digest}"),
                                        name: string(item, &["name"]).unwrap_or_default(),
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    Some(SongListTagGroup { name, tags })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(SongListTags { hot, groups })
}

fn kw_song_list_detail(http: &HttpClient, list: &OnlineSongList, page: u32) -> Result<MusicPage> {
    let (digest, pid) = parse_kw_list_id(&list.id);
    if digest != "8" {
        bail!("暂不支持打开该类型歌单，请尝试最新/最热列表中的歌单");
    }
    let page = page.max(1);
    let url = format!(
        "http://nplserver.kuwo.cn/pl.svc?op=getlistinfo&pid={pid}&pn={}&rn=100&encode=utf8&keyset=pl2012&identity=kuwo&pcmp4=1&vipver=MUSIC_9.0.5.0_W1&newver=1",
        page - 1
    );
    let body = http_get_json(http, &url)?;
    if body.get("result").and_then(Value::as_str) != Some("ok") {
        bail!(
            "酷我歌单详情失败: {}",
            body.get("msg")
                .and_then(Value::as_str)
                .unwrap_or("未知错误")
        );
    }
    Ok(music_page(
        body.get("musiclist").and_then(Value::as_array),
        page,
        true,
        parse_kw_item,
    ))
}

fn kg_song_lists(
    http: &HttpClient,
    sort: &str,
    tag_id: &str,
    page: u32,
) -> Result<Vec<OnlineSongList>> {
    let page = page.max(1);
    let sort_id = match sort {
        "new" => 1,
        _ => 2,
    };
    let tag = if tag_id.is_empty() { "0" } else { tag_id };
    let url = format!(
        "http://mobilecdnbj.kugou.com/api/v3/tag/specialList?plat=0&page={page}&tagid={tag}&pagesize={LIST_LIMIT}&ugc=1&id=0&sort={sort_id}&version=9108"
    );
    let body = http_get_json(http, &url)?;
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

fn kg_tags(http: &HttpClient) -> Result<SongListTags> {
    let url = "http://www2.kugou.kugou.com/yueku/v9/special/getSpecial?is_smarty=1&";
    let body = http_get_json(http, url)?;
    if body.get("status").and_then(Value::as_i64) != Some(1) {
        bail!("酷狗分类标签失败");
    }
    let hot = body
        .pointer("/data/hotTag/data")
        .and_then(Value::as_object)
        .map(|map| {
            map.values()
                .filter_map(|tag| {
                    Some(SongListTag {
                        id: string(tag, &["special_id"])?,
                        name: string(tag, &["special_name"]).unwrap_or_default(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let groups = body
        .pointer("/data/tagids")
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .map(|(name, group)| {
                    let tags = group
                        .pointer("/data")
                        .and_then(Value::as_array)
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(|tag| {
                                    Some(SongListTag {
                                        id: string(tag, &["id"]).or_else(|| {
                                            tag.get("id")
                                                .and_then(|v| {
                                                    v.as_i64()
                                                        .or_else(|| v.as_u64().map(|u| u as i64))
                                                })
                                                .map(|n| n.to_string())
                                        })?,
                                        name: string(tag, &["name"]).unwrap_or_default(),
                                    })
                                })
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    SongListTagGroup {
                        name: name.clone(),
                        tags,
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(SongListTags { hot, groups })
}

fn kg_song_list_detail(http: &HttpClient, list: &OnlineSongList, page: u32) -> Result<MusicPage> {
    let special_id = list
        .id
        .strip_prefix("kg__")
        .unwrap_or(list.id.as_str())
        .to_string();
    let page = page.max(1);
    let url = format!(
        "http://mobilecdnbj.kugou.com/api/v3/special/song?version=9108&specialid={special_id}&page={page}&plat=2&pagesize=100&area_code=1&with_res_tag=0"
    );
    let body = http_get_json(http, &url)?;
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
    Ok(music_page(
        body.pointer("/data/info").and_then(Value::as_array),
        page,
        true,
        parse_kg_item,
    ))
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

fn tx_song_lists(
    http: &HttpClient,
    sort: &str,
    tag_id: &str,
    page: u32,
) -> Result<Vec<OnlineSongList>> {
    let page = page.max(1);
    if !tag_id.is_empty() {
        let id: i64 = tag_id.parse().unwrap_or(0);
        let body = json!({
            "comm": { "cv": 1602, "ct": 20 },
            "playlist": {
                "method": "get_category_content",
                "param": {
                    "titleid": id,
                    "caller": "0",
                    "category_id": id,
                    "size": LIST_LIMIT,
                    "page": page - 1,
                    "use_page": 1
                },
                "module": "playlist.PlayListCategoryServer"
            }
        });
        let value = qq_musicu(http, &body)?;
        let items = value
            .pointer("/playlist/data/content/v_item")
            .or_else(|| value.pointer("/playlist/data/v_item"))
            .and_then(Value::as_array);
        return Ok(items
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        item.get("basic")
                            .and_then(parse_tx_songlist_item)
                            .or_else(|| parse_tx_songlist_item(item))
                    })
                    .collect()
            })
            .unwrap_or_default());
    }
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
                "param": {"From": u64::from(page - 1) * u64::from(LIST_LIMIT), "Size": LIST_LIMIT}
            }
        })
    };
    let value = qq_musicu(http, &body)?;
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
            .map(|items| {
                items
                    .iter()
                    .filter_map(parse_tx_feed_songlist_item)
                    .collect()
            })
            .unwrap_or_default())
    }
}

fn tx_tags(http: &HttpClient) -> Result<SongListTags> {
    let body = json!({
        "tags": {
            "method": "get_all_categories",
            "param": { "qq": "" },
            "module": "playlist.PlaylistAllCategoriesServer"
        }
    });
    let value = qq_musicu(http, &body)?;
    let groups = value
        .pointer("/tags/data/v_group")
        .and_then(Value::as_array)
        .map(|groups| {
            groups
                .iter()
                .filter_map(|group| {
                    let name = string(group, &["group_name"])?;
                    let tags = group
                        .get("v_item")
                        .and_then(Value::as_array)
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(|item| {
                                    let id = item.get("id").and_then(|v| {
                                        v.as_i64()
                                            .or_else(|| v.as_u64().map(|u| u as i64))
                                            .map(|n| n.to_string())
                                            .or_else(|| v.as_str().map(str::to_string))
                                    })?;
                                    Some(SongListTag {
                                        id,
                                        name: string(item, &["name"]).unwrap_or_default(),
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    Some(SongListTagGroup { name, tags })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let hot = groups
        .first()
        .map(|g| g.tags.iter().take(12).cloned().collect())
        .unwrap_or_default();
    Ok(SongListTags { hot, groups })
}

fn tx_song_list_detail(
    http: &HttpClient,
    list: &OnlineSongList,
    page: u32,
    cache: &super::detail::DetailCache,
) -> Result<MusicPage> {
    let (songs,has_more)=cache.tx.page(&list.id,page,|| {
    let disstid = list.id.strip_prefix("tx__").unwrap_or(list.id.as_str());
    let url = format!(
        "https://c.y.qq.com/qzone/fcg-bin/fcg_ucc_getcdinfo_byids_cp.fcg?type=1&json=1&utf8=1&onlysong=0&disstid={disstid}&format=json&g_tk=5381&loginUin=0&hostUin=0&platform=yqq&needNewCode=0"
    );
    let body = http_get_bytes_with_headers(http, &url, TX_HEADERS)?;
    let text = std::str::from_utf8(&body).context("QQ 歌单详情响应无效")?;
    let mut value: Value = serde_json::from_str(strip_jsonp(text)?).context("QQ 歌单详情 JSON 无效")?;
    let rows=value.pointer_mut("/cdlist/0/songlist").and_then(Value::as_array_mut).context("QQ 歌单缺少列表")?;
    Ok(std::mem::take(rows))
    },parse_tx_item)?;
    Ok(MusicPage { songs, has_more })
}

fn wy_song_lists(
    http: &HttpClient,
    sort: &str,
    tag_id: &str,
    page: u32,
) -> Result<Vec<OnlineSongList>> {
    let page = page.max(1);
    // NetEase retired playlist `order=new` (weapi still returns code=200 with an empty
    // list). Desktop musicSdk already dropped the "最新" chip for wy; map everything to hot.
    let _ = sort;
    let order = "hot";
    let offset = u64::from(page - 1) * u64::from(LIST_LIMIT);
    let cat = if tag_id.is_empty() { "全部" } else { tag_id };
    let value = wy_weapi_post(
        http,
        "https://music.163.com/weapi/playlist/list",
        &json!({
            "cat": cat,
            "order": order,
            "limit": LIST_LIMIT,
            "offset": offset,
            "total": true,
        }),
    )
    .context("网易歌单列表请求失败")?;
    if value.get("code").and_then(value_u32) != Some(200) {
        bail!(
            "网易歌单列表失败: {}",
            value
                .get("msg")
                .and_then(Value::as_str)
                .unwrap_or("未知错误")
        );
    }
    Ok(value
        .get("playlists")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_wy_songlist_item).collect())
        .unwrap_or_default())
}

fn wy_tags(http: &HttpClient) -> Result<SongListTags> {
    match wy_tags_weapi(http) {
        Ok(tags) if !tags.groups.is_empty() || !tags.hot.is_empty() => Ok(tags),
        Ok(_) | Err(_) => Ok(wy_tags_fallback()),
    }
}

fn wy_tags_weapi(http: &HttpClient) -> Result<SongListTags> {
    let catalogue = wy_weapi_post(
        http,
        "https://music.163.com/weapi/playlist/catalogue",
        &json!({}),
    )
    .context("网易歌单分类请求失败")?;
    if catalogue.get("code").and_then(value_u32) != Some(200) {
        bail!("网易歌单分类失败");
    }
    let mut groups: Vec<SongListTagGroup> = catalogue
        .get("categories")
        .and_then(Value::as_object)
        .map(|cats| {
            let mut keys: Vec<_> = cats.keys().cloned().collect();
            keys.sort_by(|a, b| {
                a.parse::<i64>()
                    .unwrap_or(0)
                    .cmp(&b.parse::<i64>().unwrap_or(0))
            });
            keys.into_iter()
                .filter_map(|key| {
                    let name = cats.get(&key)?.as_str()?.to_string();
                    let category = key.parse::<i64>().ok()?;
                    let tags = catalogue
                        .get("sub")
                        .and_then(Value::as_array)
                        .map(|items| {
                            items
                                .iter()
                                .filter(|item| {
                                    item.get("category").and_then(Value::as_i64) == Some(category)
                                })
                                .filter_map(|item| {
                                    let name = string(item, &["name"])?;
                                    Some(SongListTag {
                                        id: name.clone(),
                                        name,
                                    })
                                })
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    Some(SongListTagGroup { name, tags })
                })
                .collect()
        })
        .unwrap_or_default();
    groups.retain(|g| !g.tags.is_empty());

    let hot = wy_weapi_post(
        http,
        "https://music.163.com/weapi/playlist/hottags",
        &json!({}),
    )
    .ok()
    .filter(|v| v.get("code").and_then(value_u32) == Some(200))
    .and_then(|v| {
        v.get("tags").and_then(Value::as_array).map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let name = item
                        .pointer("/playlistTag/name")
                        .and_then(Value::as_str)?
                        .to_string();
                    Some(SongListTag {
                        id: name.clone(),
                        name,
                    })
                })
                .collect::<Vec<_>>()
        })
    })
    .unwrap_or_default();

    Ok(SongListTags { hot, groups })
}

fn wy_tags_fallback() -> SongListTags {
    let groups: Vec<SongListTagGroup> = [
        ("语种", &["华语", "欧美", "日语", "韩语", "粤语"][..]),
        (
            "风格",
            &[
                "流行",
                "摇滚",
                "民谣",
                "电子",
                "舞曲",
                "说唱",
                "轻音乐",
                "爵士",
                "乡村",
                "R&B/Soul",
                "古典",
                "民族",
                "英伦",
                "金属",
                "朋克",
                "蓝调",
                "雷鬼",
                "世界音乐",
                "拉丁",
                "另类/独立",
                "New Age",
                "古风",
                "后摇",
                "Bossa Nova",
            ][..],
        ),
        (
            "场景",
            &[
                "清晨",
                "夜晚",
                "学习",
                "工作",
                "午休",
                "下午茶",
                "地铁",
                "驾车",
                "运动",
                "旅行",
                "散步",
                "酒吧",
            ][..],
        ),
        (
            "情感",
            &[
                "怀旧", "清新", "浪漫", "伤感", "治愈", "放松", "孤独", "感动", "兴奋", "快乐",
                "安静", "思念",
            ][..],
        ),
        (
            "主题",
            &[
                "影视原声",
                "ACG",
                "儿童",
                "校园",
                "游戏",
                "70后",
                "80后",
                "90后",
                "网络歌曲",
                "KTV",
                "经典",
                "翻唱",
                "吉他",
                "钢琴",
                "器乐",
                "榜单",
                "00后",
            ][..],
        ),
    ]
    .into_iter()
    .map(|(name, tags)| SongListTagGroup {
        name: name.into(),
        tags: tags
            .iter()
            .map(|t| SongListTag {
                id: (*t).into(),
                name: (*t).into(),
            })
            .collect(),
    })
    .collect();
    let hot = [
        "流行",
        "摇滚",
        "民谣",
        "电子",
        "华语",
        "欧美",
        "日语",
        "韩语",
        "轻音乐",
        "ACG",
        "古风",
        "说唱",
    ]
    .into_iter()
    .map(|t| SongListTag {
        id: t.into(),
        name: t.into(),
    })
    .collect();
    SongListTags { hot, groups }
}

fn wy_song_list_detail(
    http: &HttpClient,
    list: &OnlineSongList,
    page: u32,
    cache: &super::detail::DetailCache,
) -> Result<MusicPage> {
    let (ids, has_more) = cache.wy.page(
        &list.id,
        page,
        || {
            let id = list.id.strip_prefix("wy__").unwrap_or(list.id.as_str());
            let url = format!("https://music.163.com/api/v6/playlist/detail?id={id}");
            let mut value = http_get_json_with_headers(http, &url, WY_HEADERS)
                .context("网易歌单详情请求失败")?;
            if value.get("code").and_then(value_u32) != Some(200) {
                bail!(
                    "网易歌单详情失败: {}",
                    value
                        .get("msg")
                        .and_then(Value::as_str)
                        .unwrap_or("未知错误")
                );
            }
            let rows = value
                .pointer_mut("/playlist/trackIds")
                .and_then(Value::as_array_mut)
                .context("网易歌单缺少曲目 ID")?;
            Ok(std::mem::take(rows))
        },
        |item| item.get("id").and_then(value_u64),
    )?;
    Ok(MusicPage {
        songs: ordered_wy_tracks(&ids, wy_fetch_songs_by_ids(http, &ids)?),
        has_more,
    })
}

// The detail endpoint may reorder or collapse identical IDs. Playlist occurrences
// are authoritative; unavailable IDs do not shift the next raw page boundary.
fn ordered_wy_tracks(ids: &[u64], tracks: Vec<MusicInfo>) -> Vec<MusicInfo> {
    let mut by_id = std::collections::HashMap::new();
    for song in tracks {
        if let Some(id) = song
            .song_id
            .as_deref()
            .and_then(|id| id.parse::<u64>().ok())
        {
            by_id.insert(id, song);
        }
    }
    ids.iter().filter_map(|id| by_id.get(id).cloned()).collect()
}

fn mg_song_lists(
    http: &HttpClient,
    sort: &str,
    tag_id: &str,
    page: u32,
) -> Result<Vec<OnlineSongList>> {
    let page = page.max(1);
    let resolved_tag = if !tag_id.is_empty() {
        tag_id.to_string()
    } else if sort == "new" {
        MG_NEW_TAG.into()
    } else if sort == "hot" {
        MG_HOT_TAG.into()
    } else {
        String::new()
    };
    if !resolved_tag.is_empty() {
        let url = format!(
            "https://app.c.nf.migu.cn/pc/v1.0/template/musiclistplaza-listbytag/release?pageNumber={page}&templateVersion=2&tagId={resolved_tag}"
        );
        let mut req = crate::source::platform_common::http_client(http)?
            .get(&url)
            .header("User-Agent", MG_UA);
        for (key, value) in MG_HEADERS {
            req = req.header(*key, *value);
        }
        let value: Value = req.send()?.bounded_json()?;
        if value.get("code").and_then(Value::as_str) != Some("000000") {
            // Fallback to older endpoint used by sort chips.
            let url = format!(
                "http://app.c.nf.migu.cn/MIGUM3.0/v1.0/template/musiclistplaza-listbytag?templateVersion=1&tagId={resolved_tag}&pageNumber={page}"
            );
            let mut req = crate::source::platform_common::http_client(http)?
                .get(&url)
                .header("User-Agent", MG_UA);
            for (key, value) in MG_HEADERS {
                req = req.header(*key, *value);
            }
            let value: Value = req.send()?.bounded_json()?;
            if value.get("code").and_then(Value::as_str) != Some("000000") {
                bail!(
                    "咪咕歌单列表失败: {}",
                    value
                        .get("info")
                        .and_then(Value::as_str)
                        .unwrap_or("未知错误")
                );
            }
            return Ok(value
                .pointer("/data/contentItemList/itemList")
                .and_then(Value::as_array)
                .map(|items| items.iter().filter_map(parse_mg_songlist_item).collect())
                .unwrap_or_default());
        }
        return Ok(value
            .pointer("/data/contentItemList/itemList")
            .or_else(|| value.pointer("/data/contentItemList"))
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(parse_mg_songlist_item).collect())
            .unwrap_or_default());
    }
    let url =
        "https://app.c.nf.migu.cn/pc/bmw/playlist-square/recommend-playlist/v1.0?templateVersion=2";
    let mut req = crate::source::platform_common::http_client(http)?
        .get(url)
        .header("User-Agent", MG_UA);
    for (key, value) in MG_HEADERS {
        req = req.header(*key, *value);
    }
    let value: Value = req.send()?.bounded_json()?;
    Ok(value
        .pointer("/data/playLists")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(parse_mg_recommend_songlist_item)
                .collect()
        })
        .unwrap_or_default())
}

fn mg_tags(http: &HttpClient) -> Result<SongListTags> {
    let url = "https://app.c.nf.migu.cn/pc/v1.0/template/musiclistplaza-taglist/release";
    let mut req = crate::source::platform_common::http_client(http)?
        .get(url)
        .header("User-Agent", MG_UA);
    for (key, value) in MG_HEADERS {
        req = req.header(*key, *value);
    }
    let value: Value = req.send()?.bounded_json()?;
    if value.get("code").and_then(Value::as_str) != Some("000000") {
        bail!(
            "咪咕分类标签失败: {}",
            value
                .get("info")
                .and_then(Value::as_str)
                .unwrap_or("未知错误")
        );
    }
    let raw = value
        .pointer("/data")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let hot = raw
        .first()
        .and_then(|item| item.get("content"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let texts = item.get("texts").and_then(Value::as_array)?;
                    let name = texts.first().and_then(Value::as_str)?.to_string();
                    let id = texts.get(1).and_then(Value::as_str)?.to_string();
                    Some(SongListTag { id, name })
                })
                .collect()
        })
        .unwrap_or_default();
    let groups = raw
        .iter()
        .skip(1)
        .filter_map(|item| {
            let name = item
                .pointer("/header/title")
                .and_then(Value::as_str)?
                .to_string();
            let tags = item
                .get("content")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|tag| {
                            let texts = tag.get("texts").and_then(Value::as_array)?;
                            let name = texts.first().and_then(Value::as_str)?.to_string();
                            let id = texts.get(1).and_then(Value::as_str)?.to_string();
                            Some(SongListTag { id, name })
                        })
                        .collect()
                })
                .unwrap_or_default();
            Some(SongListTagGroup { name, tags })
        })
        .collect();
    Ok(SongListTags { hot, groups })
}

fn mg_song_list_detail(http: &HttpClient, list: &OnlineSongList, page: u32) -> Result<MusicPage> {
    let page = page.max(1);
    let playlist_id = list.id.strip_prefix("mg__").unwrap_or(list.id.as_str());
    let url = format!(
        "https://app.c.nf.migu.cn/MIGUM3.0/resource/playlist/song/v2.0?pageNo={page}&pageSize=100&playlistId={playlist_id}"
    );
    let mut req = crate::source::platform_common::http_client(http)?
        .get(&url)
        .header("User-Agent", MG_UA);
    for (key, value) in MG_HEADERS {
        req = req.header(*key, *value);
    }
    let value: Value = req.send()?.bounded_json()?;
    if value.get("code").and_then(Value::as_str) != Some("000000") {
        bail!(
            "咪咕歌单详情失败: {}",
            value
                .get("info")
                .and_then(Value::as_str)
                .unwrap_or("未知错误")
        );
    }
    Ok(music_page(
        value.pointer("/data/songList").and_then(Value::as_array),
        page,
        true,
        parse_mg_item,
    ))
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
    let id = action_list_id(&action)?;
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
    let id = action_list_id(&action)?;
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

fn action_list_id(action: &str) -> Option<String> {
    let base = reqwest::Url::parse("https://migu.invalid/").ok()?;
    let url = reqwest::Url::options()
        .base_url(Some(&base))
        .parse(action)
        .ok()?;
    let mut ids = url.query_pairs().filter(|(name, _)| name == "id");
    let (_, id) = ids.next()?;
    if id.trim().is_empty() || ids.next().is_some() {
        return None;
    }
    Some(id.into_owned())
}

pub fn search(
    http: &HttpClient,
    keyword: &str,
    source: &str,
    page: u32,
) -> Result<Vec<OnlineSongList>> {
    match Source::from_id(source) {
        Source::Kw => search_kw(http, keyword, page),
        Source::Kg => search_kg(http, keyword, page),
        Source::Tx => search_tx(http, keyword, page),
        Source::Wy => search_wy(http, keyword, page),
        Source::Mg => search_mg(http, keyword, page),
        _ => Ok(Vec::new()),
    }
}

pub fn search_all(http: &HttpClient, keyword: &str, page: u32) -> Result<Vec<OnlineSongList>> {
    use std::thread;

    let keyword = keyword.to_string();
    let page = page.max(1);
    let sources = Source::all_online();
    let mut merged = Vec::new();
    let mut successes = 0;
    let mut errors = Vec::new();
    for chunk in sources.chunks(crate::core::mem::SEARCH_PARALLEL) {
        let handles: Vec<_> = chunk
            .iter()
            .map(|&src| {
                let kw = keyword.clone();
                let http = http.clone();
                thread::Builder::new()
                    .name(format!("lx-slsearch-{}", src.id()))
                    .stack_size(crate::core::mem::WORKER_STACK)
                    .spawn(move || search(&http, &kw, src.id(), page))
                    .map_err(|error| anyhow::anyhow!("无法启动歌单搜索: {error}"))
            })
            .collect::<Result<Vec<_>>>()?;
        for handle in handles {
            match handle.join() {
                Ok(Ok(mut lists)) => {
                    successes += 1;
                    merged.append(&mut lists);
                }
                Ok(Err(error)) => errors.push(error.to_string()),
                Err(_) => errors.push("歌单搜索任务意外终止".into()),
            }
        }
    }
    anyhow::ensure!(successes > 0, "所有平台歌单搜索失败: {}", errors.join("; "));
    Ok(merged)
}

fn search_kw(http: &HttpClient, keyword: &str, page: u32) -> Result<Vec<OnlineSongList>> {
    let page = page.max(1);
    let query = urlencoding::encode(keyword);
    let url = format!(
        "http://search.kuwo.cn/r.s?all={query}&pn={}&rn={SEARCH_LIMIT}&rformat=json&encoding=utf8&ver=mbox&vipver=MUSIC_8.7.7.0_BCS37&plat=pc&devid=28156413&ft=playlist&pay=0&needliveshow=0",
        page - 1
    );
    let body = http_get_bytes_with_headers(http, &url, &[])?;
    let value = parse_kw_loose_json(&body)?;
    Ok(value
        .get("abslist")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(parse_kw_search_songlist_item)
                .collect()
        })
        .unwrap_or_default())
}

fn search_kg(http: &HttpClient, keyword: &str, page: u32) -> Result<Vec<OnlineSongList>> {
    let page = page.max(1);
    let query = urlencoding::encode(keyword);
    let url = format!(
        "http://msearchretry.kugou.com/api/v3/search/special?keyword={query}&page={page}&pagesize={SEARCH_LIMIT}&showtype=10&filter=0&version=7910&sver=2"
    );
    let body = http_get_json(http, &url)?;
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

fn search_tx(http: &HttpClient, keyword: &str, page: u32) -> Result<Vec<OnlineSongList>> {
    let page = page.max(1);
    let query = urlencoding::encode(keyword);
    let url = format!(
        "http://c.y.qq.com/soso/fcgi-bin/client_music_search_songlist?page_no={}&num_per_page={SEARCH_LIMIT}&format=json&query={query}&remoteplace=txt.yqq.playlist&inCharset=utf8&outCharset=utf-8",
        page - 1
    );
    let body = http_get_bytes_with_headers(http, &url, TX_HEADERS)?;
    let text = std::str::from_utf8(&body).context("QQ 歌单搜索响应无效")?;
    let value: Value = serde_json::from_str(strip_jsonp(text)?).context("QQ 歌单搜索 JSON 无效")?;
    if value.get("code").and_then(value_u32) != Some(0) {
        bail!(
            "QQ 歌单搜索失败: {}",
            value
                .get("message")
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

fn search_wy(http: &HttpClient, keyword: &str, page: u32) -> Result<Vec<OnlineSongList>> {
    let page = page.max(1);
    let query = urlencoding::encode(keyword);
    let offset = u64::from(page - 1) * u64::from(SEARCH_LIMIT);
    let url = format!(
        "https://music.163.com/api/search/get/web?s={query}&type=1000&offset={offset}&limit={SEARCH_LIMIT}"
    );
    let value = http_get_json_with_headers(http, &url, WY_HEADERS)?;
    if value.get("code").and_then(value_u32) != Some(200) {
        bail!(
            "网易歌单搜索失败: {}",
            value
                .get("msg")
                .and_then(Value::as_str)
                .unwrap_or("未知错误")
        );
    }
    Ok(value
        .pointer("/result/playlists")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_wy_songlist_item).collect())
        .unwrap_or_default())
}

fn search_mg(http: &HttpClient, keyword: &str, page: u32) -> Result<Vec<OnlineSongList>> {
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
    let mut req = crate::source::platform_common::http_client(http)?
        .get(&url)
        .header("User-Agent", MG_UA);
    for (key, value) in [
        ("uiVersion", "A_music_3.6.1"),
        ("deviceId", device_id.as_str()),
        ("timestamp", time.as_str()),
        ("sign", sign.as_str()),
        ("channel", "0146921"),
    ] {
        req = req.header(key, value);
    }
    let value: Value = req.send()?.bounded_json()?;
    Ok(value
        .pointer("/songListResultData/result")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(parse_mg_search_songlist_item)
                .collect()
        })
        .unwrap_or_default())
}

fn parse_kw_loose_json(bytes: &[u8]) -> Result<Value> {
    if let Ok(value) = serde_json::from_slice(bytes) {
        return Ok(value);
    }
    let text = std::str::from_utf8(bytes).context("酷我歌单搜索响应无效")?;
    let mut fixed = String::with_capacity(text.len());
    let mut quote = None;
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        match quote {
            None if character == '\'' || character == '"' => {
                quote = Some(character);
                fixed.push('"');
            }
            Some(delimiter) if character == delimiter => {
                quote = None;
                fixed.push('"');
            }
            Some(delimiter) if character == '\\' => {
                let escaped = characters.next().context("字符串转义不完整")?;
                if delimiter == '\'' && escaped == '\'' {
                    fixed.push('\'');
                } else {
                    fixed.push('\\');
                    fixed.push(escaped);
                }
            }
            Some('\'') if character == '"' => fixed.push_str("\\\""),
            _ => fixed.push(character),
        }
    }
    anyhow::ensure!(quote.is_none(), "字符串未闭合");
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
    let raw =
        format!("{text}{SIGNATURE_MD5}yyapp2d16148780a1dcc7408e06336b98cfd50{DEVICE_ID}{time}");
    let sign = format!("{:x}", Md5::digest(raw.as_bytes()));
    (sign, DEVICE_ID.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wy_detail_preserves_repeated_ids_and_order_when_details_are_missing() {
        let tracks = [1, 2].map(|id| MusicInfo {
            song_id: Some(id.to_string()),
            ..Default::default()
        });
        let ordered = ordered_wy_tracks(&[2, 9, 1, 2], tracks.into());
        assert_eq!(
            ordered
                .iter()
                .map(|song| song.song_id.as_deref().unwrap())
                .collect::<Vec<_>>(),
            ["2", "1", "2"]
        );
    }

    #[test]
    fn feature_paging_counts_source_rows_even_when_some_songs_are_unavailable() {
        fn parse(v: &Value) -> Option<MusicInfo> {
            let id = v.as_u64()?;
            (id != 0).then(|| MusicInfo {
                id: id.to_string(),
                ..Default::default()
            })
        }
        let rows: Vec<_> = (0..205).map(|i| json!(i)).collect();
        let first = music_page(Some(&rows), 1, false, parse);
        let second = music_page(Some(&rows), 2, false, parse);
        let last = music_page(Some(&rows), 3, false, parse);
        assert_eq!(first.songs.len(), 99);
        assert!(first.has_more && second.has_more);
        assert_eq!(second.songs[0].id, "100");
        assert_eq!(last.songs.len(), 5);
        assert!(!last.has_more);
        assert!(music_page(Some(&rows), 4, false, parse).songs.is_empty());
        assert!(music_page(Some(&rows[..100].to_vec()), 2, true, parse).has_more);
    }

    #[test]
    fn builtin_songlist_sources() {
        assert!(supports(Source::Kw));
        assert!(supports(Source::Kg));
        assert!(supports(Source::Tx));
        assert!(supports(Source::Wy));
        assert!(supports(Source::Mg));
    }

    #[test]
    fn huge_page_returns_transport_error_without_overflow() {
        let http = HttpClient::new(std::sync::Arc::new(
            crate::core::runtime_settings::RuntimeSettings::new(crate::core::settings::Settings {
                proxy_enable: true,
                proxy_host: String::new(),
                ..Default::default()
            }),
        ));
        assert!(tx_song_lists(&http, "hot", "", u32::MAX).is_err());
        assert!(wy_song_lists(&http, "hot", "", u32::MAX).is_err());
        assert!(search_wy(&http, "test", u32::MAX).is_err());
    }

    #[test]
    fn migu_action_uses_exact_decoded_id_parameter() {
        let item = json!({"actionUrl": "https://example.test/list?userid=wrong&id=abc%20def#tail"});
        assert_eq!(parse_mg_songlist_item(&item).unwrap().id, "mg__abc def");
        assert!(parse_mg_songlist_item(
            &json!({"actionUrl": "https://example.test/?userid=wrong"})
        )
        .is_none());
        assert!(
            parse_mg_songlist_item(&json!({"actionUrl": "https://example.test/?id="})).is_none()
        );
    }

    #[test]
    #[ignore = "需要显式授权联网，平台接口不属于离线回归"]
    fn wy_weapi_list_and_tags() {
        let http = HttpClient::new(std::sync::Arc::new(
            crate::core::runtime_settings::RuntimeSettings::new(
                crate::core::settings::Settings::default(),
            ),
        ));
        for sort in ["hot", "new", "recommend"] {
            let lists = wy_song_lists(&http, sort, "", 1).expect(sort);
            assert!(!lists.is_empty(), "weapi list empty for sort={sort}");
        }
        let tags = wy_tags(&http).expect("wy tags");
        assert!(!tags.groups.is_empty() || !tags.hot.is_empty());
    }
}
