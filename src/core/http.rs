//! Shared blocking HTTP client.
//!
//! Bare `reqwest::blocking::get` has no connect/total timeout and ignores the
//! proxy setting, which let a stalled server occupy a worker indefinitely and
//! made "HTTP 代理" apply to only a subset of the network paths. Every
//! blocking request in the app goes through [`get`] instead.

use crate::core::settings::Settings;
use reqwest::blocking::{Client, ClientBuilder, Response};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

struct Cache {
    key: String,
    client: Client,
}

static CACHE: OnceLock<Mutex<Vec<Cache>>> = OnceLock::new();

fn proxy_fingerprint(settings: &Settings) -> String {
    if settings.proxy_enable && !settings.proxy_host.is_empty() {
        let port = if settings.proxy_port.is_empty() {
            "80"
        } else {
            &settings.proxy_port
        };
        format!("{}:{}", settings.proxy_host, port)
    } else {
        String::new()
    }
}

/// Reading the settings file on every request would add needless IO to hot
/// paths (search, covers). Poll at most once per second instead.
fn current_fingerprint() -> String {
    static FP_CACHE: OnceLock<Mutex<(Option<Instant>, String)>> = OnceLock::new();
    let cache = FP_CACHE.get_or_init(|| Mutex::new((None, String::new())));
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if guard.0.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
        return guard.1.clone();
    }
    let fingerprint = proxy_fingerprint(&Settings::load());
    *guard = (Some(Instant::now()), fingerprint.clone());
    fingerprint
}

fn build_client(ua: &str, timeout: Duration, fingerprint: &str) -> Client {
    let mut builder = ClientBuilder::new()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(timeout)
        .user_agent(ua)
        .pool_max_idle_per_host(4);
    if !fingerprint.is_empty() {
        if let Ok(proxy) = reqwest::Proxy::all(format!("http://{fingerprint}")) {
            builder = builder.proxy(proxy);
        }
    }
    builder.build().unwrap_or_else(|_| Client::new())
}

/// Shared client keyed by (user agent, timeout, proxy). A proxy change takes
/// effect without a restart, and platform-specific UAs stay intact.
pub fn client_with(ua: &'static str, timeout: Duration) -> Client {
    let fingerprint = current_fingerprint();
    let key = format!("{ua}|{}|{fingerprint}", timeout.as_secs());
    let cache = CACHE.get_or_init(|| Mutex::new(Vec::new()));
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(found) = guard.iter().find(|c| c.key == key) {
        return found.client.clone();
    }
    let client = build_client(ua, timeout, &fingerprint);
    guard.push(Cache {
        key,
        client: client.clone(),
    });
    client
}

pub fn client() -> Client {
    client_with("lx-music-gtk/0.1", REQUEST_TIMEOUT)
}

pub fn get(url: &str) -> Result<Response, String> {
    client().get(url).send().map_err(|e| e.to_string())
}
