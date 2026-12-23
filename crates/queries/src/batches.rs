//! The ingestion log as administrators see it.

use std::sync::Arc;

use aqt_core::pagination::{Cursor, SortOrder};
use aqt_core::record::RecordType;
use aqt_core::status::BatchStatus;
use aqt_core::time::Timestamp;
use chrono::{DateTime, Utc};
use futures::try_join;
use serde::Serialize;
use serde_json::value::RawValue;
use sqlx::PgPool;
use sqlx::types::Json;
use utoipa::ToSchema;

use crate::page::{Page, Paging};

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = IngestionBatchAdminResponse)]
pub struct Batch {
    pub id: i32,
    pub provider: String,
    pub provider_instance_id: String,
    pub batch_external_id: Option<String>,
    pub status: BatchStatus,
    pub ingested_at: DateTime<Utc>,
    pub received_at: DateTime<Utc>,
    pub processed_at: Option<DateTime<Utc>>,
    pub error_message: Option<String>,
    pub record_count: i64,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = IngestionBatchDetailResponse)]
pub struct BatchDetail {
    #[serde(flatten)]
    pub batch: Batch,
    pub records: Vec<BatchRecord>,
    /// The request as the client or provider sent it.
    #[schema(value_type = Option<Object>)]
    pub source_payload: Option<Box<RawValue>>,
    pub normalized_payload: Option<NormalizedPayload>,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = IngestionRecordAdminResponse)]
pub struct BatchRecord {
    pub id: i32,
    pub record_type: RecordType,
    pub provider_record_id: Option<String>,
    pub record_start_at: Option<DateTime<Utc>>,
    pub record_end_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    #[schema(value_type = Option<Object>)]
    pub normalized_record: Option<Arc<RawValue>>,
}

/// The batch as an ingestion request.
#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NormalizedPayload {
    pub provider: String,
    pub provider_instance_id: String,
    pub batch_external_id: Option<String>,
    pub ingested_at: DateTime<Utc>,
    #[schema(value_type = Vec<Object>)]
    pub records: Vec<Arc<RawValue>>,
}

/// Selects batches by the time the server received them.
#[derive(Debug, Clone)]
pub struct BatchesCriteria {
    pub status: Option<BatchStatus>,
    pub from: Option<Timestamp>,
    /// Exclusive.
    pub to: Option<Timestamp>,
    pub limit: u32,
    pub after: Option<Cursor<Timestamp>>,
}

/// Payloads that make a batch detail large.
#[derive(Debug, Clone, Copy, Default)]
pub struct IncludedPayloads {
    pub source: bool,
    pub normalized: bool,
}

/// Newest first.
pub async fn list(pool: &PgPool, criteria: &BatchesCriteria) -> Result<Page<Batch>, sqlx::Error> {
    let after = criteria.after.clone();
    let paging = Paging::Page { limit: criteria.limit, order: SortOrder::Desc, after };
    let rows = sqlx::query_as!(
        Batch,
        r#"SELECT batch.id, source.code AS provider, instance.provider_instance_id, batch.batch_external_id,
                  batch.status AS "status: BatchStatus", batch.ingested_at, batch.received_at,
                  batch.processed_at, batch.error_message,
                  (SELECT count(*) FROM ingestion_records WHERE batch_id = batch.id) AS "record_count!"
           FROM ingestion_batches batch
           JOIN source_instances instance ON instance.id = batch.source_instance_id
           JOIN sources source ON source.id = instance.source_id
           WHERE ($1::text IS NULL OR batch.status = $1)
             AND batch.received_at >= COALESCE($2::timestamptz, '-infinity')
             AND batch.received_at < COALESCE($3::timestamptz, 'infinity')
             AND (batch.received_at, batch.id) < (COALESCE($4::timestamptz, 'infinity'), $5::bigint)
           ORDER BY batch.received_at DESC, batch.id DESC LIMIT $6"#,
        criteria.status.map(|status| status.into_str()),
        criteria.from,
        criteria.to,
        paging.after().map(|cursor| cursor.sort_value),
        paging.after().map_or(0, |cursor| cursor.last_id),
        paging.fetch_limit()
    )
    .fetch_all(pool)
    .await?;
    Ok(Page::new(&paging, "receivedAt", rows, |batch| (batch.received_at, batch.id.into())))
}

pub async fn find(
    pool: &PgPool,
    id: i32,
    payloads: IncludedPayloads,
) -> Result<Option<BatchDetail>, sqlx::Error> {
    let batch = sqlx::query!(
        r#"SELECT source.code AS provider, instance.provider_instance_id, batch.batch_external_id,
                  batch.status AS "status: BatchStatus", batch.ingested_at, batch.received_at,
                  batch.processed_at, batch.error_message,
                  CASE WHEN $2 THEN batch.source_payload_json END AS "source_payload: Json<Box<RawValue>>"
           FROM ingestion_batches batch
           JOIN source_instances instance ON instance.id = batch.source_instance_id
           JOIN sources source ON source.id = instance.source_id
           WHERE batch.id = $1"#,
        id,
        payloads.source
    )
    .fetch_optional(pool);
    let records = sqlx::query!(
        r#"SELECT id, record_type AS "record_type: RecordType", provider_record_id, record_start_at,
                  record_end_at, created_at,
                  CASE WHEN $2 THEN normalized_record_json END AS "normalized_record: Json<Arc<RawValue>>"
           FROM ingestion_records WHERE batch_id = $1 ORDER BY id"#,
        id,
        payloads.normalized
    )
    .fetch_all(pool);
    let (Some(batch), records) = try_join!(batch, records)? else { return Ok(None) };
    let normalized_payload = payloads.normalized.then(|| NormalizedPayload {
        provider: batch.provider.clone(),
        provider_instance_id: batch.provider_instance_id.clone(),
        batch_external_id: batch.batch_external_id.clone(),
        ingested_at: batch.ingested_at,
        records: records
            .iter()
            .filter_map(|record| record.normalized_record.as_ref())
            .map(|Json(normalized)| Arc::clone(normalized))
            .collect(),
    });
    let batch_summary = Batch {
        id,
        provider: batch.provider,
        provider_instance_id: batch.provider_instance_id,
        batch_external_id: batch.batch_external_id,
        status: batch.status,
        ingested_at: batch.ingested_at,
        received_at: batch.received_at,
        processed_at: batch.processed_at,
        error_message: batch.error_message,
        record_count: records.len() as i64,
    };
    let records = records
        .into_iter()
        .map(|record| BatchRecord {
            id: record.id,
            record_type: record.record_type,
            provider_record_id: record.provider_record_id,
            record_start_at: record.record_start_at,
            record_end_at: record.record_end_at,
            created_at: record.created_at,
            normalized_record: record.normalized_record.map(|Json(normalized)| normalized),
        })
        .collect();
    let source_payload = batch.source_payload.map(|Json(payload)| payload);
    Ok(Some(BatchDetail { batch: batch_summary, records, source_payload, normalized_payload }))
}
