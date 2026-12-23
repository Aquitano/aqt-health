use aqt_queries::dashboard::{DashboardCriteria, dashboard};
use aqt_queries::source::SourceFilter;
use aqt_queries::trends::{TrendCriteria, trends};
use serde_json::json;
use sqlx::PgPool;

use crate::fixture::{Fixture, day, json, source, zone};

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn trends_compare_only_complete_periods(pool: PgPool) {
    let db = Fixture::new(pool).await;
    let google = db.source("google_health").await;
    let phone = db.source("health_connect").await;
    for (at, steps) in [("07", 100), ("08", 100), ("09", 150)] {
        db.steps(google, &format!("2026-03-{at}T10:00:00Z"), steps).await;
    }
    for (id, date, count) in [("a", "10", 0), ("b", "09", 0)] {
        let record = json!({
            "type": "data_point", "providerRecordId": id, "dataType": "steps",
            "startAt": format!("2026-03-{date}T08:00:00Z"), "data": { "count": count }
        });
        db.record(phone, record).await;
    }
    for (at, value) in [("08T10:00", 50.0), ("09T10:00", 60.0), ("09T10:01", 61.25)] {
        db.scalar(google, "heart_rate", &format!("2026-03-{at}:00Z"), value).await;
    }
    for (start, end) in [("07T00", "07T07"), ("08T00", "08T08"), ("08T23", "09T07"), ("10T00", "10T08")] {
        let [start, end] = [start, end].map(|at| format!("2026-03-{at}:00:00Z"));
        db.sleep(google, &start, &end, &[]).await;
    }
    db.scalar(google, "weight", "2026-03-01T06:00:00Z", 80.0).await;
    db.scalar(google, "weight", "2026-03-05T06:00:00Z", 79.0).await;

    let read = async |to_date, today| {
        let criteria = TrendCriteria {
            period_days: 2,
            to_date: day(to_date),
            today: day(today),
            zone: zone("Europe/Vienna"),
        };
        json(trends(&db.pool, &criteria).await.expect("trends"))
    };
    let coverage = |days: i64, count: i64, date: &str, at: &str, sources: &[&str]| {
        json!({
            "observedDays": days, "observationCount": count, "periodEnded": true, "latestDate": date,
            "latestAt": at, "sources": sources.iter().copied().map(source).collect::<Vec<_>>()
        })
    };
    let weight = |id, at: &str, value: f64| {
        json!({
            "id": id, "measuredAt": at, "metricType": "weight", "value": value, "unit": "kg",
            "source": source("google_health")
        })
    };
    let ended = read("2026-03-10", "2026-03-11").await;
    assert_eq!(
        ended,
        json!({
            "periodDays": 2, "toDate": "2026-03-10", "timezone": "Europe/Vienna",
            "steps": {
                "currentSteps": 150, "previousSteps": 200, "percentChange": -25.0, "avgDailySteps": 75,
                "currentCoverage":
                    coverage(2, 2, "2026-03-10", "2026-03-10T08:00:00Z", &["google_health", "health_connect"]),
                "previousCoverage": coverage(2, 2, "2026-03-08", "2026-03-08T10:15:00Z", &["google_health"])
            },
            "heartRate": {
                "currentAvgBpm": 60.6, "previousAvgBpm": 50.0,
                "currentCoverage": coverage(1, 2, "2026-03-09", "2026-03-09T10:01:00Z", &["google_health"]),
                "previousCoverage": coverage(1, 1, "2026-03-08", "2026-03-08T10:00:00Z", &["google_health"])
            },
            "sleep": {
                "currentAvgSeconds": 28_800, "previousAvgSeconds": 27_000, "percentChange": 6.7,
                "currentCoverage": coverage(2, 2, "2026-03-10", "2026-03-10T08:00:00Z", &["google_health"]),
                "previousCoverage": coverage(2, 2, "2026-03-08", "2026-03-08T08:00:00Z", &["google_health"])
            },
            "weight": {
                "latest": weight(5, "2026-03-05T06:00:00Z", 79.0),
                "previous": weight(4, "2026-03-01T06:00:00Z", 80.0),
                "delta": -1.0, "percentChange": -1.2
            }
        })
    );

    let running = read("2026-03-10", "2026-03-10").await;
    assert_eq!(running["steps"]["currentCoverage"]["periodEnded"], json!(false));
    assert_eq!(running["steps"]["previousCoverage"]["periodEnded"], json!(true));
    assert_eq!(running["steps"].get("percentChange"), None);
    assert_eq!(
        read("2020-01-02", "2026-03-10").await,
        json!({ "periodDays": 2, "toDate": "2020-01-02", "timezone": "Europe/Vienna" })
    );
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_dashboard_adds_up_steps_and_shows_the_last_night(pool: PgPool) {
    let db = Fixture::new(pool).await;
    let google = db.source("google_health").await;
    let phone = db.source("health_connect").await;
    db.steps(google, "2026-01-01T10:00:00Z", 100).await;
    db.steps(phone, "2026-01-02T10:00:00Z", 11).await;
    db.scalar(google, "weight", "2026-01-01T06:00:00Z", 80.0).await;
    db.scalar(google, "weight", "2026-01-03T06:00:00Z", 81.0).await;
    db.sleep(google, "2025-12-31T22:00:00Z", "2026-01-01T06:00:00Z", &[]).await;
    let last = db.sleep(google, "2026-01-01T22:00:00Z", "2026-01-02T06:00:00Z", &[]).await;

    let read = async |from_date, to_date, include_source| {
        let criteria = DashboardCriteria {
            from_date: day(from_date),
            to_date: day(to_date),
            zone: zone("Z"),
            source: SourceFilter::default(),
            include_source,
        };
        json(dashboard(&db.pool, &criteria).await.expect("dashboard"))
    };
    assert_eq!(
        read("2026-01-01", "2026-01-02", false).await,
        json!({
            "fromDate": "2026-01-01", "toDate": "2026-01-02",
            "steps": { "steps": 111, "sampleCount": 2 },
            "latestWeight": {
                "id": 1, "measuredAt": "2026-01-01T06:00:00Z", "metricType": "weight", "value": 80.0, "unit": "kg"
            },
            "lastSleepSession": {
                "id": last, "startAt": "2026-01-01T22:00:00Z", "endAt": "2026-01-02T06:00:00Z",
                "durationSeconds": 28_800, "stages": []
            }
        })
    );
    let one_source = read("2026-01-01", "2026-01-01", true).await;
    assert_eq!(
        one_source["steps"],
        json!({ "steps": 100, "sampleCount": 1, "source": source("google_health") })
    );
}
