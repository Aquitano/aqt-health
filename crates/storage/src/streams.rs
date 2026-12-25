//! The kinds of data of a source, and how far each is synced.

use aqt_core::time::Timestamp;
use sqlx::PgExecutor;

/// The stream of records that a client pushes.
pub const PUSH: &str = "push";

#[derive(Debug, Clone)]
pub struct Stream {
    pub id: i16,
    pub source_id: i16,
    pub code: String,
    pub enabled: bool,
    /// Everything before this is fetched.
    pub synced_until: Option<Timestamp>,
    pub failures: i32,
    /// Whether the provider has it and the account grants it. See [`offer`].
    pub is_offered: bool,
}

pub async fn of_source(db: impl PgExecutor<'_>, source_id: i16) -> Result<Vec<Stream>, sqlx::Error> {
    sqlx::query_as!(
        Stream,
        r#"SELECT id, source_id, code, enabled, synced_until, failures, next_run_at IS NOT NULL AS "is_offered!"
           FROM streams WHERE source_id = $1 ORDER BY id"#,
        source_id
    )
    .fetch_all(db)
    .await
}

/// Where the batches of a stream come from.
#[derive(Debug, Clone)]
pub struct Origin {
    pub provider: String,
    pub account: String,
    pub code: String,
}

pub async fn origin(db: impl PgExecutor<'_>, id: i16) -> Result<Origin, sqlx::Error> {
    sqlx::query_as!(
        Origin,
        "SELECT provider, account, code FROM streams JOIN sources ON sources.id = source_id WHERE streams.id = $1",
        id
    )
    .fetch_one(db)
    .await
}

/// The stream a client pushes to.
pub async fn ensure_push(db: impl PgExecutor<'_> + Copy, source_id: i16) -> Result<i16, sqlx::Error> {
    let known =
        sqlx::query_scalar!("SELECT id FROM streams WHERE source_id = $1 AND code = $2", source_id, PUSH)
            .fetch_optional(db)
            .await?;
    if let Some(id) = known {
        return Ok(id);
    }
    sqlx::query_scalar!(
        "INSERT INTO streams (source_id, code) VALUES ($1, $2)
         ON CONFLICT (source_id, code) DO UPDATE SET code = EXCLUDED.code RETURNING id",
        source_id,
        PUSH
    )
    .fetch_one(db)
    .await
}

/// Makes these the streams of a source that sync. New ones are due at once, and others keep their data.
///
/// This runs on every start, so it must not use up an ID for a stream that exists, as an upsert would.
pub async fn offer(
    db: impl PgExecutor<'_>,
    source_id: i16,
    codes: &[&str],
    now: Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "WITH changed AS (
             UPDATE streams SET next_run_at = CASE WHEN code = ANY($2) THEN $3::timestamptz END,
                                failures = 0, last_error = NULL
             WHERE source_id = $1 AND (code = ANY($2)) = (next_run_at IS NULL)
         )
         INSERT INTO streams (source_id, code, next_run_at)
         SELECT $1, offered.code, $3 FROM UNNEST($2::text[]) AS offered(code)
         WHERE NOT EXISTS (SELECT 1 FROM streams WHERE source_id = $1 AND streams.code = offered.code)",
        source_id,
        codes as _,
        now
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Turns streams on or off.
pub async fn enable(
    db: impl PgExecutor<'_>,
    source_id: i16,
    codes: &[String],
    enabled: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE streams SET enabled = $3 WHERE source_id = $1 AND code = ANY($2)",
        source_id,
        codes,
        enabled
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Lets every stream of a source run now, for example after its account was connected again.
pub async fn make_due(db: impl PgExecutor<'_>, source_id: i16, now: Timestamp) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE streams SET next_run_at = $2, failures = 0, last_error = NULL
         WHERE source_id = $1 AND next_run_at IS NOT NULL",
        source_id,
        now
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Moves the point up to which everything is fetched. It never moves back.
pub async fn advance(db: impl PgExecutor<'_>, id: i16, until: Timestamp) -> Result<(), sqlx::Error> {
    sqlx::query!("UPDATE streams SET synced_until = GREATEST(synced_until, $2) WHERE id = $1", id, until)
        .execute(db)
        .await?;
    Ok(())
}

pub async fn succeeded(
    db: impl PgExecutor<'_>,
    id: i16,
    now: Timestamp,
    next_run_at: Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE streams SET last_success_at = $2, failures = 0, last_error = NULL,
                            next_run_at = CASE WHEN next_run_at IS NOT NULL THEN $3::timestamptz END
         WHERE id = $1",
        id,
        now,
        next_run_at
    )
    .execute(db)
    .await?;
    Ok(())
}

pub async fn failed(
    db: impl PgExecutor<'_>,
    id: i16,
    error: &str,
    next_run_at: Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE streams SET failures = failures + 1, last_error = $2,
                            next_run_at = CASE WHEN next_run_at IS NOT NULL THEN $3::timestamptz END
         WHERE id = $1",
        id,
        error,
        next_run_at
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Notes that a client pushed.
pub async fn received(db: impl PgExecutor<'_>, id: i16, now: Timestamp) -> Result<(), sqlx::Error> {
    sqlx::query!("UPDATE streams SET last_success_at = $2 WHERE id = $1", id, now).execute(db).await?;
    Ok(())
}
