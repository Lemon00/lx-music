//! Background service plugin trait and built-in adapters.

use crate::application::state::AppState;
use crate::core::settings::Settings;
use crate::plugin::PluginMeta;
use crate::services::{openapi::OpenApi, power::PowerService, sync::SyncService};
use std::sync::Arc;

pub struct ServiceContext {
    pub state: Arc<AppState>,
}

/// Lifecycle contract for hot-reconciled background services.
pub trait ServicePlugin: Send {
    fn meta(&self) -> PluginMeta;

    fn wants_enabled(&self, settings: &Settings) -> bool;

    /// Configuration fingerprint; changing it triggers stop + start.
    fn fingerprint(&self, _settings: &Settings) -> String {
        String::new()
    }

    /// Return the fingerprint of the configuration actually used to start.
    /// Settings can change while a service binds or joins its old worker.
    fn start(&mut self, ctx: &ServiceContext) -> anyhow::Result<String>;

    /// Must be idempotent and release any threads, sockets, or handles.
    fn stop(&mut self);

    fn is_running(&self) -> bool;
}

pub struct OpenApiPlugin {
    service: Option<OpenApi>,
}

impl OpenApiPlugin {
    pub fn new() -> Self {
        Self { service: None }
    }
}

impl Default for OpenApiPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl ServicePlugin for OpenApiPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "core.service.openapi",
            name: "开放 API 服务",
        }
    }

    fn wants_enabled(&self, settings: &Settings) -> bool {
        settings.open_api_enable
    }

    fn fingerprint(&self, settings: &Settings) -> String {
        format!(
            "{}|{}|{}",
            settings.open_api_port, settings.open_api_bind_lan, settings.open_api_token
        )
    }

    fn start(&mut self, ctx: &ServiceContext) -> anyhow::Result<String> {
        self.stop();
        let (port, bind_lan, mut token) = {
            let s = ctx.state.settings.read();
            (
                s.open_api_port,
                s.open_api_bind_lan,
                s.open_api_token.clone(),
            )
        };
        if token.trim().is_empty() {
            token = ctx.state.update_settings(|settings| {
                if settings.open_api_token.trim().is_empty() {
                    settings.open_api_token = uuid::Uuid::new_v4().simple().to_string();
                }
                settings.open_api_token.clone()
            });
            match ctx.state.persist_now() {
                Ok(()) => ctx.state.toast("已自动生成开放 API 令牌，可在设置中查看"),
                Err(error) => ctx.state.toast(format!("保存开放 API 令牌失败: {error}")),
            }
        }
        let fingerprint = format!("{port}|{bind_lan}|{token}");
        let api = OpenApi::spawn(ctx.state.player.clone(), port, bind_lan, token);
        if api.bind_failed() {
            drop(api);
            ctx.state.toast(format!("本地接口端口 {port} 绑定失败"));
            anyhow::bail!("端口 {port} 绑定失败");
        }
        self.service = Some(api);
        Ok(fingerprint)
    }

    fn stop(&mut self) {
        self.service.take();
    }

    fn is_running(&self) -> bool {
        self.service.is_some()
    }
}

pub struct SyncPlugin {
    service: Option<SyncService>,
}

impl SyncPlugin {
    pub fn new() -> Self {
        Self { service: None }
    }
}

impl Default for SyncPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl ServicePlugin for SyncPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "core.service.sync",
            name: "数据同步服务端",
        }
    }

    fn wants_enabled(&self, settings: &Settings) -> bool {
        settings.sync_enable && settings.sync_mode == "server"
    }

    fn fingerprint(&self, settings: &Settings) -> String {
        settings.sync_server_port.trim().to_string()
    }

    fn start(&mut self, ctx: &ServiceContext) -> anyhow::Result<String> {
        self.stop();
        let configured_port = ctx
            .state
            .settings
            .read()
            .sync_server_port
            .trim()
            .to_string();
        let port = configured_port.parse().unwrap_or(23332);
        match SyncService::spawn_server(ctx.state.db.clone(), port, false) {
            Ok(service) => {
                self.service = Some(service);
                Ok(configured_port)
            }
            Err(error) => {
                ctx.state.toast(format!("同步服务启动失败: {error}"));
                anyhow::bail!("{error}");
            }
        }
    }

    fn stop(&mut self) {
        self.service.take();
    }

    fn is_running(&self) -> bool {
        self.service.is_some()
    }
}

pub struct PowerPlugin {
    service: Option<PowerService>,
}

impl PowerPlugin {
    pub fn new() -> Self {
        Self { service: None }
    }
}

impl Default for PowerPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl ServicePlugin for PowerPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "core.service.power",
            name: "播放防休眠",
        }
    }

    fn wants_enabled(&self, settings: &Settings) -> bool {
        settings.power_save_blocker
    }

    fn start(&mut self, ctx: &ServiceContext) -> anyhow::Result<String> {
        self.stop();
        let service = crate::services::power::spawn(
            ctx.state.player.clone(),
            ctx.state.settings.clone(),
            ctx.state.player.subscribe(),
        )
        .ok_or_else(|| anyhow::anyhow!("无法启动防休眠工作线程"))?;
        self.service = Some(service);
        Ok(String::new())
    }

    fn stop(&mut self) {
        self.service.take();
    }

    fn is_running(&self) -> bool {
        self.service.is_some()
    }
}

#[cfg(target_os = "linux")]
pub struct MprisPlugin {
    service: Option<crate::services::mpris::MprisService>,
}

#[cfg(target_os = "linux")]
impl MprisPlugin {
    pub fn new() -> Self {
        Self { service: None }
    }
}

#[cfg(target_os = "linux")]
impl Default for MprisPlugin {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(target_os = "linux")]
impl ServicePlugin for MprisPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "core.service.mpris",
            name: "媒体控制 (MPRIS)",
        }
    }

    fn wants_enabled(&self, _settings: &Settings) -> bool {
        true
    }

    fn start(&mut self, ctx: &ServiceContext) -> anyhow::Result<String> {
        self.stop();
        match crate::services::mpris::spawn(ctx.state.player.clone(), ctx.state.player.subscribe())
        {
            Ok(service) => {
                self.service = Some(service);
                Ok(String::new())
            }
            Err(error) => {
                ctx.state.toast(format!("媒体控制服务启动失败: {error}"));
                Err(error)
            }
        }
    }

    fn stop(&mut self) {
        self.service.take();
    }

    fn is_running(&self) -> bool {
        self.service.is_some()
    }
}
