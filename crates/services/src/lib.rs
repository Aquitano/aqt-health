//! What the server does with health data: ingestion, replay, provider syncs, schedules, accounts and keys.
//!
//! HTTP lives in `aqt-api`, SQL in `aqt-storage`, and each provider's protocol in `aqt-providers`.

pub mod api_keys;
mod app;
pub mod connections;
mod error;
pub mod ingestion;
mod keyed_locks;
pub mod provider_reports;
mod providers;
mod rebuilds;
pub mod replay;
pub mod schedules;
pub mod sync;
pub mod sync_jobs;
mod token_cipher;
mod workload;

pub use app::App;
pub use error::Error;
pub use providers::Providers;
pub use workload::Workload;
