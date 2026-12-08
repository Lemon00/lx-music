//! GTK4 desktop frontend; backend core lives in `lx-music-core`.
pub use lx_music_core::{application, core, player, plugin, radio, services, source};

#[cfg(feature = "desktop")]
pub mod runtime_env;
#[cfg(feature = "desktop")]
pub mod ui;
