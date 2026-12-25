//! Values of metrics over time: per quarter hour, hour, day, week and month.

use std::collections::BTreeMap;

use aqt_core::metrics::{Aggregate, Metric};
use aqt_core::number::round_to_scalar_precision;
use aqt_core::resolve::Bucket;
use aqt_core::time::Timestamp;
use chrono::{DateTime, Datelike, NaiveDate, TimeDelta, Utc};
use futures::try_join;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use utoipa::ToSchema;

use crate::Days;
use crate::sources::{self, Source};

/// What to read. `None` means all.
#[derive(Debug, Clone, Copy, Default)]
pub struct Filter<'a> {
    pub metrics: Option<&'a [&'a str]>,
    pub context: Option<&'a str>,
}

/// The value of a metric for a day, from the source that counts.
#[derive(Debug, Clone, PartialEq)]
pub struct DayValue {
    pub metric: &'static Metric,
    pub segment: Option<String>,
    pub date: NaiveDate,
    pub value: f64,
    /// The lowest and highest single value. `None` when the source only gives one for the day.
    pub range: Option<(f64, f64)>,
    pub source: Source,
}

/// Metric, segment and date.
type Position = (String, Option<String>, NaiveDate);

/// The rank and the source, which decides among equal ranks.
type Place = (i16, i16);

struct Candidate {
    /// `None` for what was measured.
    stream_id: Option<i16>,
    place: Place,
    value: f64,
    range: Option<(f64, f64)>,
}

/// What sources measured during a day.
struct Measured {
    /// The best rank of each source.
    places: BTreeMap<i16, i16>,
    total: Bucket,
}

impl Measured {
    fn place(&self) -> Option<Place> {
        self.places.iter().map(|(source_id, rank)| (*rank, *source_id)).min()
    }

    /// Whether a source other than the one of `given` measured, and is better.
    fn wins_over(&self, given: Place) -> bool {
        self.places.iter().any(|(source_id, rank)| *source_id != given.1 && (*rank, *source_id) < given)
    }
}

/// The day values of metrics, by metric, segment and date.
///
/// A provider can give a total for a day as well as the parts of it. Its total then counts, because it is what
/// its own app shows. A better provider's parts still win over it.
pub async fn by_day(pool: &PgPool, days: &Days, filter: Filter<'_>) -> Result<Vec<DayValue>, sqlx::Error> {
    let (from, to) = days.bounds();
    let measured = sqlx::query!(
        r#"SELECT series.metric, series.segment, (buckets.at AT TIME ZONE $3)::date AS "date!", series.rank,
                  streams.source_id, sum(buckets.count) AS "count!", sum(buckets.sum) AS "sum!",
                  min(buckets.min) AS "min!", max(buckets.max) AS "max!"
           FROM series JOIN streams ON streams.id = series.stream_id JOIN buckets ON buckets.series_id = series.id
           WHERE buckets.at >= $1 AND buckets.at < $2 AND ($4::text[] IS NULL OR series.metric = ANY($4))
             AND ($5::text IS NULL OR series.context = $5)
           GROUP BY series.metric, series.segment, 3, series.rank, streams.source_id"#,
        from,
        to,
        &*days.zone.sql_name(),
        filter.metrics as _,
        filter.context
    )
    .fetch_all(pool);
    let given = sqlx::query!(
        "SELECT series.metric, series.segment, daily.date, series.rank, series.stream_id, streams.source_id,
                daily.value
         FROM daily JOIN series ON series.id = daily.series_id JOIN streams ON streams.id = series.stream_id
         WHERE daily.date >= $1 AND daily.date <= $2 AND ($3::text[] IS NULL OR series.metric = ANY($3))
           AND ($4::text IS NULL OR series.context = $4)
         ORDER BY series.id",
        days.first,
        days.last,
        filter.metrics as _,
        filter.context
    )
    .fetch_all(pool);
    let (measured, given, sources) = try_join!(measured, given, sources::by_id(pool))?;

    // What sources measured is resolved already, so their parts add up. The best of them stands for all.
    let mut parts: BTreeMap<Position, Measured> = BTreeMap::new();
    for row in measured {
        let bucket = Bucket { count: row.count as i32, sum: row.sum, min: row.min, max: row.max };
        let measured = parts
            .entry((row.metric, row.segment, row.date))
            .and_modify(|measured| measured.total.add(&bucket))
            .or_insert_with(|| Measured { places: BTreeMap::new(), total: bucket });
        measured
            .places
            .entry(row.source_id)
            .and_modify(|rank| *rank = row.rank.min(*rank))
            .or_insert(row.rank);
    }
    let mut best: BTreeMap<Position, Candidate> = BTreeMap::new();
    for row in given {
        let place = (row.rank, row.source_id);
        let position = (row.metric, row.segment, row.date);
        if parts.get(&position).is_some_and(|measured| measured.wins_over(place)) {
            continue;
        }
        let stream_id = Some(row.stream_id);
        match best.get_mut(&position) {
            Some(known) if known.place == place && known.stream_id == stream_id => {
                // One stream has several values for a day when they are of different contexts.
                let is_amount = Metric::find(&position.0).is_some_and(|m| m.aggregate == Aggregate::Sum);
                known.value += if is_amount { row.value } else { 0.0 };
            }
            Some(known) if known.place <= place => {}
            _ => {
                best.insert(position, Candidate { stream_id, place, value: row.value, range: None });
            }
        }
    }
    for (position, measured) in parts {
        let (Some(metric), Some(place)) = (Metric::find(&position.0), measured.place()) else { continue };
        let total = measured.total;
        let range = (metric.aggregate == Aggregate::Mean).then_some((total.min, total.max));
        best.entry(position).or_insert(Candidate {
            stream_id: None,
            place,
            value: total.total(metric.aggregate),
            range,
        });
    }
    let values = best.into_iter().filter_map(|((code, segment, date), candidate)| {
        Some(DayValue {
            metric: Metric::find(&code)?,
            segment,
            date,
            value: round_to_scalar_precision(candidate.value),
            range: candidate.range,
            source: sources.get(&candidate.place.1)?.clone(),
        })
    });
    Ok(values.collect())
}

/// How finely values are combined.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Resolution {
    #[serde(rename = "15m")]
    QuarterHour,
    Hour,
    Day,
    /// Starts on Monday.
    Week,
    Month,
}

/// A value of a metric over a stretch of time: the sum of an amount, or the mean of what is measured.
#[serde_with::skip_serializing_none]
#[derive(Debug, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Point {
    /// Where the quarter hour or hour starts.
    pub at: Option<DateTime<Utc>>,
    /// The day, or where the week or month starts.
    pub date: Option<NaiveDate>,
    pub segment: Option<String>,
    pub value: f64,
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// How many days of the week or month have a value.
    pub days: Option<usize>,
    /// Where a day value comes from.
    pub source: Option<Source>,
}

/// One metric over time, oldest first.
pub async fn over_time(
    pool: &PgPool,
    metric: &'static Metric,
    context: Option<&str>,
    days: &Days,
    resolution: Resolution,
) -> Result<Vec<Point>, sqlx::Error> {
    let codes = [metric.code];
    let filter = Filter { metrics: Some(&codes), context };
    let mut points = match resolution {
        Resolution::QuarterHour | Resolution::Hour => {
            within_days(pool, metric, context, days, resolution == Resolution::Hour).await?
        }
        Resolution::Day => by_day(pool, days, filter).await?.into_iter().map(day_point).collect(),
        Resolution::Week => {
            let monday =
                |date: NaiveDate| date - TimeDelta::days(date.weekday().num_days_from_monday().into());
            by_period(metric, by_day(pool, days, filter).await?, monday)
        }
        Resolution::Month => {
            let first = |date: NaiveDate| date.with_day(1).unwrap_or(date);
            by_period(metric, by_day(pool, days, filter).await?, first)
        }
    };
    points.sort_by(|a, b| (a.at, a.date, &a.segment).cmp(&(b.at, b.date, &b.segment)));
    Ok(points)
}

fn day_point(day: DayValue) -> Point {
    Point {
        at: None,
        date: Some(day.date),
        segment: day.segment,
        value: day.value,
        min: day.range.map(|(min, _)| min),
        max: day.range.map(|(_, max)| max),
        days: None,
        source: Some(day.source),
    }
}

async fn within_days(
    pool: &PgPool,
    metric: &Metric,
    context: Option<&str>,
    days: &Days,
    is_hourly: bool,
) -> Result<Vec<Point>, sqlx::Error> {
    let (from, to) = days.bounds();
    let rows = sqlx::query!(
        r#"SELECT CASE WHEN $5 THEN date_trunc('hour', buckets.at, $6) ELSE buckets.at END AS "at!", series.segment,
                  sum(buckets.count) AS "count!", sum(buckets.sum) AS "sum!", min(buckets.min) AS "min!",
                  max(buckets.max) AS "max!"
           FROM series JOIN buckets ON buckets.series_id = series.id
           WHERE series.metric = $1 AND ($2::text IS NULL OR series.context = $2)
             AND buckets.at >= $3 AND buckets.at < $4
           GROUP BY 1, series.segment"#,
        metric.code,
        context,
        from,
        to,
        is_hourly,
        &*days.zone.sql_name()
    )
    .fetch_all(pool)
    .await?;
    let is_measured = metric.aggregate == Aggregate::Mean;
    let point = |at: Timestamp, segment, bucket: Bucket| Point {
        at: Some(at),
        date: None,
        segment,
        value: round_to_scalar_precision(bucket.total(metric.aggregate)),
        min: is_measured.then_some(bucket.min),
        max: is_measured.then_some(bucket.max),
        days: None,
        source: None,
    };
    let rows = rows.into_iter().map(|row| {
        let bucket = Bucket { count: row.count as i32, sum: row.sum, min: row.min, max: row.max };
        point(row.at, row.segment, bucket)
    });
    Ok(rows.collect())
}

/// Combines day values, so a day with many readings weighs as much as one with few.
fn by_period(metric: &Metric, days: Vec<DayValue>, start: impl Fn(NaiveDate) -> NaiveDate) -> Vec<Point> {
    let mut periods: BTreeMap<(NaiveDate, Option<String>), Bucket> = BTreeMap::new();
    for day in days {
        let (min, max) = day.range.unwrap_or((day.value, day.value));
        let bucket = Bucket { count: 1, sum: day.value, min, max };
        periods
            .entry((start(day.date), day.segment))
            .and_modify(|total| total.add(&bucket))
            .or_insert(bucket);
    }
    let points = periods.into_iter().map(|((date, segment), bucket)| Point {
        at: None,
        date: Some(date),
        segment,
        value: round_to_scalar_precision(bucket.total(metric.aggregate)),
        min: Some(bucket.min),
        max: Some(bucket.max),
        days: usize::try_from(bucket.count).ok(),
        source: None,
    });
    points.collect()
}
