use std::time::Duration;

use aqt_core::ingestion::Snapshot;
use aqt_services::Error;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::support::{Fixture, batch, steps, weight};

const PENDING: &str = "pending_derived_rebuilds";

fn hour(hour: u32) -> Value {
    json!([steps(
        &format!("steps-{hour}"),
        &format!("2026-04-19T{hour:02}:00:00Z"),
        &format!("2026-04-19T{:02}:00:00Z", hour + 1),
        100,
    )])
}

fn with_id(id: &str, provider: &str, records: Value) -> Value {
    let mut batch = batch(provider, records);
    batch["batchExternalId"] = id.into();
    batch
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_batch_with_a_known_id_is_stored_once(pool: PgPool) {
    let fixture = Fixture::new(pool).await;
    let first = fixture.try_ingest(with_id("b", "withings", hour(8)), None).await.expect("stored");
    let again = fixture.try_ingest(with_id("b", "withings", hour(9)), None).await.expect("known");
    assert!(again.duplicate_batch && !first.duplicate_batch);
    assert_eq!(again.batch_id, first.batch_id);
    assert_eq!(fixture.count("ingestion_records").await, 1);
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_failed_projection_keeps_the_batch_and_frees_its_id(pool: PgPool) {
    let fixture = Fixture::new(pool).await;
    fixture.execute("ALTER TABLE step_samples ADD CONSTRAINT refused CHECK (steps < 100)").await;
    let mut records = hour(8);
    records.as_array_mut().expect("records").push(weight("w", "2026-04-19T08:00:00Z", 80.0));
    let failed = fixture.try_ingest(with_id("b", "withings", records.clone()), None).await;
    assert!(matches!(failed, Err(Error::Database(_))));
    assert_eq!(fixture.value::<String>("SELECT status FROM ingestion_batches").await, "failed");
    assert_eq!(fixture.count("ingestion_records").await, 2);
    assert_eq!(fixture.count("scalar_samples").await, 0);
    assert_eq!(fixture.count(PENDING).await, 0);

    fixture.execute("ALTER TABLE step_samples DROP CONSTRAINT refused").await;
    let retried = fixture.try_ingest(with_id("b", "withings", records), None).await.expect("stored");
    assert_eq!(retried.metrics_created.total(), 2);
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_failed_rebuild_stays_queued_until_the_next_start(pool: PgPool) {
    let fixture = Fixture::new(pool).await;
    fixture.execute("ALTER TABLE canonical_step_samples ADD CONSTRAINT refused CHECK (false)").await;
    fixture.ingest("withings", hour(8)).await;
    assert_eq!(fixture.value::<String>("SELECT status FROM ingestion_batches").await, "processed");
    let message: String = fixture.value("SELECT error_message FROM ingestion_batches").await;
    assert!(message.starts_with("Derived rebuild failed: "), "{message}");
    assert_eq!(fixture.steps_by_day().await, json!({}));
    assert_eq!(fixture.count(PENDING).await, 1);

    fixture.execute("ALTER TABLE canonical_step_samples DROP CONSTRAINT refused").await;
    fixture.app.start().await.expect("started");
    while fixture.count(PENDING).await > 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(fixture.steps_by_day().await, json!({"2026-04-19": 100}));
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn parallel_batches_of_a_day_add_up(pool: PgPool) {
    let fixture = Fixture::new(pool).await;
    let batches = (0..12).map(|n| fixture.ingest("withings", hour(n)));
    futures::future::join_all(batches).await;
    assert_eq!(fixture.steps_by_day().await, json!({"2026-04-19": 1_200}));
    assert_eq!(fixture.count(PENDING).await, 0);
}

/// The Android app exports everything again, so an unchanged export must not become a new batch.
#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn an_export_counts_only_when_it_differs_from_the_latest_one(pool: PgPool) {
    let fixture = Fixture::new(pool).await;
    let import = async |id: &str, records: &Value| {
        let mut batch = with_id(id, "health_connect", records.clone());
        batch["sourcePayload"] = json!({"format": "health_connect_export.db"});
        fixture.try_ingest(batch, None).await.expect("imported")
    };
    let (original, cleared) = (
        hour(8),
        json!([{"type": "step_interval_deletion", "providerRecordId": "steps-8", "deletedAt": "2026-04-20T00:00:00Z"}]),
    );
    let first = import("first", &original).await;
    assert!(import("unchanged", &original).await.duplicate_batch);
    let days = import("cleared", &cleared).await.affected_step_summary_dates;
    assert_eq!(days.iter().map(ToString::to_string).collect::<Vec<_>>(), ["2026-04-19"]);
    // Both earlier uploads are retries now, not new exports.
    for id in ["first", "unchanged"] {
        let retry = import(id, &original).await;
        assert_eq!((retry.duplicate_batch, retry.batch_id), (true, first.batch_id));
    }
    assert_eq!(fixture.steps_by_day().await, json!({}));
    assert!(!import("restored", &original).await.duplicate_batch);
    assert_eq!(fixture.steps_by_day().await, json!({"2026-04-19": 100}));
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn records_of_a_failed_snapshot_do_not_hide_a_later_one(pool: PgPool) {
    let fixture = Fixture::new(pool).await;
    let snapshot = || Snapshot { window_key: "w".into(), content_hash: "h".into(), ..Snapshot::default() };
    fixture.execute("ALTER TABLE step_samples ADD CONSTRAINT refused CHECK (steps < 100)").await;
    fixture.try_ingest(batch("withings", hour(8)), Some(snapshot())).await.expect_err("refused");
    fixture.execute("ALTER TABLE step_samples DROP CONSTRAINT refused").await;
    let stored = fixture.try_ingest(batch("withings", hour(8)), Some(snapshot())).await.expect("stored");
    assert_eq!(stored.metrics_created.total(), 1);
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn every_value_of_a_summary_reaches_its_column(pool: PgPool) {
    let fixture = Fixture::new(pool).await;
    let sleep = json!({
        "timeInBedSeconds": 1, "totalSleepSeconds": 2, "lightSleepSeconds": 3, "deepSleepSeconds": 4,
        "remSleepSeconds": 5, "sleepEfficiencyPercent": 6.5, "sleepLatencySeconds": 7, "wakeupLatencySeconds": 8,
        "wakeupDurationSeconds": 9, "wakeupCount": 10, "wasoSeconds": 11, "sleepScore": 12, "remEpisodesCount": 13,
        "outOfBedCount": 14, "awakeDurationSeconds": 15, "overnightHrvRmssd": 16.5, "respiratoryRhythm": 17.5,
        "breathingQuality": 18, "snoringDurationSeconds": 19, "apneaHypopneaIndex": 20.5, "movementScore": 21.5,
        "snoringEpisodeCount": 22, "hrAverageBpm": 60, "hrMinBpm": 50, "hrMaxBpm": 70, "rrAverage": 23.5,
        "rrMin": 24.5, "rrMax": 25.5,
    });
    let activity = json!({
        "distanceMeters": 1.5, "activeEnergyKcal": 2.5, "totalEnergyKcal": 3.5, "elevationMeters": 4.5,
        "softMinutes": 5, "moderateMinutes": 6, "intenseMinutes": 7, "activeMinutes": 8,
        "averageHeartRateBpm": 60, "minHeartRateBpm": 50, "maxHeartRateBpm": 70,
    });
    let mut night = json!({"type": "sleep_summary", "providerRecordId": "night",
        "startAt": "2026-04-18T22:00:00Z", "endAt": "2026-04-19T06:00:00Z"});
    let mut day = json!({"type": "activity_summary", "providerRecordId": "day", "date": "2026-04-19"});
    for (record, values) in [(&mut night, &sleep), (&mut day, &activity)] {
        let values = values.as_object().expect("values").clone();
        record.as_object_mut().expect("record").extend(values);
    }
    fixture.ingest("withings", json!([night, day])).await;

    for (table, values) in [("sleep_summaries", sleep), ("activity_summaries", activity)] {
        let columns: serde_json::Map<String, Value> = values
            .as_object()
            .expect("values")
            .iter()
            .map(|(name, value)| (column(name), value.clone()))
            .collect();
        let stored: Value = fixture
            .value(&format!(
                "SELECT to_jsonb(t) - '{{id,source_instance_id,ingestion_record_id,provider_record_id,created_at,
                                         start_at,end_at,date}}'::text[] FROM {table} t"
            ))
            .await;
        assert_eq!(stored, Value::Object(columns));
    }
}

fn column(field: &str) -> String {
    let words: String = field
        .chars()
        .map(|c| if c.is_uppercase() { format!("_{}", c.to_ascii_lowercase()) } else { c.to_string() })
        .collect();
    words.replace("average_heart", "avg_heart")
}
