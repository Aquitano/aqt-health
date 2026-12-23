use serde_json::{Value, json};
use sqlx::PgPool;

use crate::support::{Server, start};

fn interval(metric: &str, start: &str, end: &str, value: f64) -> Value {
    json!({"type": "interval", "metric": metric, "start": start, "end": end, "value": value})
}

fn daily(metric: &str, date: &str, value: f64) -> Value {
    json!({"type": "daily", "metric": metric, "date": date, "value": value})
}

fn sample(metric: &str, at: &str, value: f64) -> Value {
    json!({"type": "sample", "metric": metric, "at": at, "value": value})
}

async fn push(server: &Server, source: &str, key: &str, facts: &[Value]) {
    server.push(source, &json!([{"key": key, "facts": facts}])).await;
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn the_best_source_counts_for_a_day_and_its_own_total_before_the_parts(pool: PgPool) {
    let server = start(pool).await;
    push(
        &server,
        "google_health",
        "a",
        &[
            // Vienna is two hours ahead, so this walk is on the 20th there.
            interval("steps", "2026-04-19T22:30:00Z", "2026-04-19T22:40:00Z", 700.0),
            interval("steps", "2026-04-20T10:00:00Z", "2026-04-20T10:10:00Z", 1_000.0),
            interval("distance", "2026-04-20T10:00:00Z", "2026-04-20T10:10:00Z", 750.0),
            daily("distance", "2026-04-20", 1_300.0),
        ],
    )
    .await;
    push(
        &server,
        "phone",
        "a",
        &[
            // The watch counted at the same time, and later it was off.
            interval("steps", "2026-04-20T10:05:00Z", "2026-04-20T10:15:00Z", 800.0),
            interval("steps", "2026-04-20T15:00:00Z", "2026-04-20T15:10:00Z", 400.0),
        ],
    )
    .await;
    push(
        &server,
        "withings",
        "a",
        &[daily("steps", "2026-04-20", 9_999.0), daily("steps", "2026-04-21", 5.0)],
    )
    .await;

    let days = server.get("/days?first=2026-04-19&last=2026-04-21").await;
    let metrics: Vec<_> =
        days["items"].as_array().unwrap().iter().map(|day| day["metrics"].clone()).collect();
    assert_eq!(metrics, [json!({}), json!({"steps": 2_100.0, "distance": 1_300.0}), json!({"steps": 5.0})]);
    let utc = server.get("/metrics/steps?first=2026-04-19&last=2026-04-20&timezone=UTC").await;
    let points: Vec<_> = utc["points"].as_array().unwrap().iter().map(|day| day["value"].clone()).collect();
    assert_eq!(points, [700.0, 1_400.0]);
    let week = server.get("/metrics/steps?first=2026-04-20&last=2026-04-26&resolution=week").await;
    assert_eq!(week["points"][0]["date"], "2026-04-20");
    assert_eq!((&week["points"][0]["value"], &week["points"][0]["days"]), (&json!(2_105.0), &json!(2)));
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_measurement_is_averaged_with_its_extremes(pool: PgPool) {
    let server = start(pool).await;
    push(
        &server,
        "google_health",
        "a",
        &[
            sample("heart_rate", "2026-04-20T10:00:00Z", 60.0),
            sample("heart_rate", "2026-04-20T10:10:00Z", 80.0),
            sample("heart_rate", "2026-04-20T11:00:00Z", 100.0),
        ],
    )
    .await;
    let hours = server.get("/metrics/heart_rate?first=2026-04-20&last=2026-04-20&resolution=hour").await;
    assert_eq!(
        hours["points"],
        json!([
            {"at": "2026-04-20T10:00:00Z", "value": 70.0, "min": 60.0, "max": 80.0},
            {"at": "2026-04-20T11:00:00Z", "value": 100.0, "min": 100.0, "max": 100.0},
        ])
    );
    let values = server.get("/metrics/heart_rate/values?first=2026-04-20&last=2026-04-20&limit=2").await;
    assert_eq!((values["items"].as_array().unwrap().len(), &values["next"]), (2, &json!(2)));
    let metrics = server.get("/metrics").await;
    let known =
        metrics["items"].as_array().unwrap().iter().find(|metric| metric["code"] == "heart_rate").unwrap();
    assert_eq!(known["stored"][0]["lastAt"], "2026-04-20T11:00:00Z");
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_night_joins_its_stages_and_summary_and_belongs_to_the_best_source(pool: PgPool) {
    let server = start(pool).await;
    let sleep = |start: &str, end: &str, data: Value| json!({"type": "sleep", "start": start, "end": end, "data": data});
    let night = |start: &str| {
        json!({"stages": [
            {"stage": "light", "start": start, "end": "2026-04-20T01:00:00Z"},
            {"stage": "awake", "start": "2026-04-20T01:00:00Z", "end": "2026-04-20T01:30:00Z"},
            {"stage": "deep", "start": "2026-04-20T01:30:00Z", "end": "2026-04-20T05:00:00Z"},
        ]})
    };
    let start = "2026-04-19T22:00:00Z";
    push(&server, "withings", "stages", &[sleep(start, "2026-04-20T05:00:00Z", night(start))]).await;
    let summary = json!({"summary": {"asleepSeconds": 23_000, "score": 81}});
    push(&server, "withings", "summary", &[sleep(start, "2026-04-20T05:05:00Z", summary)]).await;
    let watch = "2026-04-19T21:50:00Z";
    push(
        &server,
        "google_health",
        "a",
        &[
            sleep(watch, "2026-04-20T05:10:00Z", json!({"summary": {"asleepSeconds": 1}})),
            sleep(
                "2026-04-20T13:00:00Z",
                "2026-04-20T13:30:00Z",
                json!({"summary": {"asleepSeconds": 1_500}}),
            ),
        ],
    )
    .await;

    let sessions = server.get("/sleep?first=2026-04-20&last=2026-04-20").await;
    let sessions = sessions["items"].as_array().unwrap();
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions[0]["source"]["provider"], "withings");
    assert_eq!(sessions[0]["alsoFrom"][0]["provider"], "google_health");
    assert_eq!(
        sessions[0]["summary"],
        json!({"inBedSeconds": 25_200, "asleepSeconds": 23_000, "lightSeconds": 10_800, "deepSeconds": 12_600,
               "remSeconds": 0, "awakeSeconds": 1_800, "score": 81})
    );
    assert_eq!((&sessions[0]["isMain"], &sessions[1]["isMain"]), (&json!(true), &json!(false)));
    let days = server.get("/days?first=2026-04-20&last=2026-04-20").await;
    assert_eq!(days["items"][0]["sleep"]["asleepSeconds"], 23_000);
}

fn workout(start: &str, end: &str, data: &Value) -> Value {
    json!({"type": "workout", "start": start, "end": end, "data": data})
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_logged_workout_takes_over_what_a_watch_measured(pool: PgPool) {
    let server = start(pool).await;
    let sets = json!({"title": "Push", "exercises": [{"title": "Bench press", "sets": []}]});
    push(&server, "hevy", "w", &[workout("2026-04-20T17:00:00Z", "2026-04-20T18:00:00Z", &sets)]).await;
    let watch = json!({"title": "Strength training", "activity": "strength_training", "energyKcal": 310.0});
    push(
        &server,
        "google_health",
        "w",
        &[
            workout("2026-04-20T17:05:00Z", "2026-04-20T18:02:00Z", &watch),
            sample("heart_rate", "2026-04-20T17:30:00Z", 120.0),
            sample("heart_rate", "2026-04-20T19:00:00Z", 60.0),
        ],
    )
    .await;
    let in_bed = json!({"type": "sample", "metric": "heart_rate", "context": "sleep", "at": "2026-04-20T17:10:00Z", "value": 56});
    push(&server, "withings", "bed", &[in_bed]).await;
    let list = server.get("/workouts").await;
    let workouts = list["items"].as_array().unwrap();
    assert_eq!(workouts.len(), 1);
    assert_eq!((&workouts[0]["title"], &workouts[0]["energyKcal"]), (&json!("Push"), &json!(310.0)));
    let other = workouts[0]["alsoFrom"][0]["id"].as_str().unwrap();
    let detail = server.get(&format!("/workouts/{other}")).await;
    assert_eq!(detail["id"], workouts[0]["id"]);
    assert_eq!(detail["heartRate"], json!({"average": 120.0, "min": 120.0, "max": 120.0}));
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_workout_has_the_heart_rate_of_one_source(pool: PgPool) {
    let server = start(pool).await;
    for (source, bpm) in [("chest_strap", 150.0), ("ring", 90.0)] {
        push(&server, source, "p", &[sample("heart_rate", "2026-04-20T17:30:00Z", bpm)]).await;
    }
    push(
        &server,
        "ring",
        "w",
        &[workout("2026-04-20T17:00:00Z", "2026-04-20T18:00:00Z", &json!({"title": "Run"}))],
    )
    .await;
    let list = server.get("/workouts").await;
    let detail = server.get(&format!("/workouts/{}", list["items"][0]["id"].as_str().unwrap())).await;
    assert_eq!(detail["heartRate"], json!({"average": 150.0, "min": 150.0, "max": 150.0}));
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn an_exercise_has_its_best_sets_without_warm_ups(pool: PgPool) {
    let server = start(pool).await;
    let bench = |sets: Value| json!({"title": "Push", "exercises": [{"title": "Bench press", "templateId": "B1", "sets": sets}]});
    let set = |kind: &str, weight: f64, reps: i32| json!({"type": kind, "weightKg": weight, "reps": reps});
    let first = json!([set("warmup", 120.0, 1), set("normal", 90.0, 8), set("normal", 60.0, 20)]);
    let second = json!([set("normal", 100.0, 3)]);
    push(&server, "hevy", "1", &[workout("2026-04-20T17:00:00Z", "2026-04-20T18:00:00Z", &bench(first))])
        .await;
    push(&server, "hevy", "2", &[workout("2026-04-22T17:00:00Z", "2026-04-22T18:00:00Z", &bench(second))])
        .await;

    let exercise = server.get("/exercises/B1").await;
    assert_eq!(
        (&exercise["workouts"], &exercise["sets"], &exercise["reps"]),
        (&json!(2), &json!(3), &json!(31))
    );
    assert_eq!(exercise["volumeKg"], 90.0 * 8.0 + 60.0 * 20.0 + 300.0);
    assert_eq!(
        (&exercise["heaviest"]["weightKg"], &exercise["heaviest"]["at"]),
        (&json!(100.0), &json!("2026-04-22T17:00:00Z"))
    );
    assert_eq!(
        (&exercise["strongest"]["weightKg"], &exercise["strongest"]["estimatedMaxKg"]),
        (&json!(90.0), &json!(114.0))
    );
    let sessions: Vec<_> = exercise["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|session| session["sets"].as_array().unwrap().len())
        .collect();
    assert_eq!(sessions, [1, 3]);
    assert_eq!(server.get("/exercises").await["items"][0]["key"], "B1");
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn the_brief_compares_with_the_days_before(pool: PgPool) {
    let server = start(pool).await;
    push(
        &server,
        "google_health",
        "a",
        &[
            daily("resting_heart_rate", "2026-04-28", 50.0),
            daily("resting_heart_rate", "2026-04-30", 54.0),
            daily("resting_heart_rate", "2026-05-01", 58.0),
            daily("steps", "2026-04-29", 4_000.0),
            daily("steps", "2026-04-30", 9_000.0),
            daily("nightly_hrv_rmssd", "2026-04-20", 60.0),
        ],
    )
    .await;
    let brief = server.get("/brief").await;
    assert_eq!(brief["date"], "2026-05-01");
    let source = brief["recovery"][0]["source"].clone();
    // The variability is too old to say anything about today.
    assert_eq!(
        brief["recovery"],
        json!([{"metric": "resting_heart_rate", "unit": "bpm", "date": "2026-05-01", "value": 58.0, "usual": 52.0,
                "usualFrom": 2, "source": source}])
    );
    assert_eq!(
        (&brief["activity"][0]["value"], &brief["activity"][0]["usual"]),
        (&json!(9_000.0), &json!(4_000.0))
    );
}
