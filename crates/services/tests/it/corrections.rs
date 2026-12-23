//! A record that arrives again with other content replaces what its earlier version wrote.

use std::time::Duration;

use aqt_core::time::parse_date;
use aqt_storage::steps::rebuild_day;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::support::{Fixture, steps, weight};

/// One record of every kind whose row a correction replaces.
fn records(corrected: bool) -> Value {
    let pick = |first: i32, second: i32| if corrected { second } else { first };
    let night = json!({"startAt": "2026-04-19T01:00:00Z", "endAt": "2026-04-19T07:00:00Z"});
    json!([
        steps("steps", "2026-04-19T08:00:00Z", "2026-04-19T09:00:00Z", pick(100, 200)),
        {
            "type": "sleep_session", "providerRecordId": "sleep",
            "startAt": night["startAt"], "endAt": night["endAt"],
            "stages": [{
                "stage": if corrected { "deep" } else { "light" },
                "startAt": night["startAt"], "endAt": night["endAt"],
            }],
        },
        {
            "type": "sleep_summary", "providerRecordId": "summary",
            "startAt": night["startAt"], "endAt": night["endAt"], "sleepScore": pick(60, 90),
        },
        {"type": "activity_summary", "providerRecordId": "activity", "date": "2026-04-19",
         "distanceMeters": pick(1000, 2000)},
        {"type": "blood_pressure", "providerRecordId": "pressure", "measuredAt": "2026-04-19T10:00:00Z",
         "systolicMmhg": pick(140, 120), "diastolicMmhg": 80},
        weight("weight", "2026-04-19T10:00:00Z", pick(80, 81).into()),
        {"type": "daily_metric", "providerRecordId": "resting", "date": "2026-04-19",
         "metricType": "resting_heart_rate", "value": pick(60, 55)},
        {"type": "workout", "providerRecordId": "workout", "title": if corrected { "Legs" } else { "Push" },
         "startAt": "2026-04-19T18:00:00Z", "endAt": "2026-04-19T19:00:00Z"},
        {"type": "data_point", "providerRecordId": "point", "dataType": "hydration",
         "startAt": "2026-04-19T11:00:00Z", "data": {"milliliters": pick(200, 300)}},
    ])
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_correction_replaces_every_kind_of_record(pool: PgPool) {
    let fixture = Fixture::new(pool).await;
    fixture.ingest("withings", records(false)).await;
    let original = fixture.projections().await;
    fixture.ingest("withings", records(true)).await;
    let corrected = fixture.projections().await;
    for (table, rows) in corrected.as_object().expect("tables") {
        assert_ne!(rows, &original[table], "{table} still has the original");
        assert_eq!(rows.as_array().map(Vec::len), original[table].as_array().map(Vec::len), "{table}");
    }
    assert_eq!(fixture.steps_by_day().await, json!({"2026-04-19": 200}));
    assert_eq!(fixture.count("ingestion_records").await, 18);

    let ids = "SELECT array_agg(id ORDER BY id) FROM record_details";
    let ids_before: Vec<i32> = fixture.value(ids).await;
    let repeated = fixture.ingest("withings", records(true)).await;
    assert_eq!((repeated.metrics_created.total(), repeated.metrics_skipped.duplicates), (0, 9));
    assert_eq!(fixture.value::<Vec<i32>>(ids).await, ids_before);

    let replayed = fixture.wipe_and_replay().await;
    assert_eq!(replayed.records_replayed, 27);
    let rebuilt = fixture.projections().await;
    // The repeated upload has the same content under a newer record ID.
    assert_eq!(without_record_ids(rebuilt), without_record_ids(corrected));
}

fn without_record_ids(mut projections: Value) -> Value {
    for rows in projections.as_object_mut().into_iter().flat_map(|tables| tables.values_mut()) {
        for row in rows.as_array_mut().into_iter().flatten().filter_map(Value::as_object_mut) {
            row.remove("ingestion_record_id");
        }
    }
    projections
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_moved_step_interval_leaves_its_old_day(pool: PgPool) {
    let fixture = Fixture::new(pool).await;
    fixture
        .ingest("withings", json!([steps("a", "2026-04-19T08:00:00Z", "2026-04-19T09:00:00Z", 100)]))
        .await;
    let moved = json!([steps("a", "2026-04-20T08:00:00Z", "2026-04-20T09:00:00Z", 150)]);
    let report = fixture.ingest("withings", moved).await;
    let days: Vec<_> = report.affected_step_summary_dates.iter().map(ToString::to_string).collect();
    assert_eq!(days, ["2026-04-19", "2026-04-20"]);
    assert_eq!(fixture.steps_by_day().await, json!({"2026-04-20": 150}));

    // Replaying the day of the older version must not bring it back.
    let request =
        serde_json::from_value(json!({"wipe": true, "fromDate": "2026-04-19", "toDate": "2026-04-19"}));
    fixture.replay(request.expect("request")).await;
    assert_eq!(fixture.steps_by_day().await, json!({"2026-04-20": 150}));
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_deletion_wins_over_older_versions_only(pool: PgPool) {
    let fixture = Fixture::new(pool).await;
    let interval = steps("a", "2026-04-19T08:00:00Z", "2026-04-19T09:00:00Z", 100);
    let workout = json!({
        "type": "workout", "providerRecordId": "run", "title": "Run",
        "startAt": "2026-04-19T10:00:00Z", "endAt": "2026-04-19T11:00:00Z",
    });
    fixture.ingest("health_connect", json!([interval, workout])).await;
    let deletions = json!([
        {"type": "step_interval_deletion", "providerRecordId": "a", "deletedAt": "2026-04-21T00:00:00Z"},
        {"type": "workout_deletion", "providerRecordId": "run", "deletedAt": "2026-04-21T00:00:00Z"},
    ]);
    fixture.ingest("health_connect", deletions).await;
    for _ in 0..2 {
        assert_eq!(fixture.count("step_samples").await + fixture.count("record_details").await, 0);
        assert_eq!(fixture.steps_by_day().await, json!({}));
        fixture.wipe_and_replay().await;
    }
    fixture.ingest("health_connect", json!([interval, workout])).await;
    for _ in 0..2 {
        assert_eq!(fixture.count("step_samples").await + fixture.count("record_details").await, 2);
        assert_eq!(fixture.steps_by_day().await, json!({"2026-04-19": 100}));
        fixture.wipe_and_replay().await;
    }
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn overlapping_google_intervals_count_the_latest_change(pool: PgPool) {
    let fixture = Fixture::new(pool).await;
    let google = async |id: &str, from: &str, to: &str, count: i32| {
        let (from, to) = (format!("2026-04-{from}:00Z"), format!("2026-04-{to}:00Z"));
        fixture.ingest("google_health", json!([steps(id, &from, &to, count)])).await
    };
    let expect = async |expected: Value| {
        assert_eq!(fixture.steps_by_day().await, expected);
        fixture.wipe_and_replay().await;
        assert_eq!(fixture.steps_by_day().await, expected);
    };
    google("moving", "19T08:00", "19T09:00", 100).await;
    google("neighbor", "19T09:00", "19T10:00", 600).await;
    google("moving", "19T08:00", "19T09:30", 300).await;
    // The correction takes half of its neighbour's hour. The neighbour arriving again changes nothing.
    google("neighbor", "19T09:00", "19T10:00", 600).await;
    expect(json!({"2026-04-19": 600})).await;
    // A changed neighbour takes its hour back.
    google("neighbor", "19T09:00", "19T10:00", 900).await;
    expect(json!({"2026-04-19": 1100})).await;
    google("neighbor", "19T09:00", "19T10:00", 600).await;
    expect(json!({"2026-04-19": 800})).await;
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_covered_google_interval_keeps_only_its_uncovered_days(pool: PgPool) {
    let fixture = Fixture::new(pool).await;
    for (id, from, to, count) in [
        ("neighbor", "2026-04-19T23:00:00Z", "2026-04-21T01:00:00Z", 2600),
        ("moving", "2026-04-21T01:00:00Z", "2026-04-21T02:00:00Z", 2400),
        ("moving", "2026-04-20T00:00:00Z", "2026-04-21T00:00:00Z", 2400),
    ] {
        fixture.ingest("google_health", json!([steps(id, from, to, count)])).await;
    }
    for _ in 0..2 {
        let expected = json!({"2026-04-19": 100, "2026-04-20": 2400, "2026-04-21": 100});
        assert_eq!(fixture.steps_by_day().await, expected);
        assert_eq!(fixture.count("canonical_step_samples WHERE date = '2026-04-20'").await, 1);
        fixture.wipe_and_replay().await;
    }
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_google_interval_refused_for_an_overlap_stays_refused(pool: PgPool) {
    let fixture = Fixture::new(pool).await;
    let neighbor = |count| json!([steps("neighbor", "2026-04-19T08:00:00Z", "2026-04-19T10:00:00Z", count)]);
    let overlapping = json!([steps("refused", "2026-04-19T09:00:00Z", "2026-04-19T10:00:00Z", 100)]);
    fixture.ingest("google_health", neighbor(200)).await;
    for _ in 0..2 {
        let report = fixture.ingest("google_health", overlapping.clone()).await;
        assert_eq!(report.metrics_skipped.duplicates, 1);
    }
    fixture.wipe_and_replay().await;
    fixture.ingest("google_health", neighbor(300)).await;
    fixture.wipe_and_replay().await;
    assert_eq!(fixture.count("step_samples").await, 1);
    assert_eq!(fixture.steps_by_day().await, json!({"2026-04-19": 300}));
    assert_eq!(fixture.count("ingestion_records WHERE NOT google_step_projection_accepted").await, 2);
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_refused_google_interval_is_checked_again_when_it_arrives_again(pool: PgPool) {
    let fixture = Fixture::new(pool).await;
    let refused = json!([steps("refused", "2026-04-20T01:00:00Z", "2026-04-20T02:00:00Z", 100)]);
    let winner = |from, to| json!([steps("winner", from, to, 300)]);
    fixture.ingest("google_health", winner("2026-04-19T23:00:00Z", "2026-04-20T02:00:00Z")).await;
    fixture.ingest("google_health", refused.clone()).await;
    fixture.ingest("google_health", winner("2026-04-18T23:00:00Z", "2026-04-19T02:00:00Z")).await;
    fixture.wipe_and_replay().await;
    assert_eq!(fixture.count("step_samples").await, 1);
    fixture.ingest("google_health", refused).await;
    fixture.wipe_and_replay().await;
    assert_eq!(fixture.count("step_samples").await, 2);
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_rebuild_sees_a_correction_that_was_saved_while_it_waited(pool: PgPool) {
    let fixture = Fixture::new(pool.clone()).await;
    let interval = |count| json!([steps("a", "2026-04-19T08:00:00Z", "2026-04-19T09:00:00Z", count)]);
    fixture.ingest("withings", interval(100)).await;
    let day = parse_date("2026-04-19").expect("date");

    let mut other = pool.begin().await.expect("transaction");
    let lock = "SELECT pg_advisory_xact_lock(384729, '2026-04-19'::date - '1970-01-01'::date)";
    sqlx::query(lock).execute(&mut *other).await.expect("lock");
    let rebuild = tokio::spawn({
        let (pool, now) = (pool.clone(), fixture.app.clock.now());
        async move { rebuild_day(&pool, day, now).await }
    });
    while fixture.count("pg_locks WHERE locktype = 'advisory' AND classid = 384729 AND NOT granted").await
        == 0
    {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    sqlx::query("UPDATE step_samples SET steps = 200").execute(&pool).await.expect("correction");
    other.commit().await.expect("commit");
    rebuild.await.expect("task").expect("rebuilt");
    assert_eq!(fixture.steps_by_day().await, json!({"2026-04-19": 200}));
}
