//! Steps after overlapping sources are resolved.

use aqt_core::steps::ALGORITHM_VERSION;
use aqt_core::time::Timestamp;
use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;
use sqlx::{FromRow, PgPool};
use utoipa::ToSchema;

use crate::criteria::{ListCriteria, LocalDateCriteria, SOURCE, SOURCE_FILTER, join_source, within};
use crate::page::Page;
use crate::source::Source;

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema, FromRow)]
#[serde(rename_all = "camelCase")]
#[schema(as = StepSampleResponse)]
pub struct StepSample {
    pub id: i32,
    pub start_at: DateTime<Utc>,
    pub end_at: DateTime<Utc>,
    pub steps: i32,
    pub source: Option<Source>,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema, FromRow)]
#[serde(rename_all = "camelCase")]
#[schema(as = StepDailySummaryResponse)]
pub struct StepDay {
    pub date: NaiveDate,
    pub steps: i64,
    pub sample_count: i64,
    /// Present when one source counted all steps of the day.
    pub source: Option<Source>,
}

pub async fn samples(
    pool: &PgPool,
    criteria: &ListCriteria<Timestamp>,
) -> Result<Page<StepSample>, sqlx::Error> {
    let join_source = join_source("sample");
    let range = criteria.range("sample.start_at", "sample.step_sample_id");
    let order_by = criteria.order_by("sample.start_at", "sample.step_sample_id");
    // A sample that crosses midnight is stored for both dates and listed for the first.
    let sql = format!(
        "SELECT sample.step_sample_id AS id, sample.start_at, sample.end_at, sample.steps, {SOURCE}
         FROM canonical_step_samples sample {join_source}
         WHERE sample.algorithm_version = $9
           AND {range} AND {SOURCE_FILTER}
           AND NOT EXISTS (
               SELECT FROM canonical_step_samples earlier
               WHERE earlier.step_sample_id = sample.step_sample_id AND earlier.algorithm_version = $9
                 AND earlier.date < sample.date
           )
         {order_by}"
    );
    let rows =
        criteria.query(sql, (criteria.from, criteria.to)).bind(ALGORITHM_VERSION).fetch_all(pool).await?;
    Ok(Page::new(&criteria.paging, "startAt", rows, |row: &StepSample| (row.start_at, row.id.into())))
}

/// The total of each local date that has steps.
pub async fn days(pool: &PgPool, criteria: &LocalDateCriteria) -> Result<Page<StepDay>, sqlx::Error> {
    let LocalDateCriteria { zone, list } = criteria;
    let join_source = join_source("day");
    let (range, keyset) = (within("bucket_start_at"), list.keyset("day.date", "0"));
    let order = list.paging.order().into_str();
    let sql = format!(
        "SELECT day.date, floor(sum(day.steps) + 0.5)::bigint AS steps,
                sum(day.sample_count)::bigint AS sample_count,
                CASE WHEN $8 AND count(*) = 1
                     THEN ROW(min(source.code), min(instance.provider_instance_id)) END AS source
         FROM (
             SELECT (bucket_start_at AT TIME ZONE $10)::date AS date, source_instance_id,
                    sum(value) AS steps, count(DISTINCT step_sample_id) AS sample_count
             FROM canonical_step_day_bucket_contributions
             WHERE algorithm_version = $9 AND {range}
             GROUP BY 1, 2
         ) day {join_source}
         WHERE {SOURCE_FILTER} AND {keyset}
         GROUP BY day.date ORDER BY day.date {order} LIMIT $7"
    );
    let rows = list
        .query(sql, criteria.instants())
        .bind(ALGORITHM_VERSION)
        .bind(zone.sql_name())
        .fetch_all(pool)
        .await?;
    Ok(Page::new(&list.paging, "date", rows, |row: &StepDay| (row.date, 0)))
}
