//! What the server does with health data: it syncs providers, takes in pushes, reads the log again after an
//! update, and manages sources and keys.
//!
//! HTTP lives in `aqt-api`, SQL in `aqt-storage`, and each provider's API in `aqt-providers`.

mod app;
mod credentials;
mod error;
mod heartbeat;
pub mod keys;
mod maintenance;
mod providers;
pub mod records;
pub mod sources;
mod store;
pub mod syncs;
mod token_cipher;
mod workload;

pub use app::{App, Settings};
pub use error::Error;
pub use providers::Providers;
pub use workload::Workload;
