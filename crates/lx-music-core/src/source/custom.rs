use crate::core::http::HttpClient;
use crate::core::models::{LyricInfo, MusicInfo, OnlineSongList, Source};
use crate::core::runtime_settings::RuntimeSettings;
use serde_json::Value;
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

const MAX_JSON_BYTES: u64 = 2 * 1024 * 1024;

/// Optional HTTP proxy for extended APIs (songlist search, lyric, pic).
/// Discovery and playback no longer fall back here by default.
pub struct CustomSource {
    settings: Arc<RuntimeSettings>,
    http: HttpClient,
}
impl CustomSource {
    pub fn new(settings: Arc<RuntimeSettings>, http: HttpClient) -> Self {
        Self { settings, http }
    }
    pub fn set_endpoint(&self, endpoint: &str) -> anyhow::Result<()> {
        let endpoint = crate::core::http::source_endpoint(endpoint)?;
        self.settings
            .update(|settings| settings.custom_source_endpoint = endpoint.to_owned());
        Ok(())
    }
    pub fn endpoint(&self) -> String {
        self.settings.read().custom_source_endpoint.clone()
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
        Ok(parse_music_list(&json, &base))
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

    fn get_json(&self, url: &str) -> anyhow::Result<Value> {
        let client = self
            .http
            .client_with(crate::core::http::USER_AGENT, Duration::from_secs(12))?;
        let resp = client
            .get(url)
            .send()
            .map_err(|e| anyhow::anyhow!("请求失败 {url}: {e}"))?;
        let status = resp.status();
        if resp
            .content_length()
            .is_some_and(|size| size > MAX_JSON_BYTES)
        {
            anyhow::bail!(
                "HTTP 响应过大 @ {url}（超过 {} MB）",
                MAX_JSON_BYTES / 1024 / 1024
            );
        }
        let mut body = String::new();
        let mut limited = resp.take(MAX_JSON_BYTES + 1);
        if let Err(e) = limited.read_to_string(&mut body) {
            anyhow::bail!("读取响应失败 @ {url}: {e}");
        }
        if body.len() as u64 > MAX_JSON_BYTES {
            anyhow::bail!(
                "HTTP 响应过大 @ {url}（超过 {} MB）",
                MAX_JSON_BYTES / 1024 / 1024
            );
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

fn parse_music_list(json: &Value, endpoint: &str) -> Vec<MusicInfo> {
    array_of(json)
        .into_iter()
        .filter_map(|item| parse_music(item, endpoint))
        .collect()
}

fn parse_music(item: Value, endpoint: &str) -> Option<MusicInfo> {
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
    let source = Source::try_from_id(
        json_str(&item, &["source", "from", "platform"])
            .as_deref()
            .unwrap_or("custom"),
    )?;
    let source = if source == Source::Local {
        Source::Custom
    } else {
        source
    };
    let prefix = format!("{}_", source.id());
    let song_id = json_str(&item, &["song_id", "songmid", "songId", "songid"])
        .unwrap_or_else(|| id.strip_prefix(&prefix).unwrap_or(&id).to_string());
    let id = if source == Source::Custom {
        use sha2::{Digest, Sha256};
        format!(
            "custom_{}_{}",
            hex::encode(Sha256::digest(endpoint.as_bytes())),
            id
        )
    } else {
        format!("{prefix}{song_id}")
    };
    let interval = json_str(&item, &["interval", "time"]);
    let duration_ms = item
        .get("duration_ms")
        .and_then(Value::as_u64)
        .or_else(|| item.get("duration").and_then(Value::as_u64))
        .or_else(|| interval.as_deref().map(crate::core::models::parse_interval))
        .unwrap_or(0);
    let name = json_str(
        &item,
        &["name", "songname", "songName", "title", "music_name"],
    )
    .unwrap_or_default();
    let singer = parse_singer(&item);
    let album =
        json_str(&item, &["album", "albumname", "albumName", "album_name"]).unwrap_or_default();
    let pic_url = json_str(
        &item,
        &["pic_url", "img", "pic", "albumImg", "cover", "al.picUrl"],
    );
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
        song_id: Some(song_id),
        qualitys,
        meta: Some(compact_meta(item)),
    })
}

fn compact_meta(mut item: Value) -> Value {
    if let Value::Object(map) = &mut item {
        for key in [
            "lyric", "tlyric", "rlyric", "lxlyric", "lrc", "html", "rawLyric", "body",
        ] {
            map.remove(key);
        }
    }
    item
}

fn parse_singer(item: &Value) -> String {
    if let Some(s) = json_str(
        item,
        &["singer", "artist", "singername", "singerName", "ar_name"],
    ) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cross_module_http_song_identity_matches_platform_and_separates_providers() {
        let parse = |id: &str, source: &str, endpoint: &str| {
            parse_music(
                serde_json::json!({"id": id, "source": source, "name": "song"}),
                endpoint,
            )
            .unwrap()
        };
        let kw = parse("42", "kw", "https://one.test");
        let wy = parse("42", "wy", "https://one.test");
        assert_eq!(kw.id, "kw_42");
        assert_eq!(kw.song_id.as_deref(), Some("42"));
        assert_ne!(kw.id, wy.id);
        assert_eq!(kw.id, parse("kw_42", "kw", "https://two.test").id);
        assert_ne!(
            parse("42", "custom", "https://one.test").id,
            parse("42", "custom", "https://two.test").id
        );
        assert!(parse_music(
            serde_json::json!({"id": "42", "source": "typo"}),
            "https://one.test"
        )
        .is_none());
    }
}
