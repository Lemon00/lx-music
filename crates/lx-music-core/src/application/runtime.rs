//! Owns startup and shutdown independently of the GTK window lifecycle.
use super::state::AppState;
use crate::services::{openapi::OpenApi, power::PowerService, sync::SyncService};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub struct AppRuntime {
    state: Arc<AppState>,
    api: Option<OpenApi>,
    sync: Option<SyncService>,
    power: Option<PowerService>,
    startup_cancelled: Arc<AtomicBool>,
    #[cfg(target_os = "linux")]
    mpris: Option<crate::services::mpris::MprisService>,
}

impl AppRuntime {
    pub fn start(state: Arc<AppState>) -> Self {
        let settings = state.settings.snapshot();
        state.player.apply_fx_settings(&settings);
        state.start_download_worker_if_needed();
        let mut runtime = Self {
            state: state.clone(),
            api: None,
            sync: None,
            power: None,
            startup_cancelled: Arc::new(AtomicBool::new(false)),
            #[cfg(target_os = "linux")]
            mpris: None,
        };
        if settings.open_api_enable {
            let mut token = settings.open_api_token.clone();
            if token.trim().is_empty() {
                token = uuid::Uuid::new_v4().simple().to_string();
                state.update_settings(|settings| settings.open_api_token = token.clone());
                match state.persist_now() {
                    Ok(()) => state.toast("已自动生成开放 API 令牌，可在设置中查看"),
                    Err(error) => state.toast(format!("保存开放 API 令牌失败: {error}")),
                }
            }
            let api = OpenApi::spawn(
                state.player.clone(),
                settings.open_api_port,
                settings.open_api_bind_lan,
                token,
            );
            if api.bind_failed() {
                state.toast(format!("本地接口端口 {} 绑定失败", settings.open_api_port));
            }
            runtime.api = Some(api);
        }
        if settings.sync_enable && settings.sync_mode == "server" {
            match SyncService::spawn_server(
                state.db.clone(),
                settings.sync_server_port.parse().unwrap_or(23332),
                false,
            ) {
                Ok(service) => runtime.sync = Some(service),
                Err(error) => state.toast(format!("同步服务启动失败: {error}")),
            }
        }
        runtime.power = crate::services::power::spawn(
            state.player.clone(),
            state.settings.clone(),
            state.player.subscribe(),
        );
        #[cfg(target_os = "linux")]
        match crate::services::mpris::spawn(state.player.clone(), state.player.subscribe()) {
            Ok(service) => runtime.mpris = Some(service),
            Err(error) => state.toast(format!("媒体控制服务启动失败: {error}")),
        }
        let weak = Arc::downgrade(&state);
        let cancelled = runtime.startup_cancelled.clone();
        let startup_list = state.navigation.current_list_id.lock().clone();
        crate::core::worker::spawn_urgent(move || {
            if cancelled.load(Ordering::Acquire) {
                return;
            }
            let Some(state) = weak.upgrade() else {
                return;
            };
            if !state.sources.active_api_id().is_empty() {
                if let Err(error) = state.sources.init_user_api() {
                    if !cancelled.load(Ordering::Acquire) {
                        state.toast(format!("音源初始化失败: {error}"));
                    }
                }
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
                    Ok(songs)
                        if !songs.is_empty()
                            && !cancelled.load(Ordering::Acquire)
                            && state.player.current().is_none()
                            && *state.navigation.current_list_id.lock() == list =>
                    {
                        // Hold navigation stable while the player atomically
                        // rejects any intervening manual playback command.
                        let current_list = state.navigation.current_list_id.lock();
                        if *current_list == list && !cancelled.load(Ordering::Acquire) {
                            state.player.play_startup_list(&list, songs.into());
                        }
                    }
                    Err(error) if !cancelled.load(Ordering::Acquire) => {
                        state.toast(format!("自动播放失败: {error}"))
                    }
                    _ => {}
                }
            }
        });
        runtime
    }
}
impl Drop for AppRuntime {
    fn drop(&mut self) {
        self.startup_cancelled.store(true, Ordering::Release);
        // Reject commands immediately, before possibly slow service joins.
        self.state.player.shutdown();
        self.api.take();
        self.sync.take();
        self.power.take();
        #[cfg(target_os = "linux")]
        self.mpris.take();
        self.state.stop_download_worker();
    }
}
