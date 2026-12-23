use aqt_storage::syncs::{StreamReport, SyncStatus, Trigger};
use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;
use sqlx::PgPool;
use sqlx::types::Json;
use utoipa::ToSchema;

/// One run of fetching from a source.
#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Sync {
    pub id: i32,
    pub source_id: i16,
    pub trigger: Trigger,
    pub status: SyncStatus,
    pub first: Option<NaiveDate>,
    pub last: Option<NaiveDate>,
    /// Requests to the provider, without further pages.
    pub planned: i32,
    pub completed: i32,
    /// What it did per stream. Empty until it is finished.
    #[schema(value_type = Vec<StreamReport>)]
    pub streams: Json<Vec<StreamReport>>,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

/// The newest syncs, or only those with the given IDs.
pub async fn list(pool: &PgPool, ids: Option<&[i32]>, limit: i64) -> Result<Vec<Sync>, sqlx::Error> {
    sqlx::query_as!(
        Sync,
        r#"SELECT id, source_id, trigger AS "trigger: Trigger", status AS "status: SyncStatus", first_day AS first,
                  last_day AS last, planned, completed, report AS "streams: Json<Vec<StreamReport>>", created_at,
                  started_at, finished_at
           FROM syncs WHERE $1::int[] IS NULL OR id = ANY($1) ORDER BY id DESC LIMIT $2"#,
        ids,
        limit
    )
    .fetch_all(pool)
    .await
}
