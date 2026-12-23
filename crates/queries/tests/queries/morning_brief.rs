use aqt_queries::morning_brief::{MorningBriefCriteria, morning_brief};
use aqt_queries::source::SourceFilter;
use serde_json::json;
use sqlx::PgPool;

use crate::fixture::{Fixture, day, json, source, zone};

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_brief_compares_with_nights_of_the_same_source_and_basis(pool: PgPool) {
    let db = Fixture::new(pool).await;
    let withings = db.source("withings").await;
    let google = db.source("google_health").await;
    let night =
        |date: u32| (format!("2026-03-{:02}T22:00:00Z", date - 1), format!("2026-03-{date:02}T06:00:00Z"));
    for (date, asleep) in [(8, 23_400), (9, 23_401)] {
        let (start, end) = night(date);
        db.sleep(withings, &start, &end, &[]).await;
        db.sleep_summary(withings, &start, &end, asleep, None).await;
    }
    // This night only has stages, and the summary of the next one claims more sleep than it lasted.
    let (start, end) = night(7);
    db.sleep(withings, &start, &end, &[("light", 400), ("awake", 80)]).await;
    let (start, end) = night(6);
    db.sleep_summary(withings, &start, &end, 28_801, None).await;
    // A longer recording of another source does not take a night out of the comparison.
    let (start, end) = night(5);
    db.sleep_summary(withings, &start, &end, 23_404, None).await;
    db.sleep(google, "2026-03-04T21:00:00Z", "2026-03-05T07:00:00Z", &[]).await;
    // Last night's summary starts ten minutes after its session.
    let (start, end) = night(10);
    db.sleep(withings, &start, &end, &[]).await;
    db.sleep_summary(withings, "2026-03-09T22:10:00Z", &end, 25_200, Some(45.5)).await;
    db.sleep(google, "2026-03-09T22:30:00Z", "2026-03-10T05:30:00Z", &[]).await;
    db.sleep(google, "2026-03-10T12:00:00Z", "2026-03-10T12:30:00Z", &[("rem", 10)]).await;

    for (source, metric_type, date, value) in [
        (withings, "resting_heart_rate", "2026-03-10", 55.0),
        (withings, "resting_heart_rate", "2026-03-09", 50.0),
        (google, "resting_heart_rate", "2026-03-10", 57.0),
        (google, "resting_heart_rate", "2026-03-09", 60.0),
        (google, "resting_heart_rate", "2026-03-03", 61.0),
        (google, "resting_heart_rate", "2026-03-02", 90.0),
        (withings, "nightly_hrv_rmssd", "2026-03-10", 40.0),
        (google, "nightly_hrv_rmssd", "2026-03-09", 30.0),
    ] {
        db.daily(source, metric_type, date, value).await;
    }

    let criteria = MorningBriefCriteria {
        date: day("2026-03-10"),
        zone: zone("Europe/Vienna"),
        source: SourceFilter::default(),
    };
    assert_eq!(
        json(morning_brief(&db.pool, &criteria).await.expect("brief")),
        json!({
            "date": "2026-03-10", "timezone": "Europe/Vienna", "baselineDays": 7,
            "sleep": {
                "mainSession": {
                    "startAt": "2026-03-09T22:00:00Z", "endAt": "2026-03-10T06:00:00Z", "intervalSeconds": 28_800,
                    "totalSleepSeconds": 25_200, "basis": "summary", "overnightHrvRmssdMs": 45.5,
                    "source": source("withings")
                },
                "otherSessions": [{
                    "startAt": "2026-03-10T12:00:00Z", "endAt": "2026-03-10T12:30:00Z", "intervalSeconds": 1800,
                    "basis": "interval", "source": source("google_health")
                }],
                "latestWakeDate": "2026-03-10", "comparableNights": 3,
                "previousAvgSleepSeconds": 23_402, "deltaSeconds": 1798
            },
            "dailyMetrics": [
                { "metricType": "resting_heart_rate", "value": 57.0, "unit": "bpm", "comparableDays": 2,
                  "previousAvgValue": 60.5, "source": source("google_health") },
                { "metricType": "nightly_hrv_rmssd", "value": 40.0, "unit": "ms", "comparableDays": 0,
                  "source": source("withings") }
            ]
        })
    );
}
