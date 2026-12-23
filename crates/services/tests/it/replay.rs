use std::collections::HashMap;
use std::time::Duration;

use aqt_core::ingestion::{Snapshot, SnapshotGroup};
use aqt_core::status::ReplayScope;
use aqt_services::replay::ReplayRequest;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::support::{Fixture, at, batch, steps, weight};

fn mixed() -> Value {
    json!([
        steps("steps", "2026-04-19T08:00:00Z", "2026-04-19T09:00:00Z", 1200),
        weight("weight", "2026-04-19T08:30:00Z", 80.0),
        {"type": "sleep_session", "providerRecordId": "sleep",
         "startAt": "2026-04-18T22:00:00Z", "endAt": "2026-04-19T06:00:00Z"},
        {"type": "activity_summary", "providerRecordId": "activity", "date": "2026-04-19", "distanceMeters": 4200},
    ])
}

fn days(from: &str, to: &str) -> ReplayRequest {
    ReplayRequest {
        scope: ReplayScope::Projections,
        from_date: Some(from.into()),
        to_date: Some(to.into()),
        ..ReplayRequest::default()
    }
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn restores_what_was_lost_and_writes_nothing_twice(pool: PgPool) {
    let fixture = Fixture::new(pool).await;
    fixture.ingest("withings", mixed()).await;
    let intact = fixture.projections().await;
    fixture.execute("DELETE FROM scalar_samples; DELETE FROM step_samples").await;
    let restored = fixture.replay(ReplayRequest::default()).await;
    assert_eq!((restored.metrics_written, restored.duplicates_skipped), (2, 2));
    assert_eq!(fixture.projections().await, intact);

    let verified = fixture.replay(ReplayRequest::default()).await;
    assert_eq!((verified.metrics_written, verified.duplicates_skipped, verified.mapping_failures), (0, 4, 0));

    fixture.execute("DELETE FROM canonical_step_samples").await;
    let derived = fixture.replay(ReplayRequest { scope: ReplayScope::Derived, ..Default::default() }).await;
    assert_eq!((derived.records_replayed, derived.metrics_written), (0, 0));
    assert_eq!(fixture.projections().await, intact);
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_wipe_touches_only_the_requested_types_and_days(pool: PgPool) {
    let fixture = Fixture::new(pool).await;
    fixture.ingest("withings", mixed()).await;
    fixture.ingest("withings", json!([weight("later", "2026-04-21T08:00:00Z", 81.0)])).await;
    fixture.execute("UPDATE scalar_samples SET value = 1; UPDATE step_samples SET steps = 1").await;
    let types = Some(vec!["scalar".to_owned()]);
    let request = ReplayRequest { metric_types: types, wipe: true, ..days("2026-04-19", "2026-04-20") };
    let job = fixture.replay(request).await;
    assert_eq!((job.total_items, job.records_replayed, job.metrics_written), (2, 1, 1));
    let weights: Vec<f64> =
        fixture.value("SELECT array_agg(value ORDER BY measured_at) FROM scalar_samples").await;
    assert_eq!(weights, [80.0, 1.0]);
    assert_eq!(fixture.value::<i32>("SELECT steps FROM step_samples").await, 1);
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_wipe_reads_the_day_again_when_a_batch_was_saved_in_the_meantime(pool: PgPool) {
    let fixture = Fixture::new(pool.clone()).await;
    fixture.ingest("withings", json!([weight("early", "2026-04-19T08:00:00Z", 80.0)])).await;

    // The batch is in the event log but waits for its projection, so the replay reads the day without it.
    let mut blocker = pool.begin().await.expect("transaction");
    sqlx::query("LOCK TABLE scalar_samples IN SHARE MODE").execute(&mut *blocker).await.expect("lock");
    let late = json!([weight("late", "2026-04-19T08:05:00Z", 81.0)]);
    let wait_for = async |table: &str| {
        while fixture.count(&format!("pg_locks WHERE relation = '{table}'::regclass AND NOT granted")).await
            == 0
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let (_, job) = tokio::join!(fixture.ingest("withings", late), async {
        wait_for("scalar_samples").await;
        let (job, ()) = tokio::join!(fixture.wipe_and_replay(), async {
            wait_for("ingestion_records").await;
            blocker.rollback().await.expect("rollback");
        });
        job
    });
    assert_eq!(job.records_replayed, 2);
    assert_eq!(fixture.count("scalar_samples").await, 2);
}

/// Google sends an edited workout and its track again, and a slow answer can bring the older version later.
#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn the_time_of_the_change_decides_which_google_workout_is_current(pool: PgPool) {
    let fixture = Fixture::new(pool).await;
    let ingest = async |start: &str, end: &str, changed_at: &str| {
        for record in [
            json!({"type": "workout", "providerRecordId": "run", "startAt": start, "endAt": end, "title": "Run"}),
            json!({"type": "data_point", "providerRecordId": "run", "dataType": "exercise-tcx",
                   "startAt": start, "endAt": end, "data": {"tcx": start}}),
        ] {
            let snapshot = Snapshot {
                window_key: format!("{}:{start}", record["type"]),
                content_hash: changed_at.to_owned(),
                changed_at: HashMap::from([("run".to_owned(), at(changed_at))]),
                ..Snapshot::default()
            };
            fixture
                .try_ingest(batch("google_health", json!([record])), Some(snapshot))
                .await
                .expect("ingested");
        }
    };
    ingest("2026-04-20T00:10:00Z", "2026-04-20T00:30:00Z", "2026-04-20T02:00:00Z").await;
    ingest("2026-04-19T23:50:00Z", "2026-04-20T00:10:00Z", "2026-04-20T01:00:00Z").await;
    for _ in 0..2 {
        assert_eq!(fixture.count("record_details").await, 2);
        assert_eq!(fixture.count("record_details WHERE start_at = '2026-04-20T00:10:00Z'").await, 2);
        fixture.wipe_and_replay().await;
    }
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_direct_upload_outlives_the_snapshot_group_that_retired_its_record(pool: PgPool) {
    let fixture = Fixture::new(pool).await;
    let point = |id: &str| {
        json!({"type": "data_point", "providerRecordId": id, "dataType": "blood-glucose",
               "startAt": "2026-04-19T10:00:00Z", "data": {}})
    };
    let synced = |ids: &[&str]| {
        let group = SnapshotGroup { key: "blood-glucose:1".into(), complete: true };
        let groups = ids.iter().map(|id| ((*id).to_owned(), group.clone())).collect();
        Snapshot { window_key: "window".into(), content_hash: ids.concat(), groups, ..Snapshot::default() }
    };
    let ingest = async |ids: &[&str], snapshot: Option<Snapshot>| {
        let records = ids.iter().map(|id| point(id)).collect();
        fixture.try_ingest(batch("google_health", records), snapshot).await.expect("ingested");
    };
    let ids = "SELECT string_agg(provider_record_id, ' ' ORDER BY provider_record_id) FROM record_details";

    ingest(&["a", "b", "c"], Some(synced(&["a", "b", "c"]))).await;
    ingest(&["b"], None).await;
    ingest(&["a"], Some(synced(&["a"]))).await;
    for _ in 0..2 {
        assert_eq!(fixture.value::<String>(ids).await, "a b");
        fixture.wipe_and_replay().await;
    }
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_corrected_series_replaces_all_of_its_samples_on_every_day(pool: PgPool) {
    let fixture = Fixture::new(pool).await;
    let start = at("2026-04-19T23:59:50Z");
    let ingest = async |seconds: &[i64]| {
        let samples: Vec<Value> = seconds
            .iter()
            .map(|second| json!({"epoch_millis": start.timestamp_millis() + second * 1_000, "beats_per_minute": 80 + second}))
            .collect();
        let record = json!({
            "type": "data_point", "providerRecordId": "series", "dataType": "heart-rate",
            "startAt": "2026-04-19T23:59:50Z", "endAt": "2026-04-20T00:00:50Z",
            "data": {"heart_rate_record_series_table": samples},
        });
        fixture.ingest("health_connect", json!([record])).await;
    };
    ingest(&[0, 10]).await;
    assert_eq!(fixture.count("scalar_samples").await, 2);
    ingest(&[20]).await;
    for (day, record_type) in [("2026-04-20", "scalar"), ("2026-04-19", "data_point")] {
        assert_eq!(fixture.value::<f64>("SELECT sum(value) FROM canonical_scalar_samples").await, 100.0);
        let types = Some(vec![record_type.to_owned()]);
        fixture.replay(ReplayRequest { metric_types: types, wipe: true, ..days(day, day) }).await;
    }
    assert_eq!(fixture.value::<f64>("SELECT sum(value) FROM canonical_scalar_samples").await, 100.0);
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_failed_batch_is_not_replayed(pool: PgPool) {
    let fixture = Fixture::new(pool).await;
    fixture.ingest("withings", json!([weight("weight", "2026-04-19T10:00:00Z", 80.0)])).await;
    fixture.ingest("withings", json!([weight("weight", "2026-04-17T10:00:00Z", 81.0)])).await;
    let failed = fixture.ingest("withings", json!([weight("weight", "2026-04-17T10:00:00Z", 99.0)])).await;
    let mark_failed = "UPDATE ingestion_batches SET status = 'failed' WHERE id = $1";
    sqlx::query(mark_failed).bind(failed.batch_id).execute(&fixture.pool).await.expect("update");
    fixture.wipe_and_replay().await;
    fixture.replay(ReplayRequest { wipe: true, ..days("2026-04-19", "2026-04-19") }).await;
    assert_eq!(fixture.value::<f64>("SELECT sum(value) FROM scalar_samples").await, 81.0);
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_repeated_key_returns_the_first_job(pool: PgPool) {
    let fixture = Fixture::new(pool).await;
    let start = async |request: ReplayRequest| fixture.app.replays.start(request, Some("key")).await;
    let first = start(ReplayRequest::default()).await.expect("started");
    assert_eq!(start(ReplayRequest::default()).await.expect("repeated").job_id, first.job_id);
    let other = start(ReplayRequest { wipe: true, ..Default::default() }).await.expect_err("another request");
    assert_eq!(other.to_string(), "Idempotency-Key was already used for a different replay request.");
    let latest = fixture.app.replays.latest().await.expect("query").expect("a job");
    assert_eq!(latest.job_id, first.job_id);
}
