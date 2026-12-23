//! Runs the services against PostgreSQL. `DATABASE_URL` names a server where every test creates and drops
//! its own database.

#![allow(clippy::needless_pass_by_value)] // JSON literals are written in place.

mod connections;
mod corrections;
mod ingestion;
mod replay;
mod scalars;
mod schedules;
mod support;
mod sync;
mod sync_jobs;
