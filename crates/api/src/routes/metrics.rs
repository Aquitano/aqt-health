use std::sync::{Arc, LazyLock};

use aqt_core::metrics::{DAILY_METRICS, DailyMetric, ScalarMetric};
use aqt_core::time::{Timestamp, Zone};
use aqt_core::validation::IssueCode;
use aqt_queries::criteria::{ListCriteria, SummaryCriteria};
use aqt_queries::daily_metrics::{self, DailyMetricValue, DailyMetricsCriteria};
use aqt_queries::page::Page;
use aqt_queries::scalars::{
    self, DaysCriteria, MetricCatalog, SamplesCriteria, ScalarDay, ScalarSample, ScalarSummary,
};
use aqt_queries::source::SourceFilter;
use aqt_services::App;
use axum::Json;
use axum::extract::{FromRequestParts, State};
use axum::http::request::Parts;
use chrono::NaiveDate;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::error::ApiError;
use crate::extract::Path;
use crate::filters::{dates, include_source, page};
use crate::openapi::READ;
use crate::params::{FromQuery, Params, Query};

pub fn readable() -> OpenApiRouter<Arc<App>> {
    OpenApiRouter::new()
        .routes(routes!(get_metric_type_catalog))
        .routes(routes!(list_scalar_samples_across_types))
        .routes(routes!(list_scalar_samples))
        .routes(routes!(summarize_scalar_samples))
        .routes(routes!(summarize_scalar_samples_daily))
        .routes(routes!(list_daily_metrics))
}

/// The `{metricType}` segment of the path.
struct Metric(&'static ScalarMetric);

impl<S: Send + Sync> FromRequestParts<S> for Metric {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        let Path(metric_type) = Path::<String>::from_request_parts(parts, state).await?;
        let metric = ScalarMetric::find(&metric_type);
        metric.map(Self).ok_or_else(|| ApiError::not_found(format!("Unknown metric type '{metric_type}'")))
    }
}

/// Finds each named metric once. Unknown names are refused together.
fn find_all<M: PartialEq>(
    query: &mut Query<'_>,
    names: &[String],
    kind: &str,
    find: impl Fn(&str) -> Option<&'static M>,
) -> Vec<&'static M> {
    let (mut found, mut unknown) = (Vec::new(), Vec::new());
    for name in names {
        match find(name) {
            Some(metric) if found.contains(&metric) => {}
            Some(metric) => found.push(metric),
            None => unknown.push(name.as_str()),
        }
    }
    if !unknown.is_empty() {
        let message = format!("unknown {kind} {}", unknown.join(", "));
        query.refuse("metricTypes", IssueCode::UnsupportedValue, message);
    }
    found
}

/// List readable scalar metric types
///
/// Returns every scalar metric type with its family, unit, segment support and allowed contexts. Steps, sleep,
/// activity and blood pressure have their own endpoints.
#[utoipa::path(
    get, path = "/api/v2/metrics", tag = READ,
    responses((status = 200, description = "The metric types", body = MetricCatalog)),
)]
async fn get_metric_type_catalog(_: Params<()>) -> Json<MetricCatalog> {
    Json(scalars::catalog())
}

/// The parameters of a sample list apart from its metrics.
struct Samples {
    list: ListCriteria<Timestamp>,
    raw: bool,
}

impl FromQuery for Samples {
    fn read(query: &mut Query<'_>) -> Self {
        let raw = "Return every stored sample instead of one provider's for each moment. Defaults to false.";
        Self { list: ListCriteria::read(query), raw: query.flag("raw", raw) }
    }
}

impl FromQuery for SamplesCriteria {
    fn read(query: &mut Query<'_>) -> Self {
        let names = "Comma-separated scalar metric types from the metric catalog, such as weight,body_fat.";
        let names = query.list("metricTypes", names);
        let names = query.require(names);
        if names.is_empty() && query.has("metricTypes") {
            let message = "must contain at least one metric type";
            query.refuse("metricTypes", IssueCode::UnsupportedValue, message);
        }
        let metrics = find_all(query, &names, "metric types", ScalarMetric::find);
        let Samples { list, raw } = Samples::read(query);
        Self { metrics, raw, list }
    }
}

/// List scalar samples across several metric types
///
/// Returns one list of the samples of every type in `metricTypes`, sorted by `measuredAt`. It has the same
/// filters and paging as the list of a single type.
#[utoipa::path(
    get, path = "/api/v2/metrics/samples", tag = READ, params(Params<SamplesCriteria>),
    responses((status = 200, description = "The samples", body = Page<ScalarSample>)),
)]
async fn list_scalar_samples_across_types(
    State(app): State<Arc<App>>,
    Params(criteria): Params<SamplesCriteria>,
) -> Result<Json<Page<ScalarSample>>, ApiError> {
    Ok(Json(scalars::samples(&app.pool, &criteria).await?))
}

/// List scalar samples for one metric type
///
/// Returns canonical samples, which are deduplicated across providers. `raw=true` returns every stored sample
/// instead.
#[utoipa::path(
    get, path = "/api/v2/metrics/{metricType}", tag = READ,
    params(("metricType" = String, Path, description = "A type from the metric catalog"), Params<Samples>),
    responses((status = 200, description = "The samples", body = Page<ScalarSample>), (status = 404)),
)]
async fn list_scalar_samples(
    State(app): State<Arc<App>>,
    Metric(metric): Metric,
    Params(Samples { list, raw }): Params<Samples>,
) -> Result<Json<Page<ScalarSample>>, ApiError> {
    let criteria = SamplesCriteria { metrics: vec![metric], raw, list };
    Ok(Json(scalars::samples(&app.pool, &criteria).await?))
}

/// Summarize scalar samples for one metric type
///
/// Returns the count, minimum, maximum and average of the canonical samples in the time range, and the latest
/// one.
#[utoipa::path(
    get, path = "/api/v2/metrics/{metricType}/summary", tag = READ,
    params(("metricType" = String, Path, description = "A type from the metric catalog"), Params<SummaryCriteria>),
    responses((status = 200, description = "The summary", body = ScalarSummary), (status = 404)),
)]
async fn summarize_scalar_samples(
    State(app): State<Arc<App>>,
    Metric(metric): Metric,
    Params(criteria): Params<SummaryCriteria>,
) -> Result<Json<ScalarSummary>, ApiError> {
    Ok(Json(scalars::summary(&app.pool, metric, &criteria).await?))
}

struct Days {
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
    zone: Zone,
    source: SourceFilter,
}

impl FromQuery for Days {
    fn read(query: &mut Query<'_>) -> Self {
        let zone = query.zone();
        let (from, to) = dates(query, &zone);
        if !["date", "fromDate", "toDate"].iter().any(|name| query.has(name)) {
            let message = "at least one of date, fromDate or toDate is required";
            query.refuse("fromDate", IssueCode::Required, message);
        }
        let source = SourceFilter::read(query);
        // The totals have no source. The parameter exists because clients send it to every read.
        include_source(query);
        Self { from, to, zone, source }
    }
}

/// Summarize scalar samples per calendar day
///
/// Returns the count, minimum, maximum and average of each local day in `timezone` that has samples. At least
/// one of `date`, `fromDate` and `toDate` is required.
#[utoipa::path(
    get, path = "/api/v2/metrics/{metricType}/daily", tag = READ,
    params(("metricType" = String, Path, description = "A type from the metric catalog"), Params<Days>),
    responses((status = 200, description = "The days", body = Page<ScalarDay>), (status = 404)),
)]
async fn summarize_scalar_samples_daily(
    State(app): State<Arc<App>>,
    Metric(metric): Metric,
    Params(Days { from, to, zone, source }): Params<Days>,
) -> Result<Json<Page<ScalarDay>>, ApiError> {
    Ok(Json(scalars::days(&app.pool, &DaysCriteria { metric, from, to, zone, source }).await?))
}

impl FromQuery for DailyMetricsCriteria {
    fn read(query: &mut Query<'_>) -> Self {
        static DESCRIPTION: LazyLock<String> = LazyLock::new(|| {
            let known: Vec<&str> = DAILY_METRICS.iter().map(|metric| metric.metric_type).collect();
            format!("Comma-separated daily metric types. Defaults to all of them: {}.", known.join(", "))
        });
        let metrics = match query.list("metricTypes", &DESCRIPTION) {
            Some(names) => find_all(query, &names, "daily metric types", DailyMetric::find),
            None => DAILY_METRICS.iter().collect(),
        };
        let (from, to) = dates(query, &Zone::UTC);
        let list = ListCriteria {
            from,
            to,
            source: SourceFilter::read(query),
            include_source: include_source(query),
            paging: page(query),
        };
        Self { metrics, list }
    }
}

/// List daily metrics
///
/// Returns values that a provider computes once for each date, such as the resting heart rate, nightly HRV and
/// oxygen saturation. The provider decides the date. Overnight values have the date of the morning.
#[utoipa::path(
    get, path = "/api/v2/daily-metrics", tag = READ, params(Params<DailyMetricsCriteria>),
    responses((status = 200, description = "The values", body = Page<DailyMetricValue>)),
)]
async fn list_daily_metrics(
    State(app): State<Arc<App>>,
    Params(criteria): Params<DailyMetricsCriteria>,
) -> Result<Json<Page<DailyMetricValue>>, ApiError> {
    Ok(Json(daily_metrics::list(&app.pool, &criteria).await?))
}
