//! PostgreSQL access: the pool, migrations, and every statement that writes. What the API reads lives in
//! `aqt-queries`.
//!
//! Functions take the connection or transaction they run in, so callers decide what is atomic.

mod buckets;
mod database;
pub mod facts;
pub mod keys;
pub mod log;
pub mod oauth_states;
mod series;
pub mod sources;
pub mod streams;
pub mod syncs;
mod text;

pub use buckets::{refresh as refresh_buckets, refresh_outdated as refresh_outdated_buckets};
pub use database::{DatabaseSettings, MIGRATOR, MigrationError, begin_write, connect, migrate};
