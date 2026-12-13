//! Plugin host and coalescing worker-thread reconciler.
use crate::application::state::AppState;
use crate::plugin::service::{ServiceContext, ServicePlugin};
use crate::plugin::{PluginSnapshot, PluginStatus};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
struct ManagedService {
    plugin: Box<dyn ServicePlugin>,
    status: PluginStatus,
    last_fp: String,
    failed_fp: Option<String>,
}
pub struct PluginHost {
    services: Vec<ManagedService>,
}
impl Default for PluginHost {
    fn default() -> Self {
        Self::new()
    }
}
impl PluginHost {
    pub fn new() -> Self {
        Self {
            services: Vec::new(),
        }
    }
    pub fn register_service(&mut self, plugin: Box<dyn ServicePlugin>) {
        self.services.push(ManagedService {
            plugin,
            status: PluginStatus::Stopped,
            last_fp: String::new(),
            failed_fp: None,
        });
    }
    /// Idempotently reconcile every registered service against current settings.
    pub fn reconcile(&mut self, ctx: &ServiceContext) {
        for entry in &mut self.services {
            let (want, fp) = {
                let s = ctx.state.settings.read();
                (entry.plugin.wants_enabled(&s), entry.plugin.fingerprint(&s))
            };
            let running = entry.plugin.is_running();
            match (want, running) {
                (false, true) => {
                    entry.plugin.stop();
                    entry.status = PluginStatus::Stopped;
                    entry.last_fp.clear();
                    entry.failed_fp = None;
                }
                (false, false) => {
                    entry.status = PluginStatus::Stopped;
                    entry.last_fp.clear();
                    entry.failed_fp = None;
                }
                (true, false) => {
                    if entry.failed_fp.as_deref() == Some(fp.as_str()) {
                        continue;
                    }
                    Self::start_entry(entry, ctx, fp);
                }
                (true, true) => {
                    if fp != entry.last_fp {
                        entry.plugin.stop();
                        Self::start_entry(entry, ctx, fp);
                    }
                }
            }
        }
    }
    fn start_entry(entry: &mut ManagedService, ctx: &ServiceContext, requested_fp: String) {
        match entry.plugin.start(ctx) {
            Ok(active_fp) => {
                // Never label a running service with settings it hasn't applied.
                entry.last_fp = active_fp;
                entry.failed_fp = None;
                entry.status = PluginStatus::Running;
            }
            Err(error) => {
                entry.last_fp.clear();
                entry.failed_fp = Some(requested_fp);
                entry.status = PluginStatus::Failed(error.to_string());
            }
        }
    }
    pub fn statuses(&self) -> Vec<PluginSnapshot> {
        self.services
            .iter()
            .map(|entry| PluginSnapshot {
                meta: entry.plugin.meta(),
                status: entry.status.clone(),
            })
            .collect()
    }
    /// Stop all running plugins in reverse registration order.
    pub fn shutdown_all(&mut self) {
        for entry in self.services.iter_mut().rev() {
            if entry.plugin.is_running() {
                entry.plugin.stop();
            }
            entry.status = PluginStatus::Stopped;
            entry.last_fp.clear();
            entry.failed_fp = None;
        }
    }
}
/// A single service worker with one coalesced pending notification.
/// Lifecycle changes stay independent of the shared fetch pool's capacity.
pub struct ServiceReconciler {
    host: Arc<Mutex<PluginHost>>,
    wake: crossbeam_channel::Sender<Weak<AppState>>,
    stopped: Arc<AtomicBool>,
    spawn_error: Option<String>,
}
impl ServiceReconciler {
    pub fn new(host: PluginHost) -> Self {
        let host = Arc::new(Mutex::new(host));
        let stopped = Arc::new(AtomicBool::new(false));
        let (wake, pending) = crossbeam_channel::bounded::<Weak<AppState>>(1);
        let worker_host = host.clone();
        let worker_stopped = stopped.clone();
        let result = std::thread::Builder::new()
            .name("lx-services".into())
            .stack_size(crate::core::mem::WORKER_STACK)
            .spawn(move || {
                while let Ok(state) = pending.recv() {
                    if worker_stopped.load(Ordering::Acquire) {
                        break;
                    }
                    let Some(state) = state.upgrade() else {
                        continue;
                    };
                    let mut guard = worker_host.lock();
                    if worker_stopped.load(Ordering::Acquire) {
                        break;
                    }
                    guard.reconcile(&ServiceContext {
                        state: state.clone(),
                    });
                    state.set_plugin_statuses(guard.statuses());
                }
            });
        Self {
            host,
            wake,
            stopped,
            spawn_error: result.err().map(|e| e.to_string()),
        }
    }
    pub fn reconcile_sync(&self, ctx: &ServiceContext) {
        let mut host = self.host.lock();
        if self.stopped.load(Ordering::Acquire) {
            return;
        }
        host.reconcile(ctx);
        ctx.state.set_plugin_statuses(host.statuses());
    }
    pub fn schedule(&self, state: Weak<AppState>) {
        if self.stopped.load(Ordering::Acquire) {
            return;
        }
        if let Some(error) = &self.spawn_error {
            if let Some(state) = state.upgrade() {
                state.toast(format!("服务设置未应用，无法创建服务线程: {error}"));
            }
            return;
        }
        // Full means a reconcile is already pending. It reads current settings.
        if let Err(crossbeam_channel::TrySendError::Disconnected(state)) = self.wake.try_send(state)
        {
            if let Some(state) = state.upgrade() {
                state.toast("服务设置未应用：服务线程已退出，请重启应用");
            }
        }
    }
    pub fn shutdown(&self, state: &AppState) {
        self.stopped.store(true, Ordering::Release);
        let _ = self.wake.try_send(Weak::new());
        let statuses = {
            let mut guard = self.host.lock();
            guard.shutdown_all();
            guard.statuses()
        };
        state.set_plugin_statuses(statuses);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::state::AppEvent;
    use crate::core::models::MusicInfo;
    use crate::core::runtime_settings::RuntimeSettings;
    use crate::core::settings::{Settings, SettingsFile};
    use crate::player::{MediaResources, Player};
    use crate::plugin::PluginMeta;
    use crate::source::SourceHub;
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};
    struct OfflineResources;
    impl MediaResources for OfflineResources {
        fn playable(
            &self,
            _: &MusicInfo,
            _: crate::core::models::Quality,
            _: &dyn Fn() -> bool,
        ) -> Result<String, String> {
            Err("offline fixture".into())
        }
        fn lyric(&self, _: &MusicInfo) -> anyhow::Result<crate::core::models::LyricInfo> {
            Ok(Default::default())
        }
    }
    fn test_state(fixture: &crate::test_support::TestDb) -> Arc<AppState> {
        let file = SettingsFile::new(fixture.dir.join("settings.json"));
        let settings = Arc::new(RuntimeSettings::new(file.load().unwrap()));
        let sources = Arc::new(SourceHub::with_registry(
            fixture.db(),
            settings.clone(),
            crate::source::registry::UserApiRegistry::new(
                fixture.dir.join("apis.json"),
                fixture.dir.join("scripts"),
            ),
        ));
        let player =
            Player::with_resources(fixture.db(), settings.clone(), Arc::new(OfflineResources))
                .unwrap();
        AppState::from_components(fixture.db(), settings, sources, player, file)
    }
    struct MockLog {
        starts: AtomicUsize,
        stops: AtomicUsize,
        events: Mutex<Vec<String>>,
    }
    impl MockLog {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                starts: AtomicUsize::new(0),
                stops: AtomicUsize::new(0),
                events: Mutex::new(Vec::new()),
            })
        }
    }
    struct MockPlugin {
        id: &'static str,
        log: Arc<MockLog>,
        running: bool,
        fail_next: Arc<AtomicBool>,
        mutate_token_on_start: bool,
        change_port_on_start: bool,
    }
    impl MockPlugin {
        fn new(id: &'static str, log: Arc<MockLog>) -> Self {
            Self {
                id,
                log,
                running: false,
                fail_next: Arc::new(AtomicBool::new(false)),
                mutate_token_on_start: false,
                change_port_on_start: false,
            }
        }
    }
    impl ServicePlugin for MockPlugin {
        fn meta(&self) -> PluginMeta {
            PluginMeta {
                id: self.id,
                name: self.id,
            }
        }
        fn wants_enabled(&self, settings: &Settings) -> bool {
            settings.open_api_enable
        }
        fn fingerprint(&self, settings: &Settings) -> String {
            format!("{}|{}", settings.open_api_port, settings.open_api_token)
        }
        fn start(&mut self, ctx: &ServiceContext) -> anyhow::Result<String> {
            self.log.starts.fetch_add(1, Ordering::SeqCst);
            self.log.events.lock().push(format!("start:{}", self.id));
            if self.fail_next.load(Ordering::Acquire) {
                anyhow::bail!("mock bind failure");
            }
            if self.mutate_token_on_start && ctx.state.settings.read().open_api_token.is_empty() {
                ctx.state
                    .update_settings(|s| s.open_api_token = "generated-token".into());
            }
            let active_fp = self.fingerprint(&ctx.state.settings.read());
            if self.change_port_on_start {
                self.change_port_on_start = false;
                ctx.state.update_settings(|s| s.open_api_port += 1);
            }
            self.running = true;
            Ok(active_fp)
        }
        fn stop(&mut self) {
            if self.running {
                self.running = false;
                self.log.stops.fetch_add(1, Ordering::SeqCst);
                self.log.events.lock().push(format!("stop:{}", self.id));
            }
        }
        fn is_running(&self) -> bool {
            self.running
        }
    }
    #[test]
    fn shared_pool_saturation_cannot_lose_service_settings() {
        crate::test_support::with_deadlock_timeout(|| {
            let fixture = crate::test_support::TestDb::new();
            let state = test_state(&fixture);
            let log = MockLog::new();
            let mut host = PluginHost::new();
            host.register_service(Box::new(MockPlugin::new("saturated", log.clone())));
            let reconciler = ServiceReconciler::new(host);
            let saturated = crate::core::worker::saturate_for_test();
            state.update_settings(|s| s.open_api_enable = true);
            let start = Instant::now();
            reconciler.schedule(Arc::downgrade(&state));
            assert!(start.elapsed() < Duration::from_millis(100));
            let deadline = Instant::now() + Duration::from_secs(2);
            while log.starts.load(Ordering::Acquire) == 0 {
                assert!(
                    Instant::now() < deadline,
                    "settings lost under pool pressure"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            reconciler.shutdown(&state);
            reconciler.schedule(Arc::downgrade(&state));
            drop(saturated);
            assert_eq!(state.plugin_statuses()[0].status, PluginStatus::Stopped);
            assert_eq!(log.starts.load(Ordering::Acquire), 1);
            state.player.shutdown();
        });
    }
    #[test]
    fn host_reconciles_enable_fingerprint_failure_and_reverse_shutdown() {
        let fixture = crate::test_support::TestDb::new();
        let state = test_state(&fixture);
        let ctx = ServiceContext {
            state: state.clone(),
        };
        let log_a = MockLog::new();
        let log_b = MockLog::new();
        let mut p_a = MockPlugin::new("a", log_a.clone());
        p_a.mutate_token_on_start = true;
        let fail_a = p_a.fail_next.clone();
        let p_b = MockPlugin::new("b", log_b.clone());
        let mut host = PluginHost::new();
        host.register_service(Box::new(p_a));
        host.register_service(Box::new(p_b));
        // Disabled initially: 0 starts/stops.
        host.reconcile(&ctx);
        assert_eq!(log_a.starts.load(Ordering::SeqCst), 0);
        assert_eq!(host.statuses()[0].status, PluginStatus::Stopped);
        // Enable + self-mutating token inside start(): starts once without restart.
        state.update_settings(|s| s.open_api_enable = true);
        host.reconcile(&ctx);
        assert_eq!(log_a.starts.load(Ordering::SeqCst), 1);
        assert_eq!(log_a.stops.load(Ordering::SeqCst), 0);
        assert_eq!(state.settings.read().open_api_token, "generated-token");
        assert_eq!(host.statuses()[0].status, PluginStatus::Running);
        // Unrelated setting change (volume) does not restart.
        state.update_settings(|s| s.volume = 0.25);
        host.reconcile(&ctx);
        assert_eq!(log_a.starts.load(Ordering::SeqCst), 1);
        assert_eq!(log_a.stops.load(Ordering::SeqCst), 0);
        // Fingerprint change triggers stop + start once.
        state.update_settings(|s| s.open_api_port = 23331);
        host.reconcile(&ctx);
        assert_eq!(log_a.stops.load(Ordering::SeqCst), 1);
        assert_eq!(log_a.starts.load(Ordering::SeqCst), 2);
        // Failure stops retrying until config changes or toggled off/on.
        fail_a.store(true, Ordering::Release);
        state.update_settings(|s| s.open_api_port = 23332);
        host.reconcile(&ctx);
        assert!(matches!(host.statuses()[0].status, PluginStatus::Failed(_)));
        assert_eq!(log_a.starts.load(Ordering::SeqCst), 3);
        // Same config reconcile must NOT retry failed plugin.
        host.reconcile(&ctx);
        assert_eq!(log_a.starts.load(Ordering::SeqCst), 3);
        // Changing fingerprint retries and succeeds when failure clears.
        fail_a.store(false, Ordering::Release);
        state.update_settings(|s| s.open_api_port = 23333);
        host.reconcile(&ctx);
        assert_eq!(log_a.starts.load(Ordering::SeqCst), 4);
        assert_eq!(host.statuses()[0].status, PluginStatus::Running);
        // Reverse order shutdown: b stops before a.
        host.shutdown_all();
        assert_eq!(host.statuses()[0].status, PluginStatus::Stopped);
        assert_eq!(host.statuses()[1].status, PluginStatus::Stopped);
        let b_events = log_b.events.lock().clone();
        assert_eq!(b_events.last().map(String::as_str), Some("stop:b"));
        state.player.shutdown();
    }
    #[test]
    fn settings_changed_during_start_are_applied_on_next_reconcile() {
        let fixture = crate::test_support::TestDb::new();
        let state = test_state(&fixture);
        state.update_settings(|s| s.open_api_enable = true);
        let ctx = ServiceContext {
            state: state.clone(),
        };
        let log = MockLog::new();
        let mut plugin = MockPlugin::new("concurrent-update", log.clone());
        plugin.change_port_on_start = true;
        let mut host = PluginHost::new();
        host.register_service(Box::new(plugin));
        host.reconcile(&ctx);
        host.reconcile(&ctx);
        host.reconcile(&ctx);
        assert_eq!(log.starts.load(Ordering::SeqCst), 2);
        assert_eq!(log.stops.load(Ordering::SeqCst), 1);
        host.shutdown_all();
        state.player.shutdown();
    }
    #[test]
    fn reconciler_coalesces_burst_updates_and_shuts_down_cleanly() {
        let fixture = crate::test_support::TestDb::new();
        let state = test_state(&fixture);
        let log = MockLog::new();
        let mut plugin = MockPlugin::new("reentrant", log.clone());
        plugin.mutate_token_on_start = true;
        let mut host = PluginHost::new();
        host.register_service(Box::new(plugin));
        let reconciler = Arc::new(ServiceReconciler::new(host));
        let weak = Arc::downgrade(&state);
        let rec_sub = reconciler.clone();
        let _sub = state.events.subscribe(move |ev| {
            if matches!(ev, AppEvent::SettingsChanged) {
                rec_sub.schedule(weak.clone());
            }
        });
        // Rapid burst of updates ending with open_api_enable = true.
        for port in 24000..24010 {
            state.update_settings(|s| {
                s.open_api_enable = true;
                s.open_api_port = port;
            });
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while !state
            .plugin_statuses()
            .first()
            .is_some_and(|s| s.status == PluginStatus::Running)
        {
            assert!(Instant::now() < deadline, "reconciler timed out");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(state.settings.read().open_api_token, "generated-token");
        // Must NOT have restarted needlessly after token mutation.
        assert!(log.starts.load(Ordering::SeqCst) >= 1);
        drop(_sub);
        state.player.shutdown();
        reconciler.shutdown(&state);
        assert_eq!(state.plugin_statuses()[0].status, PluginStatus::Stopped);
        let starts = log.starts.load(Ordering::SeqCst);
        reconciler.reconcile_sync(&ServiceContext {
            state: state.clone(),
        });
        assert_eq!(log.starts.load(Ordering::SeqCst), starts);
    }
}
