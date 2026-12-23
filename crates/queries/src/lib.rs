//! Everything the API reads. SQL maps straight to the models the API returns.
//!
//! Criteria hold validated values. Functions never read the clock, so callers resolve words such as
//! `today` before they ask.

pub mod activity;
pub mod batches;
pub mod blood_pressure;
pub mod criteria;
pub mod daily_metrics;
pub mod dashboard;
pub mod data_points;
mod day_workouts;
pub mod exercises;
pub mod health_day;
pub mod morning_brief;
pub mod page;
pub mod scalars;
pub mod sleep;
pub mod source;
pub mod steps;
pub mod trends;
pub mod workouts;
