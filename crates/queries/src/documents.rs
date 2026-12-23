//! Documents as they are stored: workouts, sleep, and what a provider sends that nothing here interprets.

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use sqlx::PgPool;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::sources::Source;

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Document {
    pub id: Uuid,
    #[schema(example = "electrocardiogram")]
    pub kind: String,
    pub start: DateTime<Utc>,
    pub end: Option<DateTime<Utc>>,
    pub data: Value,
    pub source: Source,
    /// The answer or push it was read from.
    pub batch_id: i64,
}

#[derive(Debug, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DocumentKind {
    pub kind: String,
    pub count: i64,
    pub first_at: DateTime<Utc>,
    pub last_at: DateTime<Utc>,
}

pub async fn kinds(pool: &PgPool) -> Result<Vec<DocumentKind>, sqlx::Error> {
    sqlx::query_as!(
        DocumentKind,
        r#"SELECT kind, count(*) AS "count!", min(start_at) AS "first_at!", max(start_at) AS "last_at!"
           FROM documents GROUP BY kind ORDER BY kind"#
    )
    .fetch_all(pool)
    .await
}

/// The documents of a kind that start in `[from, to)`, newest first.
pub async fn list(
    pool: &PgPool,
    kind: &str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    (limit, offset): (i64, i64),
) -> Result<Vec<Document>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT documents.id, kind, start_at, end_at, data, source_id, provider, account, batch_id
           FROM documents JOIN origins ON origins.id = origin_id JOIN streams ON streams.id = documents.stream_id
           JOIN sources ON sources.id = source_id
           WHERE kind = $1 AND start_at >= $2 AND start_at < $3
           ORDER BY start_at DESC, documents.id LIMIT $4 OFFSET $5"#,
        kind,
        from,
        to,
        limit,
        offset
    )
    .fetch_all(pool)
    .await?;
    let documents = rows.into_iter().map(|row| Document {
        id: row.id,
        kind: row.kind,
        start: row.start_at,
        end: row.end_at,
        data: row.data,
        source: Source { id: row.source_id, provider: row.provider, account: row.account },
        batch_id: row.batch_id,
    });
    Ok(documents.collect())
}

pub async fn find(pool: &PgPool, id: Uuid) -> Result<Option<Document>, sqlx::Error> {
    let row = sqlx::query!(
        "SELECT documents.id, kind, start_at, end_at, data, source_id, provider, account, batch_id
         FROM documents JOIN origins ON origins.id = origin_id JOIN streams ON streams.id = documents.stream_id
         JOIN sources ON sources.id = source_id WHERE documents.id = $1",
        id
    )
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|row| Document {
        id: row.id,
        kind: row.kind,
        start: row.start_at,
        end: row.end_at,
        data: row.data,
        source: Source { id: row.source_id, provider: row.provider, account: row.account },
        batch_id: row.batch_id,
    }))
}
