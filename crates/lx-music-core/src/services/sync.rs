use crate::core::db::Db;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use tiny_http::{Header, Method, Response, Server};

/// Lightweight list/dislike synchronization for GTK instances.
///
/// It intentionally uses a documented JSON snapshot rather than the Electron
/// application's internal WebSocket protocol. This keeps the first GTK sync
/// implementation interoperable between GTK clients and safe to evolve.
pub struct SyncService {
    thread: std::sync::Mutex<Option<std::thread::JoinHandle<()>>>,
    stop: Arc<AtomicBool>,
    server: std::sync::Mutex<Option<Arc<Server>>>,
}

impl SyncService {
    pub fn spawn_server(db: Arc<Db>, port: u16, bind_lan: bool) -> Result<Self, String> {
        if bind_lan {
            return Err("同步尚未实现认证，仅允许本机回环监听".into());
        }
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let bind = if bind_lan { "0.0.0.0" } else { "127.0.0.1" };
        let server =
            Arc::new(Server::http(format!("{bind}:{port}")).map_err(|error| error.to_string())?);
        let worker_server = server.clone();
        let thread = thread::Builder::new()
            .name("lx-sync-server".into())
            .stack_size(crate::core::mem::WORKER_STACK)
            .spawn(move || {
                while !flag.load(Ordering::Relaxed) {
                    let request = match worker_server.recv() {
                        Ok(request) => request,
                        Err(error) => {
                            if !flag.load(Ordering::Relaxed) {
                                eprintln!("sync: receive failed: {error}");
                            }
                            break;
                        }
                    };
                    let path = request.url().split('?').next().unwrap_or("/");
                    let (status, body) = if request.method() != &Method::Get {
                        (
                            405,
                            serde_json::json!({"ok": false, "error": "use GET"}).to_string(),
                        )
                    } else if path == "/sync/export" {
                        match export_snapshot(&db) {
                            Ok(body) => (200, body),
                            Err(error) => (
                                500,
                                serde_json::json!({"ok": false, "error": error.to_string()})
                                    .to_string(),
                            ),
                        }
                    } else if path == "/" {
                        (
                            200,
                            serde_json::json!({
                                "ok": true,
                                "endpoints": ["/sync/export"]
                            })
                            .to_string(),
                        )
                    } else {
                        (
                            404,
                            serde_json::json!({"ok": false, "error": "not found"}).to_string(),
                        )
                    };
                    let header =
                        Header::from_bytes(b"Content-Type", b"application/json; charset=utf-8")
                            .unwrap();
                    let _ = request.respond(
                        Response::from_string(body)
                            .with_status_code(status)
                            .with_header(header)
                            .with_header(
                                Header::from_bytes(b"Cache-Control", b"no-store").unwrap(),
                            ),
                    );
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(Self {
            stop,
            thread: std::sync::Mutex::new(Some(thread)),
            server: std::sync::Mutex::new(Some(server)),
        })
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

impl Drop for SyncService {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;

    #[test]
    fn stop_eventually_releases_listening_port_for_restart() {
        let fixture = crate::test_support::TestDb::new();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let service = SyncService::spawn_server(fixture.db(), port, false).unwrap();
        assert!(SyncService::spawn_server(fixture.db(), port, false).is_err());
        service.stop();
        // tiny_http's private accept thread exits asynchronously after Server::drop.
        // Verify it relinquishes the port, without imposing a synchronous guarantee
        // that the dependency's public lifecycle cannot provide.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let restarted = loop {
            match SyncService::spawn_server(fixture.db(), port, false) {
                Ok(service) => break service,
                Err(error) => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "port was not released: {error}"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
        };
        drop(restarted);
    }

    #[test]
    fn sync_address_is_validated_and_normalized() {
        assert_eq!(
            snapshot_url("HTTP://localhost:23332/base/").unwrap(),
            "http://localhost:23332/base/sync/export"
        );
        assert_eq!(
            snapshot_url("[::1]:23332").unwrap(),
            "http://[::1]:23332/sync/export"
        );
        for host in [
            "",
            "file:///tmp/a",
            "https://example.test/?q=1",
            "https://example.test/#x",
        ] {
            assert!(snapshot_url(host).is_err(), "{host}");
        }
    }

    #[test]
    fn exported_snapshot_must_fit_peer_import_budget() {
        let fixture = crate::test_support::TestDb::new();
        let music = crate::core::models::MusicInfo {
            id: "large".into(),
            name: "x".repeat(MAX_SNAPSHOT_BYTES as usize),
            ..Default::default()
        };
        fixture
            .db()
            .add_musics(crate::core::models::LIST_DEFAULT, &[music], false)
            .unwrap();
        assert!(export_snapshot(&fixture.db()).is_err());
    }
}

pub fn pull_snapshot(
    db: &Db,
    http: &crate::core::http::HttpClient,
    host: &str,
) -> anyhow::Result<(usize, usize)> {
    let url = snapshot_url(host)?;
    // Shared client (connect + total timeout, proxy) and a bounded read so a
    // broken peer cannot make the GTK thread hang or allocate unbounded memory.
    use std::io::Read;
    let mut body = Vec::new();
    http.get(&url)
        .map_err(anyhow::Error::msg)?
        .error_for_status()?
        .take(MAX_SNAPSHOT_BYTES + 1)
        .read_to_end(&mut body)?;
    if body.len() as u64 > MAX_SNAPSHOT_BYTES {
        anyhow::bail!("同步响应过大");
    }
    let snapshot: Value = serde_json::from_slice(&body)?;
    anyhow::ensure!(
        snapshot.get("ok").and_then(Value::as_bool) == Some(true),
        "同步服务器报告失败"
    );
    anyhow::ensure!(
        snapshot.get("version").and_then(Value::as_u64) == Some(1),
        "不支持的同步协议版本"
    );
    let lists = snapshot
        .get("lists")
        .ok_or_else(|| anyhow::anyhow!("同步响应缺少 lists"))?;
    let dislikes = snapshot
        .get("dislikes")
        .ok_or_else(|| anyhow::anyhow!("同步响应缺少 dislikes"))?;
    db.import_snapshot_json(
        &serde_json::to_string(lists)?,
        &serde_json::to_string(dislikes)?,
    )
}

fn export_snapshot(db: &Db) -> anyhow::Result<String> {
    let (lists, dislikes) = db.export_library_snapshot()?;
    let snapshot = serde_json::json!({
        "ok": true,
        "version": 1,
        "lists": lists,
        "dislikes": dislikes,
    })
    .to_string();
    anyhow::ensure!(
        snapshot.len() as u64 <= MAX_SNAPSHOT_BYTES,
        "同步快照超过 2 MiB 限制"
    );
    Ok(snapshot)
}

const MAX_SNAPSHOT_BYTES: u64 = 2 * 1024 * 1024;

fn snapshot_url(host: &str) -> anyhow::Result<String> {
    let host = host.trim();
    anyhow::ensure!(!host.is_empty(), "未配置同步服务器地址");
    let base = if host.contains("://") {
        host.to_owned()
    } else {
        format!("http://{host}")
    };
    let mut url = reqwest::Url::parse(&base)?;
    anyhow::ensure!(
        matches!(url.scheme(), "http" | "https") && url.host_str().is_some(),
        "同步地址必须为 HTTP(S) 地址"
    );
    anyhow::ensure!(
        url.query().is_none() && url.fragment().is_none(),
        "同步服务器地址不能包含查询或片段"
    );
    url.set_path(&format!("{}/sync/export", url.path().trim_end_matches('/')));
    Ok(url.into())
}
