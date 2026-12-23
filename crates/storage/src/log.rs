//! The log of raw answers and pushes.

use aqt_core::facts::Request;
use aqt_core::time::Timestamp;
use sha2::{Digest, Sha256};
use sqlx::PgExecutor;
use sqlx::types::Json;

/// Repeated pages compress to a twentieth at this level, and a higher one saves little more.
const COMPRESSION_LEVEL: i32 = 6;

/// What a provider answered or a client sent, ready to be stored.
pub struct Content {
    hash: [u8; 32],
    raw: Vec<u8>,
}

impl Content {
    /// Compresses the content. That takes a while, so do it before a transaction starts.
    pub fn new(content: &[u8]) -> Result<Self, sqlx::Error> {
        let raw = zstd::encode_all(content, COMPRESSION_LEVEL)
            .map_err(|error| sqlx::Error::Encode(error.into()))?;
        Ok(Self { hash: Sha256::digest(content).into(), raw })
    }
}

pub struct NewBatch<'a> {
    pub stream_id: i16,
    pub request: &'a Request,
    pub received_at: Timestamp,
    pub normalizer_version: i32,
    /// How many items could not be read.
    pub skipped: usize,
    pub content: &'a Content,
}

#[derive(Debug)]
pub struct Batch {
    pub id: i64,
    pub stream_id: i16,
    pub request: Request,
    pub received_at: Timestamp,
    pub content: Vec<u8>,
}

/// Marks what an earlier batch brought as seen again if this one says the same. `false` when it does not, or
/// when some of that content was replaced or is still held back.
pub async fn confirm(db: impl PgExecutor<'_>, batch: &NewBatch<'_>) -> Result<bool, sqlx::Error> {
    let origins = match batch.request {
        Request::Days(first, last) => (*last - *first).num_days() + 1,
        Request::Current => 1,
        Request::Since(_) | Request::Push => return Ok(false),
    };
    let confirmed = sqlx::query_scalar!(
        r#"WITH newest AS (
               SELECT id, content_hash FROM batches WHERE stream_id = $1 AND request = $2 ORDER BY id DESC LIMIT 1
           ), seen AS (
               SELECT origins.id FROM origins JOIN newest ON newest.id = origins.batch_id
               WHERE newest.content_hash = $3
           ), marked AS (
               UPDATE origins SET checked_at = $4, emptied = FALSE
               WHERE id IN (SELECT id FROM seen) AND (SELECT count(*) FROM seen) = $5
               RETURNING id
           )
           SELECT count(*) AS "count!" FROM marked"#,
        batch.stream_id,
        Json(batch.request) as _,
        &batch.content.hash[..],
        batch.received_at,
        origins
    )
    .fetch_one(db)
    .await?;
    Ok(confirmed > 0)
}

pub async fn insert(db: impl PgExecutor<'_>, batch: &NewBatch<'_>) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar!(
        "INSERT INTO batches (stream_id, request, received_at, content_hash, normalizer_version, skipped, raw)
         VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id",
        batch.stream_id,
        Json(batch.request) as _,
        batch.received_at,
        &batch.content.hash[..],
        batch.normalizer_version,
        i32::try_from(batch.skipped).unwrap_or(i32::MAX),
        batch.content.raw
    )
    .fetch_one(db)
    .await
}

/// The next batch after `after` that was read with an older normalizer.
pub async fn next_outdated(
    db: impl PgExecutor<'_>,
    version: i32,
    after: i64,
) -> Result<Option<Batch>, sqlx::Error> {
    let row = sqlx::query!(
        r#"SELECT id, stream_id, request AS "request: Json<Request>", received_at, raw FROM batches
           WHERE normalizer_version < $1 AND id > $2 ORDER BY id LIMIT 1"#,
        version,
        after
    )
    .fetch_optional(db)
    .await?;
    row.map(|row| {
        Ok(Batch {
            id: row.id,
            stream_id: row.stream_id,
            request: row.request.0,
            received_at: row.received_at,
            content: decompress(&row.raw)?,
        })
    })
    .transpose()
}

/// Notes that a batch was read again. `skipped` is `None` when that failed.
pub async fn mark_normalized(
    db: impl PgExecutor<'_>,
    id: i64,
    version: i32,
    skipped: Option<usize>,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE batches SET normalizer_version = $2, skipped = COALESCE($3, skipped) WHERE id = $1",
        id,
        version,
        skipped.map(|count| i32::try_from(count).unwrap_or(i32::MAX))
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Whether the log needs a batch that changed no fact. It does when something unreadable came after the last batch
/// with the same content, or is in this one. A later normalizer may read that, and must not let it win then.
pub async fn is_needed(db: impl PgExecutor<'_>, id: i64, batch: &NewBatch<'_>) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (
               SELECT 1 FROM batches WHERE stream_id = $1 AND skipped > 0 AND id > COALESCE(
                   (SELECT max(id) FROM batches WHERE stream_id = $1 AND content_hash = $2 AND id < $3), 0)
           ) AS "exists!""#,
        batch.stream_id,
        &batch.content.hash[..],
        id
    )
    .fetch_one(db)
    .await
}

/// What a batch holds, as it came.
pub async fn content(db: impl PgExecutor<'_>, id: i64) -> Result<Option<Vec<u8>>, sqlx::Error> {
    let raw = sqlx::query_scalar!("SELECT raw FROM batches WHERE id = $1", id).fetch_optional(db).await?;
    raw.map(|raw| decompress(&raw)).transpose()
}

/// Deletes old answers that newer ones replaced. Pushes and changes stay, because nobody can send them again.
pub async fn prune(db: impl PgExecutor<'_>, before: Timestamp) -> Result<u64, sqlx::Error> {
    let deleted = sqlx::query!(
        r#"DELETE FROM batches WHERE received_at < $1 AND (request ? 'days' OR request = '"current"')
           AND NOT EXISTS (SELECT 1 FROM origins WHERE origins.batch_id = batches.id)"#,
        before
    )
    .execute(db)
    .await?;
    Ok(deleted.rows_affected())
}

fn decompress(raw: &[u8]) -> Result<Vec<u8>, sqlx::Error> {
    zstd::decode_all(raw).map_err(|error| sqlx::Error::Decode(error.into()))
}
