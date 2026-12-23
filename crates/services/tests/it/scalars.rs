use aqt_services::replay::ReplayRequest;
use aqt_storage::catalog;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::support::{Fixture, batch, weight};

fn heart_rate(id: &str, measured_at: &str, value: i32, context: &str) -> Value {
    json!({
        "type": "scalar", "providerRecordId": id, "measuredAt": measured_at, "metricType": "heart_rate",
        "value": value, "context": context,
    })
}

/// Hides one sample through each branch of the rule: the 30-second bin, the preferred source of heart
/// rates during sleep, and the copy of a weigh-in with a shifted timezone. Google comes first, so the
/// Withings batch has to hide rows that were canonical when they were written.
async fn ingest_collisions(fixture: &Fixture) {
    let google = json!([
        heart_rate("gh-hr", "2026-04-19T08:00:05Z", 60, "resting"),
        heart_rate("gh-sleep-hr", "2026-04-19T03:00:15Z", 58, "sleep"),
        weight("gh-weight", "2026-04-19T07:36:37Z", 70.1),
    ]);
    fixture.ingest("google_health", google).await;
    let health_connect = json!([heart_rate("hc-hr", "2026-04-19T08:00:20Z", 61, "resting")]);
    fixture.ingest("health_connect", health_connect).await;
    let withings = json!([
        heart_rate("wi-sleep-hr", "2026-04-19T03:00:10Z", 52, "sleep"),
        weight("wi-weight", "2026-04-19T05:36:37Z", 70.1),
    ]);
    fixture.ingest("withings", withings).await;
}

async fn assert_hidden(fixture: &Fixture, ids: &str) {
    let rule = "(SELECT id FROM scalar_canonical_rule)";
    assert_eq!(fixture.count(&format!("scalar_samples WHERE canonical <> (id IN {rule})")).await, 0);
    let hidden: String = fixture
        .value("SELECT string_agg(provider_record_id, ' ' ORDER BY provider_record_id) FROM scalar_samples WHERE NOT canonical")
        .await;
    assert_eq!(hidden, ids);
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn flags_follow_the_canonical_rule(pool: PgPool) {
    let fixture = Fixture::new(pool.clone()).await;
    ingest_collisions(&fixture).await;
    assert_hidden(&fixture, "gh-sleep-hr gh-weight hc-hr").await;
    let request =
        ReplayRequest { metric_types: Some(vec!["scalar".into()]), wipe: true, ..Default::default() };
    assert_eq!(fixture.replay(request).await.metrics_written, 6);
    assert_hidden(&fixture, "gh-sleep-hr gh-weight hc-hr").await;

    // The server starts with other ranks than those the flags were written under.
    fixture
        .execute(
            "UPDATE provider_ranks SET rank = 1 - rank
             WHERE family = 'heart_rate' AND provider_code IN ('google_health', 'health_connect');
             UPDATE scalar_samples SET canonical = NOT canonical WHERE provider_record_id IN ('gh-hr', 'hc-hr')",
        )
        .await;
    assert_hidden(&fixture, "gh-hr gh-sleep-hr gh-weight").await;
    catalog::sync(&pool).await.expect("catalog");
    assert_hidden(&fixture, "gh-sleep-hr gh-weight hc-hr").await;

    // The weigh-in moves two days away. Only the place it left tells that a copy was hidden there.
    fixture.ingest("withings", json!([weight("wi-weight", "2026-04-21T05:36:37Z", 70.1)])).await;
    assert_hidden(&fixture, "gh-sleep-hr hc-hr").await;
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_sample_is_identified_by_metric_context_segment_and_source(pool: PgPool) {
    let fixture = Fixture::new(pool).await;
    let ingest = async |source: &str, metric: &str, value: i32, place: Value| {
        let mut record = json!({
            "type": "scalar", "providerRecordId": "shared", "measuredAt": "2026-04-19T10:00:00Z",
            "metricType": metric, "value": value,
        });
        let fields = record.as_object_mut().expect("a record");
        fields.extend(place.as_object().expect("fields").clone());
        let mut batch = batch("withings", json!([record]));
        batch["providerInstanceId"] = source.into();
        fixture.try_ingest(batch, None).await.expect("ingested")
    };
    ingest("me", "heart_rate", 65, json!({})).await;
    let same = ingest("me", "heart_rate", 65, json!({"context": "unknown"})).await;
    assert_eq!(same.metrics_skipped.duplicates, 1);
    ingest("me", "heart_rate", 70, json!({"context": "sleep"})).await;
    ingest("me", "heart_rate", 80, json!({})).await;
    ingest("other", "heart_rate", 90, json!({})).await;
    ingest("me", "segmental_fat_mass", 2, json!({"segment": "left_arm"})).await;
    ingest("me", "segmental_fat_mass", 3, json!({"segment": "right_arm"})).await;
    ingest("me", "segmental_fat_mass", 4, json!({"segment": "left_arm"})).await;
    for _ in 0..2 {
        let values: Vec<i32> =
            fixture.value("SELECT array_agg(value::int ORDER BY value) FROM scalar_samples").await;
        assert_eq!(values, [3, 4, 70, 80, 90]);
        fixture.wipe_and_replay().await;
    }
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn the_newest_version_wins_among_many_records(pool: PgPool) {
    let fixture = Fixture::new(pool).await;
    let day =
        |value: f64| (0..1_500).map(|n| weight(&format!("w{n}"), "2026-04-19T10:00:00Z", value)).collect();
    fixture.ingest("withings", day(80.0)).await;
    fixture.ingest("withings", day(81.0)).await;
    let replayed = fixture.wipe_and_replay().await;
    assert_eq!((replayed.records_replayed, replayed.metrics_written), (3_000, 1_500));
    assert_eq!(fixture.count("scalar_samples WHERE value = 81").await, 1_500);
}
