//! Work that an update of the server or the passing of time brings.

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use aqt_core::time::Clock;
use aqt_providers::NORMALIZER_VERSION;
use aqt_storage::{log, refresh_outdated_buckets, streams};
use chrono::TimeDelta;
use sqlx::PgPool;
use tracing::{error, info, warn};

use crate::{Providers, store};

/// How long an answer stays in the log after newer ones replaced it.
const KEEP_REPLACED: TimeDelta = TimeDelta::days(30);

/// Deletes answers that newer ones replaced a while ago.
pub async fn prune(pool: &PgPool, clock: &Clock) {
    match log::prune(pool, clock.now() - KEEP_REPLACED).await {
        Ok(0) => {}
        Ok(batches) => info!(batches, "log_pruned"),
        Err(cause) => error!(error = %cause, "log_not_pruned"),
    }
}

/// Runs once per start. It can be interrupted at any point and then continues with the next start.
pub async fn catch_up(pool: &PgPool, providers: &Providers) {
    let result = async {
        if refresh_outdated_buckets(pool).await? {
            info!("buckets_rebuilt");
        }
        read_outdated_batches(pool, providers).await
    };
    if let Err(cause) = result.await {
        error!(error = %cause, "maintenance_failed");
    }
}

/// Reads every batch again that an older version of the normalizers read.
async fn read_outdated_batches(pool: &PgPool, providers: &Providers) -> Result<(), sqlx::Error> {
    let mut origins = HashMap::new();
    let (mut after, mut batches, mut changed) = (0, 0, 0);
    while let Some(batch) = log::next_outdated(pool, NORMALIZER_VERSION, after).await? {
        after = batch.id;
        batches += 1;
        let origin = match origins.entry(batch.stream_id) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(unknown) => unknown.insert(streams::origin(pool, batch.stream_id).await?),
        };
        match store::read_again(pool, providers, origin, batch).await? {
            Ok(applied) => changed += applied.added + applied.removed,
            Err(problem) => {
                warn!(
                    batch = after,
                    provider = origin.provider,
                    stream = origin.code,
                    problem,
                    "batch_unreadable"
                );
            }
        }
    }
    if batches > 0 {
        info!(batches, changed, version = NORMALIZER_VERSION, "log_read_again");
    }
    Ok(())
}
