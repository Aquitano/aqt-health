//! API keys. Only their hashes are stored.

use aqt_core::time::Timestamp;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgExecutor;
use strum::{EnumString, IntoStaticStr};
use utoipa::ToSchema;

use crate::text::stored_as_text;

/// What a key may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, EnumString, IntoStaticStr)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case", const_into_str)]
pub enum Role {
    /// Everything.
    Owner,
    /// Reads health data, without notes and without the documents of a provider.
    Reader,
    /// Only sends records.
    Ingest,
}

stored_as_text!(Role);

#[serde_with::skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Key {
    pub id: i32,
    pub name: String,
    pub role: Role,
    pub created_at: DateTime<Utc>,
    /// To the hour.
    pub last_used_at: Option<DateTime<Utc>>,
}

/// The name of the owner key from the configuration.
pub const CONFIGURED: &str = "configured";

/// Makes the configured key the only one of its name. Without one, the former one stops working.
pub async fn set_configured(
    db: impl PgExecutor<'_>,
    hash: Option<&[u8]>,
    now: Timestamp,
) -> Result<(), sqlx::Error> {
    match hash {
        None => sqlx::query!("DELETE FROM api_keys WHERE name = $1", CONFIGURED).execute(db).await?,
        Some(hash) => {
            sqlx::query!(
                "INSERT INTO api_keys AS key (name, role, hash, created_at) VALUES ($1, 'owner', $2, $3)
                 ON CONFLICT (name) DO UPDATE
                 SET hash = EXCLUDED.hash, created_at = EXCLUDED.created_at, last_used_at = NULL
                 WHERE key.hash <> EXCLUDED.hash",
                CONFIGURED,
                hash,
                now
            )
            .execute(db)
            .await?
        }
    };
    Ok(())
}

/// `None` when the name is taken.
pub async fn insert(
    db: impl PgExecutor<'_>,
    name: &str,
    role: Role,
    hash: &[u8],
    now: Timestamp,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar!(
        "INSERT INTO api_keys (name, role, hash, created_at) VALUES ($1, $2, $3, $4)
         ON CONFLICT (name) DO NOTHING RETURNING id",
        name,
        role as _,
        hash,
        now
    )
    .fetch_optional(db)
    .await
}

pub async fn list(db: impl PgExecutor<'_>) -> Result<Vec<Key>, sqlx::Error> {
    sqlx::query_as!(
        Key,
        r#"SELECT id, name, role AS "role: Role", created_at, last_used_at FROM api_keys ORDER BY id"#
    )
    .fetch_all(db)
    .await
}

/// Revokes a key. The configured one can only be changed in the configuration.
pub async fn delete(db: impl PgExecutor<'_>, id: i32) -> Result<bool, sqlx::Error> {
    let deleted =
        sqlx::query!("DELETE FROM api_keys WHERE id = $1 AND name <> $2", id, CONFIGURED).execute(db).await?;
    Ok(deleted.rows_affected() > 0)
}

/// The key with this hash. Notes its use, at most once an hour.
pub async fn authenticate(
    db: impl PgExecutor<'_> + Copy,
    hash: &[u8],
    now: Timestamp,
) -> Result<Option<Key>, sqlx::Error> {
    let key = sqlx::query_as!(
        Key,
        r#"SELECT id, name, role AS "role: Role", created_at, last_used_at FROM api_keys WHERE hash = $1"#,
        hash
    )
    .fetch_optional(db)
    .await?;
    if let Some(key) = &key
        && key.last_used_at.is_none_or(|at| (now - at).num_hours() >= 1)
    {
        sqlx::query!("UPDATE api_keys SET last_used_at = $2 WHERE id = $1", key.id, now).execute(db).await?;
    }
    Ok(key)
}
