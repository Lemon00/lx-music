//! Internet radio discovery, binary offline catalog, user state, and stream resolution.

pub mod api;
pub mod binary;
pub mod catalog;
pub mod classifier;
pub mod import;
mod migration;
pub mod models;
pub mod playlist;
pub mod service;
pub mod staging;
pub mod store;
mod user;

pub use models::{
    CustomStationInput, RadioCatalogEntry, RadioCategory, RadioEvent, RadioGroupSummary, RadioPage,
    RadioStation, ResolvedStream, StreamKind, SyncKind, SyncProgress, SyncReport,
};
pub use service::RadioService;
