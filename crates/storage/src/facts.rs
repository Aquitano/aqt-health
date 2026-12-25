//! Replaces the facts of origins. New and stored facts are compared as sets, and only the difference is written.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::Hash;

use aqt_core::documents::Document;
use aqt_core::facts::{Fact, Normalized, Origin, Quantity, Update};
use aqt_core::metrics::Metric;
use aqt_core::time::Timestamp;
use chrono::{NaiveDate, TimeDelta};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgExecutor};
use uuid::Uuid;

use crate::series;

/// Where a batch comes from.
#[derive(Debug, Clone, Copy)]
pub struct Provenance<'a> {
    pub stream_id: i16,
    pub batch_id: i64,
    pub received_at: Timestamp,
    /// The provider and account, which document IDs are derived from.
    pub source: (&'a str, &'a str),
    /// A newer normalizer reads the batch once more. Then it only replaces what is still from it, and may
    /// empty a day.
    pub is_repeated: bool,
}

/// What applying a batch changed.
#[derive(Debug, Default)]
pub struct Applied {
    pub added: usize,
    pub removed: usize,
    /// Days whose facts stay for now although the answer had none.
    pub held_back: usize,
    /// Whether the log says less without this batch. It does when facts changed, when something could not be read
    /// that no earlier batch has, and when this batch replaces what an earlier one has and could not be read.
    pub is_needed: bool,
    /// Samples and intervals that were added or removed. Pass them to [`crate::refresh_buckets`] in the same
    /// transaction.
    pub touched: Vec<Touched>,
}

/// Changes of one metric between two times.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Touched {
    pub metric: &'static Metric,
    pub segment: Option<&'static str>,
    pub from: Timestamp,
    pub to: Timestamp,
}

/// Applies a batch whose origins are all different. A stored document stays when the batch has it but could not
/// read it. The caller holds the write lock.
pub async fn apply(
    db: &mut PgConnection,
    batch: Provenance<'_>,
    Normalized { updates, skipped, unread }: Normalized,
) -> Result<Applied, sqlx::Error> {
    let mut applied = Applied::default();
    let mut kept: HashSet<String> = skipped.iter().filter_map(|item| item.key.clone()).collect();
    for update in &updates {
        // A record that also comes in a version that can be read is replaced by it.
        if let Origin::Record(key) = &update.origin {
            kept.remove(key);
        }
    }
    kept.extend(unread.iter().cloned());
    let updates = claim_origins(db, batch, updates, &mut applied).await?;
    if !skipped.is_empty() {
        applied.is_needed |= !claim_unread(db, batch, &unread).await?;
    }
    let origins: Vec<i32> = updates.iter().map(|(origin, _)| *origin).collect();

    let mut quantities = Quantities::default();
    let (mut samples, mut intervals) = (HashSet::new(), HashSet::new());
    let mut amounts_at_once: HashMap<(i32, i32, Timestamp, Timestamp), f64> = HashMap::new();
    let mut daily = BTreeMap::new();
    let mut documents = HashMap::new();
    for (origin, facts) in updates {
        for fact in facts {
            match fact {
                Fact::Sample { quantity, at, value } => {
                    samples.insert(Sample {
                        origin,
                        series: quantities.index(quantity),
                        at,
                        value: bits(value),
                    });
                }
                Fact::Interval { quantity, start, end, value } => {
                    let series = quantities.index(quantity);
                    if quantity.metric.adds_up_at_once {
                        *amounts_at_once.entry((origin, series, start, end)).or_default() += value;
                    } else {
                        intervals.insert(Interval { origin, series, start, end, value: bits(value) });
                    }
                }
                Fact::Daily { quantity, date, value } => {
                    daily.insert((quantities.index(quantity), date), (origin, bits(value)));
                }
                Fact::Document(document) => {
                    let row = DocumentRow::new(origin, document);
                    documents.insert((row.kind.clone(), row.key.clone()), row);
                }
            }
        }
    }
    for ((origin, series, start, end), value) in amounts_at_once {
        intervals.insert(Interval { origin, series, start, end, value: bits(value) });
    }
    quantities.resolve(db, batch.stream_id).await?;
    let samples =
        samples.into_iter().map(|row| Sample { series: quantities.id(row.series), ..row }).collect();
    let intervals =
        intervals.into_iter().map(|row| Interval { series: quantities.id(row.series), ..row }).collect();
    let daily = daily
        .into_iter()
        .map(|((series, date), (origin, value))| Daily { origin, series: quantities.id(series), date, value })
        .collect();

    let changes = Changes::between(&stored_samples(db, &origins).await?, &samples);
    write_samples(db, &changes).await?;
    applied.count(&changes);
    let mut touched = TouchedDays::default();
    changes.each(|row| touched.add(row.series, row.at, row.at));

    let changes = Changes::between(&stored_intervals(db, &origins).await?, &intervals);
    write_intervals(db, &changes).await?;
    applied.count(&changes);
    changes.each(|row| touched.add(row.series, row.start, row.end));

    let changes = Changes::between(&stored_daily(db, &origins).await?, &daily);
    write_daily(db, batch.batch_id, &changes).await?;
    applied.count(&changes);

    write_documents(db, batch, &origins, documents, &kept, &mut applied).await?;
    applied.is_needed |= applied.added + applied.removed > 0;
    applied.touched = touched.finish(&series::known(db, batch.stream_id).await?);
    Ok(applied)
}

/// Finds or creates the origins of the updates and points them to this batch. Leaves out those that a newer
/// batch already has, and those whose facts are held back.
async fn claim_origins(
    db: &mut PgConnection,
    batch: Provenance<'_>,
    updates: Vec<Update>,
    applied: &mut Applied,
) -> Result<Vec<(i32, Vec<Fact>)>, sqlx::Error> {
    let keys: Vec<String> = updates.iter().map(|update| update.origin.key()).collect();
    let days: Vec<bool> = updates.iter().map(|update| matches!(update.origin, Origin::Day(_))).collect();
    let candidates: Vec<bool> = std::iter::zip(&updates, &days)
        .map(|(update, is_day)| !batch.is_repeated && *is_day && update.facts.is_empty())
        .collect();
    let rows = sqlx::query!(
        r#"WITH new AS (
               SELECT * FROM UNNEST($2::text[], $3::boolean[], $7::boolean[]) WITH ORDINALITY
                   AS new(key, is_empty, is_day, position)
           ), judged AS (
               SELECT new.key, new.position, origins.id, origins.unread_batch_id,
                      origins.batch_id > $4 OR ($6 AND new.is_day AND origins.batch_id <> $4) AS is_outdated,
                      new.is_empty AND NOT origins.emptied AND (
                          EXISTS (SELECT 1 FROM samples WHERE origin_id = origins.id)
                          OR EXISTS (SELECT 1 FROM intervals WHERE origin_id = origins.id)
                          OR EXISTS (SELECT 1 FROM daily WHERE origin_id = origins.id)
                          OR EXISTS (SELECT 1 FROM documents WHERE origin_id = origins.id)
                      ) AS is_held_back
               FROM new LEFT JOIN origins ON origins.stream_id = $1 AND origins.key = new.key
           ), saved AS (
               INSERT INTO origins AS origin (stream_id, key, batch_id, checked_at, emptied)
               SELECT $1, key, $4, $5, COALESCE(is_held_back, FALSE) FROM judged WHERE is_outdated IS NOT TRUE
               ON CONFLICT (stream_id, key) DO UPDATE SET
                   batch_id = CASE WHEN EXCLUDED.emptied THEN origin.batch_id ELSE EXCLUDED.batch_id END,
                   emptied = EXCLUDED.emptied,
                   unread_batch_id = CASE WHEN origin.unread_batch_id > $4 THEN origin.unread_batch_id END,
                   checked_at = GREATEST(origin.checked_at, EXCLUDED.checked_at)
               RETURNING id, key, emptied
           )
           SELECT judged.position AS "position!", judged.unread_batch_id IS NOT NULL AS "was_unread!",
                  saved.id AS "id?", saved.emptied AS "is_held_back?"
           FROM judged LEFT JOIN saved ON saved.key = judged.key ORDER BY judged.position"#,
        batch.stream_id,
        &keys,
        &candidates,
        batch.batch_id,
        batch.received_at,
        batch.is_repeated,
        &days
    )
    .fetch_all(db)
    .await?;
    let mut claimed = Vec::with_capacity(updates.len());
    for (row, update) in std::iter::zip(rows, updates) {
        applied.is_needed |= row.id.is_some() && row.was_unread;
        match (row.id, row.is_held_back) {
            (Some(_), Some(true)) => applied.held_back += 1,
            (Some(id), _) => claimed.push((id, update.facts)),
            (None, _) => {}
        }
    }
    Ok(claimed)
}

/// Notes that this batch has records which could not be read. Their facts stay, and still point to the batch they
/// were read from. Returns whether that is already noted of an earlier batch with the same content.
async fn claim_unread(
    db: &mut PgConnection,
    batch: Provenance<'_>,
    keys: &[String],
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"WITH same AS (
               SELECT earlier.id FROM batches JOIN batches AS earlier USING (stream_id, content_hash)
               WHERE batches.id = $2 AND earlier.id < $2
           ), known AS (
               SELECT count(*) AS count FROM origins
               WHERE stream_id = $1 AND key = ANY($3) AND unread_batch_id IN (SELECT id FROM same)
           ), claimed AS (
               INSERT INTO origins AS origin (stream_id, key, batch_id, checked_at, unread_batch_id)
               SELECT $1, key, $2, $4, $2 FROM UNNEST($3::text[]) AS key
               ON CONFLICT (stream_id, key) DO UPDATE SET
                   unread_batch_id = $2, checked_at = GREATEST(origin.checked_at, EXCLUDED.checked_at)
               WHERE GREATEST(origin.batch_id, origin.unread_batch_id) <= $2
           )
           SELECT count = cardinality($3) AND EXISTS (SELECT 1 FROM same) AS "is_known!" FROM known"#,
        batch.stream_id,
        batch.batch_id,
        keys,
        batch.received_at
    )
    .fetch_one(db)
    .await
}

/// The distinct quantities of a batch. Rows hold an index until the series are known.
#[derive(Default)]
struct Quantities {
    known: Vec<Quantity>,
    ids: Vec<i32>,
}

impl Quantities {
    fn index(&mut self, quantity: Quantity) -> i32 {
        // A batch has a handful of them, and the last one is usually right.
        let index = self.known.iter().rposition(|known| *known == quantity).unwrap_or_else(|| {
            self.known.push(quantity);
            self.known.len() - 1
        });
        index as i32
    }

    async fn resolve(&mut self, db: &mut PgConnection, stream_id: i16) -> Result<(), sqlx::Error> {
        self.ids = series::resolve(db, stream_id, &self.known).await?;
        Ok(())
    }

    fn id(&self, index: i32) -> i32 {
        self.ids[index as usize]
    }
}

/// A value as its bits, so that rows can be compared and hashed.
fn bits(value: f64) -> u64 {
    // Zero has two spellings.
    (value + 0.0).to_bits()
}

fn values(rows: &[u64]) -> Vec<f64> {
    rows.iter().map(|bits| f64::from_bits(*bits)).collect()
}

struct Changes<T> {
    added: Vec<T>,
    removed: Vec<T>,
}

impl<T: Copy + Eq + Hash> Changes<T> {
    fn between(stored: &HashSet<T>, wanted: &HashSet<T>) -> Self {
        Self {
            added: wanted.difference(stored).copied().collect(),
            removed: stored.difference(wanted).copied().collect(),
        }
    }

    fn each(&self, mut visit: impl FnMut(&T)) {
        self.added.iter().chain(&self.removed).for_each(&mut visit);
    }
}

impl Applied {
    fn count<T>(&mut self, changes: &Changes<T>) {
        self.added += changes.added.len();
        self.removed += changes.removed.len();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Sample {
    origin: i32,
    series: i32,
    at: Timestamp,
    value: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Interval {
    origin: i32,
    series: i32,
    start: Timestamp,
    end: Timestamp,
    value: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Daily {
    origin: i32,
    series: i32,
    date: NaiveDate,
    value: u64,
}

async fn stored_samples(db: &mut PgConnection, origins: &[i32]) -> Result<HashSet<Sample>, sqlx::Error> {
    let rows = sqlx::query!("SELECT * FROM samples WHERE origin_id = ANY($1)", origins).fetch_all(db).await?;
    Ok(rows
        .into_iter()
        .map(|row| Sample {
            origin: row.origin_id,
            series: row.series_id,
            at: row.at,
            value: bits(row.value),
        })
        .collect())
}

async fn write_samples(db: &mut PgConnection, changes: &Changes<Sample>) -> Result<(), sqlx::Error> {
    if !changes.removed.is_empty() {
        let rows = &changes.removed;
        sqlx::query!(
            "DELETE FROM samples USING UNNEST($1::int[], $2::int[], $3::timestamptz[], $4::float8[])
                 AS old(origin_id, series_id, at, value)
             WHERE samples.series_id = old.series_id AND samples.at = old.at AND samples.value = old.value
               AND samples.origin_id = old.origin_id",
            &rows.iter().map(|row| row.origin).collect::<Vec<_>>(),
            &rows.iter().map(|row| row.series).collect::<Vec<_>>(),
            &rows.iter().map(|row| row.at).collect::<Vec<_>>(),
            &values(&rows.iter().map(|row| row.value).collect::<Vec<_>>())
        )
        .execute(&mut *db)
        .await?;
    }
    if !changes.added.is_empty() {
        let mut rows = changes.added.clone();
        rows.sort_unstable_by_key(|row| (row.series, row.at));
        sqlx::query!(
            "INSERT INTO samples (origin_id, series_id, at, value)
             SELECT * FROM UNNEST($1::int[], $2::int[], $3::timestamptz[], $4::float8[])",
            &rows.iter().map(|row| row.origin).collect::<Vec<_>>(),
            &rows.iter().map(|row| row.series).collect::<Vec<_>>(),
            &rows.iter().map(|row| row.at).collect::<Vec<_>>(),
            &values(&rows.iter().map(|row| row.value).collect::<Vec<_>>())
        )
        .execute(db)
        .await?;
    }
    Ok(())
}

async fn stored_intervals(db: &mut PgConnection, origins: &[i32]) -> Result<HashSet<Interval>, sqlx::Error> {
    let rows =
        sqlx::query!("SELECT * FROM intervals WHERE origin_id = ANY($1)", origins).fetch_all(db).await?;
    Ok(rows
        .into_iter()
        .map(|row| Interval {
            origin: row.origin_id,
            series: row.series_id,
            start: row.start_at,
            end: row.end_at,
            value: bits(row.value),
        })
        .collect())
}

async fn write_intervals(db: &mut PgConnection, changes: &Changes<Interval>) -> Result<(), sqlx::Error> {
    if !changes.removed.is_empty() {
        let rows = &changes.removed;
        sqlx::query!(
            "DELETE FROM intervals
             USING UNNEST($1::int[], $2::int[], $3::timestamptz[], $4::timestamptz[], $5::float8[])
                 AS old(origin_id, series_id, start_at, end_at, value)
             WHERE intervals.series_id = old.series_id AND intervals.start_at = old.start_at
               AND intervals.end_at = old.end_at AND intervals.value = old.value
               AND intervals.origin_id = old.origin_id",
            &rows.iter().map(|row| row.origin).collect::<Vec<_>>(),
            &rows.iter().map(|row| row.series).collect::<Vec<_>>(),
            &rows.iter().map(|row| row.start).collect::<Vec<_>>(),
            &rows.iter().map(|row| row.end).collect::<Vec<_>>(),
            &values(&rows.iter().map(|row| row.value).collect::<Vec<_>>())
        )
        .execute(&mut *db)
        .await?;
    }
    if !changes.added.is_empty() {
        let mut rows = changes.added.clone();
        rows.sort_unstable_by_key(|row| (row.series, row.start));
        sqlx::query!(
            "INSERT INTO intervals (origin_id, series_id, start_at, end_at, value)
             SELECT * FROM UNNEST($1::int[], $2::int[], $3::timestamptz[], $4::timestamptz[], $5::float8[])",
            &rows.iter().map(|row| row.origin).collect::<Vec<_>>(),
            &rows.iter().map(|row| row.series).collect::<Vec<_>>(),
            &rows.iter().map(|row| row.start).collect::<Vec<_>>(),
            &rows.iter().map(|row| row.end).collect::<Vec<_>>(),
            &values(&rows.iter().map(|row| row.value).collect::<Vec<_>>())
        )
        .execute(db)
        .await?;
    }
    Ok(())
}

async fn stored_daily(db: &mut PgConnection, origins: &[i32]) -> Result<HashSet<Daily>, sqlx::Error> {
    let rows = sqlx::query!("SELECT * FROM daily WHERE origin_id = ANY($1)", origins).fetch_all(db).await?;
    Ok(rows
        .into_iter()
        .map(|row| Daily {
            origin: row.origin_id,
            series: row.series_id,
            date: row.date,
            value: bits(row.value),
        })
        .collect())
}

async fn write_daily(
    db: &mut PgConnection,
    batch_id: i64,
    changes: &Changes<Daily>,
) -> Result<(), sqlx::Error> {
    let columns = |rows: &[Daily]| {
        let series: Vec<i32> = rows.iter().map(|row| row.series).collect();
        let dates: Vec<NaiveDate> = rows.iter().map(|row| row.date).collect();
        (series, dates)
    };
    if !changes.removed.is_empty() {
        let (series, dates) = columns(&changes.removed);
        sqlx::query!(
            "DELETE FROM daily USING UNNEST($1::int[], $2::date[]) AS old(series_id, date)
             WHERE daily.series_id = old.series_id AND daily.date = old.date",
            &series,
            &dates
        )
        .execute(&mut *db)
        .await?;
    }
    if !changes.added.is_empty() {
        let (series, dates) = columns(&changes.added);
        // Two pushed records can hold a value for the same date, and then the newer one counts.
        sqlx::query!(
            "INSERT INTO daily (origin_id, series_id, date, value)
             SELECT * FROM UNNEST($1::int[], $2::int[], $3::date[], $4::float8[])
             ON CONFLICT (series_id, date) DO UPDATE SET origin_id = EXCLUDED.origin_id, value = EXCLUDED.value
             WHERE (SELECT batch_id FROM origins WHERE id = daily.origin_id) <= $5",
            &changes.added.iter().map(|row| row.origin).collect::<Vec<_>>(),
            &series,
            &dates,
            &values(&changes.added.iter().map(|row| row.value).collect::<Vec<_>>()),
            batch_id
        )
        .execute(db)
        .await?;
    }
    Ok(())
}

#[derive(Debug, PartialEq)]
struct DocumentRow {
    origin: i32,
    kind: String,
    key: String,
    start: Timestamp,
    end: Option<Timestamp>,
    data: Value,
}

impl DocumentRow {
    fn new(origin: i32, document: Document) -> Self {
        let mut data = document.content.to_json();
        drop_nul(&mut data);
        let clean = |text: &str| text.replace('\0', "");
        Self {
            origin,
            kind: clean(document.content.kind()),
            key: clean(&document.key.unwrap_or_default()),
            start: document.start,
            end: document.end,
            data,
        }
    }

    fn id(&self, (provider, account): (&str, &str)) -> Uuid {
        let digest = Sha256::digest([provider, account, &self.kind, &self.key].join("\n"));
        let mut bytes = [0; 16];
        bytes.copy_from_slice(&digest[..16]);
        uuid::Builder::from_custom_bytes(bytes).into_uuid()
    }
}

/// PostgreSQL text cannot hold the character U+0000.
fn drop_nul(value: &mut Value) {
    match value {
        Value::String(text) if text.contains('\0') => *text = text.replace('\0', ""),
        Value::Array(items) => items.iter_mut().for_each(drop_nul),
        Value::Object(fields) => {
            fields.values_mut().for_each(drop_nul);
            if fields.keys().any(|key| key.contains('\0')) {
                *fields = std::mem::take(fields)
                    .into_iter()
                    .map(|(key, value)| (key.replace('\0', ""), value))
                    .collect();
            }
        }
        _ => {}
    }
}

async fn write_documents(
    db: &mut PgConnection,
    batch: Provenance<'_>,
    origins: &[i32],
    mut wanted: HashMap<(String, String), DocumentRow>,
    kept: &HashSet<String>,
    applied: &mut Applied,
) -> Result<(), sqlx::Error> {
    let (kinds, keys): (Vec<String>, Vec<String>) = wanted.keys().cloned().unzip();
    let stored = sqlx::query!(
        "SELECT id, origin_id, kind, key, start_at, end_at, data FROM documents
         WHERE origin_id = ANY($1)
            OR (stream_id = $2 AND (kind, key) IN (SELECT * FROM UNNEST($3::text[], $4::text[])))",
        origins,
        batch.stream_id,
        &kinds,
        &keys
    )
    .fetch_all(&mut *db)
    .await?;
    let mut gone = Vec::new();
    for row in stored {
        let id = row.id;
        let (origin, start, end) = (row.origin_id, row.start_at, row.end_at);
        let stored = DocumentRow { origin, kind: row.kind, key: row.key, start, end, data: row.data };
        let identity = (stored.kind.clone(), stored.key.clone());
        match wanted.get(&identity) {
            Some(new) if *new == stored => {
                wanted.remove(&identity);
            }
            Some(_) => {}
            None if kept.contains(&stored.key) => {}
            None => gone.push(id),
        }
    }
    applied.removed += gone.len();
    applied.added += wanted.len();
    if !gone.is_empty() {
        sqlx::query!("DELETE FROM documents WHERE id = ANY($1)", &gone).execute(&mut *db).await?;
    }
    if !wanted.is_empty() {
        let rows: Vec<&DocumentRow> = wanted.values().collect();
        // A document that moved to another day leaves the day it was on.
        sqlx::query!(
            "INSERT INTO documents (stream_id, id, origin_id, kind, key, start_at, end_at, data)
             SELECT $1, * FROM UNNEST($2::uuid[], $3::int[], $4::text[], $5::text[], $6::timestamptz[],
                                      $7::timestamptz[], $8::jsonb[])
             ON CONFLICT (id) DO UPDATE SET origin_id = EXCLUDED.origin_id, start_at = EXCLUDED.start_at,
                                            end_at = EXCLUDED.end_at, data = EXCLUDED.data
             WHERE (SELECT batch_id FROM origins WHERE id = documents.origin_id) <= $9",
            batch.stream_id,
            &rows.iter().map(|row| row.id(batch.source)).collect::<Vec<_>>(),
            &rows.iter().map(|row| row.origin).collect::<Vec<_>>(),
            &rows.iter().map(|row| row.kind.clone()).collect::<Vec<_>>(),
            &rows.iter().map(|row| row.key.clone()).collect::<Vec<_>>(),
            &rows.iter().map(|row| row.start).collect::<Vec<_>>(),
            &rows.iter().map(|row| row.end).collect::<Vec<_>>() as _,
            &rows.iter().map(|row| row.data.clone()).collect::<Vec<_>>(),
            batch.batch_id
        )
        .execute(db)
        .await?;
    }
    Ok(())
}

/// Collects changed times per series and day, so that a batch which also corrects something months ago does
/// not touch everything in between.
#[derive(Default)]
struct TouchedDays(BTreeMap<(i32, NaiveDate), (Timestamp, Timestamp)>);

impl TouchedDays {
    /// Longer stretches are split, so that deriving one stays small.
    const LONGEST: TimeDelta = TimeDelta::days(7);

    fn add(&mut self, series: i32, from: Timestamp, to: Timestamp) {
        let range = self.0.entry((series, from.date_naive())).or_insert((from, to));
        *range = (range.0.min(from), range.1.max(to));
    }

    fn finish(self, series: &[(Quantity, i32)]) -> Vec<Touched> {
        // The contexts of a metric are derived together.
        let mut kinds: Vec<(&'static Metric, Option<&'static str>)> = Vec::new();
        let mut kind_of: HashMap<i32, usize> = HashMap::new();
        for (Quantity { metric, segment, .. }, id) in series {
            let is_same =
                |known: &(&Metric, Option<&str>)| known.0.code == metric.code && known.1 == *segment;
            let kind = kinds.iter().position(is_same).unwrap_or_else(|| {
                kinds.push((metric, *segment));
                kinds.len() - 1
            });
            kind_of.insert(*id, kind);
        }
        let mut days: BTreeMap<(usize, NaiveDate), (Timestamp, Timestamp)> = BTreeMap::new();
        for ((series, day), (from, to)) in self.0 {
            let Some(kind) = kind_of.get(&series) else { continue };
            let range = days.entry((*kind, day)).or_insert((from, to));
            *range = (range.0.min(from), range.1.max(to));
        }
        let mut touched: Vec<(usize, Touched)> = Vec::new();
        for ((kind, _), (from, to)) in days {
            match touched.last_mut() {
                Some((known, last))
                    if *known == kind && last.is_followed_by(from) && to - last.from <= Self::LONGEST =>
                {
                    last.to = last.to.max(to);
                }
                _ => {
                    let (metric, segment) = kinds[kind];
                    touched.push((kind, Touched { metric, segment, from, to }));
                }
            }
        }
        touched.into_iter().map(|(_, touched)| touched).collect()
    }
}

impl Touched {
    fn is_followed_by(&self, from: Timestamp) -> bool {
        (from.date_naive() - self.to.date_naive()).num_days() <= 1
    }
}

/// Whether every day of a range was checked at or after a time, and had passed by then or is still `today`.
pub async fn were_checked_since(
    db: impl PgExecutor<'_>,
    stream_id: i16,
    (first, last): (NaiveDate, NaiveDate),
    since: Timestamp,
    today: NaiveDate,
) -> Result<bool, sqlx::Error> {
    let days: Vec<String> =
        first.iter_days().take_while(|day| *day <= last).map(|day| Origin::Day(day).key()).collect();
    let checked = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM origins
           WHERE stream_id = $1 AND key = ANY($2) AND checked_at >= $3
             AND (key = $4 OR checked_at >= (key::date + 1)::timestamp AT TIME ZONE 'UTC')"#,
        stream_id,
        &days,
        since,
        Origin::Day(today).key()
    )
    .fetch_one(db)
    .await?;
    Ok(checked == days.len() as i64)
}
