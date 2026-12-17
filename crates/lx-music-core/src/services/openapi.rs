use crate::player::Player;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use tiny_http::{Header, Method, Request, Response, Server};

pub struct OpenApi {
    thread: std::sync::Mutex<Option<std::thread::JoinHandle<()>>>,
    stop: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
    server: std::sync::Mutex<Option<Arc<Server>>>,
}

impl OpenApi {
    pub fn spawn(player: Arc<Player>, port: u16, bind_lan: bool, token: String) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let failed = Arc::new(AtomicBool::new(false));
        if token.trim().is_empty() {
            failed.store(true, Ordering::Relaxed);
            eprintln!("openapi: token must not be empty");
            return Self {
                stop,
                failed,
                thread: std::sync::Mutex::new(None),
                server: std::sync::Mutex::new(None),
            };
        }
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
                return Self {
                    stop,
                    failed,
                    thread: std::sync::Mutex::new(None),
                    server: std::sync::Mutex::new(None),
                };
            }
        };
        let expected = token;
        let server = Arc::new(server);
        let worker_server = server.clone();
        let worker_failed = failed.clone();
        let spawned = thread::Builder::new()
            .name("lx-openapi".into())
            .stack_size(crate::core::mem::WORKER_STACK)
            .spawn(move || {
                while !flag.load(Ordering::Relaxed) {
                    let req = match worker_server.recv() {
                        Ok(req) => req,
                        Err(error) => {
                            if !flag.load(Ordering::Relaxed) {
                                eprintln!("openapi: receive failed: {error}");
                                worker_failed.store(true, Ordering::Relaxed);
                            }
                            break;
                        }
                    };
                    let (code, body) = match split_url(req.url()) {
                        Ok((path, query)) => dispatch(&player, &expected, &req, &path, &query),
                        Err(error) => (
                            400,
                            serde_json::json!({"ok": false, "error": error}).to_string(),
                        ),
                    };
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
        let thread = match spawned {
            Ok(thread) => Some(thread),
            Err(error) => {
                eprintln!("openapi: cannot start worker: {error}");
                failed.store(true, Ordering::Relaxed);
                None
            }
        };
        let server = thread.as_ref().map(|_| server);
        Self {
            stop,
            failed,
            thread: std::sync::Mutex::new(thread),
            server: std::sync::Mutex::new(server),
        }
    }

    pub fn bind_failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(server) = self.server.lock().unwrap_or_else(|e| e.into_inner()).take() {
            server.unblock();
        }
        if let Some(thread) = self
            .thread
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
        {
            let _ = thread.join();
        }
    }
}

impl Drop for OpenApi {
    fn drop(&mut self) {
        self.stop();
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
            let Some(value) = query
                .get("value")
                .and_then(|v| v.parse::<f32>().ok())
                .filter(|value| value.is_finite() && (0.0..=100.0).contains(value))
            else {
                return (
                    400,
                    serde_json::json!({"ok": false, "error": "invalid volume"}).to_string(),
                );
            };
            // The wire value is always a percentage, including values <= 1.
            player.set_volume(value / 100.0);
            (200, status_json(player))
        }
        "/play" | "/api/play" | "/pause" | "/api/pause" | "/toggle" | "/api/toggle" | "/next"
        | "/api/next" | "/prev" | "/api/prev" | "/volume" | "/api/volume" => (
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
                .split_once(' ')
                .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
                .map(|(_, token)| token.trim())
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

fn split_url(url: &str) -> Result<(String, HashMap<String, String>), &'static str> {
    if url.len() > 8192
        || !url.starts_with('/')
        || url.contains('#')
        || url.chars().any(char::is_control)
    {
        return Err("invalid request URL");
    }
    let (path, raw_query) = url.split_once('?').unwrap_or((url, ""));
    let decode = |raw: &str| -> Result<String, &'static str> {
        let bytes = raw.as_bytes();
        for (index, byte) in bytes.iter().enumerate() {
            if *byte == b'%'
                && !(bytes.get(index + 1).is_some_and(u8::is_ascii_hexdigit)
                    && bytes.get(index + 2).is_some_and(u8::is_ascii_hexdigit))
            {
                return Err("invalid query encoding");
            }
        }
        let text = urlencoding::decode(&raw.replace('+', " "))
            .map_err(|_| "invalid query UTF-8")?
            .into_owned();
        if text.chars().any(char::is_control) {
            return Err("invalid query character");
        }
        Ok(text)
    };
    let mut query = HashMap::new();
    for entry in raw_query.split('&').filter(|entry| !entry.is_empty()) {
        let (key, value) = entry.split_once('=').ok_or("invalid query parameter")?;
        if query.insert(decode(key)?, decode(value)?).is_some() {
            return Err("duplicate query parameter");
        }
    }
    Ok((path.to_string(), query))
}

fn status_json(player: &Player) -> String {
    let snap = player.now_playing_snapshot();
    serde_json::json!({
        "ok": true,
        "playing": snap.is_playing,
        "isLive": snap.is_live,
        "canSeek": snap.can_seek,
        "buffering": snap.is_buffering,
        "liveTitle": if snap.is_live { Some(&snap.subtitle) } else { None },
        "status": player.status(),
        "progress": player.progress(),
        "positionMs": snap.elapsed_ms,
        "durationMs": snap.duration_ms,
        "volume": player.volume(),
        "mode": format!("{:?}", player.mode()),
        "index": player.index(),
        "listId": player.queue_list_id(),
        "queueSize": player.queue_len(),
        "muted": player.is_muted(),
        "music": snap.track.as_ref().map(|m| serde_json::json!({
            "id": m.id,
            "name": m.name,
            "singer": m.singer,
            "album": m.album,
            "source": m.source.id(),
        })),
        "radio": snap.station.as_ref().map(|r| serde_json::json!({
            "uuid": r.uuid,
            "name": r.name,
            "country": r.country,
            "province": r.province,
            "codec": r.codec,
            "bitrate": r.bitrate,
            "liveTitle": snap.subtitle,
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
    let queue = player.queue_snapshot();
    serde_json::json!({
        "ok": true,
        "listId": player.queue_list_id(),
        "index": queue.index,
        "list": queue.songs.iter().map(|music| serde_json::json!({
            "id": music.id,
            "name": music.name,
            "singer": music.singer,
            "album": music.album,
            "source": music.source.id(),
        })).collect::<Vec<_>>(),
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_parser_rejects_ambiguous_inputs_and_decodes_forms() {
        for url in [
            "/volume?value=1&value=0",
            "/status?token=%FF",
            "/status?token=%Q0",
            "/status?token=%00",
            "/status#x",
        ] {
            assert!(split_url(url).is_err(), "{url}");
        }
        let (_, query) = split_url("/status?token=a+b%2Bc").unwrap();
        assert_eq!(query["token"], "a b+c");
    }

    #[test]
    fn server_enforces_auth_methods_and_volume_and_stops() {
        use crate::core::{runtime_settings::RuntimeSettings, settings::Settings};
        use crate::source::{registry::UserApiRegistry, SourceHub};
        let fixture = crate::test_support::TestDb::new();
        let settings = Arc::new(RuntimeSettings::new(Settings::default()));
        let sources = Arc::new(SourceHub::with_registry(
            fixture.db(),
            settings.clone(),
            UserApiRegistry::new(fixture.dir.join("apis.json"), fixture.dir.join("scripts")),
        ));
        let player = Player::new(fixture.db(), sources, settings).unwrap();
        let service = OpenApi::spawn(player.clone(), 0, false, "secret".into());
        assert!(!service.bind_failed());
        let addr = service
            .server
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .server_addr()
            .to_ip()
            .unwrap();
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(3))
            .build()
            .unwrap();
        let url = format!("http://{addr}");
        assert_eq!(
            client.get(format!("{url}/status")).send().unwrap().status(),
            401
        );
        assert_eq!(
            client
                .get(format!("{url}/status"))
                .header("Authorization", "bEaReR secret")
                .send()
                .unwrap()
                .status(),
            200
        );
        assert_eq!(
            client
                .get(format!("{url}/pause?token=secret"))
                .send()
                .unwrap()
                .status(),
            405
        );
        assert_eq!(
            client
                .post(format!("{url}/volume?token=secret&value=NaN"))
                .send()
                .unwrap()
                .status(),
            400
        );
        assert_eq!(
            client
                .post(format!("{url}/volume?token=secret&value=25"))
                .send()
                .unwrap()
                .status(),
            200
        );
        assert_eq!(player.volume(), 0.25);
        for (value, expected) in [
            (0.0, 0.0),
            (0.5, 0.005),
            (1.0, 0.01),
            (1.01, 0.0101),
            (100.0, 1.0),
        ] {
            let response = client
                .post(format!("{url}/volume?value={value}"))
                .header("Authorization", "Bearer secret")
                .send()
                .unwrap();
            assert_eq!(response.status(), 200);
            assert!((player.volume() - expected).abs() < 0.00001);
        }
        service.stop();
        service.stop();
        assert!(OpenApi::spawn(player.clone(), 0, false, " ".into()).bind_failed());
        player.shutdown();
    }
}
