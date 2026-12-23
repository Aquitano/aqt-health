//! Rebuilds the canonical steps of days whose samples changed.

use std::collections::{BTreeMap, BTreeSet};

use aqt_core::time::{Clock, Timestamp};
use aqt_storage::begin_repeatable;
use aqt_storage::rebuilds::{self, PendingRebuild};
use aqt_storage::steps;
use chrono::NaiveDate;
use futures::stream::{self, StreamExt, TryStreamExt};
use sqlx::PgPool;
use tracing::{error, info, warn};

/// Rebuilds queued days that a failure or a restart left behind.
pub async fn sweep(pool: &PgPool, clock: &Clock) {
    if let Err(cause) = sweep_due(pool, clock).await {
        error!(error = %cause, "pending_derived_rebuild_sweep_failed");
    }
}

async fn sweep_due(pool: &PgPool, clock: &Clock) -> Result<(), sqlx::Error> {
    const LIMIT: i64 = 200;
    let now = clock.now();
    let mut days: BTreeMap<NaiveDate, Vec<PendingRebuild>> = BTreeMap::new();
    for rebuild in rebuilds::due(pool, now, LIMIT).await? {
        days.entry(rebuild.affected_date).or_default().push(rebuild);
    }
    for (date, pending) in days {
        match complete(pool, &pending, clock.now()).await {
            Ok(()) => info!(%date, "pending_derived_rebuild_repaired"),
            Err(cause) => {
                warn!(%date, error = %cause, "pending_derived_rebuild_retry_failed");
                rebuilds::mark_failed(pool, &pending, &cause.to_string(), now).await?;
            }
        }
    }
    Ok(())
}

/// Rebuilds the days of `pending` and takes them off the queue.
pub(crate) async fn complete(
    pool: &PgPool,
    pending: &[PendingRebuild],
    now: Timestamp,
) -> Result<(), sqlx::Error> {
    const CONCURRENT_DAYS: usize = 4;
    let days: BTreeSet<NaiveDate> = pending.iter().map(|rebuild| rebuild.affected_date).collect();
    stream::iter(days)
        .map(|day| steps::rebuild_day(pool, day, now))
        .buffer_unordered(CONCURRENT_DAYS)
        .try_collect::<()>()
        .await?;
    let mut tx = begin_repeatable(pool).await?;
    rebuilds::delete_completed(&mut *tx, pending).await?;
    tx.commit().await
}
