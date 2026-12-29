//! Radio Browser HTTP client with expiring, proxy-scoped mirror selection and retries.

use super::classifier::{is_domestic_station, resolve_domestic_province};
use super::models::{RadioPage, RadioStation};
use super::playlist::station_routes;
use crate::core::runtime_settings::RuntimeSettings;
use parking_lot::Mutex;
use reqwest::blocking::{Client, ClientBuilder};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::net::ToSocketAddrs;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const DEFAULT_MIRRORS: &[&str] = &[
    "https://de1.api.radio-browser.info",
    "https://de2.api.radio-browser.info",
    "https://all.api.radio-browser.info",
];

const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const READ_TIMEOUT: Duration = Duration::from_secs(30);
const RETRY_BACKOFF_MS: [u64; 3] = [400, 1000, 2000];
const RADIO_UA: &str = "LXMusicRadio/1.0";

#[derive(Debug, Deserialize)]
struct RawStation {
    #[serde(default)]
    stationuuid: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    url_resolved: String,
    #[serde(default)]
    country: String,
    #[serde(default)]
    countrycode: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    language: String,
    #[serde(default)]
    codec: String,
    #[serde(default)]
    bitrate: u32,
    #[serde(default)]
    favicon: String,
    #[serde(default)]
    tags: String,
    #[serde(default)]
    clickcount: u64,
}

#[derive(Debug, Deserialize)]
struct RawCountry {
    #[serde(default)]
    name: String,
    #[serde(default)]
    iso_3166_1: String,
    #[serde(default)]
    countrycode: String,
}

impl From<RawStation> for RadioStation {
    fn from(raw: RawStation) -> Self {
        let name = raw.name.trim().to_string();
        let country = raw.country.trim().to_string();
        let country_code = raw.countrycode.trim().to_uppercase();
        let state = raw.state.trim().to_string();
        let tags = raw.tags.trim().to_string();
        let domestic = is_domestic_station(&country_code, &country);
        let province = if domestic {
            resolve_domestic_province(&state, &name, &tags).to_string()
        } else {
            String::new()
        };
        let uuid = if raw.stationuuid.trim().is_empty() {
            let fallback = if !raw.url_resolved.trim().is_empty() {
                raw.url_resolved.trim()
            } else {
                raw.url.trim()
            };
            format!("rb:{fallback}")
        } else {
            raw.stationuuid.trim().to_string()
        };
        Self {
            uuid,
            name,
            url: raw.url.trim().to_string(),
            url_resolved: raw.url_resolved.trim().to_string(),
            alternate_urls: Vec::new(),
            country,
            country_code,
            state,
            province,
            language: raw.language.trim().to_string(),
            codec: raw.codec.trim().to_string(),
            bitrate: raw.bitrate,
            favicon: raw.favicon.trim().to_string(),
            tags,
            click_count: raw.clickcount,
            is_domestic: domestic,
            is_custom: false,
        }
    }
}

const MIRROR_TTL: Duration = Duration::from_secs(5 * 60);

struct Mirrors {
    proxy: String,
    resolved: Instant,
    bases: Vec<String>,
}

pub struct RadioBrowserClient {
    settings: Arc<RuntimeSettings>,
    client_cache: Mutex<Option<(String, Client)>>,
    mirrors: Mutex<Option<Mirrors>>,
    #[cfg(any(test, feature = "test-support"))]
    test_mirror: Mutex<Option<String>>,
    country_codes: Mutex<HashMap<String, String>>,
}

impl RadioBrowserClient {
    pub fn new(settings: Arc<RuntimeSettings>) -> Self {
        Self {
            settings,
            client_cache: Mutex::new(None),
            mirrors: Mutex::new(None),
            #[cfg(any(test, feature = "test-support"))]
            test_mirror: Mutex::new(None),
            country_codes: Mutex::new(HashMap::new()),
        }
    }

    /// Pin integration fixtures to a loopback server without public DNS.
    #[cfg(any(test, feature = "test-support"))]
    pub fn use_test_mirror(&self, addr: std::net::SocketAddr) {
        assert!(addr.ip().is_loopback());
        *self.test_mirror.lock() = Some(format!("http://{addr}"));
    }

    pub fn client(&self) -> anyhow::Result<Client> {
        let proxy = crate::core::http::proxy_fingerprint(&self.settings.read())?;

        self.client_for(&proxy)
    }

    fn client_for(&self, proxy: &str) -> anyhow::Result<Client> {
        let mut guard = self.client_cache.lock();
        if let Some((key, cached)) = guard.as_ref() {
            if key == proxy {
                return Ok(cached.clone());
            }
        }
        let mut builder = ClientBuilder::new()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(READ_TIMEOUT)
            .user_agent(RADIO_UA)
            .pool_max_idle_per_host(4)
            .no_proxy();
        if !proxy.is_empty() {
            builder = builder.proxy(reqwest::Proxy::all(proxy)?);
        }
        let client = builder.build()?;
        *guard = Some((proxy.to_owned(), client.clone()));
        Ok(client)
    }

    fn ordered_mirrors(
        &self,
        proxy: &str,
        resolve: impl FnOnce(&[&str]) -> Vec<String>,
    ) -> (Instant, Vec<String>) {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(base) = self.test_mirror.lock().clone() {
            return (Instant::now(), vec![base]);
        }
        if let Some(cached) = self.mirrors.lock().as_ref() {
            if cached.proxy == proxy && cached.resolved.elapsed() < MIRROR_TTL {
                return (cached.resolved, cached.bases.clone());
            }
        }
        // Never perform a local DNS probe through a proxy, or hold the cache
        // lock across a slow resolver call. The preferred order expires too.
        let bases = if proxy.is_empty() {
            resolve(DEFAULT_MIRRORS)
        } else {
            DEFAULT_MIRRORS.iter().map(|s| (*s).to_owned()).collect()
        };
        let resolved = Instant::now();
        *self.mirrors.lock() = Some(Mirrors {
            proxy: proxy.to_owned(),
            resolved,
            bases: bases.clone(),
        });
        (resolved, bases)
    }

    fn api_get_json<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        params: &[(&str, String)],
        cancelled: &dyn Fn() -> bool,
    ) -> anyhow::Result<T> {
        anyhow::ensure!(!cancelled(), "请求已取消");
        let proxy = crate::core::http::proxy_fingerprint(&self.settings.read())?;
        let client = self.client_for(&proxy)?;
        let (resolved, bases) = self.ordered_mirrors(&proxy, resolve_reachable_mirrors);
        let attempts = RETRY_BACKOFF_MS.len().max(bases.len());
        let mut last_err: Option<anyhow::Error> = None;

        for attempt in 0..attempts {
            if cancelled() {
                anyhow::bail!("请求已取消");
            }
            let base = &bases[attempt % bases.len()];
            let url = format!(
                "{}/{}",
                base.trim_end_matches('/'),
                path.trim_start_matches('/')
            );
            match client
                .get(&url)
                .timeout(READ_TIMEOUT)
                .header("Accept", "application/json")
                .query(params)
                .send()
            {
                Ok(resp) => {
                    if cancelled() {
                        anyhow::bail!("请求已取消");
                    }
                    match resp.error_for_status() {
                        Ok(ok_resp) => {
                            let bytes = read_bounded(ok_resp, 16 * 1024 * 1024, cancelled)?;
                            let parsed: T = serde_json::from_slice(&bytes)?;
                            anyhow::ensure!(!cancelled(), "请求已取消");
                            if let Some(cache) = self
                                .mirrors
                                .lock()
                                .as_mut()
                                .filter(|c| c.resolved == resolved && c.proxy == proxy)
                            {
                                if let Some(pos) = cache.bases.iter().position(|s| s == base) {
                                    cache.bases[..=pos].rotate_right(1);
                                }
                            }
                            return Ok(parsed);
                        }
                        Err(err) => {
                            last_err = Some(err.into());
                        }
                    }
                }
                Err(err) => {
                    last_err = Some(err.into());
                }
            }
            if attempt + 1 < attempts {
                let wait = Duration::from_millis(
                    RETRY_BACKOFF_MS[attempt.min(RETRY_BACKOFF_MS.len() - 1)],
                );
                sleep_cancellable(wait, cancelled)?;
            }
        }
        // Do not pin the process to a stale DNS result forever. A later request
        // gets a fresh mirror resolution after the complete attempt set failed.
        let mut cache = self.mirrors.lock();
        if cache
            .as_ref()
            .is_some_and(|c| c.resolved == resolved && c.proxy == proxy)
        {
            *cache = None;
        }
        Err(last_err.unwrap_or_else(|| anyhow::anyhow!("radio-browser 请求失败")))
    }

    pub fn ensure_country_codes(&self, cancelled: &dyn Fn() -> bool) -> HashMap<String, String> {
        {
            let guard = self.country_codes.lock();
            if !guard.is_empty() {
                return guard.clone();
            }
        }
        let Ok(list) = self.api_get_json::<Vec<RawCountry>>("json/countries", &[], cancelled)
        else {
            return HashMap::new();
        };
        let mut map = HashMap::new();
        for c in list {
            let name = c.name.trim();
            let code = if !c.iso_3166_1.trim().is_empty() {
                c.iso_3166_1.trim()
            } else {
                c.countrycode.trim()
            };
            if !name.is_empty() && !code.is_empty() {
                map.insert(name.to_lowercase(), code.to_uppercase());
            }
        }
        *self.country_codes.lock() = map.clone();
        map
    }

    pub fn search_stations(
        &self,
        query: &str,
        page: u32,
        limit: u32,
        cancelled: &dyn Fn() -> bool,
    ) -> anyhow::Result<RadioPage> {
        let limit = limit.clamp(1, 50);
        let page = page.max(1);
        let offset = (page - 1) * limit;
        let query = query.trim();

        let mut params = vec![
            ("hidebroken", "true".to_string()),
            ("order", "clickcount".to_string()),
            ("reverse", "true".to_string()),
            ("limit", (limit + 1).to_string()),
            ("offset", offset.to_string()),
        ];

        if let Some(tag) = query.strip_prefix("tag:") {
            params.push(("tag", tag.trim().to_string()));
        } else if let Some(country) = query.strip_prefix("country:") {
            let name = country.trim();
            let codes = self.ensure_country_codes(cancelled);
            if let Some(code) = codes.get(&name.to_lowercase()) {
                params.push(("countrycode", code.clone()));
            } else {
                params.push(("country", name.to_string()));
                params.push(("country_exact", "true".to_string()));
            }
        } else if !query.is_empty() {
            params.push(("name", query.to_string()));
        }

        let raw: Vec<RawStation> = self.api_get_json("json/stations/search", &params, cancelled)?;
        let has_more = raw.len() > limit as usize;
        let stations: Vec<RadioStation> = raw
            .into_iter()
            .take(limit as usize)
            .map(RadioStation::from)
            .filter(|s| !station_routes(s).is_empty())
            .collect();
        let total = offset as usize + stations.len() + usize::from(has_more);
        Ok(RadioPage {
            stations,
            has_more,
            total,
        })
    }

    pub fn fetch_page_raw(
        &self,
        country_code: Option<&str>,
        offset: usize,
        limit: usize,
        cancelled: &dyn Fn() -> bool,
    ) -> anyhow::Result<Vec<RadioStation>> {
        let limit = limit.clamp(100, 2000);
        let mut params = vec![
            ("hidebroken", "true".to_string()),
            ("order", "stationuuid".to_string()),
            ("reverse", "false".to_string()),
            ("limit", limit.to_string()),
            ("offset", offset.to_string()),
        ];
        if let Some(code) = country_code {
            params.push(("countrycode", code.to_string()));
        }
        let raw: Vec<RawStation> = self.api_get_json("json/stations/search", &params, cancelled)?;
        Ok(raw.into_iter().map(RadioStation::from).collect())
    }
}

pub fn resolve_reachable_mirrors(candidates: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen_ips = HashSet::new();
    for &base in candidates {
        let host = base
            .split("://")
            .nth(1)
            .unwrap_or(base)
            .split('/')
            .next()
            .unwrap_or("")
            .trim();
        if host.is_empty() {
            continue;
        }
        let addr_str = if host.contains(':') {
            host.to_string()
        } else {
            format!("{host}:443")
        };
        if let Ok(addrs) = addr_str.to_socket_addrs() {
            if let Some(ip) = addrs.map(|addr| addr.ip()).find(|ip| !ip.is_unspecified()) {
                if seen_ips.insert(ip) {
                    out.push(base.trim_end_matches('/').to_string());
                }
            }
        }
    }
    if out.is_empty() {
        candidates
            .first()
            .map(|s| vec![s.trim_end_matches('/').to_string()])
            .unwrap_or_default()
    } else {
        out
    }
}

fn read_bounded(
    mut resp: reqwest::blocking::Response,
    limit: usize,
    cancelled: &dyn Fn() -> bool,
) -> anyhow::Result<Vec<u8>> {
    use std::io::Read;
    let mut buf = Vec::new();
    let mut chunk = [0; 16 * 1024];
    loop {
        // A blocking read cannot be interrupted by a generation change. Check
        // again on return, before retaining bytes, parsing or promoting a mirror.
        let read = resp.read(&mut chunk);
        anyhow::ensure!(!cancelled(), "请求已取消");
        let n = read?;
        if n == 0 {
            return Ok(buf);
        }
        anyhow::ensure!(buf.len() + n <= limit, "radio-browser 响应超过大小限制");
        buf.extend_from_slice(&chunk[..n]);
    }
}

fn sleep_cancellable(duration: Duration, cancelled: &dyn Fn() -> bool) -> anyhow::Result<()> {
    let start = std::time::Instant::now();
    while start.elapsed() < duration {
        if cancelled() {
            anyhow::bail!("请求已取消");
        }
        std::thread::sleep(Duration::from_millis(50).min(duration.saturating_sub(start.elapsed())));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_search_stops_during_body_before_parsing_or_retrying() {
        use std::io::Write;
        use std::sync::atomic::{AtomicBool, Ordering};
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let api = RadioBrowserClient::new(Arc::new(RuntimeSettings::new(Default::default())));
        api.ordered_mirrors("", |_| vec![format!("http://{}", server.server_addr())]);
        let cancelled = AtomicBool::new(false);
        let request_seen = AtomicBool::new(false);
        let (tx, rx) = std::sync::mpsc::channel();
        let result = std::thread::scope(|scope| {
            let search = scope.spawn(|| {
                api.search_stations("fixture", 1, 50, &|| {
                    let current = cancelled.load(Ordering::Acquire);
                    if request_seen.load(Ordering::Acquire) {
                        let _ = tx.send(());
                    }
                    current
                })
            });
            let req = server
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
                .unwrap();
            request_seen.store(true, Ordering::Release);
            let mut response = req.into_writer();
            response
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n[")
                .unwrap();
            response.flush().unwrap();
            rx.recv_timeout(Duration::from_secs(2)).unwrap();
            cancelled.store(true, Ordering::Release);
            let _ = response.write_all(b"]").and_then(|_| response.flush());
            drop(response);
            search.join().unwrap()
        });
        assert_eq!(result.unwrap_err().to_string(), "请求已取消");
    }

    #[test]
    fn audit_proxy_switch_discards_direct_mirrors_without_local_dns() {
        let settings = Arc::new(RuntimeSettings::new(
            crate::core::settings::Settings::default(),
        ));
        let api = RadioBrowserClient::new(settings.clone());
        let (_, old) = api.ordered_mirrors("", |_| vec!["https://old.invalid".into()]);
        assert_eq!(api.ordered_mirrors("", |_| panic!("cache miss")).1, old);
        api.mirrors.lock().as_mut().unwrap().resolved -= MIRROR_TTL;
        let (_, new) = api.ordered_mirrors("", |_| vec!["https://new.invalid".into()]);
        assert_ne!(old, new);
        settings.update(|s| {
            s.proxy_enable = true;
            s.proxy_host = "127.0.0.1".into();
            s.proxy_port = "9".into();
        });
        api.client().unwrap();
        let proxy = crate::core::http::proxy_fingerprint(&settings.read()).unwrap();
        assert_eq!(
            api.ordered_mirrors(&proxy, |_| panic!("local DNS through proxy"))
                .1,
            DEFAULT_MIRRORS
        );
        assert_eq!(api.ordered_mirrors("", |_| old.clone()).1, old);
    }

    #[test]
    fn converts_raw_station_and_resolves_domestic_province() {
        let raw = RawStation {
            stationuuid: "abc-123".into(),
            name: "四川交通广播".into(),
            url: "http://example.com/live.m3u8".into(),
            url_resolved: String::new(),
            country: "China".into(),
            countrycode: "CN".into(),
            state: String::new(),
            language: "chinese".into(),
            codec: "AAC".into(),
            bitrate: 128,
            favicon: String::new(),
            tags: "traffic,news".into(),
            clickcount: 42,
        };
        let station = RadioStation::from(raw);
        assert!(station.is_domestic);
        assert_eq!(station.province, "四川");
        assert_eq!(station.primary_url(), "http://example.com/live.m3u8");
    }
}
