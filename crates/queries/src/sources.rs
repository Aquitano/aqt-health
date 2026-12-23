//! The accounts health data comes from, and how their streams are doing.

use std::collections::HashMap;

use aqt_storage::sources::SourceStatus;
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgPool;
use utoipa::ToSchema;

/// Where a value comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Source {
    pub id: i16,
    #[schema(example = "google_health")]
    pub provider: String,
    pub account: String,
}

pub(crate) type SourcesById = HashMap<i16, Source>;

pub(crate) async fn by_id(pool: &PgPool) -> Result<SourcesById, sqlx::Error> {
    let sources =
        sqlx::query_as!(Source, "SELECT id, provider, account FROM sources").fetch_all(pool).await?;
    Ok(sources.into_iter().map(|source| (source.id, source)).collect())
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SourceReport {
    #[serde(flatten)]
    pub source: Source,
    pub status: SourceStatus,
    pub sync_enabled: bool,
    pub cadence_minutes: i32,
    pub lookback_days: i32,
    pub connected_at: Option<DateTime<Utc>>,
    /// When any of its streams last worked.
    pub last_success_at: Option<DateTime<Utc>>,
    pub streams: Vec<StreamReport>,
}

/// One kind of data of a source.
#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = StreamState)]
pub struct StreamReport {
    pub code: String,
    pub enabled: bool,
    /// Everything before this is fetched.
    pub synced_until: Option<DateTime<Utc>>,
    pub last_success_at: Option<DateTime<Utc>>,
    /// `null` for a stream that only clients push to.
    pub next_run_at: Option<DateTime<Utc>>,
    /// Failures since the last success.
    pub failures: i32,
    pub last_error: Option<String>,
}

pub async fn reports(pool: &PgPool) -> Result<Vec<SourceReport>, sqlx::Error> {
    let sources = sqlx::query!(
        r#"SELECT id, provider, account, status AS "status: SourceStatus", sync_enabled, cadence_minutes,
                  lookback_days, connected_at
           FROM sources ORDER BY provider, id"#
    )
    .fetch_all(pool)
    .await?;
    let streams = sqlx::query!(
        "SELECT source_id, code, enabled, synced_until, last_success_at, next_run_at, failures, last_error
         FROM streams ORDER BY id"
    )
    .fetch_all(pool)
    .await?;
    let mut by_source: HashMap<i16, Vec<StreamReport>> = HashMap::new();
    for row in streams {
        by_source.entry(row.source_id).or_default().push(StreamReport {
            code: row.code,
            enabled: row.enabled,
            synced_until: row.synced_until,
            last_success_at: row.last_success_at,
            next_run_at: row.next_run_at,
            failures: row.failures,
            last_error: row.last_error,
        });
    }
    let reports = sources.into_iter().map(|row| {
        let streams = by_source.remove(&row.id).unwrap_or_default();
        SourceReport {
            source: Source { id: row.id, provider: row.provider, account: row.account },
            status: row.status,
            sync_enabled: row.sync_enabled,
            cadence_minutes: row.cadence_minutes,
            lookback_days: row.lookback_days,
            connected_at: row.connected_at,
            last_success_at: streams.iter().filter_map(|stream| stream.last_success_at).max(),
            streams,
        }
    });
    Ok(reports.collect())
}
