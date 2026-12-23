//! Step days waiting to be derived again. They are queued together with the samples that changed them, so
//! a crash between the two cannot lose a rebuild.

use std::collections::BTreeSet;

use aqt_core::time::Timestamp;
use chrono::NaiveDate;
use sqlx::PgExecutor;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq)]
pub struct PendingRebuild {
    pub id: i32,
    /// Changes whenever the day is queued again, so finishing an older rebuild leaves newer work queued.
    pub revision: String,
    pub affected_date: NaiveDate,
}

pub async fn enqueue(
    db: impl PgExecutor<'_>,
    source_instance_id: i32,
    dates: &BTreeSet<NaiveDate>,
    now: Timestamp,
) -> Result<Vec<PendingRebuild>, sqlx::Error> {
    if dates.is_empty() {
        return Ok(Vec::new());
    }
    let dates: Vec<NaiveDate> = dates.iter().copied().collect();
    let revisions: Vec<String> = dates.iter().map(|_| Uuid::new_v4().to_string()).collect();
    // Two batches can queue the same days. Writing them in date order cannot deadlock.
    sqlx::query_as!(
        PendingRebuild,
        "INSERT INTO pending_derived_rebuilds AS pending (
            source_instance_id, affected_date, revision, attempts, next_attempt_at, created_at, updated_at
         )
         SELECT $1, day.date, day.revision, 0, $4, $4, $4
         FROM UNNEST($2::date[], $3::text[]) AS day(date, revision) ORDER BY day.date
         ON CONFLICT (source_instance_id, affected_date) DO UPDATE
         SET revision = EXCLUDED.revision, last_error_message = NULL, updated_at = EXCLUDED.updated_at
         RETURNING id, revision, affected_date",
        source_instance_id,
        &dates,
        &revisions,
        now
    )
    .fetch_all(db)
    .await
}

pub async fn due(
    db: impl PgExecutor<'_>,
    now: Timestamp,
    limit: i64,
) -> Result<Vec<PendingRebuild>, sqlx::Error> {
    sqlx::query_as!(
        PendingRebuild,
        "SELECT id, revision, affected_date FROM pending_derived_rebuilds
         WHERE next_attempt_at <= $1 ORDER BY next_attempt_at LIMIT $2",
        now,
        limit
    )
    .fetch_all(db)
    .await
}

pub async fn delete_completed(
    db: impl PgExecutor<'_>,
    rebuilds: &[PendingRebuild],
) -> Result<(), sqlx::Error> {
    if rebuilds.is_empty() {
        return Ok(());
    }
    let (ids, revisions) = keys(rebuilds);
    sqlx::query!(
        "DELETE FROM pending_derived_rebuilds pending
         USING UNNEST($1::int[], $2::text[]) AS done(id, revision)
         WHERE pending.id = done.id AND pending.revision = done.revision",
        &ids,
        &revisions
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Schedules the next attempt after 1, 2, 4, ... minutes, at most an hour.
pub async fn mark_failed(
    db: impl PgExecutor<'_>,
    rebuilds: &[PendingRebuild],
    error: &str,
    now: Timestamp,
) -> Result<(), sqlx::Error> {
    let (ids, revisions) = keys(rebuilds);
    sqlx::query!(
        "UPDATE pending_derived_rebuilds pending
         SET attempts = attempts + 1,
             next_attempt_at = $4::timestamptz + LEAST(60, 2 ^ LEAST(attempts, 10)) * INTERVAL '1 minute',
             last_error_message = left($3, 2000),
             updated_at = $4
         FROM UNNEST($1::int[], $2::text[]) AS failed(id, revision)
         WHERE pending.id = failed.id AND pending.revision = failed.revision",
        &ids,
        &revisions,
        error,
        now
    )
    .execute(db)
    .await?;
    Ok(())
}

fn keys(rebuilds: &[PendingRebuild]) -> (Vec<i32>, Vec<String>) {
    rebuilds.iter().map(|rebuild| (rebuild.id, rebuild.revision.clone())).unzip()
}

#[cfg(test)]
mod tests {
    use aqt_core::provider::ProviderCode;
    use sqlx::PgPool;

    use super::*;
    use crate::sources;

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn a_day_queued_again_during_its_rebuild_stays_queued(pool: PgPool) -> Result<(), sqlx::Error> {
        let now = Timestamp::UNIX_EPOCH;
        let provider = ProviderCode::new("withings");
        let source_id = sources::resolve(&mut *pool.acquire().await?, &provider, "me", now).await?;
        let days = BTreeSet::from([NaiveDate::default()]);

        let running = enqueue(&pool, source_id, &days, now).await?;
        let newer = enqueue(&pool, source_id, &days, now).await?;
        delete_completed(&pool, &running).await?;
        assert_eq!(due(&pool, now, 10).await?, newer);
        delete_completed(&pool, &newer).await?;
        assert_eq!(due(&pool, now, 10).await?, []);
        Ok(())
    }
}
