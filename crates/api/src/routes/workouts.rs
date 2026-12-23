use std::sync::Arc;

use aqt_queries::criteria::{ListCriteria, SummaryCriteria};
use aqt_queries::exercises::{self, ExerciseSummaries, ProgressReport};
use aqt_queries::page::Page;
use aqt_queries::workouts::{self, ExerciseFilter, Workout, WorkoutsCriteria};
use aqt_services::App;
use axum::Json;
use axum::extract::State;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::auth::IsAgent;
use crate::error::ApiError;
use crate::openapi::READ;
use crate::params::{FromQuery, Limits, Params, Query};

pub fn readable() -> OpenApiRouter<Arc<App>> {
    OpenApiRouter::new()
        .routes(routes!(list_workouts))
        .routes(routes!(summarize_exercises))
        .routes(routes!(get_exercise_progress))
}

impl FromQuery for ExerciseFilter {
    fn read(query: &mut Query<'_>) -> Self {
        Self {
            title: query.text("exercise", "Part of an exercise title, in any case."),
            template_id: query
                .text("exerciseTemplateId", "The exact exercise template, whatever its title is now."),
        }
    }
}

impl FromQuery for WorkoutsCriteria {
    fn read(query: &mut Query<'_>) -> Self {
        Self { list: ListCriteria::read(query), exercise: ExerciseFilter::read(query) }
    }
}

/// List workouts with exercises, sets, reps and weights
///
/// Filters by the start of the workout. Every source reports its own workouts. The exercise filters return
/// whole workouts. The volume adds weight times reps of every set that has both, warmups included.
#[utoipa::path(
    get, path = "/api/v2/workouts", tag = READ, params(Params<WorkoutsCriteria>),
    responses((status = 200, description = "The workouts", body = Page<Workout>)),
)]
async fn list_workouts(
    State(app): State<Arc<App>>,
    IsAgent(is_agent): IsAgent,
    Params(criteria): Params<WorkoutsCriteria>,
) -> Result<Json<Page<Workout>>, ApiError> {
    let mut page = workouts::list(&app.pool, &criteria).await?;
    if is_agent {
        page.items.iter_mut().for_each(Workout::redact_notes);
    }
    Ok(Json(page))
}

struct ExerciseCriteria {
    exercise: ExerciseFilter,
    summary: SummaryCriteria,
}

impl FromQuery for ExerciseCriteria {
    fn read(query: &mut Query<'_>) -> Self {
        Self { summary: SummaryCriteria::read(query), exercise: ExerciseFilter::read(query) }
    }
}

/// Summarize logged sets by exercise, template and source
///
/// Returns the number of workouts, sets and reps, the heaviest weight and the total volume, warmups included.
/// Assisted sets have a negative weight and count only as sets and reps.
#[utoipa::path(
    get, path = "/api/v2/workouts/exercises", tag = READ, params(Params<ExerciseCriteria>),
    responses((status = 200, description = "The exercises", body = ExerciseSummaries)),
)]
async fn summarize_exercises(
    State(app): State<Arc<App>>,
    Params(ExerciseCriteria { exercise, summary }): Params<ExerciseCriteria>,
) -> Result<Json<ExerciseSummaries>, ApiError> {
    Ok(Json(exercises::summaries(&app.pool, &exercise, &summary).await?))
}

struct ProgressCriteria {
    exercises: ExerciseCriteria,
    limit: u32,
}

impl FromQuery for ProgressCriteria {
    fn read(query: &mut Query<'_>) -> Self {
        let exercises = ExerciseCriteria::read(query);
        let limit = "Maximum number of matching workouts to compare, newest first.";
        Self { exercises, limit: query.integer("limit", limit, Limits { default: 12, min: 1, max: 50 }) }
    }
}

/// Compare working sets for each exercise and source
///
/// Groups the newest matching workouts by source and exercise template, or by title without a template.
/// Compares the best reps at the same weight and the best weight at the same reps, for sets of the same type
/// and RPE. Warmups and assisted sets are listed separately.
#[utoipa::path(
    get, path = "/api/v2/workouts/progress", tag = READ, params(Params<ProgressCriteria>),
    responses((status = 200, description = "Progress by exercise", body = ProgressReport)),
)]
async fn get_exercise_progress(
    State(app): State<Arc<App>>,
    Params(ProgressCriteria { exercises, limit }): Params<ProgressCriteria>,
) -> Result<Json<ProgressReport>, ApiError> {
    let ExerciseCriteria { exercise, summary } = exercises;
    Ok(Json(exercises::progress(&app.pool, &exercise, &summary, limit).await?))
}
