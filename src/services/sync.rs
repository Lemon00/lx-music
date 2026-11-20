use crate::core::db::Db;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use tiny_http::{Header, Response, Server};

/// Lightweight list/dislike synchronization for GTK instances.
///
/// It intentionally uses a documented JSON snapshot rather than the Electron
/// application's internal WebSocket protocol. This keeps the first GTK sync
/// implementation interoperable between GTK clients and safe to evolve.
pub struct SyncService {
    stop: Arc<AtomicBool>,
}

impl SyncService {
    pub fn spawn_server(db: Arc<Db>, port: u16, bind_lan: bool) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let bind = if bind_lan { "0.0.0.0" } else { "127.0.0.1" };
        thread::Builder::new()
            .name("lx-sync-server".into())
            .stack_size(crate::core::mem::WORKER_STACK)
            .spawn(move || {
                let Ok(server) = Server::http(format!("{bind}:{port}")) else {
                    return;
                };
                while !flag.load(Ordering::Relaxed) {
                    let Ok(Some(request)) = server.try_recv() else {
                        thread::sleep(std::time::Duration::from_millis(80));
                        continue;
                    };
                    let path = request.url().split('?').next().unwrap_or("/");
                    let body = if path == "/sync/export" {
                        export_snapshot(&db)
                    } else {
                        serde_json::json!({
                            "ok": true,
                            "endpoints": ["/sync/export"]
                        })
                        .to_string()
                    };
                    let header =
                        Header::from_bytes(b"Content-Type", b"application/json; charset=utf-8")
                            .unwrap();
                    let _ = request.respond(Response::from_string(body).with_header(header));
                }
            })
            .ok();
        Self { stop }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub fn pull_snapshot(db: &Db, host: &str) -> anyhow::Result<(usize, usize)> {
    let host = host.trim().trim_end_matches('/');
    if host.is_empty() {
        anyhow::bail!("未配置同步服务器地址");
    }
    let url = if host.starts_with("http://") || host.starts_with("https://") {
        format!("{host}/sync/export")
    } else {
        format!("http://{host}/sync/export")
    };
    // Shared client (connect + total timeout, proxy) and a bounded read so a
    // broken peer cannot make the GTK thread hang or allocate unbounded memory.
    use std::io::Read;
    const MAX_SNAPSHOT_BYTES: u64 = 2 * 1024 * 1024;
    let mut body = Vec::new();
    crate::core::http::get(&url)
        .map_err(anyhow::Error::msg)?
        .error_for_status()?
        .take(MAX_SNAPSHOT_BYTES + 1)
        .read_to_end(&mut body)?;
    if body.len() as u64 > MAX_SNAPSHOT_BYTES {
        anyhow::bail!("同步响应过大");
    }
    let snapshot: Value = serde_json::from_slice(&body)?;
    let lists = snapshot
        .get("lists")
        .ok_or_else(|| anyhow::anyhow!("同步响应缺少 lists"))?;
    let dislikes = snapshot
        .get("dislikes")
        .ok_or_else(|| anyhow::anyhow!("同步响应缺少 dislikes"))?;
    let list_count = db.import_lists_json(&serde_json::to_string(lists)?)?;
    let dislike_count = db.import_dislikes_json(&serde_json::to_string(dislikes)?)?;
    Ok((list_count, dislike_count))
}

fn export_snapshot(db: &Db) -> String {
    let lists = db
        .export_lists_json()
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .unwrap_or_else(|| Value::Array(Vec::new()));
    let dislikes = db
        .export_dislikes_json()
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .unwrap_or_else(|| Value::Array(Vec::new()));
    serde_json::json!({
        "ok": true,
        "version": 1,
        "lists": lists,
        "dislikes": dislikes,
    })
    .to_string()
}
