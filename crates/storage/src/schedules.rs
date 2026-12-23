//! Accounts that sync on their own, and how far each data type has got.

use aqt_core::provider::ProviderCode;
use aqt_core::time::Timestamp;
use sqlx::{PgConnection, PgExecutor};

#[derive(Debug, Clone)]
pub struct Schedule {
    pub id: i32,
    pub provider: ProviderCode,
    pub provider_instance_id: String,
    pub enabled: bool,
    pub data_types: Vec<String>,
    pub cadence_minutes: i32,
    pub lookback_days: i32,
    pub last_successful_from: Option<Timestamp>,
    pub last_successful_to: Option<Timestamp>,
    pub last_success_at: Option<Timestamp>,
    pub last_attempted_at: Option<Timestamp>,
    pub failure_count: i32,
    /// `None` while disabled, or parked after failures that need the user.
    pub next_run_at: Option<Timestamp>,
    pub last_error_message: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Checkpoint {
    pub data_type: String,
    pub checkpoint_at: Option<Timestamp>,
    pub last_successful_from: Option<Timestamp>,
}

#[derive(Debug)]
pub struct ScheduleSettings<'a> {
    pub enabled: bool,
    pub data_types: &'a [String],
    pub cadence_minutes: i32,
    pub lookback_days: i32,
    pub next_run_at: Option<Timestamp>,
    /// Forgets earlier failures, for an edit that starts a stopped schedule again.
    pub reset_failures: bool,
}

/// Selects schedules with a compile-checked tail. Older rows have spaces in their lists.
macro_rules! select_schedules {
    ($tail:literal $(, $arg:expr)* $(,)?) => {
        sqlx::query_as!(
            Schedule,
            r#"SELECT id, provider_code AS "provider: ProviderCode", provider_instance_id, enabled,
                      string_to_array(replace(data_types, ' ', ''), ',') AS "data_types!", cadence_minutes, lookback_days,
                      last_successful_from, last_successful_to, last_success_at, last_attempted_at, failure_count,
                      next_run_at, last_error_message
               FROM provider_scheduled_sync_configs "# + $tail
            $(, $arg)*
        )
    };
}

pub async fn find(
    db: impl PgExecutor<'_>,
    provider: &ProviderCode,
    provider_instance_id: &str,
) -> Result<Option<Schedule>, sqlx::Error> {
    select_schedules!(
        "WHERE provider_code = $1 AND provider_instance_id = $2",
        provider.as_str(),
        provider_instance_id
    )
    .fetch_optional(db)
    .await
}

pub async fn due(db: impl PgExecutor<'_>, now: Timestamp, limit: i64) -> Result<Vec<Schedule>, sqlx::Error> {
    select_schedules!("WHERE enabled AND next_run_at <= $1 ORDER BY next_run_at LIMIT $2", now, limit)
        .fetch_all(db)
        .await
}

/// Creates or edits a schedule. The history of its runs stays as it is.
pub async fn save(
    db: &mut PgConnection,
    provider: &ProviderCode,
    provider_instance_id: &str,
    settings: &ScheduleSettings<'_>,
    now: Timestamp,
) -> Result<(), sqlx::Error> {
    let id = sqlx::query_scalar!(
        "INSERT INTO provider_scheduled_sync_configs AS config (
            provider_code, provider_instance_id, enabled, data_types, cadence_minutes, lookback_days, next_run_at,
            created_at, updated_at
         ) VALUES ($1, $2, $3, array_to_string($4::text[], ','), $5, $6, $7, $9, $9)
         ON CONFLICT (provider_code, provider_instance_id) DO UPDATE SET
            enabled = EXCLUDED.enabled,
            data_types = EXCLUDED.data_types,
            cadence_minutes = EXCLUDED.cadence_minutes,
            lookback_days = EXCLUDED.lookback_days,
            next_run_at = EXCLUDED.next_run_at,
            failure_count = CASE WHEN $8 THEN 0 ELSE config.failure_count END,
            updated_at = EXCLUDED.updated_at
         RETURNING id",
        provider.as_str(),
        provider_instance_id,
        settings.enabled,
        settings.data_types,
        settings.cadence_minutes,
        settings.lookback_days,
        settings.next_run_at,
        settings.reset_failures,
        now
    )
    .fetch_one(&mut *db)
    .await?;
    sqlx::query!(
        "DELETE FROM provider_scheduled_sync_checkpoints WHERE config_id = $1 AND data_type <> ALL($2)",
        id,
        settings.data_types
    )
    .execute(&mut *db)
    .await?;
    // Newly selected data types start without a checkpoint; the others keep theirs.
    sqlx::query!(
        "INSERT INTO provider_scheduled_sync_checkpoints (config_id, data_type, created_at, updated_at)
         SELECT $1, data_type, $3, $3 FROM UNNEST($2::text[]) AS data_type
         ON CONFLICT DO NOTHING",
        id,
        settings.data_types,
        now
    )
    .execute(db)
    .await?;
    Ok(())
}

pub async fn checkpoints(db: impl PgExecutor<'_>, id: i32) -> Result<Vec<Checkpoint>, sqlx::Error> {
    sqlx::query_as!(
        Checkpoint,
        "SELECT data_type, checkpoint_at, last_successful_from FROM provider_scheduled_sync_checkpoints
         WHERE config_id = $1 ORDER BY data_type",
        id
    )
    .fetch_all(db)
    .await
}

pub async fn mark_attempt(db: impl PgExecutor<'_>, id: i32, now: Timestamp) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE provider_scheduled_sync_configs SET last_attempted_at = $2, updated_at = $2 WHERE id = $1",
        id,
        now
    )
    .execute(db)
    .await?;
    Ok(())
}

pub async fn mark_data_type_synced(
    db: impl PgExecutor<'_>,
    id: i32,
    data_type: &str,
    (from, to): (Timestamp, Timestamp),
    now: Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "INSERT INTO provider_scheduled_sync_checkpoints (
            config_id, data_type, checkpoint_at, last_successful_from, created_at, updated_at
         ) VALUES ($1, $2, $4, $3, $5, $5)
         ON CONFLICT (config_id, data_type) DO UPDATE SET
            checkpoint_at = EXCLUDED.checkpoint_at,
            last_successful_from = EXCLUDED.last_successful_from,
            updated_at = EXCLUDED.updated_at",
        id,
        data_type,
        from,
        to,
        now
    )
    .execute(db)
    .await?;
    Ok(())
}

pub async fn mark_success(
    db: impl PgExecutor<'_>,
    id: i32,
    (from, to): (Timestamp, Timestamp),
    next_run_at: Timestamp,
    now: Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE provider_scheduled_sync_configs
         SET last_successful_from = $2, last_successful_to = $3, last_success_at = $5, failure_count = 0,
             next_run_at = $4, last_error_message = NULL, updated_at = $5
         WHERE id = $1",
        id,
        from,
        to,
        next_run_at,
        now
    )
    .execute(db)
    .await?;
    Ok(())
}

pub async fn mark_failure(
    db: impl PgExecutor<'_>,
    id: i32,
    failure_count: i32,
    next_run_at: Option<Timestamp>,
    error: &str,
    now: Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE provider_scheduled_sync_configs
         SET failure_count = $2, next_run_at = $3, last_error_message = left($4, 2000), updated_at = $5
         WHERE id = $1",
        id,
        failure_count,
        next_run_at,
        error,
        now
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Starts a parked schedule again, after its account was reconnected.
pub async fn resume_parked(
    db: impl PgExecutor<'_>,
    provider: &ProviderCode,
    provider_instance_id: &str,
    now: Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE provider_scheduled_sync_configs SET failure_count = 0, next_run_at = $3, updated_at = $3
         WHERE provider_code = $1 AND provider_instance_id = $2 AND enabled AND next_run_at IS NULL",
        provider.as_str(),
        provider_instance_id,
        now
    )
    .execute(db)
    .await?;
    Ok(())
}
