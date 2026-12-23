//! API keys. Only their hashes are stored.

use aqt_core::time::Timestamp;
use chrono::TimeDelta;
use sqlx::{PgExecutor, PgPool};

/// Who a request comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiClient {
    pub id: i32,
    pub name: String,
    /// Set for agent keys, which may only read.
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AgentKey {
    pub id: i32,
    pub name: String,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootstrapOutcome {
    Created,
    Rotated,
    Unchanged,
}

/// Finds the client a key hash belongs to. An owner's last use is written at most once a minute.
pub async fn authenticate(
    pool: &PgPool,
    key_hash: &str,
    now: Timestamp,
) -> Result<Option<ApiClient>, sqlx::Error> {
    const LAST_USED_INTERVAL: TimeDelta = TimeDelta::minutes(1);
    let row = sqlx::query!(
        r#"SELECT id AS "id!", name AS "name!", read_only AS "read_only!", last_used_at FROM (
               SELECT id, name, FALSE AS read_only, last_used_at FROM api_clients WHERE api_key_hash = $1 AND enabled
               UNION ALL
               SELECT id, name, TRUE, NULL FROM agent_keys WHERE api_key_hash = $1
           ) client
           ORDER BY read_only LIMIT 1"#,
        key_hash
    )
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else { return Ok(None) };
    let is_stale = row.last_used_at.is_none_or(|last_used_at| last_used_at <= now - LAST_USED_INTERVAL);
    if !row.read_only && is_stale {
        sqlx::query!("UPDATE api_clients SET last_used_at = $2 WHERE id = $1", row.id, now)
            .execute(pool)
            .await?;
    }
    Ok(Some(ApiClient { id: row.id, name: row.name, read_only: row.read_only }))
}

/// Makes the configured key the bootstrap client's only key, so a changed key takes effect on restart.
pub async fn save_bootstrap(
    db: impl PgExecutor<'_> + Copy,
    name: &str,
    key_hash: &str,
    now: Timestamp,
) -> Result<BootstrapOutcome, sqlx::Error> {
    let stored = sqlx::query_scalar!("SELECT api_key_hash FROM api_clients WHERE name = $1", name)
        .fetch_optional(db)
        .await?;
    match stored {
        Some(stored) if stored == key_hash => Ok(BootstrapOutcome::Unchanged),
        Some(_) => {
            sqlx::query!("UPDATE api_clients SET api_key_hash = $2 WHERE name = $1", name, key_hash)
                .execute(db)
                .await?;
            Ok(BootstrapOutcome::Rotated)
        }
        None => {
            sqlx::query!(
                "INSERT INTO api_clients (name, api_key_hash, enabled, created_at) VALUES ($1, $2, TRUE, $3)",
                name,
                key_hash,
                now
            )
            .execute(db)
            .await?;
            Ok(BootstrapOutcome::Created)
        }
    }
}

/// `None` when the name is taken.
pub async fn insert_agent_key(
    db: impl PgExecutor<'_>,
    name: &str,
    key_hash: &str,
    now: Timestamp,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar!(
        "INSERT INTO agent_keys (name, api_key_hash, created_at) VALUES ($1, $2, $3)
         ON CONFLICT DO NOTHING RETURNING id",
        name,
        key_hash,
        now
    )
    .fetch_optional(db)
    .await
}

pub async fn list_agent_keys(db: impl PgExecutor<'_>) -> Result<Vec<AgentKey>, sqlx::Error> {
    sqlx::query_as!(AgentKey, "SELECT id, name, created_at FROM agent_keys ORDER BY id").fetch_all(db).await
}

pub async fn delete_agent_key(db: impl PgExecutor<'_>, id: i32) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!("DELETE FROM agent_keys WHERE id = $1", id).execute(db).await?;
    Ok(result.rows_affected() > 0)
}
