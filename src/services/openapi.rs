use crate::player::Player;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use tiny_http::{Header, Response, Server};

pub struct OpenApi {
    stop: Arc<AtomicBool>,
}

impl OpenApi {
    pub fn spawn(player: Arc<Player>, port: u16, bind_lan: bool) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let bind = if bind_lan { "0.0.0.0" } else { "127.0.0.1" };
        let addr = format!("{bind}:{port}");
        thread::Builder::new()
            .name("lx-openapi".into())
            .stack_size(crate::core::mem::WORKER_STACK)
            .spawn(move || {
            let Ok(server) = Server::http(&addr) else {
                return;
            };
            while !flag.load(Ordering::Relaxed) {
                let Ok(Some(req)) = server.try_recv() else {
                    thread::sleep(std::time::Duration::from_millis(80));
                    continue;
                };
                let (path, query) = split_url(req.url());
                let body = match path.as_str() {
                    "/status" | "/api/status" => status_json(&player),
                    "/lyric" | "/api/lyric" => lyric_json(&player),
                    "/queue" | "/api/queue" => queue_json(&player),
                    "/play" | "/api/play" => {
                        player.resume();
                        status_json(&player)
                    }
                    "/pause" | "/api/pause" => {
                        player.pause();
                        status_json(&player)
                    }
                    "/toggle" | "/api/toggle" => {
                        player.toggle();
                        status_json(&player)
                    }
                    "/next" | "/api/next" => {
                        player.next();
                        status_json(&player)
                    }
                    "/prev" | "/api/prev" => {
                        player.prev();
                        status_json(&player)
                    }
                    "/volume" | "/api/volume" => {
                        if let Some(value) = query.get("value").and_then(|v| v.parse::<f32>().ok()) {
                            player.set_volume(if value > 1.0 { value / 100.0 } else { value });
                        }
                        status_json(&player)
                    }
                    _ => serde_json::json!({
                        "ok": true,
                        "endpoints": [
                            "/status", "/lyric", "/queue", "/play", "/pause",
                            "/toggle", "/next", "/prev", "/volume?value=0.5"
                        ]
                    })
                    .to_string(),
                };
                let header = Header::from_bytes(b"Content-Type", b"application/json; charset=utf-8")
                    .unwrap();
                let cors = Header::from_bytes(b"Access-Control-Allow-Origin", b"*").unwrap();
                let _ = req.respond(Response::from_string(body).with_header(header).with_header(cors));
            }
        })
        .ok();
        Self { stop }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn split_url(url: &str) -> (String, HashMap<String, String>) {
    let (path, raw_query) = url.split_once('?').unwrap_or((url, ""));
    let query = raw_query
        .split('&')
        .filter_map(|entry| {
            let (key, value) = entry.split_once('=')?;
            Some((
                urlencoding::decode(key).ok()?.into_owned(),
                urlencoding::decode(value).ok()?.into_owned(),
            ))
        })
        .collect();
    (path.to_string(), query)
}

fn status_json(player: &Player) -> String {
    let music = player.current();
    let queue = player.queue();
    serde_json::json!({
        "ok": true,
        "playing": player.is_playing(),
        "status": player.status(),
        "progress": player.progress(),
        "positionMs": player.position_ms(),
        "durationMs": player.duration_ms(),
        "volume": player.volume(),
        "mode": format!("{:?}", player.mode()),
        "index": player.index(),
        "listId": player.queue_list_id(),
        "queueSize": queue.len(),
        "muted": player.is_muted(),
        "music": music.as_ref().map(|m| serde_json::json!({
            "id": m.id,
            "name": m.name,
            "singer": m.singer,
            "album": m.album,
            "source": m.source.id(),
        })),
    })
    .to_string()
}

fn lyric_json(player: &Player) -> String {
    let lyric = player.lyric();
    serde_json::json!({
        "ok": true,
        "lyric": lyric.lyric,
        "tlyric": lyric.tlyric,
        "rlyric": lyric.rlyric,
        "lxlyric": lyric.lxlyric,
    })
    .to_string()
}

fn queue_json(player: &Player) -> String {
    let queue = player.queue();
    serde_json::json!({
        "ok": true,
        "listId": player.queue_list_id(),
        "index": player.index(),
        "list": queue.into_iter().map(|music| serde_json::json!({
            "id": music.id,
            "name": music.name,
            "singer": music.singer,
            "album": music.album,
            "source": music.source.id(),
        })).collect::<Vec<_>>(),
    })
    .to_string()
}
