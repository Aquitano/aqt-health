//! Reads the event log back, day by day.

use aqt_core::provider::ProviderCode;
use aqt_core::record::RecordType;
use aqt_core::time::Timestamp;
use sqlx::PgExecutor;

#[derive(Debug)]
pub struct StoredRecord {
    pub id: i32,
    pub record_type: RecordType,
    pub provider: ProviderCode,
    pub source_instance_id: i32,
    pub normalized_json: String,
    pub start_at: Timestamp,
    pub end_at: Option<Timestamp>,
}

/// First and last record start of the processed batches, or `None` when there are no records.
pub async fn bounds(
    db: impl PgExecutor<'_>,
    record_types: &[RecordType],
) -> Result<Option<(Timestamp, Timestamp)>, sqlx::Error> {
    // One index probe per type instead of a scan over every record.
    let row = sqlx::query!(
        "SELECT min(first.at) AS first, max(last.at) AS last
         FROM UNNEST($1::text[]) AS requested(record_type)
         CROSS JOIN LATERAL (
            SELECT r.record_start_at AS at FROM ingestion_records r JOIN ingestion_batches b ON b.id = r.batch_id
            WHERE r.record_type = requested.record_type AND r.record_start_at IS NOT NULL AND b.status = 'processed'
            ORDER BY r.record_start_at LIMIT 1
         ) first
         CROSS JOIN LATERAL (
            SELECT r.record_start_at AS at FROM ingestion_records r JOIN ingestion_batches b ON b.id = r.batch_id
            WHERE r.record_type = requested.record_type AND r.record_start_at IS NOT NULL AND b.status = 'processed'
            ORDER BY r.record_start_at DESC LIMIT 1
         ) last",
        record_types as _
    )
    .fetch_one(db)
    .await?;
    Ok(row.first.zip(row.last))
}

/// Records of processed batches that start in `[start, end)`, in the order they arrived.
pub async fn records(
    db: impl PgExecutor<'_>,
    (start, end): (Timestamp, Timestamp),
    record_types: &[RecordType],
) -> Result<Vec<StoredRecord>, sqlx::Error> {
    sqlx::query_as!(
        StoredRecord,
        r#"SELECT r.id, r.record_type AS "record_type: RecordType", s.code AS "provider: ProviderCode",
                  b.source_instance_id, r.normalized_record_json::text AS "normalized_json!",
                  r.record_start_at AS "start_at!", r.record_end_at AS end_at
           FROM ingestion_records r
           JOIN ingestion_batches b ON b.id = r.batch_id
           JOIN source_instances i ON i.id = b.source_instance_id
           JOIN sources s ON s.id = i.source_id
           WHERE b.status = 'processed' AND r.record_type = ANY($1::text[])
             AND r.record_start_at >= $2 AND r.record_start_at < $3
           ORDER BY r.id"#,
        record_types as _,
        start,
        end
    )
    .fetch_all(db)
    .await
}

/// Blocks ingestion until the transaction ends. Ingestion takes a conflicting lock before it touches
/// projections, so taking this one first waits for running ingestions and keeps new ones out.
pub async fn lock_event_log(db: impl PgExecutor<'_>) -> Result<(), sqlx::Error> {
    sqlx::query("LOCK TABLE ingestion_records IN SHARE ROW EXCLUSIVE MODE").execute(db).await?;
    Ok(())
}

/// How many records [`records`] would return now. The log only grows, so an equal count means no change.
pub async fn count(
    db: impl PgExecutor<'_>,
    (start, end): (Timestamp, Timestamp),
    record_types: &[RecordType],
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!"
           FROM ingestion_records r JOIN ingestion_batches b ON b.id = r.batch_id
           WHERE b.status = 'processed' AND r.record_type = ANY($1::text[])
             AND r.record_start_at >= $2 AND r.record_start_at < $3"#,
        record_types as _,
        start,
        end
    )
    .fetch_one(db)
    .await
}
