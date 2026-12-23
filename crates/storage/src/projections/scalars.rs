//! Scalar samples and their `canonical` flag.
//!
//! The flag must always equal the `scalar_canonical_rule` view. Whoever adds or removes samples, or
//! changes provider ranks, refreshes the flags the change can affect in the same transaction.

use std::collections::BTreeMap;

use aqt_core::metrics::{MetricFamily, ScalarMetric};
use aqt_core::record::ScalarSample;
use aqt_core::time::Timestamp;
use chrono::TimeDelta;
use sqlx::postgres::PgArguments;
use sqlx::query::QueryAs;
use sqlx::{AssertSqlSafe, FromRow, PgConnection, Postgres};

use super::Row;

/// Samples of one metric added or removed between two times at most an hour apart.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct ScalarTouch {
    pub metric_type: String,
    pub from_at: Timestamp,
    pub to_at: Timestamp,
    pub samples: i64,
}

/// The canonical rule compares samples of different sources inside bins of this size.
const BIN: TimeDelta = TimeDelta::seconds(30);
/// How far the canonical rule looks for a body measurement repeated under a shifted timezone.
const ECHO_REACH: TimeDelta = TimeDelta::hours(14);
/// Checking an hour of samples again costs less than another range in the statement.
const MERGE_GAP: TimeDelta = TimeDelta::hours(1);

/// Lets one transaction at a time change scalar samples. The lock per source is not enough: two sources
/// writing into one bin would each refresh the flags without seeing the other's samples.
pub(super) async fn lock(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    const SCALAR_SAMPLES_LOCK: i32 = 384_731;
    sqlx::query("LOCK TABLE ingestion_records IN ROW EXCLUSIVE MODE").execute(&mut *db).await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1, 0)").bind(SCALAR_SAMPLES_LOCK).execute(db).await?;
    Ok(())
}

/// Wraps a change that returns `metric_type, measured_at` so that it reports hourly ranges, not rows.
fn touching<'q>(change: &str) -> QueryAs<'q, Postgres, ScalarTouch, PgArguments> {
    sqlx::query_as(AssertSqlSafe(format!(
        "WITH changed AS ({change} RETURNING metric_type, measured_at)
         SELECT metric_type, min(measured_at) AS from_at, max(measured_at) AS to_at, count(*) AS samples
         FROM changed GROUP BY metric_type, date_bin('1 hour', measured_at, 'epoch')"
    )))
}

/// Samples that are already stored are skipped. They are found by provider record ID, or by time and
/// metric for sources that send none.
pub(super) async fn insert(
    db: &mut PgConnection,
    source_instance_id: i32,
    rows: &[Row<'_, ScalarSample>],
    now: Timestamp,
) -> Result<Vec<ScalarTouch>, sqlx::Error> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let ingestion_record_ids: Vec<i32> = rows.iter().map(|row| row.ingestion_record_id).collect();
    let provider_record_ids: Vec<Option<&str>> = rows.iter().map(|row| row.provider_record_id).collect();
    let measured_at: Vec<Timestamp> = rows.iter().map(|row| row.data.measured_at).collect();
    let metric_types: Vec<&'static str> = rows.iter().map(|row| row.data.metric.metric_type).collect();
    let values: Vec<f64> = rows.iter().map(|row| row.data.value).collect();
    let contexts: Vec<Option<&'static str>> = rows.iter().map(|row| row.data.context).collect();
    let segments: Vec<Option<&'static str>> = rows.iter().map(|row| row.data.segment).collect();
    touching(
        "INSERT INTO scalar_samples (
            source_instance_id, ingestion_record_id, provider_record_id, measured_at, metric_type, value, context,
            segment, created_at
         )
         SELECT $1, r.*, $9 FROM UNNEST(
            $2::int[], $3::text[], $4::timestamptz[], $5::text[], $6::float8[], $7::text[], $8::text[]
         ) r
         ON CONFLICT DO NOTHING",
    )
    .bind(source_instance_id)
    .bind(ingestion_record_ids)
    .bind(provider_record_ids)
    .bind(measured_at)
    .bind(metric_types)
    .bind(values)
    .bind(contexts)
    .bind(segments)
    .bind(now)
    .fetch_all(db)
    .await
}

pub(super) async fn delete(db: &mut PgConnection, ids: &[i64]) -> Result<Vec<ScalarTouch>, sqlx::Error> {
    touching("DELETE FROM scalar_samples WHERE id = ANY($1)").bind(ids).fetch_all(db).await
}

pub(super) async fn delete_by_record(
    db: &mut PgConnection,
    ingestion_record_ids: &[i32],
) -> Result<Vec<ScalarTouch>, sqlx::Error> {
    touching("DELETE FROM scalar_samples WHERE ingestion_record_id = ANY($1)")
        .bind(ingestion_record_ids)
        .fetch_all(db)
        .await
}

/// Deletes the samples that belong to the heart rate series of these data points.
pub(super) async fn delete_series(
    db: &mut PgConnection,
    record_detail_ids: &[i64],
) -> Result<Vec<ScalarTouch>, sqlx::Error> {
    touching(
        "DELETE FROM scalar_samples WHERE ingestion_record_id IN (
            SELECT ingestion_record_id FROM record_details WHERE id = ANY($1) AND data_type = 'heart-rate'
         )",
    )
    .bind(record_detail_ids)
    .fetch_all(db)
    .await
}

/// Deletes the samples of data points that start in the range, wherever the samples themselves lie.
pub(super) async fn wipe_series(
    db: &mut PgConnection,
    (start, end): (Timestamp, Timestamp),
) -> Result<Vec<ScalarTouch>, sqlx::Error> {
    touching(
        "DELETE FROM scalar_samples WHERE ingestion_record_id IN (
            SELECT ingestion_record_id FROM record_details
            WHERE record_type = 'data_point' AND data_type = 'heart-rate' AND start_at >= $1 AND start_at < $2
         )",
    )
    .bind(start)
    .bind(end)
    .fetch_all(db)
    .await
}

/// Deletes samples measured in the range. A series owns all its samples, even across midnight, so those
/// are left to [`wipe_series`].
pub(super) async fn wipe(
    db: &mut PgConnection,
    (start, end): (Timestamp, Timestamp),
) -> Result<Vec<ScalarTouch>, sqlx::Error> {
    touching(
        "DELETE FROM scalar_samples sample
         WHERE metric_type IN (SELECT metric_type FROM metric_catalog) AND measured_at >= $1 AND measured_at < $2
           AND NOT EXISTS (
               SELECT 1 FROM record_details detail
               WHERE detail.ingestion_record_id = sample.ingestion_record_id AND detail.data_type = 'heart-rate'
           )",
    )
    .bind(start)
    .bind(end)
    .fetch_all(db)
    .await
}

/// Refreshes every flag that the touched samples can affect.
pub async fn refresh_canonical(db: &mut PgConnection, touched: &[ScalarTouch]) -> Result<(), sqlx::Error> {
    if touched.is_empty() {
        return Ok(());
    }
    lock(db).await?;
    let windows = windows_around(touched);
    let metric_types: Vec<&str> = windows.iter().map(|window| window.metric_type).collect();
    let start: Vec<Timestamp> = windows.iter().map(|window| window.start).collect();
    let end: Vec<Timestamp> = windows.iter().map(|window| window.end).collect();
    // `EXISTS` would let the planner evaluate the view for every stored sample. A count probes it for the
    // samples in range only.
    sqlx::query!(
        "UPDATE scalar_samples s
         SET canonical = NOT s.canonical
         FROM UNNEST($1::text[], $2::timestamptz[], $3::timestamptz[]) AS touched(metric_type, start_at, end_at)
         WHERE s.metric_type = touched.metric_type
           AND s.measured_at >= touched.start_at AND s.measured_at < touched.end_at
           AND s.canonical <> (SELECT count(*) > 0 FROM scalar_canonical_rule rule WHERE rule.id = s.id)",
        &metric_types as _,
        &start,
        &end
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Recomputes every flag, for a change to provider ranks or metric families.
pub async fn refresh_all_canonical(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    lock(db).await?;
    sqlx::query!(
        "UPDATE scalar_samples s
         SET canonical = NOT s.canonical
         WHERE s.canonical <> EXISTS (SELECT 1 FROM scalar_canonical_rule rule WHERE rule.id = s.id)"
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Samples of one metric measured in `[start, end)`.
#[derive(Debug, PartialEq)]
struct Window<'a> {
    metric_type: &'a str,
    start: Timestamp,
    end: Timestamp,
}

/// Whole bins around the touched samples, wider for body measurements. Windows only merge when they are
/// close, so a batch that also corrects a months-old sample does not check everything in between.
fn windows_around(touched: &[ScalarTouch]) -> Vec<Window<'_>> {
    let mut by_metric: BTreeMap<&str, Vec<(Timestamp, Timestamp)>> = BTreeMap::new();
    for touch in touched {
        by_metric.entry(&touch.metric_type).or_default().push((touch.from_at, touch.to_at));
    }
    let mut windows: Vec<Window> = Vec::new();
    for (metric_type, mut ranges) in by_metric {
        let is_body = ScalarMetric::find(metric_type)
            .is_some_and(|metric| metric.family == MetricFamily::BodyMeasurement);
        let reach = if is_body { ECHO_REACH } else { TimeDelta::zero() };
        ranges.sort_unstable();
        for (from, to) in ranges {
            let (start, end) = (bin_start(from) - reach, bin_start(to) + BIN + reach);
            match windows.last_mut() {
                Some(last) if last.metric_type == metric_type && start <= last.end + MERGE_GAP => {
                    last.end = last.end.max(end);
                }
                _ => windows.push(Window { metric_type, start, end }),
            }
        }
    }
    windows
}

fn bin_start(at: Timestamp) -> Timestamp {
    let into_bin = at.timestamp().rem_euclid(BIN.num_seconds());
    at - TimeDelta::seconds(into_bin) - TimeDelta::nanoseconds(at.timestamp_subsec_nanos().into())
}

#[cfg(test)]
mod tests {
    use aqt_core::time::parse_instant;

    use super::*;

    fn at(value: &str) -> Timestamp {
        parse_instant(value).expect("instant")
    }

    fn touch(metric_type: &str, from: &str, to: &str) -> ScalarTouch {
        ScalarTouch { metric_type: metric_type.to_owned(), from_at: at(from), to_at: at(to), samples: 1 }
    }

    #[test]
    fn close_windows_merge_and_distant_ones_stay_apart() {
        let touched = [
            touch("heart_rate", "2026-01-01T10:00:10.5Z", "2026-01-01T10:59:50Z"),
            touch("heart_rate", "2026-01-01T11:30:00Z", "2026-01-01T11:30:00Z"),
            touch("heart_rate", "2026-06-01T00:00:00Z", "2026-06-01T00:00:00Z"),
        ];
        let windows: Vec<_> = windows_around(&touched).iter().map(|w| (w.start, w.end)).collect();
        assert_eq!(
            windows,
            [
                (at("2026-01-01T10:00:00Z"), at("2026-01-01T11:30:30Z")),
                (at("2026-06-01T00:00:00Z"), at("2026-06-01T00:00:30Z")),
            ]
        );
    }

    #[test]
    fn body_measurements_reach_across_timezones() {
        let touched = [touch("weight", "2026-01-02T06:00:00Z", "2026-01-02T06:00:00Z")];
        let windows = windows_around(&touched);
        assert_eq!(windows[0].start, at("2026-01-01T16:00:00Z"));
        assert_eq!(windows[0].end, at("2026-01-02T20:00:30Z"));
    }
}
