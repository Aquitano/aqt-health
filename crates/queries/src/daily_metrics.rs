//! Values a provider computes once for each date.

use aqt_core::metrics::DailyMetric;
use chrono::NaiveDate;
use serde::Serialize;
use sqlx::{FromRow, PgPool};
use utoipa::ToSchema;

use crate::criteria::{ListCriteria, SOURCE, SOURCE_FILTER, join_source};
use crate::page::Page;
use crate::source::Source;

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema, FromRow)]
#[serde(rename_all = "camelCase")]
#[schema(as = DailyMetricResponse)]
pub struct DailyMetricValue {
    pub id: i32,
    pub date: NaiveDate,
    pub metric_type: String,
    pub value: f64,
    pub unit: String,
    pub source: Option<Source>,
}

#[derive(Debug, Clone)]
pub struct DailyMetricsCriteria {
    /// Each metric once.
    pub metrics: Vec<&'static DailyMetric>,
    pub list: ListCriteria<NaiveDate>,
}

/// One value for each date and metric, from the provider that ranks best on it.
pub async fn list(
    pool: &PgPool,
    criteria: &DailyMetricsCriteria,
) -> Result<Page<DailyMetricValue>, sqlx::Error> {
    let DailyMetricsCriteria { metrics, list } = criteria;
    let join_source = join_source("daily");
    let keyset = list.keyset("daily.date", "daily.id");
    let order_by = list.order_by("daily.date", "daily.id");
    let sql = format!(
        "SELECT daily.id, daily.date, daily.metric_type, daily.value, metric.unit, {SOURCE}
         FROM canonical_daily_metric_values daily {join_source}
         JOIN UNNEST($9::text[], $10::text[]) AS metric(metric_type, unit)
           ON metric.metric_type = daily.metric_type
         WHERE daily.metric_type = ANY ($9)
           AND daily.date BETWEEN COALESCE($1, '-infinity') AND COALESCE($2, 'infinity')
           AND {SOURCE_FILTER} AND {keyset}
         {order_by}"
    );
    let metric_types: Vec<&str> = metrics.iter().map(|metric| metric.metric_type).collect();
    let units: Vec<&str> = metrics.iter().map(|metric| metric.unit).collect();
    let rows = list.query(sql, list.dates()).bind(metric_types).bind(units).fetch_all(pool).await?;
    Ok(Page::new(&list.paging, "date", rows, |row: &DailyMetricValue| (row.date, row.id.into())))
}
