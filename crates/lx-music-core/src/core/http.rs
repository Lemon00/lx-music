//! Shared blocking HTTP client.
//!
//! Explicit connect/total deadlines and application proxy settings for callers
//! using this helper. JS keeps its engine transport but uses this proxy policy.

use crate::core::runtime_settings::RuntimeSettings;
use crate::core::settings::Settings;
use reqwest::blocking::{Client, ClientBuilder, Response};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// Release-derived user agent shared by all generic requests.
pub const USER_AGENT: &str = concat!("lx-music-gtk/", env!("LX_MUSIC_VERSION"));

/// A REST base is extended with /search, /lyric, etc. Query strings and
/// fragments would swallow those suffixes instead of selecting an endpoint.
pub fn source_endpoint(raw: &str) -> anyhow::Result<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(String::new());
    }
    let url = reqwest::Url::parse(raw)?;
    anyhow::ensure!(
        matches!(url.scheme(), "http" | "https") && url.host_str().is_some(),
        "音源地址必须为 HTTP(S) 地址"
    );
    anyhow::ensure!(
        url.query().is_none() && url.fragment().is_none(),
        "音源基础地址不能包含查询参数或片段"
    );
    Ok(url.as_str().trim_end_matches('/').to_string())
}

struct Cache {
    key: String,
    client: Client,
}

#[derive(Clone)]
pub struct HttpClient {
    settings: Arc<RuntimeSettings>,
    cache: Arc<Mutex<Vec<Cache>>>,
}
impl HttpClient {
    pub fn new(settings: Arc<RuntimeSettings>) -> Self {
        Self {
            settings,
            cache: Arc::new(Mutex::new(Vec::new())),
        }
    }
    pub fn proxy_url(&self) -> anyhow::Result<Option<String>> {
        let fingerprint = proxy_fingerprint(&self.settings.read())?;
        Ok((!fingerprint.is_empty()).then_some(fingerprint))
    }
}

pub(crate) fn proxy_fingerprint(settings: &Settings) -> anyhow::Result<String> {
    if !settings.proxy_enable {
        return Ok(String::new());
    }
    let host = settings.proxy_host.trim();
    anyhow::ensure!(!host.is_empty(), "已启用代理，但代理地址为空");
    let address = if host.contains("://") {
        host.to_string()
    } else if host.parse::<std::net::Ipv6Addr>().is_ok() {
        format!("http://[{host}]")
    } else {
        format!("http://{host}")
    };
    let mut url = reqwest::Url::parse(&address)?;
    anyhow::ensure!(
        matches!(url.scheme(), "http" | "https") && url.host_str().is_some(),
        "代理必须为 HTTP(S) 地址"
    );
    anyhow::ensure!(
        url.path() == "/" && url.query().is_none() && url.fragment().is_none(),
        "代理地址不能包含路径、查询参数或片段"
    );
    if !settings.proxy_port.trim().is_empty() {
        let port: u16 = settings.proxy_port.trim().parse()?;
        anyhow::ensure!(port != 0, "代理端口必须为 1 至 65535");
        url.set_port(Some(port))
            .map_err(|_| anyhow::anyhow!("代理端口无效"))?;
    }
    anyhow::ensure!(url.port() != Some(0), "代理端口必须为 1 至 65535");
    Ok(url.to_string())
}

fn build_client(ua: &str, timeout: Duration, fingerprint: &str) -> reqwest::Result<Client> {
    let mut builder = ClientBuilder::new()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(timeout)
        .user_agent(ua)
        .pool_max_idle_per_host(4)
        .no_proxy();
    if !fingerprint.is_empty() {
        builder = builder.proxy(reqwest::Proxy::all(fingerprint)?);
    }
    builder.build()
}

/// Shared client keyed by (user agent, timeout, proxy). A proxy change takes
/// effect without a restart, and platform-specific UAs stay intact.
impl HttpClient {
    pub fn client_with(&self, ua: &'static str, timeout: Duration) -> anyhow::Result<Client> {
        let fingerprint = proxy_fingerprint(&self.settings.read())?;
        let key = format!("{ua}|{}|{fingerprint}", timeout.as_nanos());
        let cache = &self.cache;
        let guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(found) = guard.iter().find(|c| c.key == key) {
            return Ok(found.client.clone());
        }
        drop(guard);
        let client = build_client(ua, timeout, &fingerprint)?;
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(found) = guard.iter().find(|c| c.key == key) {
            return Ok(found.client.clone());
        }
        // Proxy changes must not retain all previous connection pools forever.
        let evicted = if guard.len() >= 16 {
            Some(guard.remove(0))
        } else {
            None
        };
        guard.push(Cache {
            key,
            client: client.clone(),
        });
        // Dropping the last blocking Client can wait for its internal runtime.
        // Do not hold the cache lock while shutting down an evicted client.
        drop(guard);
        drop(evicted);
        Ok(client)
    }

    pub fn client(&self) -> anyhow::Result<Client> {
        self.client_with(USER_AGENT, REQUEST_TIMEOUT)
    }

    pub fn get(&self, url: &str) -> Result<Response, String> {
        self.client()
            .and_then(|client| Ok(client.get(url).send()?))
            .map_err(|e| e.to_string())
    }
}

pub trait BoundedResponse {
    fn bounded_text(self) -> anyhow::Result<String>;
    fn bounded_json<T: serde::de::DeserializeOwned>(self) -> anyhow::Result<T>;
}

impl BoundedResponse for Response {
    fn bounded_text(self) -> anyhow::Result<String> {
        use std::io::Read;
        const LIMIT: u64 = 2 * 1024 * 1024;
        let mut bytes = Vec::new();
        self.error_for_status()?
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)?;
        anyhow::ensure!(bytes.len() as u64 <= LIMIT, "HTTP 响应超过 2 MiB 限制");
        Ok(String::from_utf8(bytes)?)
    }

    fn bounded_json<T: serde::de::DeserializeOwned>(self) -> anyhow::Result<T> {
        Ok(serde_json::from_str(&self.bounded_text()?)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_proxy_changes_are_immediate_and_instance_scoped() {
        let settings = Arc::new(RuntimeSettings::new(Settings::default()));
        let first = HttpClient::new(settings.clone());
        let second = HttpClient::new(Arc::new(RuntimeSettings::new(Settings::default())));
        first.client().unwrap();
        settings.update(|s| {
            s.proxy_enable = true;
            s.proxy_host = "127.0.0.1".into();
            s.proxy_port = "45678".into();
        });
        assert_eq!(
            first.proxy_url().unwrap().as_deref(),
            Some("http://127.0.0.1:45678/")
        );
        assert_eq!(second.proxy_url().unwrap(), None);
        first.client().unwrap();
        assert_eq!(first.cache.lock().unwrap().len(), 2);
        settings.update(|s| s.proxy_host.clear());
        assert!(first.client().is_err());
        assert!(second.client().is_ok());
    }

    #[test]
    fn proxy_accepts_plain_url_ipv6_and_embedded_port() {
        for (host, port, expected) in [
            (" proxy.example ", "8080", "http://proxy.example:8080/"),
            (
                "http://proxy.example:7890",
                "",
                "http://proxy.example:7890/",
            ),
            (
                "https://proxy.example",
                "8443",
                "https://proxy.example:8443/",
            ),
            ("::1", "8080", "http://[::1]:8080/"),
        ] {
            let s = Settings {
                proxy_enable: true,
                proxy_host: host.into(),
                proxy_port: port.into(),
                ..Settings::default()
            };
            assert_eq!(proxy_fingerprint(&s).unwrap(), expected);
        }
    }

    #[test]
    fn invalid_enabled_proxy_never_falls_back_to_direct_access() {
        for (host, port) in [
            ("", ""),
            ("proxy.example", "0"),
            ("proxy.example", "65536"),
            ("proxy.example", "abc"),
            ("http://proxy.example:0", ""),
            ("ftp://proxy.example", ""),
            ("http://proxy.example/path", ""),
        ] {
            let mut s = Settings {
                proxy_enable: true,
                proxy_host: host.into(),
                proxy_port: port.into(),
                ..Settings::default()
            };
            assert!(proxy_fingerprint(&s).is_err(), "{host}:{port}");
            s.proxy_enable = false;
            assert_eq!(proxy_fingerprint(&s).unwrap(), "");
        }
    }

    #[test]
    fn blocking_timeout_bounds_each_read_not_the_whole_body() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            // Six bytes over ~700ms: far longer than the 250ms client timeout,
            // but each individual read completes within it.
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            for _ in 0..6 {
                stream.write_all(b"x").unwrap();
                stream.flush().unwrap();
                std::thread::sleep(Duration::from_millis(120));
            }
        });
        let client = build_client("core-test", Duration::from_millis(250), "").unwrap();
        let mut response = client.get(format!("http://{address}/")).send().unwrap();
        let mut body = Vec::new();
        response.read_to_end(&mut body).unwrap();
        assert_eq!(body, b"xxxxxx");
        server.join().unwrap();
    }

    #[test]
    fn bounded_response_enforces_status_size_and_utf8() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for (status, body) in [
                ("200 OK", b"{\"ok\":true}".to_vec()),
                ("503 Service Unavailable", b"{}".to_vec()),
                ("200 OK", vec![b'x'; 2 * 1024 * 1024 + 1]),
                ("200 OK", vec![0xff]),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                    assert!(request.len() <= 4096, "fixture request header too large");
                }
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .unwrap();
                stream.write_all(&body).unwrap();
            }
        });
        let client = build_client("core-test", Duration::from_secs(5), "").unwrap();
        let url = format!("http://{address}/");
        let json: serde_json::Value = client.get(&url).send().unwrap().bounded_json().unwrap();
        assert_eq!(json["ok"], true);
        for _ in 0..3 {
            assert!(client.get(&url).send().unwrap().bounded_text().is_err());
        }
        server.join().unwrap();
    }
}
