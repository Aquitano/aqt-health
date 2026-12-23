use std::sync::Arc;

use aqt_core::validation::IssueCode;
use aqt_queries::dashboard::{self, Dashboard, DashboardCriteria};
use aqt_queries::health_day::{self, HealthDay, HealthDayCriteria, HealthDayModule};
use aqt_queries::morning_brief::{self, MorningBrief, MorningBriefCriteria};
use aqt_queries::source::SourceFilter;
use aqt_queries::trends::{self, TrendCriteria, Trends};
use aqt_queries::workouts::Workout;
use aqt_services::App;
use axum::Json;
use axum::extract::State;
use strum::VariantArray;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::auth::IsAgent;
use crate::error::ApiError;
use crate::filters::{include_source, require_ordered};
use crate::openapi::READ;
use crate::params::{FromQuery, Limits, Params, Query};

pub fn readable() -> OpenApiRouter<Arc<App>> {
    OpenApiRouter::new()
        .routes(routes!(get_morning_brief))
        .routes(routes!(get_health_day))
        .routes(routes!(get_dashboard_summary))
        .routes(routes!(get_dashboard_trends))
}

impl FromQuery for MorningBriefCriteria {
    fn read(query: &mut Query<'_>) -> Self {
        let zone = query.zone();
        let date = query.date_or_today("date", "Local wake date or `today`. Defaults to today.", &zone);
        Self {
            date: date.unwrap_or_else(|| zone.date_of(query.now())),
            source: SourceFilter::read(query),
            zone,
        }
    }
}

/// Compare sleep and recovery with the previous seven local dates
///
/// Groups sleep by the local date on which it ended. Returns the main session, the other sessions and the
/// daily readings. Compares only values from the same source and measurement method. Start and end alone do
/// not measure time asleep.
#[utoipa::path(
    get, path = "/api/v2/health/brief", tag = READ, params(Params<MorningBriefCriteria>),
    responses((status = 200, description = "Morning brief", body = MorningBrief)),
)]
async fn get_morning_brief(
    State(app): State<Arc<App>>,
    Params(criteria): Params<MorningBriefCriteria>,
) -> Result<Json<MorningBrief>, ApiError> {
    Ok(Json(morning_brief::morning_brief(&app.pool, &criteria).await?))
}

impl FromQuery for HealthDayCriteria {
    fn read(query: &mut Query<'_>) -> Self {
        let zone = query.zone();
        let date = query.date_or_today("date", "Local date or `today`.", &zone);
        Self {
            date: query.require(date),
            modules: modules(query),
            source: SourceFilter::read(query),
            include_source: include_source(query),
            zone,
        }
    }
}

fn modules(query: &mut Query<'_>) -> Vec<HealthDayModule> {
    let description = "Comma-separated parts of the day: steps, heartRate, weight, sleep and workouts. Defaults to \
                       all of them.";
    let Some(names) = query.list("modules", description) else { return HealthDayModule::VARIANTS.to_vec() };
    if names.is_empty() {
        query.refuse("modules", IssueCode::Required, "must contain at least one module");
    }
    let mut modules = Vec::new();
    for name in names {
        match name.parse() {
            Ok(module) if modules.contains(&module) => {}
            Ok(module) => modules.push(module),
            Err(_) => {
                query.refuse("modules", IssueCode::UnsupportedValue, format!("unsupported module {name}"));
            }
        }
    }
    modules
}

/// Get modular one-day health data
///
/// Returns the requested modules for one day in `timezone`. A workout that several sources recorded at the
/// same time counts once. Overlaps that are not certain stay separate and have `possibleDuplicate`, and the
/// workout summary then has no duration. /workouts lists every original.
#[utoipa::path(
    get, path = "/api/v2/health/day", tag = READ, params(Params<HealthDayCriteria>),
    responses((status = 200, description = "Requested day modules", body = HealthDay)),
)]
async fn get_health_day(
    State(app): State<Arc<App>>,
    IsAgent(is_agent): IsAgent,
    Params(criteria): Params<HealthDayCriteria>,
) -> Result<Json<HealthDay>, ApiError> {
    let mut day = health_day::health_day(&app.pool, &criteria).await?;
    if is_agent {
        day.workouts.iter_mut().flatten().for_each(Workout::redact_notes);
    }
    Ok(Json(day))
}

impl FromQuery for DashboardCriteria {
    fn read(query: &mut Query<'_>) -> Self {
        let from = query.date("fromDate", "Inclusive first local date.");
        let from_date = query.require(from);
        let to = query.date("toDate", "Inclusive last local date.");
        let to_date = query.require(to);
        require_ordered(query, from, to);
        Self {
            from_date,
            to_date,
            zone: query.zone(),
            source: SourceFilter::read(query),
            include_source: include_source(query),
        }
    }
}

/// Get dashboard summary
///
/// Returns the total steps of a range of local dates, the latest weight and heart rate in it, and the sleep
/// that ended on its last date.
#[utoipa::path(
    get, path = "/api/v2/dashboard/summary", tag = READ, params(Params<DashboardCriteria>),
    responses((status = 200, description = "The summary", body = Dashboard)),
)]
async fn get_dashboard_summary(
    State(app): State<Arc<App>>,
    Params(criteria): Params<DashboardCriteria>,
) -> Result<Json<Dashboard>, ApiError> {
    Ok(Json(dashboard::dashboard(&app.pool, &criteria).await?))
}

impl FromQuery for TrendCriteria {
    fn read(query: &mut Query<'_>) -> Self {
        let period = "Number of days in each of the two periods.";
        let period_days = query.integer("periodDays", period, Limits { default: 7, min: 1, max: 90 });
        let to_date = query.date("toDate", "Last local date of the current period. Defaults to today.");
        let zone = query.zone();
        let today = zone.date_of(query.now());
        Self { period_days, to_date: to_date.unwrap_or(today), today, zone }
    }
}

/// Get dashboard trends
///
/// Compares a period of local dates with the one before it. The coverage of a period names the number of dates
/// with data, their sources and the latest observation, which is the end of the last bucket for steps. A
/// percentage needs two ended periods with data on every date and a baseline above zero. Weight compares the
/// latest two measurements.
#[utoipa::path(
    get, path = "/api/v2/dashboard/trends", tag = READ, params(Params<TrendCriteria>),
    responses((status = 200, description = "The trends", body = Trends)),
)]
async fn get_dashboard_trends(
    State(app): State<Arc<App>>,
    Params(criteria): Params<TrendCriteria>,
) -> Result<Json<Trends>, ApiError> {
    Ok(Json(trends::trends(&app.pool, &criteria).await?))
}
