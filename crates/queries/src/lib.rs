//! What the API reads. Where several sources measured the same thing, one of them counts, as `core::resolve`
//! says.

pub mod brief;
pub mod days;
pub mod documents;
pub mod exercises;
pub mod metrics;
mod range;
pub mod sleep;
pub mod sources;
pub mod syncs;
pub mod values;
pub mod workouts;

pub use range::Days;
