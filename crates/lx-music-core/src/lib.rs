//! Headless backend core: application services, playback, sources, storage, and background services.
pub mod application;
pub mod core;
pub mod player;
pub mod services;
pub mod source;
#[cfg(test)]
pub(crate) mod test_support;
