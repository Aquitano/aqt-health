use std::sync::Arc;

use aqt_core::metrics::{Aggregate, Metric};
use aqt_core::time::parse_date;
use aqt_core::validation::IssueCode;
use aqt_queries::Days;
use aqt_queries::brief::{self, Brief};
use aqt_queries::days::{self as day_queries, Day, DayDetail};
use aqt_queries::exercises::{self, ExerciseDetail, ExerciseSummary};
use aqt_queries::metrics::{self, MetricInfo, RawValue};
use aqt_queries::sleep::{self, SleepSession};
use aqt_queries::values::{self, Point, Resolution};
use aqt_queries::workouts::{self, WorkoutDetail, WorkoutReport};
use aqt_services::App;
use axum::Json;
use axum::extract::State;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use super::{Items, Length, Page, days, page, zone};
use crate::error::ApiError;
use crate::extract::{Path, Query, Viewer};
use crate::openapi::READ;

pub fn endpoints() -> OpenApiRouter<Arc<App>> {
    OpenApiRouter::new()
        .routes(routes!(get_brief))
        .routes(routes!(list_days))
        .routes(routes!(get_day))
        .routes(routes!(list_metrics))
        .routes(routes!(get_metric))
        .routes(routes!(list_metric_values))
        .routes(routes!(list_sleep))
        .routes(routes!(list_workouts))
        .routes(routes!(get_workout))
        .routes(routes!(list_exercises))
        .routes(routes!(get_exercise))
}

const YEAR: i64 = 366;

/// Local days, both included.
#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct DaysQuery {
    first: Option<NaiveDate>,
    /// Today when left out.
    last: Option<NaiveDate>,
    /// Decides where days start, such as `Europe/Vienna`. The server has a default.
    timezone: Option<String>,
}

impl DaysQuery {
    fn read(&self, app: &App, length: Length) -> Result<Days, ApiError> {
        days(app, (self.first, self.last), self.timezone.as_deref(), length)
    }
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct DayQuery {
    /// Decides where the day starts, such as `Europe/Vienna`. The server has a default.
    timezone: Option<String>,
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct BriefQuery {
    /// Today when left out.
    date: Option<NaiveDate>,
    /// Decides where the day starts, such as `Europe/Vienna`. The server has a default.
    timezone: Option<String>,
}

/// How last night and yesterday compare with what is usual
#[utoipa::path(get, path = "/brief", tag = READ, params(BriefQuery), responses((status = 200, body = Brief)))]
async fn get_brief(
    State(app): State<Arc<App>>,
    Query(query): Query<BriefQuery>,
) -> Result<Json<Brief>, ApiError> {
    let zone = zone(&app, query.timezone.as_deref())?;
    let date = query.date.unwrap_or_else(|| zone.date_of(app.clock.now()));
    Ok(Json(brief::brief(&app.pool, date, &zone).await?))
}

/// The main numbers of each day
///
/// One row per day with every metric that has a value, the main sleep and the workouts. Thirty days when `first`
/// is left out, at most a year.
#[utoipa::path(get, path = "/days", tag = READ, params(DaysQuery), responses((status = 200, body = Items<Day>)))]
async fn list_days(
    State(app): State<Arc<App>>,
    Query(query): Query<DaysQuery>,
) -> Result<Json<Items<Day>>, ApiError> {
    let days = query.read(&app, Length { default: 30, longest: YEAR })?;
    Ok(Json(Items { items: day_queries::list(&app.pool, &days).await? }))
}

/// Everything of one day
#[utoipa::path(
    get, path = "/days/{date}", tag = READ,
    params(("date" = String, Path, description = "A date such as `2026-12-01`, or `today`"), DayQuery),
    responses((status = 200, body = DayDetail)),
)]
async fn get_day(
    State(app): State<Arc<App>>,
    Path(date): Path<String>,
    Query(query): Query<DayQuery>,
    Viewer(notes): Viewer,
) -> Result<Json<DayDetail>, ApiError> {
    let zone = zone(&app, query.timezone.as_deref())?;
    let date = match &*date {
        "today" => zone.date_of(app.clock.now()),
        date => parse_date(date).ok_or_else(|| {
            ApiError::invalid_field(
                "date",
                IssueCode::InvalidFormat,
                "must be a date such as 2026-12-01, or today",
            )
        })?,
    };
    let day = Days { first: date, last: date, zone };
    Ok(Json(day_queries::find(&app.pool, &day, notes).await?))
}

/// Every metric, and what is stored of it
#[utoipa::path(get, path = "/metrics", tag = READ, responses((status = 200, body = Items<MetricInfo>)))]
async fn list_metrics(State(app): State<Arc<App>>) -> Result<Json<Items<MetricInfo>>, ApiError> {
    Ok(Json(Items { items: metrics::catalog(&app.pool).await? }))
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct MetricQuery {
    first: Option<NaiveDate>,
    /// Today when left out.
    last: Option<NaiveDate>,
    /// Decides where days start, such as `Europe/Vienna`. The server has a default.
    timezone: Option<String>,
    /// `day` when left out.
    #[param(inline)]
    resolution: Option<Resolution>,
    /// Only values of one situation, such as `sleep`.
    context: Option<String>,
}

/// A metric over time.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct MetricOverTime {
    #[schema(value_type = String)]
    metric: &'static str,
    #[schema(value_type = String)]
    unit: &'static str,
    /// Whether the values are sums or means.
    aggregate: Aggregate,
    resolution: Resolution,
    points: Vec<Point>,
}

/// A metric over time
///
/// Amounts such as steps are added up, and measurements such as the heart rate are averaged. Where several sources
/// measured the same, the best one counts.
#[utoipa::path(
    get, path = "/metrics/{metric}", tag = READ,
    params(("metric" = String, Path), MetricQuery),
    responses((status = 200, body = MetricOverTime), (status = 404)),
)]
async fn get_metric(
    State(app): State<Arc<App>>,
    Path(code): Path<String>,
    Query(query): Query<MetricQuery>,
) -> Result<Json<MetricOverTime>, ApiError> {
    let metric = find_metric(&code, query.context.as_deref())?;
    let resolution = query.resolution.unwrap_or(Resolution::Day);
    let length = match resolution {
        Resolution::QuarterHour => Length { default: 1, longest: 92 },
        Resolution::Hour => Length { default: 7, longest: YEAR },
        Resolution::Day => Length { default: 30, longest: 10 * YEAR },
        Resolution::Week | Resolution::Month => Length { default: YEAR, longest: 100 * YEAR },
    };
    let days = days(&app, (query.first, query.last), query.timezone.as_deref(), length)?;
    let points = values::over_time(&app.pool, metric, query.context.as_deref(), &days, resolution).await?;
    let (code, unit, aggregate) = (metric.code, metric.unit, metric.aggregate);
    Ok(Json(MetricOverTime { metric: code, unit, aggregate, resolution, points }))
}

#[derive(Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct ValuesQuery {
    first: Option<NaiveDate>,
    /// Today when left out.
    last: Option<NaiveDate>,
    /// Decides where days start, such as `Europe/Vienna`. The server has a default.
    timezone: Option<String>,
    /// Only values of one situation, such as `sleep`.
    context: Option<String>,
    /// Only values of one source.
    source_id: Option<i16>,
    #[param(minimum = 1, maximum = 10000, default = 100)]
    limit: Option<i64>,
    offset: Option<i64>,
}

/// The values of a metric as its sources sent them
///
/// Oldest first, and including those that do not count because a better source measured the same. Today when `first`
/// is left out.
#[utoipa::path(
    get, path = "/metrics/{metric}/values", tag = READ,
    params(("metric" = String, Path), ValuesQuery),
    responses((status = 200, body = Page<RawValue>), (status = 404)),
)]
async fn list_metric_values(
    State(app): State<Arc<App>>,
    Path(code): Path<String>,
    Query(query): Query<ValuesQuery>,
) -> Result<Json<Page<RawValue>>, ApiError> {
    let metric = find_metric(&code, query.context.as_deref())?;
    let length = Length { default: 1, longest: 100 * YEAR };
    let days = days(&app, (query.first, query.last), query.timezone.as_deref(), length)?;
    let (limit, offset) = page(query.limit, query.offset, 10_000)?;
    let context = query.context.as_deref();
    let part = (limit + 1, offset);
    let values = metrics::raw(&app.pool, metric, context, query.source_id, &days, part).await?;
    Ok(Json(Page::new(values, (limit, offset))))
}

fn find_metric(code: &str, context: Option<&str>) -> Result<&'static Metric, ApiError> {
    let metric = Metric::find(code).ok_or_else(|| {
        ApiError::not_found(format!("There is no metric '{code}'. GET /metrics lists them"))
    })?;
    if let Some(context) = context.filter(|context| !metric.contexts.contains(context)) {
        let message = format!("{code} has no context '{context}'");
        return Err(ApiError::invalid_field("context", IssueCode::UnsupportedValue, message));
    }
    Ok(metric)
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct SleepQuery {
    first: Option<NaiveDate>,
    /// Today when left out.
    last: Option<NaiveDate>,
    /// Decides where days start, such as `Europe/Vienna`. The server has a default.
    timezone: Option<String>,
    /// Include every stage of a night.
    #[serde(default)]
    stages: bool,
}

/// Nights and naps by the day they end on
///
/// Thirty days when `first` is left out, at most ten years, and a year with stages.
#[utoipa::path(
    get, path = "/sleep", tag = READ, params(SleepQuery),
    responses((status = 200, body = Items<SleepSession>)),
)]
async fn list_sleep(
    State(app): State<Arc<App>>,
    Query(query): Query<SleepQuery>,
) -> Result<Json<Items<SleepSession>>, ApiError> {
    let longest = if query.stages { YEAR } else { 10 * YEAR };
    let length = Length { default: 30, longest };
    let days = days(&app, (query.first, query.last), query.timezone.as_deref(), length)?;
    let mut items = sleep::sessions(&app.pool, &days).await?;
    if !query.stages {
        items.iter_mut().for_each(|session| session.stages.clear());
    }
    Ok(Json(Items { items }))
}

/// Workouts, newest first
///
/// Thirty days when `first` is left out, at most a year. One that several sources recorded is there once.
#[utoipa::path(
    get, path = "/workouts", tag = READ, params(DaysQuery),
    responses((status = 200, body = Items<WorkoutReport>)),
)]
async fn list_workouts(
    State(app): State<Arc<App>>,
    Query(query): Query<DaysQuery>,
    Viewer(notes): Viewer,
) -> Result<Json<Items<WorkoutReport>>, ApiError> {
    let (from, to) = query.read(&app, Length { default: 30, longest: YEAR })?.bounds();
    let mut items = workouts::between(&app.pool, from, to, notes).await?;
    // They can hold thousands of values. The workout itself has them.
    items.iter_mut().for_each(|report| report.workout.details = None);
    Ok(Json(Items { items }))
}

/// One workout with everything about it
#[utoipa::path(
    get, path = "/workouts/{id}", tag = READ, params(("id" = Uuid, Path)),
    responses((status = 200, body = WorkoutDetail), (status = 404)),
)]
async fn get_workout(
    State(app): State<Arc<App>>,
    Path(id): Path<Uuid>,
    Viewer(notes): Viewer,
) -> Result<Json<WorkoutDetail>, ApiError> {
    let workout = workouts::find(&app.pool, id, notes).await?;
    workout.map(Json).ok_or_else(|| ApiError::not_found("There is no such workout"))
}

/// Every exercise that was ever logged, with its best sets
#[utoipa::path(get, path = "/exercises", tag = READ, responses((status = 200, body = Items<ExerciseSummary>)))]
async fn list_exercises(State(app): State<Arc<App>>) -> Result<Json<Items<ExerciseSummary>>, ApiError> {
    Ok(Json(Items { items: exercises::summaries(&app.pool).await? }))
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct ExerciseQuery {
    /// How many of the last workouts to include.
    #[param(minimum = 1, maximum = 1000, default = 20)]
    limit: Option<i64>,
}

/// An exercise from workout to workout
#[utoipa::path(
    get, path = "/exercises/{key}", tag = READ, params(("key" = String, Path), ExerciseQuery),
    responses((status = 200, body = ExerciseDetail), (status = 404)),
)]
async fn get_exercise(
    State(app): State<Arc<App>>,
    Path(key): Path<String>,
    Query(query): Query<ExerciseQuery>,
) -> Result<Json<ExerciseDetail>, ApiError> {
    let (limit, _) = page(Some(query.limit.unwrap_or(20)), None, 1000)?;
    let exercise = exercises::find(&app.pool, &key, limit as usize).await?;
    exercise
        .map(Json)
        .ok_or_else(|| ApiError::not_found("There is no such exercise. GET /exercises lists them"))
}
