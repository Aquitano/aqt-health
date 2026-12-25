//! Workouts. Records of the same one from several sources are joined: a log with sets describes it best, and a
//! watch adds what it measured.

use aqt_core::documents::{WORKOUT, Workout};
use aqt_core::metrics::{ASLEEP, HEART_RATE, workout_rank};
use aqt_core::number::round_to_scalar_precision;
use aqt_core::resolve::group_events;
use chrono::{DateTime, TimeDelta, Utc};
use futures::try_join;
use serde::Serialize;
use sqlx::PgPool;
use sqlx::types::Json;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::sources::{self, Source};

/// How much of a workout a caller may see.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notes {
    Shown,
    /// Notes are private, also from agents that read everything else.
    Hidden,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = Workout)]
pub struct WorkoutReport {
    pub id: Uuid,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    #[serde(flatten)]
    pub workout: Workout,
    pub source: Source,
    /// The same workout as other sources recorded it. Their values fill what is missing here.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub also_from: Vec<OtherRecord>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct OtherRecord {
    pub id: Uuid,
    pub source: Source,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkoutDetail {
    #[serde(flatten)]
    pub report: WorkoutReport,
    /// Measured while it lasted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heart_rate: Option<HeartRate>,
}

#[derive(Debug, PartialEq, Serialize, ToSchema)]
pub struct HeartRate {
    pub average: f64,
    pub min: f64,
    pub max: f64,
}

struct Record {
    id: Uuid,
    source_id: i16,
    rank: (bool, i16),
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    workout: Workout,
}

/// The workouts that start in `[from, to)`, newest first.
pub async fn between(
    pool: &PgPool,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    notes: Notes,
) -> Result<Vec<WorkoutReport>, sqlx::Error> {
    // A watch and a log of one workout can start on different sides of the edge.
    let margin = TimeDelta::hours(6);
    let earliest = from.checked_sub_signed(margin).unwrap_or(from);
    let latest = to.checked_add_signed(margin).unwrap_or(to);
    let rows = sqlx::query!(
        r#"SELECT documents.id, streams.source_id, sources.provider, start_at, COALESCE(end_at, start_at) AS "end_at!",
                  data AS "data: Json<Workout>"
           FROM documents JOIN streams ON streams.id = stream_id JOIN sources ON sources.id = streams.source_id
           WHERE kind = $1 AND start_at >= $2 AND start_at < $3"#,
        WORKOUT,
        earliest,
        latest
    )
    .fetch_all(pool);
    let (rows, sources) = try_join!(rows, sources::by_id(pool))?;
    let records = rows.into_iter().map(|row| Record {
        id: row.id,
        source_id: row.source_id,
        rank: (row.data.exercises.is_empty(), workout_rank(&row.provider)),
        start: row.start_at,
        end: row.end_at,
        workout: row.data.0,
    });
    let events = group_events(
        records.collect(),
        |record| (record.start, record.end),
        |record| record.rank,
        |event, record| event.iter().all(|known| known.source_id != record.source_id),
    );
    let mut workouts: Vec<WorkoutReport> = events
        .into_iter()
        .filter_map(|event| join(event, &sources))
        .filter(|workout| from <= workout.start && workout.start < to)
        .collect();
    if notes == Notes::Hidden {
        workouts.iter_mut().for_each(hide_notes);
    }
    workouts.sort_by_key(|workout| std::cmp::Reverse((workout.start, workout.id)));
    Ok(workouts)
}

fn join(event: Vec<Record>, sources: &sources::SourcesById) -> Option<WorkoutReport> {
    let mut records = event.into_iter();
    let Record { id, source_id, start, end, mut workout, .. } = records.next()?;
    let mut also_from = Vec::new();
    for Record { id, source_id, workout: other, .. } in records {
        workout.activity = workout.activity.or(other.activity);
        workout.energy_kcal = workout.energy_kcal.or(other.energy_kcal);
        workout.distance_meters = workout.distance_meters.or(other.distance_meters);
        workout.elevation_gain_meters = workout.elevation_gain_meters.or(other.elevation_gain_meters);
        workout.steps = workout.steps.or(other.steps);
        workout.average_heart_rate_bpm = workout.average_heart_rate_bpm.or(other.average_heart_rate_bpm);
        also_from.push(OtherRecord { id, source: sources.get(&source_id)?.clone() });
    }
    Some(WorkoutReport { id, start, end, workout, source: sources.get(&source_id)?.clone(), also_from })
}

fn hide_notes(report: &mut WorkoutReport) {
    report.workout.notes = None;
    report.workout.details = None;
    for exercise in &mut report.workout.exercises {
        exercise.notes = None;
    }
}

/// The workout that a record with this ID belongs to.
pub async fn find(pool: &PgPool, id: Uuid, notes: Notes) -> Result<Option<WorkoutDetail>, sqlx::Error> {
    let start =
        sqlx::query_scalar!("SELECT start_at FROM documents WHERE id = $1 AND kind = $2", id, WORKOUT)
            .fetch_optional(pool)
            .await?;
    let Some(start) = start else { return Ok(None) };
    let around = TimeDelta::days(1);
    let mut workouts = between(pool, start - around, start + around, notes).await?.into_iter();
    let is_wanted =
        |workout: &WorkoutReport| workout.id == id || workout.also_from.iter().any(|other| other.id == id);
    let Some(report) = workouts.find(is_wanted) else { return Ok(None) };
    let heart_rate = heart_rate(pool, &report).await?;
    Ok(Some(WorkoutDetail { report, heart_rate }))
}

async fn heart_rate(pool: &PgPool, workout: &WorkoutReport) -> Result<Option<HeartRate>, sqlx::Error> {
    let measured = sqlx::query!(
        r#"SELECT avg(value) AS "average!", min(value) AS "min!", max(value) AS "max!"
           FROM series JOIN samples ON samples.series_id = series.id JOIN streams ON streams.id = stream_id
           WHERE metric = $1 AND context <> $4 AND at >= $2 AND at <= $3
           GROUP BY source_id ORDER BY min(rank), source_id LIMIT 1"#,
        HEART_RATE,
        workout.start,
        workout.end,
        // The sensor in the bed is the best source of its nights, and may still be on when a workout starts.
        ASLEEP
    )
    .fetch_optional(pool)
    .await?;
    Ok(measured.map(|row| HeartRate {
        average: round_to_scalar_precision(row.average),
        min: row.min,
        max: row.max,
    }))
}
