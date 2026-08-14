use crate::db::Db;
use crate::models::{Board, LyricInfo, MusicInfo, OnlineSongList, Quality, Source};
use crate::settings::Settings;
use reqwest::blocking::{Client, ClientBuilder};
use serde_json::Value;
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

const MAX_JSON_BYTES: u64 = 8 * 1024 * 1024;

pub struct CustomSource {
    db: Arc<Db>,
}

impl CustomSource {
    pub fn new(db: Arc<Db>) -> Self {
        Self {
            db,
        }
    }

    pub fn set_endpoint(&self, endpoint: &str) -> anyhow::Result<()> {
        let endpoint = endpoint.trim().trim_end_matches('/');
        self.db.set_kv("custom_endpoint", endpoint);
        Ok(())
    }

    pub fn endpoint(&self) -> String {
        let from_db = self
            .db
            .get_kv("custom_endpoint")
            .unwrap_or_default()
            .trim()
            .trim_end_matches('/')
            .to_string();
        if !from_db.is_empty() {
            return from_db;
        }
        // Fall back to settings file so a one-sided save still works after restart.
        Settings::load()
            .custom_source_endpoint
            .trim()
            .trim_end_matches('/')
            .to_string()
    }

    pub fn configured(&self) -> bool {
        !self.endpoint().is_empty()
    }

    pub fn search(&self, keyword: &str, source: &str, page: u32) -> anyhow::Result<Vec<MusicInfo>> {
        let base = self.endpoint();
        if base.is_empty() {
            return Ok(Vec::new());
        }
        let url = format!(
            "{}/search?q={}&source={}&page={}&type=music",
            base,
            urlencoding::encode(keyword),
            urlencoding::encode(source),
            page.max(1)
        );
        let json = self.get_json(&url)?;
        Ok(parse_music_list(&json))
    }

    pub fn search_songlists(
        &self,
        keyword: &str,
        source: &str,
        page: u32,
    ) -> anyhow::Result<Vec<OnlineSongList>> {
        let base = self.endpoint();
        if base.is_empty() {
            return Ok(Vec::new());
        }
        let url = format!(
            "{}/search?q={}&source={}&page={}&type=songlist",
            base,
            urlencoding::encode(keyword),
            urlencoding::encode(source),
            page.max(1)
        );
        let json = self.get_json(&url)?;
        Ok(parse_songlists(&json, Source::from_id(source)))
    }

    pub fn get_music_url(&self, music: &MusicInfo, quality: Quality) -> anyhow::Result<String> {
        let base = self.endpoint();
        if base.is_empty() {
            return Ok(String::new());
        }
        let id = music.song_id.as_deref().unwrap_or(&music.id);
        let url = format!(
            "{}/music_url?id={}&source={}&quality={}",
            base,
            urlencoding::encode(id),
            music.source.id(),
            quality.as_str()
        );
        let json = self.get_json(&url)?;
        Ok(json_str(&json, &["url", "data.url"]).unwrap_or_default())
    }

    pub fn get_lyric(&self, music: &MusicInfo) -> anyhow::Result<LyricInfo> {
        let base = self.endpoint();
        if base.is_empty() {
            return Ok(LyricInfo::default());
        }
        let id = music.song_id.as_deref().unwrap_or(&music.id);
        let url = format!(
            "{}/lyric?id={}&source={}",
            base,
            urlencoding::encode(id),
            music.source.id()
        );
        let json = self.get_json(&url)?;
        Ok(LyricInfo {
            lyric: json_str(&json, &["lyric", "lrc", "data.lyric"]).unwrap_or_default(),
            tlyric: json_str(&json, &["tlyric", "tlrc", "data.tlyric"]),
            rlyric: json_str(&json, &["rlyric", "rlrc", "data.rlyric"]),
            lxlyric: json_str(&json, &["lxlyric", "lxlrc", "data.lxlyric"]),
        })
    }

    pub fn get_pic(&self, music: &MusicInfo) -> anyhow::Result<Option<String>> {
        if let Some(pic) = &music.pic_url {
            if !pic.is_empty() {
                return Ok(Some(pic.clone()));
            }
        }
        let base = self.endpoint();
        if base.is_empty() {
            return Ok(None);
        }
        let id = music.song_id.as_deref().unwrap_or(&music.id);
        let url = format!(
            "{}/pic?id={}&source={}",
            base,
            urlencoding::encode(id),
            music.source.id()
        );
        let json = self.get_json(&url)?;
        Ok(json_str(&json, &["url", "pic", "pic_url", "data.url"]))
    }

    pub fn song_lists(&self, source: Source, sort: &str) -> anyhow::Result<Vec<OnlineSongList>> {
        let base = self.endpoint();
        if base.is_empty() {
            return Ok(Vec::new());
        }
        let url = format!("{}/songlist?source={}&sort={}", base, source.id(), sort);
        let json = self.get_json(&url)?;
        Ok(parse_songlists(&json, source))
    }

    pub fn song_list_detail(&self, list: &OnlineSongList) -> anyhow::Result<Vec<MusicInfo>> {
        let base = self.endpoint();
        if base.is_empty() {
            return Ok(Vec::new());
        }
        let url = format!(
            "{}/songlist/detail?id={}&source={}",
            base,
            urlencoding::encode(&list.id),
            list.source.id()
        );
        let json = self.get_json(&url)?;
        Ok(parse_music_list(&json))
    }

    pub fn boards(&self, source: Source) -> anyhow::Result<Vec<Board>> {
        let base = self.endpoint();
        if base.is_empty() {
            return Ok(Vec::new());
        }
        let url = format!("{}/leaderboard?source={}", base, source.id());
        let json = self.get_json(&url)?;
        Ok(parse_boards(&json, source))
    }

    pub fn board_songs(&self, board: &Board) -> anyhow::Result<Vec<MusicInfo>> {
        let base = self.endpoint();
        if base.is_empty() {
            return Ok(Vec::new());
        }
        let url = format!(
            "{}/leaderboard/detail?id={}&source={}",
            base,
            urlencoding::encode(&board.id),
            board.source.id()
        );
        let json = self.get_json(&url)?;
        Ok(parse_music_list(&json))
    }

    pub fn hot_words(&self) -> anyhow::Result<Vec<String>> {
        let base = self.endpoint();
        if base.is_empty() {
            return Ok(Vec::new());
        }
        let url = format!("{}/hot", base);
        let json = self.get_json(&url)?;
        Ok(parse_hot(&json))
    }

    fn get_json(&self, url: &str) -> anyhow::Result<Value> {
        // Recreate the lightweight blocking client here so changed proxy settings
        // apply immediately without requiring the application to restart.
        let client = build_client(&Settings::load());
        let resp = client.get(url).send().map_err(|e| {
            anyhow::anyhow!("请求失败 {url}: {e}")
        })?;
        let status = resp.status();
        if resp
            .content_length()
            .is_some_and(|size| size > MAX_JSON_BYTES)
        {
            anyhow::bail!("HTTP 响应过大 @ {url}（超过 {} MB）", MAX_JSON_BYTES / 1024 / 1024);
        }
        let mut body = String::new();
        let mut limited = resp.take(MAX_JSON_BYTES + 1);
        if let Err(e) = limited.read_to_string(&mut body) {
            anyhow::bail!("读取响应失败 @ {url}: {e}");
        }
        if body.len() as u64 > MAX_JSON_BYTES {
            anyhow::bail!("HTTP 响应过大 @ {url}（超过 {} MB）", MAX_JSON_BYTES / 1024 / 1024);
        }
        if !status.is_success() {
            let preview: String = body.chars().take(180).collect();
            anyhow::bail!("HTTP {status} @ {url} · {preview}");
        }
        serde_json::from_str(&body).map_err(|e| {
            let preview: String = body.chars().take(180).collect();
            anyhow::anyhow!("JSON 解析失败 @ {url}: {e} · {preview}")
        })
    }
}

fn build_client(settings: &Settings) -> Client {
    let mut builder = ClientBuilder::new()
        .timeout(Duration::from_secs(12))
        .connect_timeout(Duration::from_secs(5))
        .user_agent("lx-music-gtk/0.1");
    if settings.proxy_enable && !settings.proxy_host.is_empty() {
        let proxy = format!(
            "http://{}:{}",
            settings.proxy_host,
            if settings.proxy_port.is_empty() {
                "80"
            } else {
                &settings.proxy_port
            }
        );
        if let Ok(p) = reqwest::Proxy::all(proxy) {
            builder = builder.proxy(p);
        }
    }
    builder.build().unwrap_or_else(|_| Client::new())
}

fn parse_music_list(json: &Value) -> Vec<MusicInfo> {
    array_of(json)
        .into_iter()
        .filter_map(parse_music)
        .collect()
}

fn parse_music(item: Value) -> Option<MusicInfo> {
    let id = json_str(
        &item,
        &[
            "id",
            "songmid",
            "songId",
            "songid",
            "hash",
            "copyrightId",
            "music_id",
            "musicId",
        ],
    )?;
    if id.is_empty() {
        return None;
    }
    let source = Source::from_id(
        json_str(&item, &["source", "from", "platform"])
            .as_deref()
            .unwrap_or("custom"),
    );
    let interval = json_str(&item, &["interval", "time"]);
    let duration_ms = item
        .get("duration_ms")
        .and_then(Value::as_u64)
        .or_else(|| item.get("duration").and_then(Value::as_u64))
        .or_else(|| interval.as_deref().map(crate::models::parse_interval))
        .unwrap_or(0);
    let name = json_str(&item, &["name", "songname", "songName", "title", "music_name"])
        .unwrap_or_default();
    let singer = parse_singer(&item);
    let album = json_str(&item, &["album", "albumname", "albumName", "album_name"])
        .unwrap_or_default();
    let pic_url = json_str(&item, &["pic_url", "img", "pic", "albumImg", "cover", "al.picUrl"]);
    let qualitys = item
        .get("qualitys")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_else(|| vec!["128k".into()]);
    Some(MusicInfo {
        id: id.clone(),
        name,
        singer,
        album,
        source,
        interval,
        duration_ms,
        pic_url,
        file_path: None,
        song_id: Some(id),
        qualitys,
        meta: Some(compact_meta(item)),
    })
}

fn compact_meta(mut item: Value) -> Value {
    if let Value::Object(map) = &mut item {
        for key in [
            "lyric",
            "tlyric",
            "rlyric",
            "lxlyric",
            "lrc",
            "html",
            "rawLyric",
            "body",
        ] {
            map.remove(key);
        }
    }
    item
}

fn parse_singer(item: &Value) -> String {
    if let Some(s) = json_str(item, &["singer", "artist", "singername", "singerName", "ar_name"]) {
        return s;
    }
    for key in ["singer", "artists", "ar", "artist"] {
        if let Some(arr) = item.get(key).and_then(Value::as_array) {
            let names: Vec<String> = arr
                .iter()
                .filter_map(|v| {
                    v.as_str()
                        .map(str::to_string)
                        .or_else(|| json_str(v, &["name", "singername", "singerName"]))
                })
                .collect();
            if !names.is_empty() {
                return names.join("、");
            }
        }
    }
    String::new()
}

fn parse_songlists(json: &Value, fallback: Source) -> Vec<OnlineSongList> {
    array_of(json)
        .into_iter()
        .filter_map(|item| {
            let id = json_str(&item, &["id", "dissid", "gid"])?;
            Some(OnlineSongList {
                id,
                name: json_str(&item, &["name", "dissname"]).unwrap_or_default(),
                author: json_str(&item, &["author", "creator", "nickname"]).unwrap_or_default(),
                desc: json_str(&item, &["desc", "description"]).unwrap_or_default(),
                img: json_str(&item, &["img", "pic", "cover"]).unwrap_or_default(),
                source: item
                    .get("source")
                    .and_then(Value::as_str)
                    .map(Source::from_id)
                    .unwrap_or(fallback),
                play_count: json_str(&item, &["play_count", "playCount", "listennum"])
                    .unwrap_or_else(|| "0".into()),
                total: item.get("total").and_then(Value::as_u64).unwrap_or(0) as u32,
            })
        })
        .collect()
}

fn parse_boards(json: &Value, fallback: Source) -> Vec<Board> {
    array_of(json)
        .into_iter()
        .filter_map(|item| {
            let id = json_str(&item, &["id", "bangid"])?;
            Some(Board {
                id,
                name: json_str(&item, &["name"]).unwrap_or_default(),
                source: item
                    .get("source")
                    .and_then(Value::as_str)
                    .map(Source::from_id)
                    .unwrap_or(fallback),
            })
        })
        .collect()
}

fn parse_hot(json: &Value) -> Vec<String> {
    array_of(json)
        .into_iter()
        .filter_map(|item| {
            item.as_str()
                .map(str::to_string)
                .or_else(|| json_str(&item, &["key", "keyword", "name", "word"]))
        })
        .collect()
}

fn array_of(json: &Value) -> Vec<Value> {
    if let Some(arr) = json.as_array() {
        return arr.clone();
    }
    for key in [
        "list",
        "data",
        "data.list",
        "data.songs",
        "data.songlist",
        "result",
        "result.songs",
        "songs",
        "hot",
    ] {
        if let Some(v) = lookup(json, key) {
            if let Some(arr) = v.as_array() {
                return arr.clone();
            }
        }
    }
    Vec::new()
}

fn json_str(v: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(found) = lookup(v, key) {
            match found {
                Value::String(s) if !s.is_empty() => return Some(s.clone()),
                Value::Number(n) => return Some(n.to_string()),
                _ => {}
            }
        }
    }
    None
}

fn lookup<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    let mut cur = v;
    for part in path.split('.') {
        cur = cur.get(part)?;
    }
    Some(cur)
}
