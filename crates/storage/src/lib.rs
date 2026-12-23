//! PostgreSQL access: the pool, migrations, and every statement that writes. Reads for the API live in
//! `aqt-queries`.
//!
//! Functions take the connection or transaction they run in, so callers decide what is atomic.

pub mod accounts;
pub mod batches;
pub mod catalog;
pub mod clients;
mod database;
mod identity;
pub mod projections;
pub mod rebuilds;
pub mod replay;
pub mod replay_jobs;
pub mod schedules;
pub mod sources;
pub mod steps;
pub mod sync_jobs;

pub use database::{DatabaseSettings, MIGRATOR, MigrationError, begin_repeatable, connect, migrate};
