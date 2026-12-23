//! Records of types that have no table of their own. They are returned as the client sent them.

use aqt_core::time::Timestamp;
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::value::RawValue;
use sqlx::{FromRow, PgPool};
use utoipa::ToSchema;

use crate::criteria::{ListCriteria, SOURCE, SOURCE_FILTER, join_source};
use crate::page::Page;
use crate::source::Source;

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema, FromRow)]
#[serde(rename_all = "camelCase")]
#[schema(as = DataPointResponse)]
pub struct DataPoint {
    pub id: i32,
    pub provider_record_id: String,
    pub data_type: String,
    pub start_at: DateTime<Utc>,
    pub end_at: Option<DateTime<Utc>>,
    #[sqlx(json)]
    #[schema(value_type = Object)]
    pub data: Box<RawValue>,
    pub source: Option<Source>,
}

#[derive(Debug, Clone)]
pub struct DataPointsCriteria {
    pub data_type: String,
    pub list: ListCriteria<Timestamp>,
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = DataPointCatalogResponse)]
pub struct DataPointCatalog {
    pub items: Vec<DataPointCoverage>,
}

/// The data points of one type from one source.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DataPointCoverage {
    pub data_type: String,
    pub source: Source,
    pub count: i64,
    pub first_at: DateTime<Utc>,
    pub last_at: DateTime<Utc>,
}

pub async fn list(pool: &PgPool, criteria: &DataPointsCriteria) -> Result<Page<DataPoint>, sqlx::Error> {
    let DataPointsCriteria { data_type, list } = criteria;
    let join_source = join_source("point");
    let range = list.range("point.start_at", "point.id");
    let order_by = list.order_by("point.start_at", "point.id");
    let sql = format!(
        "SELECT point.id, point.provider_record_id, point.data_type, point.start_at, point.end_at,
                record.normalized_record_json -> 'data' AS data, {SOURCE}
         FROM record_details point
         JOIN ingestion_records record ON record.id = point.ingestion_record_id {join_source}
         WHERE point.record_type = 'data_point' AND point.data_type = $9
           AND {range} AND {SOURCE_FILTER}
         {order_by}"
    );
    let rows = list.query(sql, (list.from, list.to)).bind(data_type).fetch_all(pool).await?;
    Ok(Page::new(&list.paging, "startAt", rows, |row: &DataPoint| (row.start_at, row.id.into())))
}

pub async fn catalog(pool: &PgPool) -> Result<DataPointCatalog, sqlx::Error> {
    let items = sqlx::query_as!(
        DataPointCoverage,
        r#"SELECT point.data_type AS "data_type!", point.count AS "count!", point.first_at AS "first_at!",
                  point.last_at AS "last_at!",
                  ROW(source.code, instance.provider_instance_id) AS "source!: Source"
           FROM (
               SELECT data_type, source_instance_id, count(*), min(start_at) AS first_at,
                      max(start_at) AS last_at
               FROM record_details WHERE record_type = 'data_point' GROUP BY data_type, source_instance_id
           ) point
           JOIN source_instances instance ON instance.id = point.source_instance_id
           JOIN sources source ON source.id = instance.source_id
           ORDER BY point.data_type, instance.id"#
    )
    .fetch_all(pool)
    .await?;
    Ok(DataPointCatalog { items })
}
