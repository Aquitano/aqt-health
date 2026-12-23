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
#[schema(as = ActivitySummaryResponse)]
pub struct ActivitySummary {
    pub id: i32,
    pub date: NaiveDate,
    pub distance_meters: Option<f64>,
    pub active_energy_kcal: Option<f64>,
    pub total_energy_kcal: Option<f64>,
    pub elevation_meters: Option<f64>,
    pub soft_minutes: Option<i32>,
    pub moderate_minutes: Option<i32>,
    pub intense_minutes: Option<i32>,
    pub active_minutes: Option<i32>,
    pub avg_heart_rate_bpm: Option<i32>,
    pub min_heart_rate_bpm: Option<i32>,
    pub max_heart_rate_bpm: Option<i32>,
    pub source: Option<Source>,
}

/// One summary for each date, from the provider that ranks best on it. A source filter hides the dates
/// that another provider wins.
pub async fn list(
    pool: &PgPool,
    criteria: &ListCriteria<NaiveDate>,
) -> Result<Page<ActivitySummary>, sqlx::Error> {
    let join_source = join_source("canonical");
    let keyset = criteria.keyset("canonical.date", "canonical.id");
    let order_by = criteria.order_by("canonical.date", "canonical.id");
    let sql = format!(
        "SELECT summary.*, {SOURCE}
         FROM canonical_activity_summaries canonical
         JOIN activity_summaries summary ON summary.id = canonical.activity_summary_id {join_source}
         WHERE canonical.date BETWEEN COALESCE($1, '-infinity') AND COALESCE($2, 'infinity')
           AND {SOURCE_FILTER} AND {keyset}
         {order_by}"
    );
    let rows = criteria.query(sql, criteria.dates()).fetch_all(pool).await?;
    Ok(Page::new(&criteria.paging, "date", rows, |row: &ActivitySummary| (row.date, row.id.into())))
}
