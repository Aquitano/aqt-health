//! What the logged sets of an exercise add up to: how often, how much, and the best ones.

use std::collections::HashMap;

use aqt_core::documents::{Exercise, Set};
use aqt_core::number::round_half_even;
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgPool;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::workouts::{self, Notes, WorkoutReport};

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExerciseSummary {
    /// The ID of the exercise at its source, or its title where it has none.
    pub key: String,
    pub title: String,
    pub workouts: usize,
    /// Without warm-ups, like everything that follows.
    pub sets: usize,
    pub reps: i64,
    pub volume_kg: f64,
    pub last_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heaviest: Option<Best>,
    /// The highest estimated one-repetition maximum.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strongest: Option<Best>,
}

/// A set that was the best so far.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Best {
    pub weight_kg: f64,
    pub reps: i32,
    /// Weight for one repetition by Epley's formula. Missing above ten repetitions, where it says little.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimated_max_kg: Option<f64>,
    pub at: DateTime<Utc>,
    pub workout_id: Uuid,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExerciseDetail {
    #[serde(flatten)]
    pub summary: ExerciseSummary,
    /// Newest first.
    pub sessions: Vec<ExerciseSession>,
}

/// An exercise in one workout.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExerciseSession {
    pub workout_id: Uuid,
    pub at: DateTime<Utc>,
    pub sets: Vec<Set>,
    pub volume_kg: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strongest: Option<Best>,
}

/// Every exercise that was ever logged, the last one first.
pub async fn summaries(pool: &PgPool) -> Result<Vec<ExerciseSummary>, sqlx::Error> {
    let mut exercises: Vec<ExerciseDetail> = all(pool).await?.into_values().collect();
    exercises
        .sort_by(|a, b| (b.summary.last_at, &a.summary.title).cmp(&(a.summary.last_at, &b.summary.title)));
    Ok(exercises.into_iter().map(|exercise| exercise.summary).collect())
}

pub async fn find(pool: &PgPool, key: &str, limit: usize) -> Result<Option<ExerciseDetail>, sqlx::Error> {
    let mut exercise = all(pool).await?.remove(key);
    if let Some(exercise) = &mut exercise {
        exercise.sessions.truncate(limit);
    }
    Ok(exercise)
}

/// Reads every workout. A lifetime of them is a few megabytes.
async fn all(pool: &PgPool) -> Result<HashMap<String, ExerciseDetail>, sqlx::Error> {
    let ever = (DateTime::UNIX_EPOCH, DateTime::from_timestamp_secs(i64::from(u32::MAX)).unwrap_or_default());
    let workouts = workouts::between(pool, ever.0, ever.1, Notes::Hidden).await?;
    let mut exercises = HashMap::new();
    for workout in &workouts {
        for exercise in &workout.workout.exercises {
            add(&mut exercises, workout, exercise);
        }
    }
    Ok(exercises)
}

/// Workouts come newest first, so the first title of an exercise is its current one.
fn add(exercises: &mut HashMap<String, ExerciseDetail>, workout: &WorkoutReport, exercise: &Exercise) {
    let key = exercise.template_id.as_ref().unwrap_or(&exercise.title);
    let detail = exercises.entry(key.clone()).or_insert_with(|| ExerciseDetail {
        summary: ExerciseSummary {
            key: key.clone(),
            title: exercise.title.clone(),
            workouts: 0,
            sets: 0,
            reps: 0,
            volume_kg: 0.0,
            last_at: workout.start,
            heaviest: None,
            strongest: None,
        },
        sessions: Vec::new(),
    });
    let summary = &mut detail.summary;
    let is_new_workout = detail.sessions.last().is_none_or(|session| session.workout_id != workout.id);
    if is_new_workout {
        summary.workouts += 1;
        detail.sessions.push(ExerciseSession {
            workout_id: workout.id,
            at: workout.start,
            sets: Vec::new(),
            volume_kg: 0.0,
            strongest: None,
        });
    }
    let session = detail.sessions.last_mut().expect("a session was just added");
    session.sets.extend(exercise.sets.iter().cloned());
    for set in exercise.sets.iter().filter(|set| set.kind != "warmup") {
        summary.sets += 1;
        summary.reps += i64::from(set.reps.unwrap_or_default());
        let (Some(weight_kg), Some(reps)) = (set.weight_kg.filter(|kg| *kg > 0.0), set.reps) else {
            continue;
        };
        if reps < 1 {
            continue;
        }
        let volume = weight_kg * f64::from(reps);
        summary.volume_kg += volume;
        session.volume_kg += volume;
        let estimated_max_kg = estimated_max(weight_kg, reps);
        let set = Best { weight_kg, reps, estimated_max_kg, at: workout.start, workout_id: workout.id };
        // Of equal ones the first counts, and workouts come newest first.
        let is_better = |best: &Option<Best>, value: fn(&Best) -> (f64, i32)| {
            best.as_ref().is_none_or(|best| value(&set) >= value(best))
        };
        if is_better(&summary.heaviest, |best| (best.weight_kg, best.reps)) {
            summary.heaviest = Some(set.clone());
        }
        let strength = |best: &Best| (best.estimated_max_kg.unwrap_or_default(), 0);
        if estimated_max_kg.is_some() && is_better(&summary.strongest, strength) {
            summary.strongest = Some(set.clone());
        }
        if estimated_max_kg.is_some() && is_better(&session.strongest, strength) {
            session.strongest = Some(set);
        }
    }
}

fn estimated_max(weight_kg: f64, reps: i32) -> Option<f64> {
    match reps {
        1 => Some(weight_kg),
        2..=10 => Some(round_half_even(weight_kg * (1.0 + f64::from(reps) / 30.0), 1)),
        _ => None,
    }
}
