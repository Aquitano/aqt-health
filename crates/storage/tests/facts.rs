#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use aqt_core::documents::{Content, Document};
use aqt_core::facts::{Fact, Normalized, Origin, Quantity, Reading, Request, Skipped, Update};
use aqt_core::metrics::{ASLEEP, DISTANCE, HEART_RATE, METRICS, Metric, RESTING_HEART_RATE, STEPS, WEIGHT};
use aqt_core::resolve::{
    self, Bucket, Buckets, bucket_intervals, bucket_samples, intervals_that_count, place, samples_that_count,
};
use aqt_core::time::{Timestamp, parse_date, parse_instant, utc_day_start};
use aqt_storage::facts::{Applied, Provenance, apply};
use aqt_storage::log::NewBatch;
use aqt_storage::{begin_write, log, refresh_buckets, sources, streams};
use chrono::TimeDelta;
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};
use sqlx::PgPool;

struct Stream<'a> {
    id: i16,
    provider: &'a str,
}

fn now() -> Timestamp {
    parse_instant("2026-04-10T12:00:00Z").unwrap()
}

async fn stream<'a>(pool: &PgPool, provider: &'a str) -> Stream<'a> {
    let source = sources::ensure(pool, provider, "me", now()).await.unwrap();
    Stream { id: streams::ensure_push(pool, source).await.unwrap(), provider }
}

async fn store(pool: &PgPool, stream: &Stream<'_>, updates: Vec<Update>) -> (i64, Applied) {
    let content = log::Content::new(format!("{updates:?}").as_bytes()).unwrap();
    let mut tx = begin_write(pool).await.unwrap();
    let batch = NewBatch {
        stream_id: stream.id,
        request: &Request::Push,
        received_at: now(),
        normalizer_version: 1,
        content: &content,
    };
    let batch_id = log::insert(&mut *tx, &batch).await.unwrap();
    let provenance = provenance(stream, batch_id, false);
    let normalized = Normalized { updates, ..Normalized::default() };
    let applied = apply(&mut tx, provenance, normalized).await.unwrap();
    refresh_buckets(&mut tx, &applied.touched).await.unwrap();
    tx.commit().await.unwrap();
    (batch_id, applied)
}

fn provenance<'a>(stream: &Stream<'a>, batch_id: i64, is_repeated: bool) -> Provenance<'a> {
    let source = (stream.provider, "me");
    Provenance { stream_id: stream.id, batch_id, received_at: now(), source, is_repeated }
}

fn record(key: &str, facts: Vec<Fact>) -> Update {
    Update { origin: Origin::Record(key.to_owned()), facts }
}

/// The buckets as they would be if everything was derived at once.
async fn derive_everything(pool: &PgPool) -> BTreeMap<(i32, Timestamp), Bucket> {
    let mut all = Buckets::new();
    for Metric { code, .. } in METRICS {
        let metric = Metric::find(code).unwrap();
        let samples: Vec<(i32, i16, i16, Timestamp, f64)> = sqlx::query_as(
            "SELECT series_id, rank, source_id, at, value FROM samples JOIN series ON series.id = series_id
             JOIN streams ON streams.id = stream_id WHERE metric = $1 ORDER BY at",
        )
        .bind(code)
        .fetch_all(pool)
        .await
        .unwrap();
        let samples: Vec<_> = samples
            .into_iter()
            .map(|(series, rank, source, at, value)| resolve::Sample {
                series,
                rank: place(rank, source),
                at,
                value,
            })
            .collect();
        all.extend(bucket_samples(&samples_that_count(metric, &samples)));
        let intervals: Vec<(i32, i16, i16, Timestamp, Timestamp, f64)> = sqlx::query_as(
            "SELECT series_id, rank, source_id, start_at, end_at, value FROM intervals
             JOIN series ON series.id = series_id JOIN streams ON streams.id = stream_id WHERE metric = $1",
        )
        .bind(code)
        .fetch_all(pool)
        .await
        .unwrap();
        let intervals = intervals.into_iter().map(|(series, rank, source, start, end, value)| {
            resolve::Interval { series, rank: place(rank, source), start, end, value }
        });
        all.extend(bucket_intervals(metric, &intervals_that_count(metric, intervals.collect())));
    }
    all
}

async fn stored_buckets(pool: &PgPool) -> BTreeMap<(i32, Timestamp), Bucket> {
    let rows: Vec<(i32, Timestamp, i32, f64, f64, f64)> =
        sqlx::query_as("SELECT series_id, at, count, sum, min, max FROM buckets")
            .fetch_all(pool)
            .await
            .unwrap();
    rows.into_iter()
        .map(|(series, at, count, sum, min, max)| ((series, at), Bucket { count, sum, min, max }))
        .collect()
}

#[sqlx::test]
async fn buckets_follow_every_change_as_if_derived_at_once(pool: PgPool) {
    let mut random = StdRng::seed_from_u64(20_261_223);
    let providers = ["google_health", "health_connect", "withings", "phone", "tablet"];
    let mut streams = Vec::new();
    for provider in providers {
        streams.push(stream(&pool, provider).await);
    }
    let start = utc_day_start(parse_date("2026-04-01").unwrap());
    let minutes = |random: &mut StdRng| TimeDelta::minutes(random.random_range(0..3 * 1440));
    for _ in 0..60 {
        let stream = &streams[random.random_range(0..streams.len())];
        let updates = (0..random.random_range(1..4)).map(|_| {
            let mut facts = Vec::new();
            for _ in 0..random.random_range(0..12) {
                let at = start + minutes(&mut random) + TimeDelta::seconds(random.random_range(0..3) * 20);
                let end = at + TimeDelta::minutes(random.random_range(1..90));
                facts.push(match random.random_range(0..5) {
                    // Withings is the best source of this context, and Google that of the others.
                    4 => {
                        let asleep = Quantity::new(HEART_RATE, Some(ASLEEP), None).unwrap();
                        Fact::sample(asleep, at, f64::from(random.random_range(40..60)))
                    }
                    0 => Fact::interval(Quantity::of(STEPS), at, end, f64::from(random.random_range(1..900))),
                    1 => Fact::interval(Quantity::of(DISTANCE), at, end, random.random_range(1.0..900.0)),
                    2 => Fact::sample(Quantity::of(HEART_RATE), at, f64::from(random.random_range(50..90))),
                    // Few values, so that some repeat at a distance of whole hours.
                    _ => Fact::sample(Quantity::of(WEIGHT), at, f64::from(random.random_range(80..83))),
                });
            }
            let facts = facts.into_iter().map(Result::unwrap).collect();
            record(&random.random_range(0..8).to_string(), facts)
        });
        let mut updates: Vec<Update> = updates.collect();
        updates.sort_by_key(|update| update.origin.key());
        updates.dedup_by_key(|update| update.origin.key());
        store(&pool, stream, updates).await;
    }
    let (stored, derived) = (stored_buckets(&pool).await, derive_everything(&pool).await);
    assert!(stored.len() > 100, "{} buckets test little", stored.len());
    assert_eq!(stored.keys().collect::<Vec<_>>(), derived.keys().collect::<Vec<_>>());
    for (position, bucket) in stored {
        let expected = derived[&position];
        let is_equal = bucket.count == expected.count && (bucket.sum - expected.sum).abs() < 1e-6;
        assert!(is_equal, "{position:?}: {bucket:?} instead of {expected:?}");
    }
}

#[sqlx::test]
async fn an_older_batch_that_is_read_again_does_not_undo_a_newer_one(pool: PgPool) {
    let stream = stream(&pool, "phone").await;
    let resting = |bpm: f64| {
        let date = parse_date("2026-04-01").unwrap();
        Fact::daily(Quantity::of(RESTING_HEART_RATE), date, bpm).unwrap()
    };
    let day = |bpm| {
        let days = parse_date("2026-04-01").unwrap();
        let reading = Reading { facts: vec![resting(bpm)], ..Reading::default() };
        Normalized::by_day(days..=days, reading).unwrap()
    };
    let (older, _) = store(&pool, &stream, day(50.0).updates).await;
    let (newer, _) = store(&pool, &stream, day(52.0).updates).await;
    let read_again = async |batch_id, normalized| {
        let mut tx = begin_write(&pool).await.unwrap();
        let applied = apply(&mut tx, provenance(&stream, batch_id, true), normalized).await.unwrap();
        tx.commit().await.unwrap();
        (applied.added, applied.removed)
    };
    assert_eq!(read_again(older, day(49.0)).await, (0, 0));
    assert_eq!(read_again(newer, day(53.0)).await, (1, 1));
    let values: Vec<f64> = sqlx::query_scalar("SELECT value FROM daily").fetch_all(&pool).await.unwrap();
    assert_eq!(values, [53.0]);
}

#[sqlx::test]
async fn a_record_is_still_corrected_from_the_batch_it_was_read_from(pool: PgPool) {
    let stream = stream(&pool, "phone").await;
    let weight = |kilograms| {
        let updates = vec![record("a", vec![Fact::sample(Quantity::of(WEIGHT), now(), kilograms).unwrap()])];
        Normalized { updates, ..Normalized::default() }
    };
    let unreadable = || {
        let skipped = vec![Skipped::new(Some("a"), "it has no time")];
        Normalized { skipped, unread: vec!["a".to_owned()], ..Normalized::default() }
    };
    let read = async |batch_id, is_repeated, normalized| {
        let mut tx = begin_write(&pool).await.unwrap();
        let applied = apply(&mut tx, provenance(&stream, batch_id, is_repeated), normalized).await.unwrap();
        tx.commit().await.unwrap();
        (applied.added, applied.removed)
    };
    let origin = async || {
        sqlx::query_as::<_, (i64, Option<i64>)>("SELECT batch_id, unread_batch_id FROM origins")
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let (first, _) = store(&pool, &stream, weight(80.0).updates).await;
    let (second, _) = store(&pool, &stream, Vec::new()).await;
    assert_eq!(read(second, false, unreadable()).await, (0, 0));
    assert_eq!(origin().await, (first, Some(second)));

    assert_eq!(read(first, true, weight(81.0)).await, (1, 1));
    assert_eq!(origin().await, (first, Some(second)));
    assert_eq!(read(second, true, weight(82.0)).await, (1, 1));
    assert_eq!(read(first, true, unreadable()).await, (0, 0));
    assert_eq!(origin().await, (second, None));
}

#[sqlx::test]
async fn a_document_stays_while_its_new_version_cannot_be_read(pool: PgPool) {
    let stream = stream(&pool, "phone").await;
    let meal = |key: &str| {
        let content = Content::Other { kind: "meal".to_owned(), data: serde_json::Map::new() };
        Fact::document(Document { key: Some(key.to_owned()), start: now(), end: None, content }).unwrap()
    };
    let today = now().date_naive();
    let answer = |keys: &[&str], unread: Option<&str>| {
        let mut reading = Reading::default();
        reading.facts.extend(keys.iter().map(|key| meal(key)));
        if let Some(key) = unread {
            reading.skip(Some(key), "it has no time");
        }
        Normalized::by_day(today..=today, reading).unwrap()
    };
    store(&pool, &stream, answer(&["a", "b", "c"], None).updates).await;
    let mut tx = begin_write(&pool).await.unwrap();
    let batch = sqlx::query_scalar("SELECT max(id) FROM batches").fetch_one(&mut *tx).await.unwrap();
    apply(&mut tx, provenance(&stream, batch, false), answer(&["a"], Some("b"))).await.unwrap();
    tx.commit().await.unwrap();
    let keys: Vec<String> =
        sqlx::query_scalar("SELECT key FROM documents ORDER BY key").fetch_all(&pool).await.unwrap();
    assert_eq!(keys, ["a", "b"]);
}

#[sqlx::test]
async fn unchanged_facts_are_not_written(pool: PgPool) {
    let stream = stream(&pool, "phone").await;
    let at = now();
    let facts = || {
        let end = at + TimeDelta::minutes(10);
        vec![
            Fact::sample(Quantity::of(WEIGHT), at, 80.136).unwrap(),
            Fact::interval(Quantity::of(STEPS), at, end, 900.0).unwrap(),
            serde_json::from_value(serde_json::json!({
                "type": "document", "kind": "meal", "start": at, "data": {"b": 1.50, "a": [1, 2.0], "c": null},
            }))
            .unwrap(),
        ]
    };
    let (_, first) = store(&pool, &stream, vec![record("a", facts())]).await;
    assert_eq!((first.added, first.removed, first.touched.len()), (3, 0, 2));
    let (_, second) = store(&pool, &stream, vec![record("a", facts())]).await;
    assert_eq!((second.added, second.removed, second.touched.len()), (0, 0, 0));
}

#[sqlx::test(migrations = false)]
async fn a_database_of_the_old_server_is_left_alone(pool: PgPool) {
    sqlx::query("CREATE TABLE ingestion_batches (id integer)").execute(&pool).await.unwrap();
    let error = aqt_storage::migrate(&pool).await.unwrap_err();
    assert_eq!(error.to_string(), "this database belongs to an older version of aqt-health, use a new one");
}
