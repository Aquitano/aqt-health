//! The domain of aqt-health: metrics, facts and how overlapping sources are resolved. This crate does no IO.

pub mod documents;
pub mod facts;
pub mod metrics;
pub mod number;
pub mod provider;
pub mod resolve;
pub mod time;
pub mod validation;
