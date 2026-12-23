//! The queue and the history of syncs.

use aqt_core::facts::Skipped;
use aqt_core::time::Timestamp;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use sqlx::PgExecutor;
use sqlx::types::Json;
use strum::{EnumString, IntoStaticStr};
use utoipa::ToSchema;

use crate::text::stored_as_text;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, EnumString, IntoStaticStr)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case", const_into_str)]
pub enum Trigger {
    Schedule,
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, EnumString, IntoStaticStr)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case", const_into_str)]
pub enum SyncStatus {
    Queued,
    Running,
    Succeeded,
    /// Some streams failed.
    Partial,
    Failed,
}

stored_as_text!(Trigger, SyncStatus);

#[derive(Debug, Clone)]
pub struct Sync {
    pub id: i32,
    pub source_id: i16,
    pub trigger: Trigger,
    pub streams: Vec<String>,
    /// `None` lets each stream continue where it was.
    pub days: Option<(NaiveDate, NaiveDate)>,
    /// Starts since something last got done.
    pub attempts: i32,
    /// An earlier process started it and did not finish.
    pub is_interrupted: bool,
    pub created_at: Timestamp,
}

/// What a sync did with one stream.
#[serde_with::skip_serializing_none]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StreamReport {
    pub stream: String,
    /// Facts that are new or changed.
    pub added: usize,
    pub removed: usize,
    /// Days that keep their facts although the answer had none. They go when the next answer has none either.
    #[serde(default)]
    pub held_back: usize,
    /// How many items could not be read.
    pub skipped: usize,
    /// The first of them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub examples: Vec<Skipped>,
    pub error: Option<String>,
}

pub async fn insert(
    db: impl PgExecutor<'_>,
    source_id: i16,
    streams: &[String],
    days: Option<(NaiveDate, NaiveDate)>,
    now: Timestamp,
) -> Result<i32, sqlx::Error> {
    let (first, last) = days.unzip();
    sqlx::query_scalar!(
        "INSERT INTO syncs (source_id, trigger, streams, first_day, last_day, status, created_at)
         VALUES ($1, 'manual', $2, $3, $4, 'queued', $5) RETURNING id",
        source_id,
        streams,
        first,
        last,
        now
    )
    .fetch_one(db)
    .await
}

/// Queues a scheduled sync for every source of these providers that has streams which are due and no scheduled
/// sync yet.
pub async fn insert_due(
    db: impl PgExecutor<'_>,
    providers: &[&str],
    now: Timestamp,
) -> Result<u64, sqlx::Error> {
    let inserted = sqlx::query!(
        "INSERT INTO syncs (source_id, trigger, streams, status, created_at)
         SELECT sources.id, 'schedule', array_agg(streams.code ORDER BY streams.id), 'queued', $1
         FROM sources JOIN streams ON streams.source_id = sources.id
         WHERE sources.status = 'connected' AND sources.sync_enabled AND streams.enabled
           AND streams.next_run_at <= $1 AND sources.provider = ANY($2)
           AND NOT EXISTS (SELECT 1 FROM syncs WHERE syncs.source_id = sources.id AND trigger = 'schedule'
                                                 AND syncs.status IN ('queued', 'running'))
         GROUP BY sources.id",
        now,
        providers as _
    )
    .execute(db)
    .await?;
    Ok(inserted.rows_affected())
}

/// Syncs that are not finished, oldest first. A running one that nobody works on was interrupted.
pub async fn open(db: impl PgExecutor<'_>) -> Result<Vec<Sync>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT id, source_id, trigger AS "trigger: Trigger", streams, first_day, last_day, attempts,
                  started_at, created_at
           FROM syncs WHERE status IN ('queued', 'running') ORDER BY id"#
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| Sync {
            id: row.id,
            source_id: row.source_id,
            trigger: row.trigger,
            streams: row.streams,
            days: row.first_day.zip(row.last_day),
            attempts: row.attempts,
            is_interrupted: row.started_at.is_some(),
            created_at: row.created_at,
        })
        .collect())
}

pub async fn start(db: impl PgExecutor<'_>, id: i32, now: Timestamp) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE syncs SET status = 'running', attempts = attempts + 1, completed = 0,
                          started_at = COALESCE(started_at, $2)
         WHERE id = $1",
        id,
        now
    )
    .execute(db)
    .await?;
    Ok(())
}

pub async fn set_planned(db: impl PgExecutor<'_>, id: i32, requests: i32) -> Result<(), sqlx::Error> {
    sqlx::query!("UPDATE syncs SET planned = $2 WHERE id = $1", id, requests).execute(db).await?;
    Ok(())
}

/// Counts one more request as done, by this process or by an earlier one.
pub async fn count_completed(db: impl PgExecutor<'_>, id: i32, is_new: bool) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE syncs SET completed = completed + 1, attempts = CASE WHEN $2 THEN 0 ELSE attempts END WHERE id = $1",
        id,
        is_new
    )
    .execute(db)
    .await?;
    Ok(())
}

pub async fn finish(
    db: impl PgExecutor<'_>,
    id: i32,
    status: SyncStatus,
    report: &[StreamReport],
    now: Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE syncs SET status = $2, report = $3, finished_at = $4 WHERE id = $1",
        id,
        status as _,
        Json(report) as _,
        now
    )
    .execute(db)
    .await?;
    Ok(())
}
