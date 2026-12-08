//! Radio Browser HTTP client with IPv4 forcing, mirror IP deduplication, and retries.

use super::classifier::{is_domestic_station, resolve_domestic_province};
use super::models::{RadioPage, RadioStation};
use crate::core::runtime_settings::RuntimeSettings;
use parking_lot::Mutex;
use reqwest::blocking::{Client, ClientBuilder};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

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

pub struct RadioBrowserClient {
    settings: Arc<RuntimeSettings>,
    client_cache: Mutex<Option<(String, Client)>>,
    mirrors: Mutex<Option<Vec<String>>>,
    preferred_base: Mutex<Option<String>>,
    country_codes: Mutex<HashMap<String, String>>,
}

impl RadioBrowserClient {
    pub fn new(settings: Arc<RuntimeSettings>) -> Self {
        Self {
            settings,
            client_cache: Mutex::new(None),
            mirrors: Mutex::new(None),
            preferred_base: Mutex::new(None),
            country_codes: Mutex::new(HashMap::new()),
        }
    }

    pub fn client(&self) -> anyhow::Result<Client> {
        let proxy = crate::core::http::proxy_fingerprint(&self.settings.read())?;

        let mut guard = self.client_cache.lock();
        if let Some((key, cached)) = guard.as_ref() {
            if key == &proxy {
                return Ok(cached.clone());
            }
        }
        let mut builder = ClientBuilder::new()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(READ_TIMEOUT)
            .user_agent(RADIO_UA)
            .pool_max_idle_per_host(4)
            .no_proxy();
        if proxy.is_empty() {
            builder = builder.local_address(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        } else {
            builder = builder.proxy(reqwest::Proxy::all(&proxy)?);
        }
        let client = builder.build()?;
        *guard = Some((proxy, client.clone()));
        Ok(client)
    }

    fn resolve_mirrors(&self) -> Vec<String> {
        let mut guard = self.mirrors.lock();
        if let Some(cached) = guard.as_ref() {
            return cached.clone();
        }
        let resolved = resolve_reachable_mirrors(DEFAULT_MIRRORS);
        *guard = Some(resolved.clone());
        resolved
    }

    fn ordered_mirrors(&self) -> Vec<String> {
        let mut list = self.resolve_mirrors();
        if let Some(best) = self.preferred_base.lock().clone() {
            if let Some(pos) = list.iter().position(|item| item == &best) {
                list.remove(pos);
                list.insert(0, best);
            }
        }
        list
    }

    fn api_get_json<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        params: &[(&str, String)],
        cancelled: &dyn Fn() -> bool,
    ) -> anyhow::Result<T> {
        let client = self.client()?;
        let bases = self.ordered_mirrors();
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
                            let bytes = read_bounded(ok_resp, 16 * 1024 * 1024)?;
                            let parsed: T = serde_json::from_slice(&bytes)?;
                            *self.preferred_base.lock() = Some(base.clone());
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
            .filter(|s| !s.primary_url().is_empty())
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
        Ok(raw
            .into_iter()
            .map(RadioStation::from)
            .filter(|s| !s.primary_url().is_empty())
            .collect())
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
            if let Some(v4) = addrs
                .filter_map(|a| match a {
                    SocketAddr::V4(v4) => Some(*v4.ip()),
                    SocketAddr::V6(_) => None,
                })
                .next()
            {
                if seen_ips.insert(v4) {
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

fn read_bounded(resp: reqwest::blocking::Response, limit: usize) -> anyhow::Result<Vec<u8>> {
    use std::io::Read;
    let mut buf = Vec::new();
    resp.take((limit + 1) as u64).read_to_end(&mut buf)?;
    anyhow::ensure!(buf.len() <= limit, "radio-browser 响应超过大小限制");
    Ok(buf)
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
