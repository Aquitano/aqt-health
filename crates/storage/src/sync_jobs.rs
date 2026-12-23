//! Provider syncs that run in the background and survive a restart.

use aqt_core::provider::ProviderCode;
use aqt_core::status::SyncJobStatus;
use aqt_core::time::Timestamp;
use sqlx::PgExecutor;

#[derive(Debug, Clone)]
pub struct SyncJob {
    pub id: String,
    pub provider: ProviderCode,
    pub idempotency_request_hash: Option<String>,
    pub provider_instance_id: Option<String>,
    pub requested_from: Timestamp,
    pub requested_to: Timestamp,
    pub data_types: Option<Vec<String>>,
    pub page_size: Option<i32>,
    pub status: SyncJobStatus,
    pub total_items: i32,
    pub completed_items: i32,
    pub current_item: Option<SyncItem>,
    pub last_completed_item: Option<SyncItem>,
    pub batches_count: i32,
    pub empty_count: i32,
    pub error_count: i32,
    pub restart_count: i32,
    pub summary_json: Option<String>,
    pub error_message: Option<String>,
    pub created_at: Timestamp,
    pub started_at: Option<Timestamp>,
    pub updated_at: Timestamp,
    pub finished_at: Option<Timestamp>,
}

/// One data type and time window of a sync.
#[derive(Debug, Clone, PartialEq, sqlx::Type)]
#[sqlx(type_name = "record")]
pub struct SyncItem {
    pub data_type: String,
    pub from: Timestamp,
    pub to: Timestamp,
}

#[derive(Debug)]
pub struct NewSyncJob<'a> {
    pub id: &'a str,
    pub provider: &'a ProviderCode,
    pub provider_instance_id: Option<&'a str>,
    pub requested_from: Timestamp,
    pub requested_to: Timestamp,
    pub data_types: Option<&'a [String]>,
    pub page_size: Option<i32>,
    pub idempotency_key: Option<&'a str>,
    pub idempotency_request_hash: Option<&'a str>,
}

#[derive(Debug)]
pub struct Outcome<'a> {
    pub status: SyncJobStatus,
    pub batches_count: i32,
    pub empty_count: i32,
    pub error_count: i32,
    pub summary_json: Option<&'a str>,
    pub error_message: Option<&'a str>,
}

/// Selects jobs with a compile-checked tail. Older rows have spaces in their lists.
macro_rules! select_jobs {
    ($tail:literal $(, $arg:expr)* $(,)?) => {
        sqlx::query_as!(
            SyncJob,
            r#"SELECT id, provider_code AS "provider: ProviderCode", idempotency_request_hash,
                      provider_instance_id, requested_from, requested_to,
                      string_to_array(replace(data_types, ' ', ''), ',') AS data_types, page_size,
                      status AS "status: SyncJobStatus", total_items, completed_items,
                      CASE WHEN current_data_type IS NOT NULL
                           THEN ROW(current_data_type, current_from, current_to)
                      END AS "current_item: SyncItem",
                      CASE WHEN last_completed_data_type IS NOT NULL
                           THEN ROW(last_completed_data_type, last_completed_from, last_completed_to)
                      END AS "last_completed_item: SyncItem",
                      batches_count, empty_count, error_count, restart_count, summary_json, error_message,
                      created_at, started_at, updated_at, finished_at
               FROM provider_sync_jobs "# + $tail
            $(, $arg)*
        )
    };
}

/// Queues a job. With an idempotency key that is already taken, nothing is queued and `false` is returned.
pub async fn insert(
    db: impl PgExecutor<'_>,
    job: &NewSyncJob<'_>,
    now: Timestamp,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!(
        "INSERT INTO provider_sync_jobs (
            id, provider_code, provider_instance_id, requested_from, requested_to, data_types, page_size,
            idempotency_key, idempotency_request_hash, status, created_at, updated_at
         ) VALUES ($1, $2, $3, $4, $5, array_to_string($6::text[], ','), $7, $8, $9, 'queued', $10, $10)
         ON CONFLICT DO NOTHING",
        job.id,
        job.provider.as_str(),
        job.provider_instance_id,
        job.requested_from,
        job.requested_to,
        job.data_types,
        job.page_size,
        job.idempotency_key,
        job.idempotency_request_hash,
        now
    )
    .execute(db)
    .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn find(db: impl PgExecutor<'_>, id: &str) -> Result<Option<SyncJob>, sqlx::Error> {
    select_jobs!("WHERE id = $1", id).fetch_optional(db).await
}

pub async fn find_by_idempotency_key(
    db: impl PgExecutor<'_>,
    provider: &ProviderCode,
    key: &str,
) -> Result<Option<SyncJob>, sqlx::Error> {
    select_jobs!("WHERE provider_code = $1 AND idempotency_key = $2", provider.as_str(), key)
        .fetch_optional(db)
        .await
}

/// The newest unfinished job of a provider, or else its newest finished one.
pub async fn latest(
    db: impl PgExecutor<'_>,
    provider: &ProviderCode,
) -> Result<Option<SyncJob>, sqlx::Error> {
    select_jobs!(
        "WHERE provider_code = $1 ORDER BY status IN ('queued', 'running') DESC, created_at DESC LIMIT 1",
        provider.as_str()
    )
    .fetch_optional(db)
    .await
}

pub async fn mark_running(db: impl PgExecutor<'_>, id: &str, now: Timestamp) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE provider_sync_jobs
         SET status = 'running', started_at = $2, updated_at = $2, error_message = NULL WHERE id = $1",
        id,
        now
    )
    .execute(db)
    .await?;
    Ok(())
}

pub async fn mark_planned(
    db: impl PgExecutor<'_>,
    id: &str,
    provider_instance_id: &str,
    total_items: i32,
    now: Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE provider_sync_jobs SET provider_instance_id = $2, total_items = $3, updated_at = $4 WHERE id = $1",
        id,
        provider_instance_id,
        total_items,
        now
    )
    .execute(db)
    .await?;
    Ok(())
}

pub async fn mark_item_started(
    db: impl PgExecutor<'_>,
    id: &str,
    item: &SyncItem,
    now: Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE provider_sync_jobs
         SET current_data_type = $2, current_from = $3, current_to = $4, updated_at = $5 WHERE id = $1",
        id,
        item.data_type,
        item.from,
        item.to,
        now
    )
    .execute(db)
    .await?;
    Ok(())
}

pub async fn mark_item_completed(
    db: impl PgExecutor<'_>,
    id: &str,
    item: &SyncItem,
    now: Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE provider_sync_jobs
         SET completed_items = completed_items + 1, last_completed_data_type = $2, last_completed_from = $3,
             last_completed_to = $4, updated_at = $5
         WHERE id = $1",
        id,
        item.data_type,
        item.from,
        item.to,
        now
    )
    .execute(db)
    .await?;
    Ok(())
}

pub async fn finish(
    db: impl PgExecutor<'_>,
    id: &str,
    outcome: &Outcome<'_>,
    now: Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE provider_sync_jobs
         SET status = $2, batches_count = $3, empty_count = $4, error_count = $5, summary_json = $6,
             error_message = left($7, 2000), current_data_type = NULL, current_from = NULL, current_to = NULL,
             updated_at = $8, finished_at = $8
         WHERE id = $1",
        id,
        outcome.status as _,
        outcome.batches_count,
        outcome.empty_count,
        outcome.error_count,
        outcome.summary_json,
        outcome.error_message,
        now
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Fails jobs that a restart interrupted `max_restarts` times already, which stops crash loops. Returns
/// how many.
pub async fn abandon_interrupted(
    db: impl PgExecutor<'_>,
    max_restarts: i32,
    now: Timestamp,
) -> Result<u64, sqlx::Error> {
    let error = format!(
        "Backend restarted {max_restarts} times while this job was unfinished; not resuming again. \
         Start a new sync to resume from completed chunks."
    );
    let result = sqlx::query!(
        "UPDATE provider_sync_jobs SET status = 'failed', error_message = $2, updated_at = $3, finished_at = $3
         WHERE status IN ('queued', 'running') AND restart_count >= $1",
        max_restarts,
        error,
        now
    )
    .execute(db)
    .await?;
    Ok(result.rows_affected())
}

/// Queues interrupted jobs again and returns them. A resumed job runs its whole request, so its progress
/// starts over; completed windows are skipped quickly.
pub async fn requeue_interrupted(
    db: impl PgExecutor<'_> + Copy,
    now: Timestamp,
) -> Result<Vec<SyncJob>, sqlx::Error> {
    let ids = sqlx::query_scalar!(
        "UPDATE provider_sync_jobs
         SET status = 'queued', restart_count = restart_count + 1, completed_items = 0, current_data_type = NULL,
             current_from = NULL, current_to = NULL, error_message = NULL, updated_at = $1
         WHERE status IN ('queued', 'running') RETURNING id",
        now
    )
    .fetch_all(db)
    .await?;
    select_jobs!("WHERE id = ANY($1) ORDER BY created_at", &ids).fetch_all(db).await
}
