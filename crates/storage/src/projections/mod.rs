//! Projections: the typed tables that reads use, built from the event log. They can always be rebuilt.

mod corrections;
mod records;
mod scalars;
mod steps;
mod wipe;

use std::collections::BTreeSet;

use aqt_core::ingestion::{MetricCounts, metric_kind};
use aqt_core::provider::{GOOGLE_HEALTH, ProviderCode};
use aqt_core::record::{HealthRecord, RecordData};
use aqt_core::steps::affected_dates;
use aqt_core::time::Timestamp;
use chrono::NaiveDate;
use sqlx::PgConnection;

pub use self::scalars::{ScalarTouch, refresh_all_canonical, refresh_canonical};
pub use self::wipe::wipe;

/// A record of the event log on its way into its projection.
#[derive(Debug, Clone)]
pub struct Projectable {
    pub ingestion_record_id: i32,
    pub record: HealthRecord,
}

/// The account a batch came from.
#[derive(Debug, Clone, Copy)]
pub struct Source<'a> {
    pub provider: &'a ProviderCode,
    pub instance_id: i32,
}

#[derive(Debug, Default)]
pub struct Projected {
    pub created: MetricCounts,
    /// Records that changed nothing because the projection already holds them or something newer.
    pub duplicates: usize,
    /// UTC days whose canonical steps have to be derived again.
    pub step_dates: BTreeSet<NaiveDate>,
    /// Scalar samples added or removed. Pass them to [`refresh_canonical`] in the same transaction.
    pub touched: Vec<ScalarTouch>,
}

/// One row for a projection table.
struct Row<'a, T> {
    ingestion_record_id: i32,
    provider_record_id: Option<&'a str>,
    data: &'a T,
}

#[derive(Default)]
struct Rows<'a> {
    steps: Vec<Row<'a, aqt_core::record::StepInterval>>,
    sleep_sessions: Vec<Row<'a, aqt_core::record::SleepSession>>,
    /// The summaries are copied from the event log, so their record IDs are enough.
    sleep_summaries: Vec<i32>,
    activity_summaries: Vec<i32>,
    daily_values: Vec<Row<'a, aqt_core::record::DailyValue>>,
    blood_pressure: Vec<Row<'a, aqt_core::record::BloodPressure>>,
    scalars: Vec<Row<'a, aqt_core::record::ScalarSample>>,
    workouts: Vec<Row<'a, aqt_core::record::Detail>>,
    data_points: Vec<Row<'a, aqt_core::record::Detail>>,
}

impl<'a> Rows<'a> {
    fn collect(records: impl Iterator<Item = &'a Projectable>) -> Self {
        let mut rows = Self::default();
        for Projectable { ingestion_record_id, record } in records {
            rows.push(*ingestion_record_id, record);
        }
        rows
    }

    fn push(&mut self, ingestion_record_id: i32, record: &'a HealthRecord) {
        let provider_record_id = record.provider_record_id.as_deref();
        macro_rules! row {
            ($data:expr) => {
                Row { ingestion_record_id, provider_record_id, data: $data }
            };
        }
        match &record.data {
            RecordData::StepInterval(data) => self.steps.push(row!(data)),
            RecordData::SleepSession(data) => self.sleep_sessions.push(row!(data)),
            RecordData::SleepSummary(_) => self.sleep_summaries.push(ingestion_record_id),
            RecordData::ActivitySummary(_) => self.activity_summaries.push(ingestion_record_id),
            RecordData::DailyMetric(data) => self.daily_values.push(row!(data)),
            RecordData::BloodPressure(data) => self.blood_pressure.push(row!(data)),
            RecordData::Scalar(data) => self.scalars.push(row!(data)),
            RecordData::Workout(data) => self.workouts.push(row!(data)),
            RecordData::DataPoint(data) => {
                self.data_points.push(row!(data));
                self.scalars.extend(data.series.iter().map(|reading| Row {
                    ingestion_record_id,
                    provider_record_id: Some(&reading.provider_record_id),
                    data: &reading.sample,
                }));
            }
            // Its work is done once the record it deletes is gone.
            RecordData::Deletion(_) => {}
        }
    }
}

impl Projected {
    /// Counts `inserted` new rows of `kind` and the rest of `offered` as duplicates.
    fn count(&mut self, kind: &str, offered: usize, inserted: usize) {
        if inserted > 0 {
            self.created.add(kind, inserted);
        }
        self.duplicates += offered - inserted;
    }
}

/// Writes one source's records into their projections, replacing earlier versions of the same records.
///
/// Takes the locks that serialize projection writes, in the order every writer uses: the event log table,
/// the scalar samples, then the source. The caller still has to refresh the canonical scalars.
pub async fn write(
    db: &mut PgConnection,
    source: Source<'_>,
    records: &[Projectable],
    now: Timestamp,
) -> Result<Projected, sqlx::Error> {
    let mut projected = Projected::default();
    if records.is_empty() {
        return Ok(projected);
    }
    scalars::lock(db).await?;
    lock_source(db, source.instance_id).await?;

    let mut corrections = corrections::apply(db, source, records).await?;
    let current: Vec<&Projectable> = records
        .iter()
        .filter(|record| {
            record.record.provider_record_id.is_none()
                || corrections.eligible.contains(&record.ingestion_record_id)
        })
        .collect();
    projected.duplicates = records.len() - current.len();
    projected.step_dates = std::mem::take(&mut corrections.step_dates);
    projected.touched = std::mem::take(&mut corrections.touched);
    let rows = Rows::collect(current.into_iter());
    let instance_id = source.instance_id;

    let inserted = if source.provider.as_str() == GOOGLE_HEALTH {
        steps::insert_google(db, instance_id, &rows.steps, &mut corrections.google_steps, now).await?
    } else {
        steps::insert(db, instance_id, &rows.steps, now).await?
    };
    projected.count(metric_kind::STEP_SAMPLES, rows.steps.len(), inserted.len());
    for step in rows.steps.iter().filter(|step| inserted.contains(&step.ingestion_record_id)) {
        projected.step_dates.extend(affected_dates(step.data.start_at, Some(step.data.end_at)));
    }

    let (sessions, stages) =
        records::insert_sleep_sessions(db, instance_id, &rows.sleep_sessions, now).await?;
    projected.count(metric_kind::SLEEP_SESSIONS, rows.sleep_sessions.len(), sessions);
    if sessions > 0 {
        projected.created.add(metric_kind::SLEEP_STAGES, stages);
    }
    let inserted = records::insert_sleep_summaries(db, instance_id, &rows.sleep_summaries, now).await?;
    projected.count(metric_kind::SLEEP_SUMMARIES, rows.sleep_summaries.len(), inserted);
    let inserted = records::insert_activity_summaries(db, instance_id, &rows.activity_summaries, now).await?;
    projected.count(metric_kind::ACTIVITY_SUMMARIES, rows.activity_summaries.len(), inserted);
    let inserted = records::insert_daily_values(db, instance_id, &rows.daily_values, now).await?;
    projected.count(metric_kind::DAILY_METRIC_VALUES, rows.daily_values.len(), inserted);
    let inserted = records::insert_blood_pressure(db, instance_id, &rows.blood_pressure, now).await?;
    projected.count(metric_kind::BLOOD_PRESSURE_MEASUREMENTS, rows.blood_pressure.len(), inserted);
    let inserted = records::insert_details(db, instance_id, "workout", &rows.workouts).await?;
    projected.count(metric_kind::WORKOUTS, rows.workouts.len(), inserted);
    let inserted = records::insert_details(db, instance_id, "data_point", &rows.data_points).await?;
    projected.count(metric_kind::DATA_POINTS, rows.data_points.len(), inserted);

    let touched = scalars::insert(db, instance_id, &rows.scalars, now).await?;
    let inserted = touched.iter().map(|touch| touch.samples as usize).sum::<usize>();
    projected.duplicates += rows.scalars.len() - inserted;
    let repaired = scalars::insert(db, instance_id, &corrections.missing_series(), now).await?;
    for touch in touched.iter().chain(&repaired) {
        projected.created.add(&touch.metric_type, touch.samples as usize);
    }
    projected.touched.extend(touched);
    projected.touched.extend(repaired);

    steps::record_decisions(db, &corrections.google_steps).await?;
    Ok(projected)
}

async fn lock_source(db: &mut PgConnection, source_instance_id: i32) -> Result<(), sqlx::Error> {
    const SOURCE_LOCKS: i32 = 384_730;
    sqlx::query("SELECT pg_advisory_xact_lock($1, $2)")
        .bind(SOURCE_LOCKS)
        .bind(source_instance_id)
        .execute(db)
        .await?;
    Ok(())
}
