//! Microkernel plugin host and lifecycle contracts.
//!
//! Native capabilities register via traits and run lazily only when enabled by
//! user settings and `EffectivePolicy`.

pub mod exchange;
pub mod host;
pub mod metadata;
pub mod service;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginMeta {
    pub id: &'static str,
    pub name: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginStatus {
    Stopped,
    Running,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginSnapshot {
    pub meta: PluginMeta,
    pub status: PluginStatus,
}
