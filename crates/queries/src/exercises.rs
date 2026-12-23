//! What the logged sets of an exercise add up to, over all workouts and from one workout to the next.

use aqt_core::number::round_to_scalar_precision;
use aqt_core::record::wire::{WorkoutExercise, WorkoutSet};
use aqt_core::time::Timestamp;
use chrono::{DateTime, Utc};
use indexmap::IndexMap;
use serde::Serialize;
use sqlx::PgPool;
use sqlx::types::Json;
use utoipa::ToSchema;

use crate::criteria::SummaryCriteria;
use crate::source::Source;
use crate::workouts::ExerciseFilter;

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = ExerciseSummariesResponse)]
pub struct ExerciseSummaries {
    pub items: Vec<ExerciseSummary>,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExerciseSummary {
    pub title: String,
    pub exercise_template_id: Option<String>,
    pub workout_count: i64,
    pub set_count: i64,
    pub rep_count: i64,
    pub max_weight_kg: Option<f64>,
    pub volume_kg: Option<f64>,
    pub last_at: DateTime<Utc>,
    pub source: Option<Source>,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = ExerciseProgressResponse)]
pub struct ProgressReport {
    pub items: Vec<ExerciseProgress>,
    pub workouts_considered: usize,
    pub has_more_workouts: bool,
}

/// One exercise of one source, with its newest session first.
#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExerciseProgress {
    pub title: String,
    pub exercise_template_id: Option<String>,
    pub source: Option<Source>,
    pub sessions: Vec<ExerciseSession>,
    pub comparisons: Vec<ExerciseComparison>,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExerciseSession {
    pub start_at: DateTime<Utc>,
    pub working_sets: Vec<WorkoutSet>,
    pub warmup_sets: Vec<WorkoutSet>,
    pub assisted_sets: Vec<WorkoutSet>,
    /// Present when every working set has a weight and repetitions.
    pub working_volume_kg: Option<f64>,
}

/// How the best sets of a session differ from those of the session before.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExerciseComparison {
    pub start_at: DateTime<Utc>,
    pub previous_start_at: DateTime<Utc>,
    pub changes: Vec<SetComparison>,
}

/// Compares sets of one type and RPE. `repDelta` is for the same weight, `weightDeltaKg` for the same
/// repetitions.
#[serde_with::skip_serializing_none]
#[derive(Debug, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetComparison {
    #[serde(rename = "type")]
    pub kind: String,
    pub rpe: Option<f64>,
    pub effort_recorded: bool,
    pub weight_kg: f64,
    pub reps: i32,
    pub rep_delta: Option<i32>,
    pub weight_delta_kg: Option<f64>,
}

pub async fn summaries(
    pool: &PgPool,
    exercise: &ExerciseFilter,
    criteria: &SummaryCriteria,
) -> Result<ExerciseSummaries, sqlx::Error> {
    let mut items = sqlx::query_as!(
        ExerciseSummary,
        r#"SELECT performed.title AS "title!", performed.template_id AS exercise_template_id,
                  count(DISTINCT performed.workout_id) AS "workout_count!", count(*) AS "set_count!",
                  COALESCE(sum(performed.reps), 0)::bigint AS "rep_count!",
                  max(performed.weight_kg) AS max_weight_kg, sum(performed.volume_kg) AS volume_kg,
                  max(performed.start_at) AS "last_at!",
                  CASE WHEN $7 THEN ROW(source.code, instance.provider_instance_id) END AS "source?: Source"
           FROM workout_sets performed
           JOIN source_instances instance ON instance.id = performed.source_instance_id
           JOIN sources source ON source.id = instance.source_id
           WHERE performed.start_at >= COALESCE($1::timestamptz, '-infinity')
             AND performed.start_at < COALESCE($2::timestamptz, 'infinity')
             AND ($3::text IS NULL OR source.code = $3)
             AND ($4::text IS NULL OR instance.provider_instance_id = $4)
             AND ($5::text IS NULL OR strpos(lower(performed.title), lower($5)) > 0)
             AND ($6::text IS NULL OR performed.template_id = $6)
           GROUP BY instance.id, source.id, performed.title, performed.template_id
           ORDER BY max(performed.start_at) DESC, performed.title, instance.id, performed.template_id"#,
        criteria.from,
        criteria.to,
        criteria.source.provider(),
        criteria.source.account(),
        exercise.title,
        exercise.template_id,
        criteria.include_source
    )
    .fetch_all(pool)
    .await?;
    for item in &mut items {
        item.volume_kg = item.volume_kg.map(round_to_scalar_precision);
    }
    Ok(ExerciseSummaries { items })
}

/// Compares the sessions of each exercise in the newest `limit` workouts that match.
pub async fn progress(
    pool: &PgPool,
    exercise: &ExerciseFilter,
    criteria: &SummaryCriteria,
    limit: u32,
) -> Result<ProgressReport, sqlx::Error> {
    let mut workouts = sqlx::query_as!(
        MatchedWorkout,
        r#"SELECT workout.id, workout.start_at,
                  ROW(source.code, instance.provider_instance_id) AS "source!: Source",
                  matched.exercises AS "exercises!: Json<Vec<WorkoutExercise>>"
           FROM record_details workout
           JOIN ingestion_records record ON record.id = workout.ingestion_record_id
           JOIN source_instances instance ON instance.id = workout.source_instance_id
           JOIN sources source ON source.id = instance.source_id
           CROSS JOIN LATERAL (
               SELECT jsonb_agg(exercise.value ORDER BY exercise.position) AS exercises
               FROM jsonb_array_elements(record.normalized_record_json -> 'exercises')
                   WITH ORDINALITY AS exercise(value, position)
               WHERE ($5::text IS NULL OR strpos(lower(exercise.value ->> 'title'), lower($5)) > 0)
                 AND ($6::text IS NULL OR exercise.value ->> 'exerciseTemplateId' = $6)
           ) matched
           WHERE workout.record_type = 'workout' AND matched.exercises IS NOT NULL
             AND workout.start_at >= COALESCE($1::timestamptz, '-infinity')
             AND workout.start_at < COALESCE($2::timestamptz, 'infinity')
             AND ($3::text IS NULL OR source.code = $3)
             AND ($4::text IS NULL OR instance.provider_instance_id = $4)
           ORDER BY workout.start_at DESC, workout.id DESC LIMIT $7"#,
        criteria.from,
        criteria.to,
        criteria.source.provider(),
        criteria.source.account(),
        exercise.title,
        exercise.template_id,
        i64::from(limit) + 1
    )
    .fetch_all(pool)
    .await?;
    let has_more_workouts = workouts.len() > limit as usize;
    workouts.truncate(limit as usize);
    Ok(ProgressReport {
        workouts_considered: workouts.len(),
        items: compare_sessions(workouts, criteria.include_source),
        has_more_workouts,
    })
}

struct MatchedWorkout {
    id: i32,
    start_at: Timestamp,
    source: Source,
    exercises: Json<Vec<WorkoutExercise>>,
}

/// Exercises without a template are the same when their titles are.
#[derive(PartialEq, Eq, Hash)]
enum ExerciseKey {
    Template(String),
    Title(String),
}

impl ExerciseKey {
    fn of(exercise: &WorkoutExercise) -> Self {
        match &exercise.exercise_template_id {
            Some(id) if !id.trim().is_empty() => Self::Template(id.clone()),
            _ => Self::Title(exercise.title.trim().to_lowercase()),
        }
    }
}

struct History {
    title: String,
    trainings: Vec<Training>,
}

fn compare_sessions(workouts: Vec<MatchedWorkout>, include_source: bool) -> Vec<ExerciseProgress> {
    let mut histories: IndexMap<(Source, ExerciseKey), History> = IndexMap::new();
    for workout in workouts {
        for exercise in workout.exercises.0 {
            let history = histories
                .entry((workout.source.clone(), ExerciseKey::of(&exercise)))
                .or_insert_with(|| History { title: exercise.title.clone(), trainings: Vec::new() });
            match history.trainings.last_mut() {
                Some(training) if training.workout_id == workout.id => training.add(exercise.sets),
                _ => {
                    let mut training = Training::new(workout.id, workout.start_at);
                    training.add(exercise.sets);
                    history.trainings.push(training);
                }
            }
        }
    }
    histories
        .into_iter()
        .map(|((source, key), history)| ExerciseProgress {
            title: history.title,
            exercise_template_id: match key {
                ExerciseKey::Template(id) => Some(id),
                ExerciseKey::Title(_) => None,
            },
            source: include_source.then_some(source),
            comparisons: history.trainings.windows(2).map(|pair| pair[0].compare(&pair[1])).collect(),
            sessions: history.trainings.into_iter().map(Training::into_session).collect(),
        })
        .collect()
}

struct BestSet {
    kind: String,
    rpe: Option<f64>,
    weight_kg: f64,
    reps: i32,
}

/// Type and RPE of a set. The RPE is kept as bits because floats have no hash.
type Effort = (String, Option<u64>);

struct Training {
    workout_id: i32,
    start_at: Timestamp,
    working: Vec<WorkoutSet>,
    warmup: Vec<WorkoutSet>,
    assisted: Vec<WorkoutSet>,
    volume_kg: f64,
    measured_sets: usize,
    /// The set with the most repetitions at each weight.
    most_reps: IndexMap<(Effort, u64), BestSet>,
    /// The heaviest set at each number of repetitions.
    heaviest: IndexMap<(Effort, i32), BestSet>,
}

impl Training {
    fn new(workout_id: i32, start_at: Timestamp) -> Self {
        Self {
            workout_id,
            start_at,
            working: Vec::new(),
            warmup: Vec::new(),
            assisted: Vec::new(),
            volume_kg: 0.0,
            measured_sets: 0,
            most_reps: IndexMap::new(),
            heaviest: IndexMap::new(),
        }
    }

    fn add(&mut self, sets: Vec<WorkoutSet>) {
        for set in sets {
            let kind = set.kind.to_lowercase();
            if kind == "warmup" {
                self.warmup.push(set);
            } else if set.weight_kg.is_some_and(|weight| weight < 0.0) {
                self.assisted.push(set);
            } else {
                if let (Some(weight_kg), Some(reps)) = (set.weight_kg, set.reps) {
                    self.measure(&kind, set.rpe, weight_kg, reps);
                }
                self.working.push(set);
            }
        }
    }

    fn measure(&mut self, kind: &str, rpe: Option<f64>, weight_kg: f64, reps: i32) {
        self.volume_kg += weight_kg * f64::from(reps);
        self.measured_sets += 1;
        let effort = || (kind.to_owned(), rpe.map(f64::to_bits));
        let set = || BestSet { kind: kind.to_owned(), rpe, weight_kg, reps };
        let most_reps = self.most_reps.entry((effort(), weight_kg.to_bits())).or_insert_with(set);
        most_reps.reps = most_reps.reps.max(reps);
        let heaviest = self.heaviest.entry((effort(), reps)).or_insert_with(set);
        heaviest.weight_kg = heaviest.weight_kg.max(weight_kg);
    }

    fn compare(&self, previous: &Self) -> ExerciseComparison {
        let change = |set: &BestSet, rep_delta, weight_delta_kg| SetComparison {
            kind: set.kind.clone(),
            rpe: set.rpe,
            effort_recorded: set.rpe.is_some(),
            weight_kg: set.weight_kg,
            reps: set.reps,
            rep_delta,
            weight_delta_kg,
        };
        let more_reps = self.most_reps.iter().filter_map(|(key, set)| {
            let before = previous.most_reps.get(key)?;
            Some(change(set, Some(set.reps - before.reps), None))
        });
        let more_weight = self.heaviest.iter().filter_map(|(key, set)| {
            let before = previous.heaviest.get(key)?;
            Some(change(set, None, Some(round_to_scalar_precision(set.weight_kg - before.weight_kg))))
        });
        ExerciseComparison {
            start_at: self.start_at,
            previous_start_at: previous.start_at,
            changes: more_reps.chain(more_weight).collect(),
        }
    }

    fn into_session(self) -> ExerciseSession {
        let complete = self.measured_sets > 0 && self.measured_sets == self.working.len();
        ExerciseSession {
            start_at: self.start_at,
            working_sets: self.working,
            warmup_sets: self.warmup,
            assisted_sets: self.assisted,
            working_volume_kg: complete.then(|| round_to_scalar_precision(self.volume_kg)),
        }
    }
}
