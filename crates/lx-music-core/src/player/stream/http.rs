//! Drive cancellable HTTP futures from the bounded network workers. A retired
//! route must release its permit even if the peer never sends another byte.
use super::{CANCEL_POLL, START_TIMEOUT, STREAM_READ_TIMEOUT};
use once_cell::sync::Lazy;
use std::{
    future::Future,
    io::{self, Read},
    time::{Duration, Instant},
};
use tokio::runtime::{Builder, Runtime};

static IO: Lazy<io::Result<Runtime>> = Lazy::new(|| {
    Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("lx-live-io")
        .enable_all()
        .build()
});

type Cancel<'a> = &'a (dyn Fn() -> bool + Sync);

fn wait<T>(
    cancelled: Cancel<'_>,
    timeout: Duration,
    future: impl Future<Output = reqwest::Result<T>>,
) -> io::Result<T> {
    let rt = IO.as_ref().map_err(|e| io::Error::other(e.to_string()))?;
    rt.block_on(async {
        let deadline = Instant::now() + timeout;
        tokio::pin!(future);
        while !cancelled() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            // Keep polling the same operation, never restart a request or read.
            if let Ok(result) = tokio::time::timeout(remaining.min(CANCEL_POLL), &mut future).await
            {
                return result.map_err(|e| io::Error::other(e.without_url()));
            }
        }
        Err(io::ErrorKind::ConnectionAborted.into())
    })
}

pub(super) struct StreamResponse<'a> {
    inner: reqwest::Response,
    pending: bytes::Bytes,
    cancelled: Cancel<'a>,
    read_timeout: Duration,
}

impl std::ops::Deref for StreamResponse<'_> {
    type Target = reqwest::Response;
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl StreamResponse<'_> {
    pub(super) fn require_whole(&self) -> Result<(), String> {
        if self.status() != reqwest::StatusCode::OK
            || self.headers().contains_key(reqwest::header::CONTENT_RANGE)
        {
            return Err("HLS 未请求范围却收到非完整响应".into());
        }
        Ok(())
    }
}

impl Read for StreamResponse<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        while self.pending.is_empty() {
            let Some(chunk) = wait(self.cancelled, self.read_timeout, self.inner.chunk())? else {
                return Ok(0);
            };
            self.pending = chunk;
            self.read_timeout = STREAM_READ_TIMEOUT;
        }
        let n = out.len().min(self.pending.len());
        out[..n].copy_from_slice(&self.pending.split_to(n));
        Ok(n)
    }
}

pub(super) fn send_stream_request<'a>(
    initial_url: &str,
    cancelled: Cancel<'a>,
    mut build: impl FnMut(&str) -> reqwest::RequestBuilder,
) -> Result<StreamResponse<'a>, String> {
    let mut url = initial_url.to_owned();
    let deadline = Instant::now() + START_TIMEOUT;
    for _ in 0..=10 {
        let response = wait(
            cancelled,
            deadline.saturating_duration_since(Instant::now()),
            async { build(&url).send().await?.error_for_status() },
        )
        .map_err(|e| format!("连接电台失败: {e}"))?;
        if cancelled() {
            return Err("播放已取消".into());
        }
        if !response.status().is_redirection() {
            return Ok(StreamResponse {
                inner: response,
                pending: bytes::Bytes::new(),
                cancelled,
                read_timeout: START_TIMEOUT,
            });
        }
        let location = response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .ok_or_else(|| "电台重定向缺少目标地址".to_string())?;
        let mut next = response
            .url()
            .join(location)
            .map_err(|_| "电台重定向地址无效".to_string())?;
        if matches!(next.scheme(), "icy" | "icyx") {
            // Url cannot switch from a non-special scheme to HTTP in place.
            if next.host().is_none() {
                return Err("电台重定向地址无效".into());
            }
            next = reqwest::Url::parse(&format!("http{}", &next.as_str()[next.scheme().len()..]))
                .map_err(|_| "电台重定向地址无效")?;
        }
        if !matches!(next.scheme(), "http" | "https") {
            return Err("电台重定向到不支持的协议".into());
        }
        url = next.to_string();
    }
    Err("电台重定向次数过多".into())
}
