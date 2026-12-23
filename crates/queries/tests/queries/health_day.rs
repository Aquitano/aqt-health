use aqt_queries::health_day::{HealthDay, HealthDayCriteria, HealthDayModule, health_day};
use aqt_queries::source::SourceFilter;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::fixture::{Fixture, day, json, source, zone};

async fn read(db: &Fixture, date: &str, modules: &[HealthDayModule], include_source: bool) -> HealthDay {
    let criteria = HealthDayCriteria {
        date: day(date),
        zone: zone("Europe/Vienna"),
        modules: modules.to_vec(),
        source: SourceFilter::default(),
        include_source,
    };
    health_day(&db.pool, &criteria).await.expect("health day")
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_day_holds_the_requested_modules_in_quarter_hours(pool: PgPool) {
    let db = Fixture::new(pool).await;
    let google = db.source("google_health").await;
    let withings = db.source("withings").await;
    db.steps(google, "2026-03-28T22:45:00Z", 1000).await;
    db.steps(google, "2026-03-28T23:00:00Z", 100).await;
    db.steps(google, "2026-03-29T10:00:00Z", 50).await;
    db.scalar(google, "heart_rate", "2026-03-29T10:01:00Z", 60.0).await;
    db.scalar(google, "heart_rate", "2026-03-29T10:14:00Z", 61.25).await;
    db.scalar(withings, "weight", "2026-03-20T06:00:00Z", 80.2).await;
    db.scalar(withings, "weight", "2026-03-29T06:00:00Z", 79.9).await;
    let stages = [("light", 60), ("awake", 10), ("light", 20)];
    db.sleep(withings, "2026-03-28T22:00:00Z", "2026-03-28T23:30:00Z", &stages).await;
    db.sleep(withings, "2026-03-29T12:00:00Z", "2026-03-29T12:30:00Z", &[]).await;

    let modules = [HealthDayModule::Weight, HealthDayModule::Steps];
    let mut some = json(read(&db, "2026-03-29", &modules, true).await);
    let buckets = some["steps"]["buckets"].take();
    assert_eq!(
        some,
        json!({
            "date": "2026-03-29", "timezone": "Europe/Vienna",
            "from": "2026-03-28T23:00:00Z", "to": "2026-03-29T22:00:00Z", "modules": ["weight", "steps"],
            "steps": { "steps": 150, "sampleCount": 2, "buckets": null, "source": source("google_health") },
            "weight": {
                "latest": weight(2 + 2, "2026-03-29T06:00:00Z", 79.9),
                "previous": weight(2 + 1, "2026-03-20T06:00:00Z", 80.2),
                "delta": -0.3,
                "points": [weight(2 + 2, "2026-03-29T06:00:00Z", 79.9)]
            }
        })
    );
    let buckets = buckets.as_array().expect("buckets");
    // The clock moves forward, so the day has 23 hours.
    assert_eq!(buckets.len(), 23 * 4);
    assert_eq!(
        buckets[..2],
        [
            json!({ "startAt": "2026-03-28T23:00:00Z", "endAt": "2026-03-28T23:15:00Z", "value": 100.0, "count": 1 }),
            json!({ "startAt": "2026-03-28T23:15:00Z", "endAt": "2026-03-28T23:30:00Z", "count": 0 })
        ]
    );

    let day = read(&db, "2026-03-29", &[HealthDayModule::HeartRate, HealthDayModule::Sleep], false).await;
    let heart_rate = day.heart_rate.expect("heart rate");
    assert_eq!((heart_rate.count, heart_rate.avg_value), (2, Some(60.62)));
    let bucket = heart_rate.buckets.iter().find(|bucket| bucket.count > 0).expect("bucket");
    assert_eq!((json(bucket.start_at), bucket.value), (json!("2026-03-29T10:00:00Z"), Some(60.625)));
    let sleep = day.sleep.expect("sleep");
    assert_eq!(sleep.total_duration_seconds, (90 + 30) * 60);
    assert_eq!(
        json(sleep.stage_totals),
        json!([{ "stage": "awake", "durationSeconds": 600 }, { "stage": "light", "durationSeconds": 4800 }])
    );
    assert_eq!((sleep.sessions.len(), sleep.timeline.len()), (2, 3));
}

fn weight(id: i64, measured_at: &str, value: f64) -> Value {
    json!({
        "id": id, "measuredAt": measured_at, "metricType": "weight", "value": value, "unit": "kg",
        "source": source("withings")
    })
}

fn workout(title: &str, activity: Option<&str>, times: [&str; 2], set_kind: Option<&str>) -> Value {
    let exercises = set_kind.map(
        |kind| json!([{ "title": "Bench Press", "sets": [{ "type": kind, "weightKg": 60.0, "reps": 8 }] }]),
    );
    json!({
        "type": "workout", "providerRecordId": format!("{title} {activity:?}"), "title": title,
        "activityType": activity, "exercises": exercises.unwrap_or(json!([])),
        "startAt": format!("2026-01-{}:00Z", times[0]), "endAt": format!("2026-01-{}:00Z", times[1])
    })
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_day_merges_copies_of_a_workout_and_flags_what_overlaps(pool: PgPool) {
    let db = Fixture::new(pool).await;
    let hevy = db.source("hevy").await;
    let phone = db.source("health_connect").await;
    let google = db.source("google_health").await;
    let lifting = ["05T10:00", "05T11:00"];
    // Google names the type in the language of the account, which must not count as another title.
    db.record(google, workout("Krafttraining", Some("strength_training"), lifting, None)).await;
    db.record(phone, workout("Push", Some("health-connect:45"), lifting, Some("segment"))).await;
    db.record(hevy, workout("Push", None, lifting, Some("normal"))).await;

    let day = read(&db, "2026-01-05", &[HealthDayModule::Workouts], true).await;
    assert_eq!(
        json(&day.workout_summary),
        json!({ "recordCount": 3, "workoutCount": 1, "durationSeconds": 3600 })
    );
    let workouts = json(&day.workouts);
    assert_eq!(workouts[0]["source"], source("hevy"));
    assert_eq!(workouts[0]["alsoRecordedBy"], json!([source("health_connect"), source("google_health")]));
    assert_eq!(workouts[0].get("possibleDuplicate"), None);

    db.record(google, workout("Walk", Some("walking"), ["05T10:30", "05T10:45"], None)).await;
    let day = read(&db, "2026-01-05", &[HealthDayModule::Workouts], false).await;
    assert_eq!(json(&day.workout_summary), json!({ "recordCount": 4, "workoutCount": 2 }));
    for workout in day.workouts.expect("workouts") {
        assert_eq!(workout.possible_duplicate, Some(true));
        assert!(workout.source.is_none() && workout.also_recorded_by.is_none());
    }

    let conflicting = ["06T10:00", "06T11:00"];
    db.record(google, workout("Laufen", Some("running"), conflicting, None)).await;
    db.record(hevy, workout("Legs", None, conflicting, Some("normal"))).await;
    let day = read(&db, "2026-01-06", &[HealthDayModule::Workouts], true).await;
    assert_eq!(json(&day.workout_summary), json!({ "recordCount": 2, "workoutCount": 2 }));
}
