//! Accounts of providers, and clients that push.

use aqt_core::time::Timestamp;
use serde::{Deserialize, Serialize};
use sqlx::PgExecutor;
use strum::{EnumString, IntoStaticStr};
use utoipa::ToSchema;

use crate::text::stored_as_text;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, EnumString, IntoStaticStr)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case", const_into_str)]
pub enum SourceStatus {
    Connected,
    /// The provider refuses the stored credentials. Connect the account again.
    NeedsReauth,
    Disconnected,
}

stored_as_text!(SourceStatus);

#[derive(Debug, Clone)]
pub struct Source {
    pub id: i16,
    pub provider: String,
    pub account: String,
    pub status: SourceStatus,
    /// Encrypted. `None` for a source that needs none of its own.
    pub credentials: Option<String>,
    pub token_expires_at: Option<Timestamp>,
    pub scope: Option<String>,
    pub sync_enabled: bool,
    pub cadence_minutes: i32,
    pub lookback_days: i32,
}

/// Encrypted credentials of an account.
#[derive(Debug)]
pub struct Credentials<'a> {
    pub encrypted: &'a str,
    pub expires_at: Timestamp,
    pub scope: Option<&'a str>,
}

pub async fn find(db: impl PgExecutor<'_>, id: i16) -> Result<Option<Source>, sqlx::Error> {
    sqlx::query_as!(
        Source,
        r#"SELECT id, provider, account, status AS "status: SourceStatus", credentials, token_expires_at, scope,
                  sync_enabled, cadence_minutes, lookback_days
           FROM sources WHERE id = $1"#,
        id
    )
    .fetch_optional(db)
    .await
}

pub async fn list(db: impl PgExecutor<'_>) -> Result<Vec<Source>, sqlx::Error> {
    sqlx::query_as!(
        Source,
        r#"SELECT id, provider, account, status AS "status: SourceStatus", credentials, token_expires_at, scope,
                  sync_enabled, cadence_minutes, lookback_days
           FROM sources ORDER BY id"#
    )
    .fetch_all(db)
    .await
}

/// Accepts the credentials of a source again, for one whose key is in the configuration. Returns whether they
/// were refused before.
pub async fn mark_connected(db: impl PgExecutor<'_>, id: i16) -> Result<bool, sqlx::Error> {
    let marked =
        sqlx::query!("UPDATE sources SET status = 'connected' WHERE id = $1 AND status <> 'connected'", id)
            .execute(db)
            .await?;
    Ok(marked.rows_affected() > 0)
}

/// Finds or creates a source without credentials of its own: a client that pushes, or an account whose key is
/// in the configuration.
pub async fn ensure(
    db: impl PgExecutor<'_> + Copy,
    provider: &str,
    account: &str,
    now: Timestamp,
) -> Result<i16, sqlx::Error> {
    let known =
        sqlx::query_scalar!("SELECT id FROM sources WHERE provider = $1 AND account = $2", provider, account)
            .fetch_optional(db)
            .await?;
    if let Some(id) = known {
        return Ok(id);
    }
    sqlx::query_scalar!(
        "INSERT INTO sources (provider, account, status, created_at, connected_at)
         VALUES ($1, $2, 'connected', $3, $3)
         ON CONFLICT (provider, account) DO UPDATE SET provider = EXCLUDED.provider RETURNING id",
        provider,
        account,
        now
    )
    .fetch_one(db)
    .await
}

/// Stores the credentials of a new or renewed connection.
pub async fn connect(
    db: impl PgExecutor<'_>,
    (provider, account): (&str, &str),
    credentials: &Credentials<'_>,
    now: Timestamp,
) -> Result<i16, sqlx::Error> {
    sqlx::query_scalar!(
        "INSERT INTO sources
             (provider, account, status, credentials, token_expires_at, scope, created_at, connected_at)
         VALUES ($1, $2, 'connected', $3, $4, $5, $6, $6)
         ON CONFLICT (provider, account) DO UPDATE
         SET status = 'connected', credentials = EXCLUDED.credentials, scope = EXCLUDED.scope,
             token_expires_at = EXCLUDED.token_expires_at, connected_at = EXCLUDED.connected_at
         RETURNING id",
        provider,
        account,
        credentials.encrypted,
        credentials.expires_at,
        credentials.scope,
        now
    )
    .fetch_one(db)
    .await
}

/// Saves renewed credentials, unless the user connected or disconnected the account since `source` was read.
/// Encryption uses a new nonce each time, so the stored text identifies the connection.
pub async fn save_credentials(
    db: impl PgExecutor<'_>,
    source: &Source,
    credentials: &Credentials<'_>,
) -> Result<bool, sqlx::Error> {
    let saved = sqlx::query!(
        "UPDATE sources SET credentials = $3, token_expires_at = $4, scope = COALESCE($5, scope)
         WHERE id = $1 AND credentials = $2",
        source.id,
        source.credentials,
        credentials.encrypted,
        credentials.expires_at,
        credentials.scope
    )
    .execute(db)
    .await?;
    Ok(saved.rows_affected() > 0)
}

/// Notes that the provider refuses the credentials of `source`, under the same condition as
/// [`save_credentials`].
pub async fn mark_refused(db: impl PgExecutor<'_>, source: &Source) -> Result<bool, sqlx::Error> {
    let marked = sqlx::query!(
        "UPDATE sources SET status = 'needs_reauth'
         WHERE id = $1 AND credentials IS NOT DISTINCT FROM $2 AND status = 'connected'",
        source.id,
        source.credentials
    )
    .execute(db)
    .await?;
    Ok(marked.rows_affected() > 0)
}

/// Forgets the credentials. The health data stays.
pub async fn disconnect(db: impl PgExecutor<'_>, id: i16) -> Result<bool, sqlx::Error> {
    let changed = sqlx::query!(
        "UPDATE sources SET status = 'disconnected', credentials = NULL, token_expires_at = NULL WHERE id = $1",
        id
    )
    .execute(db)
    .await?;
    Ok(changed.rows_affected() > 0)
}

/// Settings of the scheduled syncs. What is `None` stays.
#[derive(Debug, Clone, Default)]
pub struct Schedule {
    pub enabled: Option<bool>,
    pub cadence_minutes: Option<i32>,
    pub lookback_days: Option<i32>,
}

pub async fn configure(db: impl PgExecutor<'_>, id: i16, schedule: &Schedule) -> Result<bool, sqlx::Error> {
    let changed = sqlx::query!(
        "UPDATE sources SET sync_enabled = COALESCE($2, sync_enabled),
                cadence_minutes = COALESCE($3, cadence_minutes), lookback_days = COALESCE($4, lookback_days)
         WHERE id = $1",
        id,
        schedule.enabled,
        schedule.cadence_minutes,
        schedule.lookback_days
    )
    .execute(db)
    .await?;
    Ok(changed.rows_affected() > 0)
}
