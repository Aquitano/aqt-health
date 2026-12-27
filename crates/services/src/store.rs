//! Stores batches: the raw content goes to the log, and its facts replace those of the same origins.

use aqt_core::facts::{Normalized, Request};
use aqt_core::time::Timestamp;
use aqt_providers::{Answer, NORMALIZER_VERSION};
use aqt_storage::facts::{self, Applied, Provenance};
use aqt_storage::log::{self, Batch, Content, NewBatch};
use aqt_storage::streams::{self, Origin};
use aqt_storage::{begin_write, refresh_buckets};
use sqlx::{Acquire, PgPool};

use crate::{Providers, records};

pub struct Incoming<'a> {
    pub stream_id: i16,
    pub source: (&'a str, &'a str),
    pub request: &'a Request,
    pub received_at: Timestamp,
    pub content: &'a Content,
    pub normalized: Normalized,
    /// Everything of the stream before this time is then fetched.
    pub synced_until: Option<Timestamp>,
}

/// Stores a new batch in one transaction. One that says nothing new is not kept, because the log has it already.
pub async fn store(pool: &PgPool, incoming: Incoming<'_>) -> Result<Applied, sqlx::Error> {
    let Incoming { stream_id, source, request, received_at, content, normalized, synced_until } = incoming;
    let batch = NewBatch { stream_id, request, received_at, normalizer_version: NORMALIZER_VERSION, content };
    let mut applied = Applied::default();
    let mut tx = begin_write(pool).await?;
    if !log::confirm(&mut *tx, &batch).await? {
        let mut addition = tx.begin().await?;
        let batch_id = log::insert(&mut *addition, &batch).await?;
        let provenance = Provenance { stream_id, batch_id, received_at, source, is_repeated: false };
        applied = facts::apply(&mut addition, provenance, normalized).await?;
        let has_records = matches!(request, Request::Push | Request::Since(_));
        if has_records && !applied.is_needed {
            addition.rollback().await?;
        } else {
            refresh_buckets(&mut addition, &applied.touched).await?;
            addition.commit().await?;
        }
    }
    if let Some(until) = synced_until {
        streams::advance(&mut *tx, stream_id, until).await?;
    }
    tx.commit().await?;
    Ok(applied)
}

/// Reads a stored batch again and corrects its facts. What cannot be read any more keeps the facts it has.
pub async fn read_again(
    pool: &PgPool,
    providers: &Providers,
    origin: &Origin,
    batch: Batch,
) -> Result<Result<Applied, String>, sqlx::Error> {
    let (id, stream_id, received_at) = (batch.id, batch.stream_id, batch.received_at);
    let (providers, read_origin) = (providers.clone(), origin.clone());
    let normalized = tokio::task::spawn_blocking(move || normalize(&providers, &read_origin, batch)).await;
    let normalized = normalized.unwrap_or_else(|panic| Err(panic.to_string()));
    let mut tx = begin_write(pool).await?;
    let (applied, normalized_ok) = match normalized {
        Ok(normalized) => {
            let source = (&*origin.provider, &*origin.account);
            let provenance = Provenance { stream_id, batch_id: id, received_at, source, is_repeated: true };
            let applied = facts::apply(&mut tx, provenance, normalized).await?;
            refresh_buckets(&mut tx, &applied.touched).await?;
            (Ok(applied), true)
        }
        Err(problem) => (Err(problem), false),
    };
    if normalized_ok {
        log::mark_normalized(&mut *tx, id, NORMALIZER_VERSION).await?;
    }
    tx.commit().await?;
    Ok(applied)
}

fn normalize(providers: &Providers, origin: &Origin, batch: Batch) -> Result<Normalized, String> {
    if origin.code == streams::PUSH {
        let push = records::Push::parse(&batch.content).map_err(|error| error.to_string())?;
        return Ok(push.normalize());
    }
    let provider = providers.find(&origin.provider).ok_or("the provider is not part of this server")?;
    let pages = serde_json::from_slice(&batch.content).map_err(|error| error.to_string())?;
    let answer = Answer { request: batch.request, received_at: batch.received_at, pages };
    provider.normalize(&origin.code, &answer).map_err(|error| error.to_string())
}
