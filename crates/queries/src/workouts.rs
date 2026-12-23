use aqt_core::number::round_to_scalar_precision;
use aqt_core::record::wire::WorkoutExercise;
use aqt_core::time::Timestamp;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use sqlx::types::Json;
use sqlx::{FromRow, PgPool};
use utoipa::ToSchema;

use crate::criteria::{ListCriteria, SOURCE, SOURCE_FILTER, join_source};
use crate::page::Page;
use crate::source::Source;

#[serde_with::skip_serializing_none]
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = WorkoutResponse)]
pub struct Workout {
    pub id: i32,
    pub provider_record_id: String,
    pub start_at: DateTime<Utc>,
    pub end_at: DateTime<Utc>,
    pub duration_seconds: i64,
    pub title: String,
    pub activity_type: Option<String>,
    pub notes: Option<String>,
    pub routine_id: Option<String>,
    pub set_count: usize,
    pub rep_count: i64,
    /// Weight times repetitions of all sets that have both. Assisted sets do not count.
    pub volume_kg: Option<f64>,
    pub exercises: Vec<WorkoutExercise>,
    #[schema(value_type = Option<Object>)]
    pub details: Option<Box<RawValue>>,
    pub source: Option<Source>,
    /// Other sources that recorded the same workout. Only a health day merges them.
    pub also_recorded_by: Option<Vec<Source>>,
    /// True when a health day holds another workout at the same time.
    pub possible_duplicate: Option<bool>,
}

impl Workout {
    /// Removes the free text and provider details that agents may not read.
    pub fn redact_notes(&mut self) {
        self.notes = None;
        self.details = None;
        for exercise in &mut self.exercises {
            exercise.notes = None;
        }
    }
}

/// Keeps workouts with an exercise that matches every given part.
#[derive(Debug, Clone, Default)]
pub struct ExerciseFilter {
    /// A part of the title in any case.
    pub title: Option<String>,
    pub template_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct WorkoutsCriteria {
    pub exercise: ExerciseFilter,
    pub list: ListCriteria<Timestamp>,
}

#[derive(FromRow)]
struct WorkoutRow {
    id: i32,
    start_at: Timestamp,
    end_at: Timestamp,
    record: Json<WorkoutRecord>,
    source: Option<Source>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkoutRecord {
    provider_record_id: String,
    title: String,
    activity_type: Option<String>,
    notes: Option<String>,
    routine_id: Option<String>,
    #[serde(default)]
    exercises: Vec<WorkoutExercise>,
    details: Option<Box<RawValue>>,
}

impl From<WorkoutRow> for Workout {
    fn from(row: WorkoutRow) -> Self {
        let Json(record) = row.record;
        let sets = || record.exercises.iter().flat_map(|exercise| &exercise.sets);
        let volume_kg = sets()
            .filter_map(|set| Some(set.weight_kg.filter(|weight| *weight >= 0.0)? * f64::from(set.reps?)))
            .reduce(|total, volume| total + volume);
        Self {
            id: row.id,
            provider_record_id: record.provider_record_id,
            start_at: row.start_at,
            end_at: row.end_at,
            duration_seconds: (row.end_at - row.start_at).num_seconds(),
            title: record.title,
            activity_type: record.activity_type,
            notes: record.notes,
            routine_id: record.routine_id,
            set_count: sets().count(),
            rep_count: sets().filter_map(|set| set.reps).map(i64::from).sum(),
            volume_kg: volume_kg.map(round_to_scalar_precision),
            exercises: record.exercises,
            details: record.details,
            source: row.source,
            also_recorded_by: None,
            possible_duplicate: None,
        }
    }
}

pub async fn list(pool: &PgPool, criteria: &WorkoutsCriteria) -> Result<Page<Workout>, sqlx::Error> {
    let WorkoutsCriteria { exercise, list } = criteria;
    let join_source = join_source("workout");
    let range = list.range("workout.start_at", "workout.id");
    let order_by = list.order_by("workout.start_at", "workout.id");
    let sql = format!(
        "SELECT workout.id, workout.start_at, workout.end_at,
                record.normalized_record_json AS record, {SOURCE}
         FROM record_details workout
         JOIN ingestion_records record ON record.id = workout.ingestion_record_id {join_source}
         WHERE workout.record_type = 'workout'
           AND {range} AND {SOURCE_FILTER}
           AND (($9::text IS NULL AND $10::text IS NULL) OR EXISTS (
               SELECT FROM jsonb_array_elements(record.normalized_record_json -> 'exercises') exercise
               WHERE ($9 IS NULL OR strpos(lower(exercise ->> 'title'), lower($9)) > 0)
                 AND ($10 IS NULL OR exercise ->> 'exerciseTemplateId' = $10)
           ))
         {order_by}"
    );
    let rows: Vec<WorkoutRow> = list
        .query(sql, (list.from, list.to))
        .bind(&exercise.title)
        .bind(&exercise.template_id)
        .fetch_all(pool)
        .await?;
    let workouts = rows.into_iter().map(Workout::from).collect();
    Ok(Page::new(&list.paging, "startAt", workouts, |workout: &Workout| {
        (workout.start_at, workout.id.into())
    }))
}
