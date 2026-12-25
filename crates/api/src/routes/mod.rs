pub mod read;
pub mod records;
pub mod server;
pub mod sources;

use aqt_core::time::Zone;
use aqt_core::validation::IssueCode;
use aqt_queries::Days;
use aqt_services::App;
use chrono::{NaiveDate, TimeDelta};
use serde::Serialize;
use utoipa::ToSchema;

use crate::error::ApiError;

#[derive(Serialize, ToSchema)]
pub struct Items<T> {
    pub items: Vec<T>,
}

/// A part of a longer list.
#[derive(Serialize, ToSchema)]
pub struct Page<T> {
    pub items: Vec<T>,
    /// The `offset` of the next part. Missing at the end.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<i64>,
}

impl<T> Page<T> {
    /// From one item more than the page holds.
    fn new(mut items: Vec<T>, (limit, offset): (i64, i64)) -> Self {
        let has_more = items.len() as i64 > limit;
        items.truncate(limit as usize);
        Self { items, next: has_more.then_some(offset + limit) }
    }
}

fn page(limit: Option<i64>, offset: Option<i64>, longest: i64) -> Result<(i64, i64), ApiError> {
    let (limit, offset) = (limit.unwrap_or(longest.min(100)), offset.unwrap_or_default());
    if !(1..=longest).contains(&limit) || offset < 0 {
        let message = format!("must be between 1 and {longest}, with an offset of at least 0");
        return Err(ApiError::invalid_field("limit", IssueCode::OutOfRange, message));
    }
    Ok((limit, offset))
}

fn zone(app: &App, name: Option<&str>) -> Result<Zone, ApiError> {
    let Some(name) = name else { return Ok(app.zone.clone()) };
    Zone::parse(name).ok_or_else(|| {
        let message = "must be a name such as Europe/Vienna or an offset such as +02:00";
        ApiError::invalid_field("timezone", IssueCode::InvalidFormat, message)
    })
}

/// How many days a request may ask for, and gets when it names no first day.
#[derive(Clone, Copy)]
struct Length {
    default: i64,
    longest: i64,
}

/// The requested days. They end today and have the default length unless the request says otherwise.
fn days(
    app: &App,
    (first, last): (Option<NaiveDate>, Option<NaiveDate>),
    timezone: Option<&str>,
    length: Length,
) -> Result<Days, ApiError> {
    let zone = zone(app, timezone)?;
    let last = last.unwrap_or_else(|| zone.date_of(app.clock.now()));
    let first = first.unwrap_or(last - TimeDelta::days(length.default - 1));
    if first > last {
        return Err(ApiError::invalid_field("first", IssueCode::InvalidRange, "must not be after last"));
    }
    if (last - first).num_days() >= length.longest {
        let message = format!("must be at most {} days before last", length.longest - 1);
        return Err(ApiError::invalid_field("first", IssueCode::OutOfRange, message));
    }
    Ok(Days { first, last, zone })
}
