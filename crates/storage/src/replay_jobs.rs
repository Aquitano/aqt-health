//! Replays that run in the background.

use aqt_core::record::RecordType;
use aqt_core::status::{ReplayJobStatus, ReplayScope};
use aqt_core::time::Timestamp;
use chrono::NaiveDate;
use sqlx::PgExecutor;

#[derive(Debug, Clone)]
pub struct ReplayJob {
    pub id: String,
    pub idempotency_request_hash: Option<String>,
    pub scope: ReplayScope,
    pub metric_types: Option<Vec<String>>,
    pub from_date: Option<NaiveDate>,
    pub to_date: Option<NaiveDate>,
    pub wipe: bool,
    pub status: ReplayJobStatus,
    pub total_items: i32,
    pub completed_items: i32,
    pub current_item: Option<String>,
    pub records_replayed: i32,
    pub metrics_written: i32,
    pub duplicates_skipped: i32,
    pub mapping_failures: i32,
    pub error_message: Option<String>,
    pub created_at: Timestamp,
    pub started_at: Option<Timestamp>,
    pub updated_at: Timestamp,
    pub finished_at: Option<Timestamp>,
}

#[derive(Debug)]
pub struct NewReplayJob<'a> {
    pub id: &'a str,
    pub scope: ReplayScope,
    pub record_types: Option<&'a [RecordType]>,
    pub from_date: Option<NaiveDate>,
    pub to_date: Option<NaiveDate>,
    pub wipe: bool,
    pub idempotency_key: Option<&'a str>,
    pub idempotency_request_hash: Option<&'a str>,
}

/// What replaying one day did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DayResult {
    pub records_replayed: usize,
    pub metrics_written: usize,
    pub duplicates_skipped: usize,
    pub mapping_failures: usize,
}

/// Selects jobs with a compile-checked tail. Older rows have spaces in their lists.
macro_rules! select_jobs {
    ($tail:literal $(, $arg:expr)* $(,)?) => {
        sqlx::query_as!(
            ReplayJob,
            r#"SELECT id, idempotency_request_hash, scope AS "scope: ReplayScope",
                      string_to_array(replace(metric_types, ' ', ''), ',') AS metric_types, from_date, to_date, wipe,
                      status AS "status: ReplayJobStatus", total_items, completed_items, current_item,
                      records_replayed, metrics_written, duplicates_skipped, mapping_failures, error_message,
                      created_at, started_at, updated_at, finished_at
               FROM replay_jobs "# + $tail
            $(, $arg)*
        )
    };
}

/// Queues a job. With an idempotency key that is already taken, nothing is queued and `false` is returned.
pub async fn insert(
    db: impl PgExecutor<'_>,
    job: &NewReplayJob<'_>,
    now: Timestamp,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!(
        "INSERT INTO replay_jobs (
            id, scope, metric_types, from_date, to_date, wipe, idempotency_key, idempotency_request_hash, status,
            created_at, updated_at
         ) VALUES ($1, $2, array_to_string($3::text[], ','), $4, $5, $6, $7, $8, 'queued', $9, $9)
         ON CONFLICT DO NOTHING",
        job.id,
        job.scope as _,
        job.record_types as _,
        job.from_date,
        job.to_date,
        job.wipe,
        job.idempotency_key,
        job.idempotency_request_hash,
        now
    )
    .execute(db)
    .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn find(db: impl PgExecutor<'_>, id: &str) -> Result<Option<ReplayJob>, sqlx::Error> {
    select_jobs!("WHERE id = $1", id).fetch_optional(db).await
}

pub async fn find_by_idempotency_key(
    db: impl PgExecutor<'_>,
    key: &str,
) -> Result<Option<ReplayJob>, sqlx::Error> {
    select_jobs!("WHERE idempotency_key = $1", key).fetch_optional(db).await
}

pub async fn latest(db: impl PgExecutor<'_>) -> Result<Option<ReplayJob>, sqlx::Error> {
    select_jobs!("ORDER BY created_at DESC LIMIT 1").fetch_optional(db).await
}

pub async fn mark_running(
    db: impl PgExecutor<'_>,
    id: &str,
    days: &[NaiveDate],
    now: Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE replay_jobs
         SET status = 'running', total_items = $2, current_item = $3, started_at = $4, updated_at = $4,
             error_message = NULL
         WHERE id = $1",
        id,
        days.len() as i32,
        days.first().map(NaiveDate::to_string),
        now
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Adds a finished day to the totals and names the day that follows.
pub async fn mark_day_completed(
    db: impl PgExecutor<'_>,
    id: &str,
    result: DayResult,
    next: Option<NaiveDate>,
    now: Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE replay_jobs
         SET completed_items = completed_items + 1,
             records_replayed = records_replayed + $2,
             metrics_written = metrics_written + $3,
             duplicates_skipped = duplicates_skipped + $4,
             mapping_failures = mapping_failures + $5,
             current_item = $6,
             updated_at = $7
         WHERE id = $1",
        id,
        result.records_replayed as i32,
        result.metrics_written as i32,
        result.duplicates_skipped as i32,
        result.mapping_failures as i32,
        next.map(|date| date.to_string()),
        now
    )
    .execute(db)
    .await?;
    Ok(())
}

pub async fn finish(
    db: impl PgExecutor<'_>,
    id: &str,
    status: ReplayJobStatus,
    error: Option<&str>,
    now: Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE replay_jobs
         SET status = $2, error_message = left($3, 2000), current_item = NULL, updated_at = $4, finished_at = $4
         WHERE id = $1",
        id,
        status as _,
        error,
        now
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Fails jobs that a restart interrupted.
pub async fn fail_interrupted(db: impl PgExecutor<'_>, now: Timestamp) -> Result<u64, sqlx::Error> {
    const ERROR: &str =
        "Backend stopped before the replay job finished. Replay is idempotent; start a new job to continue.";
    let result = sqlx::query!(
        "UPDATE replay_jobs SET status = 'failed', error_message = $1, updated_at = $2, finished_at = $2
         WHERE status IN ('queued', 'running')",
        ERROR,
        now
    )
    .execute(db)
    .await?;
    Ok(result.rows_affected())
}
