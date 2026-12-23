use std::sync::Arc;

use aqt_core::time::{Timestamp, Zone};
use aqt_queries::activity::{self, ActivitySummary};
use aqt_queries::blood_pressure::{self, BloodPressureMeasurement};
use aqt_queries::criteria::{ListCriteria, LocalDateCriteria};
use aqt_queries::data_points::{self, DataPoint, DataPointCatalog, DataPointsCriteria};
use aqt_queries::page::Page;
use aqt_queries::sleep::{self, SleepNight, SleepSession, SleepSummary};
use aqt_queries::source::SourceFilter;
use aqt_queries::steps::{self, StepDay, StepSample};
use aqt_services::App;
use axum::Json;
use axum::extract::State;
use chrono::NaiveDate;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::error::ApiError;
use crate::filters::{dates, include_source, latest_or_page};
use crate::openapi::READ;
use crate::params::{FromQuery, Params, Query};

pub fn readable() -> OpenApiRouter<Arc<App>> {
    OpenApiRouter::new()
        .routes(routes!(list_step_samples))
        .routes(routes!(list_daily_step_summaries))
        .routes(routes!(list_activity_summaries))
        .routes(routes!(list_sleep_sessions))
        .routes(routes!(list_sleep_nights))
        .routes(routes!(list_sleep_summaries))
        .routes(routes!(list_blood_pressure_measurements))
        .routes(routes!(list_data_point_coverage))
}

pub fn owned() -> OpenApiRouter<Arc<App>> {
    OpenApiRouter::new().routes(routes!(list_data_points))
}

/// List step samples
///
/// Returns canonical step samples: where sources overlap, only the preferred one counts.
#[utoipa::path(
    get, path = "/api/v2/steps", tag = READ, params(Params<ListCriteria<Timestamp>>),
    responses((status = 200, description = "The samples", body = Page<StepSample>)),
)]
async fn list_step_samples(
    State(app): State<Arc<App>>,
    Params(criteria): Params<ListCriteria<Timestamp>>,
) -> Result<Json<Page<StepSample>>, ApiError> {
    Ok(Json(steps::samples(&app.pool, &criteria).await?))
}

/// List daily step summaries
///
/// Returns the step total of each local day in `timezone`. Use `date` for one day, or `fromDate` and `toDate`
/// for a range.
#[utoipa::path(
    get, path = "/api/v2/steps/daily", tag = READ, params(Params<LocalDateCriteria>),
    responses((status = 200, description = "The totals", body = Page<StepDay>)),
)]
async fn list_daily_step_summaries(
    State(app): State<Arc<App>>,
    Params(criteria): Params<LocalDateCriteria>,
) -> Result<Json<Page<StepDay>>, ApiError> {
    Ok(Json(steps::days(&app.pool, &criteria).await?))
}

struct ActivityCriteria(ListCriteria<NaiveDate>);

impl FromQuery for ActivityCriteria {
    fn read(query: &mut Query<'_>) -> Self {
        let (from, to) = dates(query, &Zone::UTC);
        Self(ListCriteria {
            from,
            to,
            source: SourceFilter::read(query),
            include_source: include_source(query),
            paging: latest_or_page(query),
        })
    }
}

/// List activity summaries
///
/// Returns the distance, energy, elevation, activity minutes and heart rate that a provider computed for each
/// date.
#[utoipa::path(
    get, path = "/api/v2/activity/summaries", tag = READ, params(Params<ActivityCriteria>),
    responses((status = 200, description = "The summaries", body = Page<ActivitySummary>)),
)]
async fn list_activity_summaries(
    State(app): State<Arc<App>>,
    Params(ActivityCriteria(criteria)): Params<ActivityCriteria>,
) -> Result<Json<Page<ActivitySummary>>, ApiError> {
    Ok(Json(activity::list(&app.pool, &criteria).await?))
}

/// List sleep sessions
///
/// Returns sleep sessions with their stages.
#[utoipa::path(
    get, path = "/api/v2/sleep/sessions", tag = READ, params(Params<ListCriteria<Timestamp>>),
    responses((status = 200, description = "The sessions", body = Page<SleepSession>)),
)]
async fn list_sleep_sessions(
    State(app): State<Arc<App>>,
    Params(criteria): Params<ListCriteria<Timestamp>>,
) -> Result<Json<Page<SleepSession>>, ApiError> {
    Ok(Json(sleep::sessions(&app.pool, &criteria).await?))
}

/// List sleep nights
///
/// Returns sleep sessions under the local date in `timezone` on which they ended.
#[utoipa::path(
    get, path = "/api/v2/sleep/nights", tag = READ, params(Params<LocalDateCriteria>),
    responses((status = 200, description = "The nights", body = Page<SleepNight>)),
)]
async fn list_sleep_nights(
    State(app): State<Arc<App>>,
    Params(criteria): Params<LocalDateCriteria>,
) -> Result<Json<Page<SleepNight>>, ApiError> {
    Ok(Json(sleep::nights(&app.pool, &criteria).await?))
}

/// List sleep summaries
///
/// Returns what a provider computed for a whole sleep: score, efficiency, latency, wakeups, WASO and the time
/// in each stage.
#[utoipa::path(
    get, path = "/api/v2/sleep/summaries", tag = READ, params(Params<ListCriteria<Timestamp>>),
    responses((status = 200, description = "The summaries", body = Page<SleepSummary>)),
)]
async fn list_sleep_summaries(
    State(app): State<Arc<App>>,
    Params(criteria): Params<ListCriteria<Timestamp>>,
) -> Result<Json<Page<SleepSummary>>, ApiError> {
    Ok(Json(sleep::summaries(&app.pool, &criteria).await?))
}

/// List blood pressure measurements
#[utoipa::path(
    get, path = "/api/v2/blood-pressure", tag = READ, params(Params<ListCriteria<Timestamp>>),
    responses((status = 200, description = "The measurements", body = Page<BloodPressureMeasurement>)),
)]
async fn list_blood_pressure_measurements(
    State(app): State<Arc<App>>,
    Params(criteria): Params<ListCriteria<Timestamp>>,
) -> Result<Json<Page<BloodPressureMeasurement>>, ApiError> {
    Ok(Json(blood_pressure::list(&app.pool, &criteria).await?))
}

/// List stored data point types, sources, counts and time ranges
#[utoipa::path(
    get, path = "/api/v2/data-points/catalog", tag = READ,
    responses((status = 200, description = "The types that have data", body = DataPointCatalog)),
)]
async fn list_data_point_coverage(
    State(app): State<Arc<App>>,
    _: Params<()>,
) -> Result<Json<DataPointCatalog>, ApiError> {
    Ok(Json(data_points::catalog(&app.pool).await?))
}

impl FromQuery for DataPointsCriteria {
    fn read(query: &mut Query<'_>) -> Self {
        let data_type =
            query.text("dataType", "A data type from the data point catalog, such as nutrition-log.");
        Self { data_type: query.require(data_type), list: ListCriteria::read(query) }
    }
}

/// Read detailed provider data by type
///
/// Returns the latest version of each provider record with its original fields and units. See
/// /data-points/catalog for the types that have data.
#[utoipa::path(
    get, path = "/api/v2/data-points", tag = READ, params(Params<DataPointsCriteria>),
    responses((status = 200, description = "The data points", body = Page<DataPoint>)),
)]
async fn list_data_points(
    State(app): State<Arc<App>>,
    Params(criteria): Params<DataPointsCriteria>,
) -> Result<Json<Page<DataPoint>>, ApiError> {
    Ok(Json(data_points::list(&app.pool, &criteria).await?))
}
