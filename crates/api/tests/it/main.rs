//! Sends requests through the whole router. `DATABASE_URL` names a PostgreSQL server where every test creates
//! and drops its own database.

#![allow(clippy::needless_pass_by_value)] // JSON literals are written in place.

mod access;
mod contract;
mod requests;
mod support;
