//! Point-in-time metrics such as weight and heart rate.

use aqt_core::metrics::{MetricFamily, SCALAR_METRICS, ScalarMetric};
use aqt_core::number::round_half_even;
use aqt_core::pagination::SortOrder;
use aqt_core::time::{Timestamp, Zone};
use chrono::{DateTime, NaiveDate, Utc};
use futures::try_join;
use serde::Serialize;
use sqlx::{FromRow, PgPool};
use utoipa::ToSchema;

use crate::criteria::{ListCriteria, SOURCE, SOURCE_FILTER, SummaryCriteria, join_source};
use crate::page::{Page, PageMeta, Paging};
use crate::source::{Source, SourceFilter};

const AVERAGE_DECIMALS: u32 = 2;

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = MetricTypeCatalogResponse)]
pub struct MetricCatalog {
    pub items: Vec<MetricCatalogEntry>,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = MetricCatalogEntryResponse)]
pub struct MetricCatalogEntry {
    pub metric_type: &'static str,
    pub family: MetricFamily,
    pub unit: &'static str,
    pub supports_segment: bool,
    pub contexts: Option<Vec<&'static str>>,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Clone, Serialize, ToSchema, FromRow)]
#[serde(rename_all = "camelCase")]
#[schema(as = ScalarSampleResponse)]
pub struct ScalarSample {
    pub id: i64,
    pub measured_at: DateTime<Utc>,
    pub metric_type: String,
    pub value: f64,
    pub unit: String,
    pub context: Option<String>,
    pub segment: Option<String>,
    pub source: Option<Source>,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = ScalarSummaryResponse)]
pub struct ScalarSummary {
    pub metric_type: &'static str,
    pub unit: &'static str,
    pub count: i64,
    pub min_value: Option<f64>,
    pub max_value: Option<f64>,
    pub avg_value: Option<f64>,
    pub latest: Option<ScalarSample>,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = ScalarDailySummaryResponse)]
pub struct ScalarDay {
    pub date: NaiveDate,
    pub unit: &'static str,
    pub count: i64,
    pub min_value: Option<f64>,
    pub max_value: Option<f64>,
    pub avg_value: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct SamplesCriteria {
    /// Each metric once.
    pub metrics: Vec<&'static ScalarMetric>,
    /// Reads every stored sample instead of one provider's for each moment.
    pub raw: bool,
    pub list: ListCriteria<Timestamp>,
}

/// The inclusive local dates of `zone` to summarize. At least one of them limits the read.
#[derive(Debug, Clone)]
pub struct DaysCriteria {
    pub metric: &'static ScalarMetric,
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
    pub zone: Zone,
    pub source: SourceFilter,
}

pub fn catalog() -> MetricCatalog {
    let entry = |metric: &ScalarMetric| MetricCatalogEntry {
        metric_type: metric.metric_type,
        family: metric.family,
        unit: metric.unit,
        supports_segment: metric.supports_segment,
        contexts: metric.contexts.map(|contexts| {
            let mut contexts = contexts.to_vec();
            contexts.sort_unstable();
            contexts
        }),
    };
    MetricCatalog { items: SCALAR_METRICS.iter().map(entry).collect() }
}

/// The registry entry of one of the constants in [`aqt_core::metrics::scalar`].
pub(crate) fn registered(metric_type: &str) -> &'static ScalarMetric {
    ScalarMetric::find(metric_type).expect("every constant has a registry entry")
}

/// Samples of one or more metrics in one list sorted by `measuredAt`.
pub async fn samples(pool: &PgPool, criteria: &SamplesCriteria) -> Result<Page<ScalarSample>, sqlx::Error> {
    let SamplesCriteria { metrics, raw, list } = criteria;
    let join_source = join_source("sample");
    let canonical = if *raw { "" } else { "AND sample.canonical" };
    let range = list.range("sample.measured_at", "sample.id");
    let order_by = list.order_by("sample.measured_at", "sample.id");
    // The index sorts the samples of one metric, so each metric is read up to the limit on its own.
    let sql = format!(
        "SELECT sample.*, metric.unit
         FROM UNNEST($9::text[], $10::text[]) AS metric(metric_type, unit)
         CROSS JOIN LATERAL (
             SELECT sample.id, sample.measured_at, sample.metric_type, sample.value, sample.context,
                    sample.segment, {SOURCE}
             FROM scalar_samples sample {join_source}
             WHERE sample.metric_type = metric.metric_type {canonical}
               AND {range} AND {SOURCE_FILTER}
             {order_by}
         ) sample
         {order_by}"
    );
    let metric_types: Vec<&str> = metrics.iter().map(|metric| metric.metric_type).collect();
    let units: Vec<&str> = metrics.iter().map(|metric| metric.unit).collect();
    let rows = list.query(sql, (list.from, list.to)).bind(metric_types).bind(units).fetch_all(pool).await?;
    Ok(Page::new(&list.paging, "measuredAt", rows, |sample| (sample.measured_at, sample.id)))
}

/// The newest canonical sample in the range.
pub(crate) async fn latest(
    pool: &PgPool,
    metric: &'static ScalarMetric,
    criteria: &SummaryCriteria,
) -> Result<Option<ScalarSample>, sqlx::Error> {
    let list = ListCriteria {
        from: criteria.from,
        to: criteria.to,
        source: criteria.source.clone(),
        include_source: criteria.include_source,
        paging: Paging::Latest,
    };
    let page = samples(pool, &SamplesCriteria { metrics: vec![metric], raw: false, list }).await?;
    Ok(page.items.into_iter().next())
}

pub async fn summary(
    pool: &PgPool,
    metric: &'static ScalarMetric,
    criteria: &SummaryCriteria,
) -> Result<ScalarSummary, sqlx::Error> {
    let totals = sqlx::query!(
        r#"SELECT count(*) AS "count!", min(value), max(value), avg(value)
           FROM scalar_samples
           WHERE metric_type = $1 AND canonical
             AND measured_at >= COALESCE($2::timestamptz, '-infinity')
             AND measured_at < COALESCE($3::timestamptz, 'infinity')
             AND source_instance_id = ANY (ARRAY(
                 SELECT instance.id
                 FROM source_instances instance JOIN sources source ON source.id = instance.source_id
                 WHERE ($4::text IS NULL OR source.code = $4)
                   AND ($5::text IS NULL OR instance.provider_instance_id = $5)
             ))"#,
        metric.metric_type,
        criteria.from,
        criteria.to,
        criteria.source.provider(),
        criteria.source.account()
    )
    .fetch_one(pool);
    let (totals, latest) = try_join!(totals, latest(pool, metric, criteria))?;
    Ok(ScalarSummary {
        metric_type: metric.metric_type,
        unit: metric.unit,
        count: totals.count,
        min_value: totals.min,
        max_value: totals.max,
        avg_value: totals.avg.map(round_average),
        latest,
    })
}

/// One summary for each local date that has samples.
pub async fn days(pool: &PgPool, criteria: &DaysCriteria) -> Result<Page<ScalarDay>, sqlx::Error> {
    let DaysCriteria { metric, from, to, zone, source } = criteria;
    let zone_name = zone.sql_name();
    // Converting an instant to a local date is slow, so samples are first added up by quarter hour. The
    // quarters count from a local midnight, so none of them holds two dates.
    let rows = sqlx::query!(
        r#"SELECT (quarter.start_at AT TIME ZONE $4)::date AS "date!", sum(quarter.count)::bigint AS "count!",
                  min(quarter.min), max(quarter.max), sum(quarter.sum) / sum(quarter.count)::float8 AS "avg!"
           FROM (
               SELECT date_bin('15 minutes', measured_at, COALESCE($2::timestamptz, $3, 'epoch')) AS start_at,
                      count(*), min(value), max(value), sum(value)
               FROM scalar_samples
               WHERE metric_type = $1 AND canonical
                 AND measured_at >= COALESCE($2::timestamptz, '-infinity')
                 AND measured_at < COALESCE($3::timestamptz, 'infinity')
                 AND source_instance_id = ANY (ARRAY(
                     SELECT instance.id
                     FROM source_instances instance JOIN sources source ON source.id = instance.source_id
                     WHERE ($5::text IS NULL OR source.code = $5)
                       AND ($6::text IS NULL OR instance.provider_instance_id = $6)
                 ))
               GROUP BY 1
           ) quarter
           GROUP BY 1 ORDER BY 1"#,
        metric.metric_type,
        from.map(|date| zone.day_start(date)),
        to.map(|date| zone.day(date).1),
        zone_name.as_ref(),
        source.provider(),
        source.account()
    )
    .fetch_all(pool)
    .await?;
    let items: Vec<ScalarDay> = rows
        .into_iter()
        .map(|row| ScalarDay {
            date: row.date,
            unit: metric.unit,
            count: row.count,
            min_value: row.min,
            max_value: row.max,
            avg_value: Some(round_average(row.avg)),
        })
        .collect();
    let (count, order) = (items.len(), SortOrder::Asc);
    Ok(Page { items, meta: PageMeta { count, limit: count, sort: "date", order, next_cursor: None } })
}

pub(crate) fn round_average(value: f64) -> f64 {
    round_half_even(value, AVERAGE_DECIMALS)
}
