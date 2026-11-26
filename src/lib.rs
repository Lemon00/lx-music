//! Application services and infrastructure can run without creating a GTK window.
pub mod application;
pub mod core;
pub mod player;
pub mod services;
pub mod source;
#[cfg(test)]
pub(crate) mod test_support;
#[cfg(feature = "desktop")]
pub mod ui;
