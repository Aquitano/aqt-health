//! The event log: batches and the raw records in them. Records are only ever added.

use aqt_core::ingestion::{IngestionBatch, NewRecord, Snapshot};
use aqt_core::status::BatchStatus;
use aqt_core::time::Timestamp;
use sqlx::{AssertSqlSafe, PgConnection, PgExecutor};

use crate::identity::same_record;

#[derive(Debug, Clone, PartialEq)]
pub struct ExistingBatch {
    pub id: i32,
    pub status: BatchStatus,
}

pub async fn find_by_external_id(
    db: impl PgExecutor<'_>,
    source_instance_id: i32,
    external_id: &str,
) -> Result<Option<ExistingBatch>, sqlx::Error> {
    sqlx::query_as!(
        ExistingBatch,
        r#"SELECT id, status AS "status: BatchStatus" FROM ingestion_batches
           WHERE source_instance_id = $1 AND batch_external_id = $2"#,
        source_instance_id,
        external_id
    )
    .fetch_optional(db)
    .await
}

/// Makes the next manual sync of a window fetch it again. Manual batches end in the UTC end time of the
/// window; batches of refresh runs end in `:run:<id>` and are left alone.
pub async fn release_manual_window(
    db: impl PgExecutor<'_>,
    source_instance_id: i32,
    window_key: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE ingestion_batches
         SET batch_external_id = batch_external_id || '#deferred:' || id, updated_at = now()
         WHERE source_instance_id = $1 AND sync_window_key = $2
           AND status = 'processed' AND batch_external_id LIKE '%Z'",
        source_instance_id,
        window_key
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Serializes retries of one import until the transaction ends. The original batch and its aliases claim
/// the same upload ID in separate tables, so no unique index can.
pub async fn lock_import(
    db: impl PgExecutor<'_>,
    source_instance_id: i32,
    external_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, $2))")
        .bind(external_id)
        .bind(i64::from(source_instance_id))
        .execute(db)
        .await?;
    Ok(())
}

/// The batch that already holds an import's content. The upload ID is remembered as an alias of it, so a
/// retry returns the same result even if a later import has corrected the records since.
pub async fn find_reusable_import(
    db: &mut PgConnection,
    source_instance_id: i32,
    external_id: Option<&str>,
    snapshot: &Snapshot,
) -> Result<Option<i32>, sqlx::Error> {
    if let Some(external_id) = external_id {
        let alias = sqlx::query_scalar!(
            "SELECT batch_id FROM ingestion_batch_aliases
             WHERE source_instance_id = $1 AND batch_external_id = $2",
            source_instance_id,
            external_id
        )
        .fetch_optional(&mut *db)
        .await?;
        if alias.is_some() {
            return Ok(alias);
        }
    }
    let reusable =
        find_reusable_window(db, source_instance_id, &snapshot.window_key, &snapshot.content_hash).await?;
    if let (Some(batch_id), Some(external_id)) = (reusable, external_id) {
        sqlx::query!(
            "INSERT INTO ingestion_batch_aliases (source_instance_id, batch_external_id, batch_id)
             VALUES ($1, $2, $3)",
            source_instance_id,
            external_id,
            batch_id
        )
        .execute(db)
        .await?;
    }
    Ok(reusable)
}

/// The latest processed batch of a window, when its content still matches.
pub async fn find_reusable_window(
    db: &mut PgConnection,
    source_instance_id: i32,
    window_key: &str,
    content_hash: &str,
) -> Result<Option<i32>, sqlx::Error> {
    let latest = sqlx::query!(
        "SELECT id, sync_content_hash FROM ingestion_batches
         WHERE source_instance_id = $1 AND sync_window_key = $2 AND status = 'processed'
         ORDER BY id DESC LIMIT 1",
        source_instance_id,
        window_key
    )
    .fetch_optional(&mut *db)
    .await?;
    match latest {
        Some(batch) if batch.sync_content_hash.as_deref() == Some(content_hash) => {
            let changed = has_newer_values(db, source_instance_id, batch.id).await?;
            Ok((!changed).then_some(batch.id))
        }
        _ => Ok(None),
    }
}

/// A record can move to another sync window and later return with its original content. A matching window
/// hash is reusable only while its records still have those values.
async fn has_newer_values(
    db: &mut PgConnection,
    source_instance_id: i32,
    batch_id: i32,
) -> Result<bool, sqlx::Error> {
    let value = |alias: &str| {
        format!(
            "CASE WHEN snapshot.record_type = 'scalar'
             THEN {alias}.normalized_record_json - 'unit' - 'context' - 'segment'
             ELSE {alias}.normalized_record_json END"
        )
    };
    let sql = format!(
        "SELECT EXISTS (
            SELECT 1 FROM ingestion_records snapshot
            JOIN LATERAL (
                SELECT newer.normalized_record_json
                FROM ingestion_records newer
                JOIN ingestion_batches batch ON batch.id = newer.batch_id
                WHERE newer.provider_record_id = snapshot.provider_record_id
                  AND newer.record_type = snapshot.record_type
                  AND newer.id > snapshot.id
                  AND (snapshot.provider_changed_at IS NULL OR newer.provider_changed_at = snapshot.provider_changed_at)
                  AND batch.source_instance_id = $1
                  AND batch.status = 'processed'
                  AND {}
                ORDER BY newer.id DESC LIMIT 1
            ) latest ON TRUE
            WHERE snapshot.batch_id = $2
              AND snapshot.provider_record_id IS NOT NULL
              AND {} IS DISTINCT FROM {}
        )",
        same_record("newer", "snapshot"),
        value("snapshot"),
        value("latest"),
    );
    sqlx::query_scalar(AssertSqlSafe(sql)).bind(source_instance_id).bind(batch_id).fetch_one(db).await
}

/// Stores a batch with status `received`.
pub async fn insert(
    db: impl PgExecutor<'_>,
    source_instance_id: i32,
    batch: &IngestionBatch,
    snapshot: Option<&Snapshot>,
    received_at: Timestamp,
) -> Result<i32, sqlx::Error> {
    sqlx::query_scalar!(
        "INSERT INTO ingestion_batches (
            source_instance_id, batch_external_id, sync_window_key, sync_content_hash, source_payload_json,
            status, ingested_at, received_at, created_at, updated_at
         ) VALUES ($1, $2, $3, $4, $5::text::jsonb, 'received', $6, $7, $7, $7)
         RETURNING id",
        source_instance_id,
        batch.batch_external_id,
        snapshot.map(|snapshot| snapshot.window_key.as_str()),
        snapshot.map(|snapshot| snapshot.content_hash.as_str()),
        batch.source_payload.get(),
        batch.ingested_at,
        received_at
    )
    .fetch_one(db)
    .await
}

/// Stores the records of a batch and returns their ids in the same order. Ids ascend with the position
/// in the batch, because they break ties between versions without a change time.
pub async fn insert_records(
    db: impl PgExecutor<'_>,
    batch_id: i32,
    records: &[NewRecord],
    snapshot: Option<&Snapshot>,
    now: Timestamp,
) -> Result<Vec<i32>, sqlx::Error> {
    let count = records.len();
    let mut record_types = Vec::with_capacity(count);
    let mut provider_record_ids = Vec::with_capacity(count);
    let mut json = Vec::with_capacity(count);
    let mut start_at = Vec::with_capacity(count);
    let mut end_at = Vec::with_capacity(count);
    let mut groups = Vec::with_capacity(count);
    let mut complete = Vec::with_capacity(count);
    let mut changed_at = Vec::with_capacity(count);
    for NewRecord { record, normalized_json } in records {
        let provider_record_id = record.provider_record_id.as_deref();
        let snapshot = snapshot.zip(provider_record_id);
        let group = snapshot.and_then(|(snapshot, id)| snapshot.groups.get(id));
        record_types.push(record.record_type());
        provider_record_ids.push(provider_record_id);
        json.push(normalized_json.as_str());
        start_at.push(record.start_at());
        end_at.push(record.end_at());
        groups.push(group.map(|group| group.key.as_str()));
        complete.push(group.map(|group| group.complete));
        changed_at.push(snapshot.and_then(|(snapshot, id)| snapshot.changed_at.get(id).copied()));
    }
    let mut ids = sqlx::query_scalar!(
        "INSERT INTO ingestion_records (
            batch_id, record_type, provider_record_id, normalized_record_json, record_start_at, record_end_at,
            snapshot_group, snapshot_group_complete, provider_changed_at, created_at
         )
         SELECT $1, r.record_type, r.provider_record_id, r.json::jsonb, r.start_at, r.end_at, r.snapshot_group,
                r.complete, r.changed_at, $10
         FROM UNNEST(
            $2::text[], $3::text[], $4::text[], $5::timestamptz[], $6::timestamptz[], $7::text[], $8::boolean[],
            $9::timestamptz[]
         ) WITH ORDINALITY AS r(
            record_type, provider_record_id, json, start_at, end_at, snapshot_group, complete, changed_at, position
         )
         ORDER BY r.position
         RETURNING id",
        batch_id,
        &record_types as _,
        &provider_record_ids as _,
        &json as _,
        &start_at,
        &end_at as _,
        &groups as _,
        &complete as _,
        &changed_at as _,
        now
    )
    .fetch_all(db)
    .await?;
    ids.sort_unstable();
    Ok(ids)
}

pub async fn mark_processed(db: impl PgExecutor<'_>, id: i32, at: Timestamp) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE ingestion_batches
         SET status = 'processed', processed_at = $2, updated_at = $2, error_message = NULL WHERE id = $1",
        id,
        at
    )
    .execute(db)
    .await?;
    Ok(())
}

pub async fn mark_failed(
    db: impl PgExecutor<'_>,
    id: i32,
    error: &str,
    at: Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE ingestion_batches
         SET status = 'failed', processed_at = NULL, updated_at = $3, error_message = left($2, 2000) WHERE id = $1",
        id,
        error,
        at
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Notes a failed step rebuild on a batch that is otherwise processed.
pub async fn mark_rebuild_failed(
    db: impl PgExecutor<'_>,
    id: i32,
    error: &str,
    at: Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE ingestion_batches
         SET updated_at = $3, error_message = left('Derived rebuild failed: ' || $2, 2000) WHERE id = $1",
        id,
        error,
        at
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Frees the external ID of a failed batch, so a retry can use it.
pub async fn release_failed(db: impl PgExecutor<'_>, id: i32, at: Timestamp) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE ingestion_batches
         SET batch_external_id = batch_external_id || '#failed:' || id, updated_at = $2
         WHERE id = $1 AND status = 'failed'",
        id,
        at
    )
    .execute(db)
    .await?;
    Ok(())
}
