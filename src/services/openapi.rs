use crate::player::Player;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use tiny_http::{Header, Method, Request, Response, Server};

pub struct OpenApi {
    stop: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
}

impl OpenApi {
    pub fn spawn(player: Arc<Player>, port: u16, bind_lan: bool, token: String) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let failed = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let bind = if bind_lan { "0.0.0.0" } else { "127.0.0.1" };
        let addr = format!("{bind}:{port}");
        // Bind synchronously so a port conflict is visible to the caller
        // instead of silently ending the thread.
        let server = match Server::http(&addr) {
            Ok(server) => server,
            Err(e) => {
                eprintln!("openapi: cannot bind {addr}: {e}");
                failed.store(true, Ordering::Relaxed);
                return Self { stop, failed };
            }
        };
        let expected = token;
        let _ = thread::Builder::new()
            .name("lx-openapi".into())
            .stack_size(crate::core::mem::WORKER_STACK)
            .spawn(move || {
                while !flag.load(Ordering::Relaxed) {
                    let Ok(Some(req)) = server.try_recv() else {
                        thread::sleep(std::time::Duration::from_millis(80));
                        continue;
                    };
                    let (path, query) = split_url(req.url());
                    let (code, body) = dispatch(&player, &expected, &req, &path, &query);
                    let ctype =
                        Header::from_bytes(b"Content-Type", b"application/json; charset=utf-8")
                            .unwrap();
                    let nostore = Header::from_bytes(b"Cache-Control", b"no-store").unwrap();
                    // No wildcard CORS: browsers must not drive playback from
                    // an unrelated origin. Local / LAN clients use the token.
                    let _ = req.respond(
                        Response::from_string(body)
                            .with_status_code(tiny_http::StatusCode(code))
                            .with_header(ctype)
                            .with_header(nostore),
                    );
                }
            });
        Self { stop, failed }
    }

    pub fn bind_failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn dispatch(
    player: &Arc<Player>,
    expected: &str,
    req: &Request,
    path: &str,
    query: &HashMap<String, String>,
) -> (u16, String) {
    if expected.is_empty() || !token_ok(expected, req, query) {
        return (
            401,
            serde_json::json!({"ok": false, "error": "unauthorized"}).to_string(),
        );
    }

    let method = req.method();
    let is_get = method == &Method::Get;
    let is_post = method == &Method::Post;

    match path {
        "/status" | "/api/status" if is_get => (200, status_json(player)),
        "/lyric" | "/api/lyric" if is_get => (200, lyric_json(player)),
        "/queue" | "/api/queue" if is_get => (200, queue_json(player)),
        // Mutations are POST-only so a casual cross-origin GET cannot drive them.
        "/play" | "/api/play" if is_post => {
            player.resume();
            (200, status_json(player))
        }
        "/pause" | "/api/pause" if is_post => {
            player.pause();
            (200, status_json(player))
        }
        "/toggle" | "/api/toggle" if is_post => {
            player.toggle();
            (200, status_json(player))
        }
        "/next" | "/api/next" if is_post => {
            player.next();
            (200, status_json(player))
        }
        "/prev" | "/api/prev" if is_post => {
            player.prev();
            (200, status_json(player))
        }
        "/volume" | "/api/volume" if is_post => {
            if let Some(value) = query.get("value").and_then(|v| v.parse::<f32>().ok()) {
                player.set_volume(if value > 1.0 { value / 100.0 } else { value });
            }
            (200, status_json(player))
        }
        "/play" | "/api/play" | "/pause" | "/api/pause" | "/toggle" | "/api/toggle"
        | "/next" | "/api/next" | "/prev" | "/api/prev" | "/volume" | "/api/volume" => (
            405,
            serde_json::json!({"ok": false, "error": "use POST"}).to_string(),
        ),
        "/status" | "/api/status" | "/lyric" | "/api/lyric" | "/queue" | "/api/queue" => (
            405,
            serde_json::json!({"ok": false, "error": "method not allowed"}).to_string(),
        ),
        _ => (
            404,
            serde_json::json!({"ok": false, "error": "not found"}).to_string(),
        ),
    }
}

fn token_ok(expected: &str, req: &Request, query: &HashMap<String, String>) -> bool {
    if let Some(q) = query.get("token") {
        if constant_eq(expected, q) {
            return true;
        }
    }
    for header in req.headers() {
        if header.field.equiv("x-api-token") && constant_eq(expected, header.value.as_str()) {
            return true;
        }
        if header.field.equiv("authorization") {
            let value = header.value.as_str().trim();
            let bearer = value
                .strip_prefix("Bearer ")
                .or_else(|| value.strip_prefix("bearer "))
                .unwrap_or(value);
            if constant_eq(expected, bearer) {
                return true;
            }
        }
    }
    false
}

/// Length-aware XOR fold — good enough for a local API token; avoids the
/// obvious short-circuit strcmp on equal-length secrets.
fn constant_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.as_bytes()
        .iter()
        .zip(b.as_bytes().iter())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
        == 0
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
