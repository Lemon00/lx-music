//! Owns startup and shutdown independently of the GTK window lifecycle.
use super::state::{AppEvent, AppState};
use crate::core::events::Subscription;
use crate::plugin::host::{PluginHost, ServiceReconciler};
#[cfg(target_os = "linux")]
use crate::plugin::service::MprisPlugin;
use crate::plugin::service::{OpenApiPlugin, PowerPlugin, ServiceContext, SyncPlugin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub struct AppRuntime {
    state: Arc<AppState>,
    reconciler: Arc<ServiceReconciler>,
    _settings_sub: Option<Subscription<AppEvent>>,
    startup_cancelled: Arc<AtomicBool>,
}

impl AppRuntime {
    pub fn start(state: Arc<AppState>) -> Self {
        let settings = state.settings.snapshot();
        state.apply_effective_fx();
        state.sources.startup_pending(true);
        state.start_download_worker_if_needed();

        let mut host = PluginHost::new();
        host.register_service(Box::new(OpenApiPlugin::new()));
        host.register_service(Box::new(SyncPlugin::new()));
        host.register_service(Box::new(PowerPlugin::new()));
        #[cfg(target_os = "linux")]
        host.register_service(Box::new(MprisPlugin::new()));

        let reconciler = Arc::new(ServiceReconciler::new(host));
        reconciler.reconcile_sync(&ServiceContext {
            state: state.clone(),
        });

        let weak_state = Arc::downgrade(&state);
        let reconciler_sub = reconciler.clone();
        let settings_sub = state.events.subscribe(move |ev| {
            if matches!(ev, AppEvent::SettingsChanged) {
                reconciler_sub.schedule(weak_state.clone());
            }
        });

        let runtime = Self {
            state: state.clone(),
            reconciler,
            _settings_sub: Some(settings_sub),
            startup_cancelled: Arc::new(AtomicBool::new(false)),
        };

        let weak = Arc::downgrade(&state);
        let cancelled = runtime.startup_cancelled.clone();
        let startup_list = state.navigation.current_list_id.lock().clone();
        if !crate::core::worker::spawn_urgent(move || {
            if cancelled.load(Ordering::Acquire) {
                return;
            }
            let Some(state) = weak.upgrade() else {
                return;
            };
            if state.sources.init_user_api().is_err() && !cancelled.load(Ordering::Acquire) {
                state.toast("音源初始化失败，请检查脚本和网络设置");
            }
            if !cancelled.load(Ordering::Acquire) {
                match state.player.restore_session(settings.startup_auto_play) {
                    Ok(true) => return,
                    Err(error) => {
                        state.toast(format!("恢复播放进度失败: {error}"));
                        return;
                    }
                    Ok(false) => {}
                }
            }
            if settings.startup_auto_play
                && !cancelled.load(Ordering::Acquire)
                && state.player.current().is_none()
                && *state.navigation.current_list_id.lock() == startup_list
            {
                let list = startup_list;
                match state.db.list_musics(&list) {
                    Ok(songs) if !songs.is_empty() && !cancelled.load(Ordering::Acquire) => {
                        // Restore also takes control before reading navigation.
                        state.player.play_startup_list_if(&list, songs.into(), || {
                            !cancelled.load(Ordering::Acquire)
                                && *state.navigation.current_list_id.lock() == list
                        });
                    }
                    Err(error) if !cancelled.load(Ordering::Acquire) => {
                        state.toast(format!("自动播放失败: {error}"))
                    }
                    _ => {}
                }
            }
        }) {
            state.sources.startup_pending(false);
            state.toast("后台任务繁忙，音源初始化和播放进度恢复未执行，请稍后重试");
        }
        runtime
    }
}

impl Drop for AppRuntime {
    fn drop(&mut self) {
        self.startup_cancelled.store(true, Ordering::Release);
        self._settings_sub.take();
        // Reject commands immediately, before possibly slow service joins.
        self.state.player.shutdown();
        self.reconciler.shutdown(&self.state);
        self.state.stop_download_worker();
    }
}
