//! Embedded QuickJS runtime that executes lx-music desktop custom source scripts.
//!
//! The script sees the same `lx` host object the desktop app exposes from its
//! user-api renderer preload, so unmodified `.js` sources can run here.

use anyhow::{anyhow, bail, Result};
use crossbeam_channel::{bounded, unbounded as channel, Receiver, Sender, TryRecvError};
use rquickjs::context::EvalOptions;
use rquickjs::{Context, Ctx, Function, Object, Runtime, TypedArray};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use reqwest::blocking::{Client, ClientBuilder};

const BOOTSTRAP: &str = include_str!("bootstrap.js");
const INIT_TIMEOUT: Duration = Duration::from_secs(20);
pub(super) const MAX_SCRIPT_BYTES: usize = 2 * 1024 * 1024;
const DEFAULT_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36";
const MAX_LOGS: usize = 80;
/// Ceiling for the script heap. Desktop user-api scripts stay well under this;
/// a high ceiling just lets QuickJS defer collection and hold a large heap.
const JS_MEMORY_LIMIT: usize = 12 * 1024 * 1024;
const JS_GC_THRESHOLD: usize = 2 * 1024 * 1024;
/// Yield only when a script exhausts the promise-job budget.
const BUSY_TICK: Duration = Duration::from_millis(4);
/// Collect the script heap after this long without work.
const IDLE_GC_AFTER: Duration = Duration::from_secs(2);
/// User API responses are copied between the HTTP worker, QuickJS and JSON
/// strings. Keep a malformed/custom endpoint from multiplying a huge body in
/// the process heap. Normal search, lyric and URL responses are far smaller.
const MAX_HTTP_RESPONSE_BYTES: u64 = 2 * 1024 * 1024;
/// Limit how many script HTTP workers can run at once on low-memory machines.
const MAX_HTTP_INFLIGHT: usize = 2;
const MAX_REQUESTS: usize = 32;

/// Header comment metadata (`@name`, `@version`, ...) of a user script.
#[derive(Debug, Clone, Default)]
pub struct ScriptMeta {
    pub name: String,
    pub description: String,
    pub version: String,
    pub author: String,
    pub homepage: String,
}

impl ScriptMeta {
    pub fn parse(script: &str) -> Self {
        let mut meta = Self::default();
        for line in script.lines().take(60) {
            let line = line.trim().trim_start_matches('*').trim();
            let Some(rest) = line.strip_prefix('@') else {
                continue;
            };
            let mut parts = rest.splitn(2, char::is_whitespace);
            let key = parts.next().unwrap_or("").to_ascii_lowercase();
            let value = parts.next().unwrap_or("").trim().to_string();
            match key.as_str() {
                "name" => meta.name = value,
                "description" => meta.description = value,
                "version" => meta.version = value,
                "author" => meta.author = value,
                "homepage" => meta.homepage = value,
                _ => {}
            }
        }
        meta
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SourceCaps {
    /// Display name from the script `sources` map (may be empty).
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub actions: Vec<String>,
    #[serde(default)]
    pub qualitys: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct InitInfo {
    pub sources: HashMap<String, SourceCaps>,
    /// Optional `(message, url)` from script `updateAlert`.
    pub update_alert: Option<(String, Option<String>)>,
}

impl InitInfo {
    pub fn supports(&self, source: &str, action: &str) -> bool {
        self.sources
            .get(source)
            .is_some_and(|caps| caps.actions.iter().any(|a| a == action))
    }
}

#[derive(Debug, Clone, Default)]
pub struct HttpConfig {
    pub proxy: Option<String>,
    pub user_agent: Option<String>,
}

enum Cmd {
    Request {
        source: String,
        action: String,
        info: String,
        deadline: Instant,
        reply: Sender<std::result::Result<Value, String>>,
    },
    Stop,
}

struct HttpDone {
    id: String,
    err: Option<String>,
    status: u16,
    status_text: String,
    headers: String,
    body: Vec<u8>,
}

struct Host {
    // Senders are `Send` but not `Sync`, and this is shared across request threads.
    http_tx: Mutex<Sender<HttpDone>>,
    aborted: Mutex<HashSet<String>>,
    http_inflight: AtomicUsize,
    logs: Arc<Mutex<Vec<String>>>,
    plain: Client,
    follow: Client,
}

/// Handle to a running script. Dropping it stops the worker thread.
pub struct JsEngine {
    cmd: Mutex<Sender<Cmd>>,
    logs: Arc<Mutex<Vec<String>>>,
    init: InitInfo,
    cancelled: Arc<AtomicBool>,
}

impl JsEngine {
    /// Convenience wrapper used by unit tests; production paths pass [`ScriptMeta`].
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn start(script: &str, cfg: HttpConfig) -> Result<Self> {
        let meta = ScriptMeta::parse(script);
        Self::start_with_meta(script, &meta, cfg)
    }

    pub fn start_with_meta(script: &str, meta: &ScriptMeta, cfg: HttpConfig) -> Result<Self> {
        if script.len() > MAX_SCRIPT_BYTES {
            bail!("脚本超过 2 MiB 限制");
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancelled_thread = cancelled.clone();
        let (cmd_tx, cmd_rx) = bounded(MAX_REQUESTS);
        let (init_tx, init_rx) = channel();
        let logs = Arc::new(Mutex::new(Vec::new()));
        let script = script.to_string();
        let meta = meta.clone();
        let logs_thread = logs.clone();
        thread::Builder::new()
            .name("lx-user-api".into())
            .stack_size(crate::core::mem::JS_THREAD_STACK)
            .spawn(move || {
                let result = run(
                    script,
                    meta,
                    cfg,
                    logs_thread,
                    &init_tx,
                    cmd_rx,
                    cancelled_thread,
                );
                if let Err(e) = result {
                    let _ = init_tx.send(Err(e.to_string()));
                }
            })?;

        match init_rx.recv_timeout(INIT_TIMEOUT) {
            Ok(Ok(init)) => Ok(Self {
                cmd: Mutex::new(cmd_tx),
                logs,
                init,
                cancelled,
            }),
            Ok(Err(e)) => Err(anyhow!(e)),
            Err(_) => {
                cancelled.store(true, Ordering::Relaxed);
                let _ = cmd_tx.try_send(Cmd::Stop);
                bail!("脚本初始化超时（未发送 inited 事件）")
            }
        }
    }

    pub fn init(&self) -> &InitInfo {
        &self.init
    }

    pub fn logs(&self) -> Vec<String> {
        self.logs.lock().clone()
    }

    pub fn request(
        &self,
        source: &str,
        action: &str,
        info: &Value,
        timeout: Duration,
    ) -> Result<Value> {
        let (reply, rx) = channel();
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or_else(|| anyhow!("请求超时时间过长"))?;
        self.cmd
            .lock()
            .try_send(Cmd::Request {
                source: source.to_string(),
                action: action.to_string(),
                info: info.to_string(),
                deadline,
                reply,
            })
            .map_err(|error| match error {
                crossbeam_channel::TrySendError::Full(_) => anyhow!("自定义源请求过多，请稍后重试"),
                crossbeam_channel::TrySendError::Disconnected(_) => {
                    anyhow!("自定义源脚本已停止运行")
                }
            })?;
        match rx.recv_timeout(timeout + Duration::from_secs(3)) {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(e)) => Err(anyhow!(e)),
            Err(_) => bail!("自定义源脚本响应超时"),
        }
    }
}

impl Drop for JsEngine {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
        let _ = self.cmd.lock().try_send(Cmd::Stop);
    }
}

fn build_client(cfg: &HttpConfig, follow: bool) -> Result<Client> {
    let mut builder = ClientBuilder::new()
        .user_agent(cfg.user_agent.clone().unwrap_or_else(|| DEFAULT_UA.into()))
        .connect_timeout(Duration::from_secs(8))
        .redirect(if follow {
            reqwest::redirect::Policy::limited(5)
        } else {
            reqwest::redirect::Policy::none()
        });
    if let Some(proxy) = cfg.proxy.as_deref().filter(|p| !p.is_empty()) {
        builder = builder.proxy(reqwest::Proxy::all(proxy)?);
    } else {
        builder = builder.no_proxy();
    }
    Ok(builder.build()?)
}

fn run(
    script: String,
    meta: ScriptMeta,
    cfg: HttpConfig,
    logs: Arc<Mutex<Vec<String>>>,
    init_tx: &Sender<std::result::Result<InitInfo, String>>,
    cmd_rx: Receiver<Cmd>,
    cancelled: Arc<AtomicBool>,
) -> Result<()> {
    let (http_tx, http_rx) = channel::<HttpDone>();
    let host = Arc::new(Host {
        http_tx: Mutex::new(http_tx),
        aborted: Mutex::new(HashSet::new()),
        http_inflight: AtomicUsize::new(0),
        logs,
        plain: build_client(&cfg, false)?,
        follow: build_client(&cfg, true)?,
    });

    let runtime = Runtime::new().map_err(|e| anyhow!("创建 JS 运行时失败: {e}"))?;
    runtime.set_memory_limit(JS_MEMORY_LIMIT);
    runtime.set_gc_threshold(JS_GC_THRESHOLD);
    runtime.set_max_stack_size(512 * 1024);
    let origin = Instant::now();
    let execution_deadline = Arc::new(AtomicU64::new(INIT_TIMEOUT.as_millis() as u64));
    let deadline_interrupt = execution_deadline.clone();
    let cancelled_interrupt = cancelled.clone();
    runtime.set_interrupt_handler(Some(Box::new(move || {
        cancelled_interrupt.load(Ordering::Relaxed)
            || origin.elapsed().as_millis() as u64 >= deadline_interrupt.load(Ordering::Relaxed)
    })));
    let ctx = Context::full(&runtime).map_err(|e| anyhow!("创建 JS 上下文失败: {e}"))?;

    let script_info = json!({
        "name": meta.name,
        "description": meta.description,
        "version": meta.version,
        "author": meta.author,
        "homepage": meta.homepage,
        "rawScript": script,
    })
    .to_string();

    ctx.with(|ctx| -> Result<()> {
        install_host(&ctx, &host)?;
        eval(&ctx, BOOTSTRAP, "lx-bootstrap.js")?;
        lx_fn(&ctx, "setScriptInfo")?
            .call::<_, ()>((script_info,))
            .map_err(|e| js_err(&ctx, e))?;
        Ok(())
    })?;

    if let Err(e) = ctx.with(|ctx| eval(&ctx, &script, "user-api.js")) {
        return Err(anyhow!("脚本执行出错: {e}"));
    }
    drop(script);

    // Scripts may perform async work before sending `inited`, so keep the loop
    // running while we wait for the handshake.
    let deadline = Instant::now() + INIT_TIMEOUT - Duration::from_secs(2);
    let mut init = None;
    while Instant::now() < deadline {
        pump(&ctx, &http_rx, &host)?;
        let state = ctx.with(|ctx| read_state(&ctx))?;
        if let Some(err) = state.error {
            bail!("脚本初始化失败: {err}");
        }
        if let Some(info) = state.init {
            if !info.status {
                bail!("脚本报告初始化失败");
            }
            if !state.has_handler {
                bail!("脚本未注册 request 事件");
            }
            init = Some(InitInfo {
                sources: info.sources,
                update_alert: state.update_alert,
            });
            break;
        }
        thread::sleep(Duration::from_millis(4));
    }
    let Some(init) = init else {
        bail!("脚本初始化超时（未发送 inited 事件）");
    };
    if init_tx.send(Ok(init)).is_err() {
        return Ok(());
    }

    let mut pending: Vec<Pending> = Vec::new();
    let mut seq: u64 = 0;
    let mut last_active = Instant::now();
    let mut gc_due = false;
    loop {
        if cancelled.load(Ordering::Relaxed) {
            return Ok(());
        }
        execution_deadline.store(
            origin.elapsed().as_millis() as u64 + 1000,
            Ordering::Relaxed,
        );
        // A pending promise is usually waiting for HTTP or a script timer.
        // Wake on those events (or its deadline), not every four milliseconds.
        let mut queued = if !runtime.is_job_pending() {
            let timer_delay = ctx.with(|ctx| -> Result<i64> {
                lx_fn(&ctx, "nextDelay")?
                    .call(())
                    .map_err(|error| js_err(&ctx, error))
            })?;
            let timer_wait = if timer_delay < 0 {
                Duration::MAX
            } else {
                Duration::from_millis(timer_delay as u64)
            };
            let gc_wait = if gc_due && pending.is_empty() {
                IDLE_GC_AFTER.saturating_sub(last_active.elapsed())
            } else {
                Duration::MAX
            };
            let now = Instant::now();
            let request_wait = pending
                .iter()
                .map(|request| request.deadline.saturating_duration_since(now))
                .min()
                .unwrap_or(Duration::MAX);
            crossbeam_channel::select! {
                recv(cmd_rx) -> command => match command {
                    Ok(command) => Some(command),
                    Err(_) => return Ok(()),
                },
                recv(http_rx) -> done => {
                    execution_deadline.store(origin.elapsed().as_millis() as u64 + 1000, Ordering::Relaxed);
                    if let Ok(done) = done {
                        if !host.aborted.lock().remove(&done.id) {
                            if done.body.len() >= 256 * 1024 {
                                gc_due = true;
                                last_active = Instant::now().checked_sub(IDLE_GC_AFTER).unwrap_or_else(Instant::now);
                            }
                            ctx.with(|ctx| deliver_http(&ctx, done))?;
                        }
                    }
                    None
                },
                default(timer_wait.min(gc_wait).min(request_wait)) => None,
            }
        } else {
            None
        };

        // A busy producer must not starve completed promises or cancellation.
        for _ in 0..MAX_REQUESTS {
            let cmd = match queued.take() {
                Some(cmd) => cmd,
                None => match cmd_rx.try_recv() {
                    Ok(cmd) => cmd,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return Ok(()),
                },
            };
            match cmd {
                Cmd::Stop => return Ok(()),
                Cmd::Request {
                    source,
                    action,
                    info,
                    deadline,
                    reply,
                } => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        let _ = reply.send(Err("请求排队超时".into()));
                        continue;
                    }
                    if pending.len() >= MAX_REQUESTS {
                        let _ = reply.send(Err("自定义源请求过多，请稍后重试".into()));
                        continue;
                    }
                    execution_deadline.store(
                        (origin.elapsed().as_millis() + remaining.as_millis()).min(u64::MAX as u128)
                            as u64,
                        Ordering::Relaxed,
                    );
                    seq += 1;
                    let id = format!("r{seq}");
                    let dispatched = ctx.with(|ctx| -> Result<()> {
                        lx_fn(&ctx, "dispatch")?
                            .call::<_, ()>((id.clone(), source, action, info))
                            .map_err(|e| js_err(&ctx, e))
                    });
                    match dispatched {
                        Ok(()) => pending.push(Pending {
                            id,
                            reply,
                            deadline,
                        }),
                        Err(e) => {
                            let _ = reply.send(Err(e.to_string()));
                        }
                    }
                    last_active = Instant::now();
                    gc_due = true;
                }
            }
        }

        execution_deadline.store(
            origin.elapsed().as_millis() as u64 + 1000,
            Ordering::Relaxed,
        );
        match pump(&ctx, &http_rx, &host) {
            Ok(heavy) => {
                if heavy {
                    last_active = Instant::now()
                        .checked_sub(IDLE_GC_AFTER)
                        .unwrap_or_else(Instant::now);
                    gc_due = true;
                }
            }
            Err(e) => {
                for request in pending.drain(..) {
                    let _ = request.reply.send(Err(format!("脚本事件循环已中止: {e}")));
                }
                return Err(e);
            }
        }

        let mut idx = 0;
        while idx < pending.len() {
            let taken = ctx
                .with(|ctx| take_result(&ctx, &pending[idx].id))
                .unwrap_or(None);
            let finished = match taken {
                Some(result) => {
                    let _ = pending[idx].reply.send(result);
                    true
                }
                None if Instant::now() > pending[idx].deadline => {
                    let id = pending[idx].id.clone();
                    let _ = ctx.with(|ctx| -> Result<()> {
                        lx_fn(&ctx, "drop")?
                            .call::<_, ()>((id,))
                            .map_err(|e| js_err(&ctx, e))
                    });
                    let _ = pending[idx].reply.send(Err("请求超时".into()));
                    true
                }
                None => false,
            };
            if finished {
                pending.swap_remove(idx);
                last_active = Instant::now();
            } else {
                idx += 1;
            }
        }

        if pending.is_empty() {
            if gc_due && last_active.elapsed() >= IDLE_GC_AFTER {
                runtime.run_gc();
                crate::core::mem::trim_rss_now();
                gc_due = false;
            }
        }
        if runtime.is_job_pending() {
            thread::sleep(BUSY_TICK);
        }
    }
}

struct Pending {
    id: String,
    reply: Sender<std::result::Result<Value, String>>,
    deadline: Instant,
}

/// Delivers finished requests, fires timers and drains the promise job queue.
/// Returns true when a large HTTP body was delivered (caller should GC soon).
fn pump(ctx: &Context, http_rx: &Receiver<HttpDone>, host: &Arc<Host>) -> Result<bool> {
    let mut done_list = Vec::new();
    while let Ok(done) = http_rx.try_recv() {
        if host.aborted.lock().remove(&done.id) {
            continue;
        }
        done_list.push(done);
    }
    let mut heavy = false;
    ctx.with(|ctx| -> Result<()> {
        for done in done_list {
            if done.body.len() >= 256 * 1024 {
                heavy = true;
            }
            deliver_http(&ctx, done)?;
        }
        lx_fn(&ctx, "tick")?
            .call::<_, i32>(())
            .map(|_| ())
            .map_err(|e| js_err(&ctx, e))?;
        // Settles promises resolved by the callbacks above.
        for _ in 0..5000 {
            if !ctx.execute_pending_job() {
                break;
            }
        }
        Ok(())
    })?;
    Ok(heavy)
}

impl Host {
    fn log(&self, mut msg: String) {
        // Bound Rust-owned log storage too: the JS heap limit does not cover it.
        const MAX_LOG_BYTES: usize = 2048;
        if msg.len() > MAX_LOG_BYTES {
            let mut end = MAX_LOG_BYTES;
            while !msg.is_char_boundary(end) {
                end -= 1;
            }
            msg.truncate(end);
            msg.push('…');
        }
        let mut logs = self.logs.lock();
        if logs.len() >= MAX_LOGS {
            logs.remove(0);
        }
        logs.push(msg);
    }
}

#[derive(Debug, Deserialize)]
struct StateInit {
    #[serde(default)]
    status: bool,
    #[serde(default)]
    sources: HashMap<String, SourceCaps>,
}

#[derive(Debug, Deserialize)]
struct UpdateAlert {
    log: String,
    #[serde(default)]
    update_url: Option<String>,
}

struct State {
    init: Option<StateInit>,
    error: Option<String>,
    has_handler: bool,
    update_alert: Option<(String, Option<String>)>,
}

fn read_state(ctx: &Ctx<'_>) -> Result<State> {
    let raw: String = lx_fn(ctx, "state")?.call(()).map_err(|e| js_err(ctx, e))?;
    let value: Value = serde_json::from_str(&raw)?;
    let init = value
        .get("init")
        .filter(|v| !v.is_null())
        .map(|v| serde_json::from_value::<StateInit>(v.clone()))
        .transpose()?;
    let update_alert = value
        .get("updateAlert")
        .filter(|v| !v.is_null())
        .and_then(|v| {
            Some(UpdateAlert {
                log: v.get("log")?.as_str()?.to_string(),
                update_url: v
                    .get("updateUrl")
                    .and_then(|u| u.as_str())
                    .map(str::to_string),
            })
        })
        .map(|a| (a.log, a.update_url));
    Ok(State {
        init,
        error: value
            .get("error")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        has_handler: value
            .get("hasHandler")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        update_alert,
    })
}

fn take_result(ctx: &Ctx<'_>, id: &str) -> Result<Option<std::result::Result<Value, String>>> {
    let raw: Option<String> = lx_fn(ctx, "take")?
        .call((id.to_string(),))
        .map_err(|e| js_err(ctx, e))?;
    let Some(raw) = raw else {
        return Ok(None);
    };
    let value: Value = serde_json::from_str(&raw)?;
    if value.get("ok").and_then(Value::as_bool).unwrap_or(false) {
        Ok(Some(Ok(value.get("value").cloned().unwrap_or(Value::Null))))
    } else {
        Ok(Some(Err(value
            .get("err")
            .and_then(|v| v.as_str())
            .unwrap_or("脚本返回错误")
            .to_string())))
    }
}

fn deliver_http(ctx: &Ctx<'_>, done: HttpDone) -> Result<()> {
    let func = lx_fn(ctx, "httpDone")?;
    let bytes = TypedArray::<u8>::new(ctx.clone(), done.body).map_err(|e| js_err(ctx, e))?;
    func.call::<_, ()>((
        done.id,
        done.err,
        done.status,
        done.status_text,
        done.headers,
        bytes,
    ))
    .map_err(|e| js_err(ctx, e))
}

fn lx_fn<'js>(ctx: &Ctx<'js>, name: &str) -> Result<Function<'js>> {
    let lx: Object = ctx.globals().get("__lx").map_err(|e| js_err(ctx, e))?;
    lx.get(name).map_err(|e| js_err(ctx, e))
}

/// Scripts are written for a browser renderer, so they must not run in strict mode.
#[allow(clippy::field_reassign_with_default)]
fn eval(ctx: &Ctx<'_>, code: &str, filename: &str) -> Result<()> {
    let mut options = EvalOptions::default();
    options.global = true;
    options.strict = false;
    options.filename = Some(filename.to_string());
    ctx.eval_with_options::<(), _>(code, options)
        .map_err(|e| js_err(ctx, e))
}

fn js_err(ctx: &Ctx<'_>, err: rquickjs::Error) -> anyhow::Error {
    if err.is_exception() {
        let value = ctx.catch();
        if let Some(ex) = value.as_exception() {
            let msg = ex.message().unwrap_or_else(|| "unknown error".into());
            return match ex.stack() {
                Some(stack) if !stack.is_empty() => anyhow!("{msg}\n{stack}"),
                _ => anyhow!("{msg}"),
            };
        }
        return anyhow!("{}", value_to_string(&value));
    }
    anyhow!(err.to_string())
}

fn value_to_string(value: &rquickjs::Value<'_>) -> String {
    value
        .as_string()
        .and_then(|s| s.to_string().ok())
        .unwrap_or_else(|| format!("{:?}", value.type_of()))
}

fn install_host(ctx: &Ctx<'_>, host: &Arc<Host>) -> Result<()> {
    let globals = ctx.globals();

    let log_host = host.clone();
    globals
        .set(
            "__host_log",
            Function::new(ctx.clone(), move |level: String, msg: String| {
                log_host.log(format!("[{level}] {msg}"));
            })
            .map_err(|e| js_err(ctx, e))?,
        )
        .map_err(|e| js_err(ctx, e))?;

    let http_host = host.clone();
    globals
        .set(
            "__host_http",
            Function::new(ctx.clone(), move |id: String, spec: String| {
                spawn_http(&http_host, id, spec);
            })
            .map_err(|e| js_err(ctx, e))?,
        )
        .map_err(|e| js_err(ctx, e))?;

    let abort_host = host.clone();
    globals
        .set(
            "__host_http_abort",
            Function::new(ctx.clone(), move |id: String| {
                abort_host.aborted.lock().insert(id);
            })
            .map_err(|e| js_err(ctx, e))?,
        )
        .map_err(|e| js_err(ctx, e))?;

    globals
        .set(
            "__host_hash",
            Function::new(ctx.clone(), |algo: String, data: String| {
                host_result(crate::source::js_crypto::hash(&algo, &data))
            })
            .map_err(|e| js_err(ctx, e))?,
        )
        .map_err(|e| js_err(ctx, e))?;

    globals
        .set(
            "__host_aes_encrypt",
            Function::new(
                ctx.clone(),
                |data: String, mode: String, key: String, iv: String| {
                    host_result(crate::source::js_crypto::aes_encrypt(
                        &data, &mode, &key, &iv,
                    ))
                },
            )
            .map_err(|e| js_err(ctx, e))?,
        )
        .map_err(|e| js_err(ctx, e))?;

    globals
        .set(
            "__host_rsa_encrypt",
            Function::new(ctx.clone(), |data: String, key: String| {
                host_result(crate::source::js_crypto::rsa_encrypt(&data, &key))
            })
            .map_err(|e| js_err(ctx, e))?,
        )
        .map_err(|e| js_err(ctx, e))?;

    globals
        .set(
            "__host_random_bytes",
            Function::new(ctx.clone(), |size: i64| {
                host_result(crate::source::js_crypto::random_bytes(size))
            })
            .map_err(|e| js_err(ctx, e))?,
        )
        .map_err(|e| js_err(ctx, e))?;

    globals
        .set(
            "__host_zlib",
            Function::new(ctx.clone(), |op: String, data: String| {
                host_result(crate::source::js_crypto::zlib(&op, &data))
            })
            .map_err(|e| js_err(ctx, e))?,
        )
        .map_err(|e| js_err(ctx, e))?;

    Ok(())
}

fn host_result(result: Result<String>) -> String {
    match result {
        Ok(data) => json!({ "ok": true, "data": data }).to_string(),
        Err(e) => json!({ "ok": false, "err": e.to_string() }).to_string(),
    }
}

#[derive(Debug, Deserialize)]
struct HttpSpec {
    url: String,
    #[serde(default)]
    method: String,
    #[serde(default)]
    headers: HashMap<String, String>,
    #[serde(default)]
    timeout: u64,
    #[serde(default)]
    follow: u32,
    #[serde(default)]
    body: Option<String>,
    #[serde(default, rename = "bodyIsBase64")]
    body_is_base64: bool,
}

fn spawn_http(host: &Arc<Host>, id: String, spec_json: String) {
    let inflight = host.http_inflight.fetch_add(1, Ordering::Relaxed) + 1;
    if inflight > MAX_HTTP_INFLIGHT {
        host.http_inflight.fetch_sub(1, Ordering::Relaxed);
        let _ = host.http_tx.lock().send(HttpDone {
            id,
            err: Some(format!(
                "自定义源并发请求过多（最多 {MAX_HTTP_INFLIGHT} 个）"
            )),
            status: 0,
            status_text: String::new(),
            headers: "{}".into(),
            body: Vec::new(),
        });
        return;
    }

    let worker_host = host.clone();
    let worker_id = id.clone();
    let spawned = thread::Builder::new()
        .name("lx-user-api-http".into())
        .stack_size(crate::core::mem::WORKER_STACK)
        .spawn(move || {
            let done = match serde_json::from_str::<HttpSpec>(&spec_json) {
                Ok(spec) => execute_http(&worker_host, &worker_id, spec),
                Err(e) => HttpDone {
                    id: worker_id.clone(),
                    err: Some(format!("bad request spec: {e}")),
                    status: 0,
                    status_text: String::new(),
                    headers: "{}".into(),
                    body: Vec::new(),
                },
            };
            worker_host.http_inflight.fetch_sub(1, Ordering::Relaxed);
            let done_tx = worker_host.http_tx.lock().clone();
            let _ = done_tx.send(done);
        });
    if let Err(e) = spawned {
        host.http_inflight.fetch_sub(1, Ordering::Relaxed);
        let _ = host.http_tx.lock().send(HttpDone {
            id,
            err: Some(format!("spawn request thread failed: {e}")),
            status: 0,
            status_text: String::new(),
            headers: "{}".into(),
            body: Vec::new(),
        });
    }
}

fn execute_http(host: &Arc<Host>, id: &str, spec: HttpSpec) -> HttpDone {
    let fail = |err: String| HttpDone {
        id: id.to_string(),
        err: Some(err),
        status: 0,
        status_text: String::new(),
        headers: "{}".into(),
        body: Vec::new(),
    };

    let method = match reqwest::Method::from_bytes(spec.method.as_bytes()) {
        Ok(m) => m,
        Err(_) => reqwest::Method::GET,
    };
    let client = if spec.follow > 0 {
        &host.follow
    } else {
        &host.plain
    };
    let timeout = Duration::from_millis(spec.timeout.clamp(1_000, 60_000));
    let mut req = client.request(method, &spec.url).timeout(timeout);
    for (k, v) in &spec.headers {
        req = req.header(k, v);
    }
    if let Some(body) = spec.body {
        let bytes = if spec.body_is_base64 {
            match base64_decode(&body) {
                Ok(b) => b,
                Err(e) => return fail(e.to_string()),
            }
        } else {
            body.into_bytes()
        };
        req = req.body(bytes);
    }

    match req.send() {
        Ok(resp) => {
            let status = resp.status();
            if resp
                .content_length()
                .is_some_and(|size| size > MAX_HTTP_RESPONSE_BYTES)
            {
                return fail(format!(
                    "自定义源响应过大（超过 {} MB）",
                    MAX_HTTP_RESPONSE_BYTES / 1024 / 1024
                ));
            }
            let mut headers = serde_json::Map::new();
            for (name, value) in resp.headers() {
                let key = name.as_str().to_ascii_lowercase();
                let text = value.to_str().unwrap_or_default().to_string();
                match headers.remove(&key) {
                    Some(Value::Array(mut arr)) => {
                        arr.push(Value::String(text));
                        headers.insert(key, Value::Array(arr));
                    }
                    Some(prev) => {
                        headers.insert(key, Value::Array(vec![prev, Value::String(text)]));
                    }
                    None => {
                        headers.insert(key, Value::String(text));
                    }
                }
            }
            let mut body = Vec::new();
            let mut limited = resp.take(MAX_HTTP_RESPONSE_BYTES + 1);
            if let Err(e) = limited.read_to_end(&mut body) {
                return fail(e.to_string());
            }
            if body.len() as u64 > MAX_HTTP_RESPONSE_BYTES {
                return fail(format!(
                    "自定义源响应过大（超过 {} MB）",
                    MAX_HTTP_RESPONSE_BYTES / 1024 / 1024
                ));
            }
            HttpDone {
                id: id.to_string(),
                err: None,
                status: status.as_u16(),
                status_text: status.canonical_reason().unwrap_or("").to_string(),
                headers: Value::Object(headers).to_string(),
                body,
            }
        }
        Err(e) => fail(e.to_string()),
    }
}

fn base64_decode(text: &str) -> Result<Vec<u8>> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD
        .decode(text.trim())
        .map_err(|e| anyhow!("base64 解码失败: {e}"))
}

#[cfg(test)]
mod request_tests {
    use super::*;

    #[test]
    fn sleeping_event_loop_wakes_for_http_timers_and_commands() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.server_addr());
        let worker = thread::spawn(move || {
            let request = server
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
                .unwrap();
            thread::sleep(Duration::from_millis(60));
            request
                .respond(tiny_http::Response::from_string("ready"))
                .unwrap();
        });
        let engine = JsEngine::start(&format!(r#"
            lx.on(lx.EVENT_NAMES.request, ({{action}}) => {{
                if (action === 'timer') return new Promise(resolve => setTimeout(() => resolve('timer'), 30));
                if (action === 'http') return new Promise((resolve, reject) => lx.request({}, {{}}, (error, response) => error ? reject(error) : resolve(response.body)));
                return 'command';
            }});
            lx.send(lx.EVENT_NAMES.inited, {{status:true, sources:{{}}}});
        "#, serde_json::to_string(&url).unwrap()), HttpConfig::default()).unwrap();
        for action in ["http", "timer", "command"] {
            let expected = if action == "http" { "ready" } else { action };
            assert_eq!(
                engine
                    .request("kw", action, &json!({}), Duration::from_secs(3))
                    .unwrap(),
                json!(expected)
            );
        }
        worker.join().unwrap();
    }

    #[test]
    fn pending_promise_deadline_does_not_need_polling_or_block_later_commands() {
        let engine = JsEngine::start(r#"
            lx.on(lx.EVENT_NAMES.request, ({action}) => action === 'never' ? new Promise(() => {}) : 42);
            lx.send(lx.EVENT_NAMES.inited, {status:true, sources:{}});
        "#, HttpConfig::default()).unwrap();
        let start = Instant::now();
        let error = engine
            .request("kw", "never", &json!({}), Duration::from_millis(50))
            .unwrap_err();
        assert!(error.to_string().contains("超时"));
        assert!(start.elapsed() < Duration::from_secs(2));
        assert_eq!(
            engine
                .request("kw", "next", &json!({}), Duration::from_secs(2))
                .unwrap(),
            json!(42)
        );
    }

    #[test]
    fn full_request_queue_returns_an_error_without_blocking() {
        let (cmd, _receiver) = bounded(1);
        cmd.send(Cmd::Stop).unwrap();
        let engine = JsEngine {
            cmd: Mutex::new(cmd),
            logs: Arc::new(Mutex::new(Vec::new())),
            init: InitInfo::default(),
            cancelled: Arc::new(AtomicBool::new(false)),
        };
        let result = engine.request("kw", "musicUrl", &json!({}), Duration::from_secs(1));
        assert!(result.unwrap_err().to_string().contains("请求过多"));
        // Drop must also remain nonblocking while the command queue is full.
        drop(engine);
    }

    #[test]
    fn expired_queued_request_is_never_dispatched_to_script() {
        let engine = Arc::new(
            JsEngine::start(
                r#"
            let calls = 0;
            lx.on(lx.EVENT_NAMES.request, () => ++calls);
            lx.send(lx.EVENT_NAMES.inited, {status: true, sources: {
                kw: {type: 'music', actions: ['musicUrl'], qualitys: ['128k']}
            }});
        "#,
                HttpConfig::default(),
            )
            .unwrap(),
        );
        // Expire before enqueue so the test does not depend on OS scheduling.
        // Dispatching this command would increment the script's counter.
        let expired = engine.request("kw", "musicUrl", &json!({}), Duration::ZERO);
        assert!(expired.unwrap_err().to_string().contains("超时"));
        assert_eq!(
            engine
                .request("kw", "musicUrl", &json!({}), Duration::from_secs(2))
                .unwrap(),
            json!(1)
        );
    }
}
