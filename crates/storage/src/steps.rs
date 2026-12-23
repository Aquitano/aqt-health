use std::collections::{HashMap, HashSet};
use std::hash::Hash;

use aqt_core::metrics::{MetricFamily, provider_rank};
use aqt_core::provider::GOOGLE_HEALTH;
use aqt_core::steps::{ALGORITHM_VERSION, BucketContribution, DaySteps, StepSample, StepSource, derive_day};
use aqt_core::time::{Timestamp, utc_day};
use chrono::NaiveDate;
use sqlx::{PgConnection, PgPool};

use crate::begin_repeatable;

/// Derives the canonical steps of one UTC day again and replaces the stored ones.
pub async fn rebuild_day(pool: &PgPool, date: NaiveDate, now: Timestamp) -> Result<(), sqlx::Error> {
    let mut tx = begin_repeatable(pool).await?;
    lock_day(&mut tx, date).await?;
    let (samples, sources) = samples_of_day(&mut tx, date).await?;
    let steps = derive_day(date, samples, &sources);
    replace_day(&mut tx, date, &steps, now).await?;
    tx.commit().await
}

/// Lets one rebuild of a day run at a time, so an older one cannot overwrite a newer one.
async fn lock_day(db: &mut PgConnection, date: NaiveDate) -> Result<(), sqlx::Error> {
    const DAY_LOCKS: i32 = 384_729;
    let unix_day = date.signed_duration_since(NaiveDate::default()).num_days();
    sqlx::query("SELECT pg_advisory_xact_lock($1, $2)")
        .bind(DAY_LOCKS)
        .bind(unix_day as i32)
        .execute(db)
        .await?;
    Ok(())
}

async fn samples_of_day(
    db: &mut PgConnection,
    date: NaiveDate,
) -> Result<(Vec<StepSample>, HashMap<i32, StepSource>), sqlx::Error> {
    let (start, end) = utc_day(date);
    // The derived rows reference the samples, so a correction must not delete one before they are written.
    let rows = sqlx::query!(
        "SELECT sample.id, sample.source_instance_id, sample.start_at, sample.end_at, sample.steps,
                record.google_step_allocation_priority_record_id AS allocation_priority, source.code AS provider
         FROM step_samples sample
         JOIN source_instances instance ON instance.id = sample.source_instance_id
         JOIN sources source ON source.id = instance.source_id
         LEFT JOIN ingestion_records record ON record.id = sample.ingestion_record_id
         WHERE sample.time_range && tstzrange($1, $2, '[)')
         FOR KEY SHARE OF sample",
        start,
        end
    )
    .fetch_all(db)
    .await?;

    let mut sources = HashMap::new();
    let samples = rows
        .into_iter()
        .map(|row| {
            sources.entry(row.source_instance_id).or_insert_with(|| StepSource {
                rank: provider_rank(MetricFamily::Steps, &row.provider),
                overlaps_itself: row.provider == GOOGLE_HEALTH,
            });
            StepSample {
                id: row.id,
                source_instance_id: row.source_instance_id,
                start_at: row.start_at,
                end_at: row.end_at,
                steps: row.steps,
                allocation_priority: row.allocation_priority,
            }
        })
        .collect();
    Ok((samples, sources))
}

/// Writes only what changed, because a sync usually adds a few samples to a day it already knows.
async fn replace_day(
    db: &mut PgConnection,
    date: NaiveDate,
    steps: &DaySteps,
    now: Timestamp,
) -> Result<(), sqlx::Error> {
    replace_samples(db, date, &steps.samples, now).await?;
    replace_contributions(db, date, &steps.contributions, now).await
}

async fn replace_samples(
    db: &mut PgConnection,
    date: NaiveDate,
    samples: &[StepSample],
    now: Timestamp,
) -> Result<(), sqlx::Error> {
    let stored = sqlx::query!(
        "SELECT id, step_sample_id, start_at, end_at, steps FROM canonical_step_samples
         WHERE date = $1 AND algorithm_version = $2",
        date,
        ALGORITHM_VERSION
    )
    .fetch_all(&mut *db)
    .await?;
    let stored =
        stored.into_iter().map(|row| ((row.step_sample_id, row.start_at, row.end_at, row.steps), row.id));
    let changes =
        changes(stored, samples, |sample| (sample.id, sample.start_at, sample.end_at, sample.steps));
    if !changes.outdated.is_empty() {
        sqlx::query!("DELETE FROM canonical_step_samples WHERE id = ANY($1)", &changes.outdated)
            .execute(&mut *db)
            .await?;
    }
    if changes.missing.is_empty() {
        return Ok(());
    }
    let sample_ids: Vec<i32> = changes.missing.iter().map(|sample| sample.id).collect();
    sqlx::query!(
        "INSERT INTO canonical_step_samples (
            date, source_instance_id, step_sample_id, start_at, end_at, steps, algorithm_version, computed_at
         )
         SELECT $1, source_instance_id, id, start_at, end_at, steps, $3, $4
         FROM step_samples WHERE id = ANY($2)",
        date,
        &sample_ids,
        ALGORITHM_VERSION,
        now
    )
    .execute(db)
    .await?;
    Ok(())
}

async fn replace_contributions(
    db: &mut PgConnection,
    date: NaiveDate,
    contributions: &[BucketContribution],
    now: Timestamp,
) -> Result<(), sqlx::Error> {
    let stored = sqlx::query!(
        "SELECT id, step_sample_id, bucket_start_at, bucket_end_at, value
         FROM canonical_step_day_bucket_contributions WHERE date = $1 AND algorithm_version = $2",
        date,
        ALGORITHM_VERSION
    )
    .fetch_all(&mut *db)
    .await?;
    let stored = stored.into_iter().map(|row| {
        ((row.step_sample_id, row.bucket_start_at, row.bucket_end_at, row.value.to_bits()), row.id)
    });
    let changes = changes(stored, contributions, |part| {
        (part.sample_id, part.start_at, part.end_at, (part.steps as f64).to_bits())
    });
    if !changes.outdated.is_empty() {
        sqlx::query!(
            "DELETE FROM canonical_step_day_bucket_contributions WHERE id = ANY($1)",
            &changes.outdated
        )
        .execute(&mut *db)
        .await?;
    }
    let parts = changes.missing;
    if parts.is_empty() {
        return Ok(());
    }
    let sample_ids: Vec<i32> = parts.iter().map(|part| part.sample_id).collect();
    let source_ids: Vec<i32> = parts.iter().map(|part| part.source_instance_id).collect();
    let start_at: Vec<Timestamp> = parts.iter().map(|part| part.start_at).collect();
    let end_at: Vec<Timestamp> = parts.iter().map(|part| part.end_at).collect();
    let values: Vec<f64> = parts.iter().map(|part| part.steps as f64).collect();
    sqlx::query!(
        "INSERT INTO canonical_step_day_bucket_contributions (
            date, algorithm_version, computed_at, source_instance_id, step_sample_id, bucket_start_at,
            bucket_end_at, value
         )
         SELECT $1, $2, $3, part.*
         FROM UNNEST($4::int[], $5::int[], $6::timestamptz[], $7::timestamptz[], $8::float8[]) part",
        date,
        ALGORITHM_VERSION,
        now,
        &source_ids,
        &sample_ids,
        &start_at,
        &end_at,
        &values
    )
    .execute(db)
    .await?;
    Ok(())
}

struct Changes<'a, T> {
    /// Primary keys of stored rows that are no longer wanted.
    outdated: Vec<i32>,
    missing: Vec<&'a T>,
}

fn changes<'a, T, K: Hash + Eq>(
    stored: impl Iterator<Item = (K, i32)>,
    wanted: &'a [T],
    key: impl Fn(&T) -> K,
) -> Changes<'a, T> {
    let stored: HashMap<K, i32> = stored.collect();
    let keys: HashSet<K> = wanted.iter().map(&key).collect();
    Changes {
        outdated: stored.iter().filter(|(stored, _)| !keys.contains(stored)).map(|(_, id)| *id).collect(),
        missing: wanted.iter().filter(|row| !stored.contains_key(&key(row))).collect(),
    }
}
