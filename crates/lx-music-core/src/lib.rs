//! Headless backend core: application services, playback, sources, storage, and background services.

/// Shared application version, resolved from the release tag at build time.
pub const VERSION: &str = env!("LX_MUSIC_VERSION");

pub mod application;
pub mod core;
pub mod player;
pub mod plugin;
pub mod radio;
pub mod services;
pub mod source;
#[cfg(test)]
pub(crate) mod test_support;
