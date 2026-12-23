//! Connections that were started and wait for the provider to send the user back.

use aqt_core::time::Timestamp;
use sqlx::PgExecutor;

/// Remembers a state, and forgets the expired ones.
pub async fn insert(
    db: impl PgExecutor<'_>,
    state: &str,
    provider: &str,
    now: Timestamp,
    expires_at: Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "WITH expired AS (DELETE FROM oauth_states WHERE expires_at < $3)
         INSERT INTO oauth_states (state, provider, expires_at) VALUES ($1, $2, $4)",
        state,
        provider,
        now,
        expires_at
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Uses up a state. Only one caller gets `true`, and only before it expires.
pub async fn consume(
    db: impl PgExecutor<'_>,
    state: &str,
    provider: &str,
    now: Timestamp,
) -> Result<bool, sqlx::Error> {
    let consumed = sqlx::query!(
        "DELETE FROM oauth_states WHERE state = $1 AND provider = $2 AND expires_at > $3",
        state,
        provider,
        now
    )
    .execute(db)
    .await?;
    Ok(consumed.rows_affected() == 1)
}
