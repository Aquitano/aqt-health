use aqt_core::time::Timestamp;
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{FromRow, PgPool};
use utoipa::ToSchema;

use crate::criteria::{ListCriteria, SOURCE, SOURCE_FILTER, join_source};
use crate::page::Page;
use crate::source::Source;

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema, FromRow)]
#[serde(rename_all = "camelCase")]
#[schema(as = BloodPressureMeasurementResponse)]
pub struct BloodPressureMeasurement {
    pub id: i32,
    pub measured_at: DateTime<Utc>,
    pub systolic_mmhg: i32,
    pub diastolic_mmhg: i32,
    pub heart_rate_bpm: Option<i32>,
    pub source: Option<Source>,
}

pub async fn list(
    pool: &PgPool,
    criteria: &ListCriteria<Timestamp>,
) -> Result<Page<BloodPressureMeasurement>, sqlx::Error> {
    let join_source = join_source("measurement");
    let range = criteria.range("measurement.measured_at", "measurement.id");
    let order_by = criteria.order_by("measurement.measured_at", "measurement.id");
    let sql = format!(
        "SELECT measurement.id, measurement.measured_at, measurement.systolic_mmhg,
                measurement.diastolic_mmhg, measurement.heart_rate_bpm, {SOURCE}
         FROM blood_pressure_measurements measurement {join_source}
         WHERE {range} AND {SOURCE_FILTER}
         {order_by}"
    );
    let rows = criteria.query(sql, (criteria.from, criteria.to)).fetch_all(pool).await?;
    Ok(Page::new(&criteria.paging, "measuredAt", rows, |row: &BloodPressureMeasurement| {
        (row.measured_at, row.id.into())
    }))
}
