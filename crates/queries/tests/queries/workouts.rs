use aqt_queries::data_points::{self, DataPointsCriteria};
use aqt_queries::exercises;
use aqt_queries::workouts::{self, ExerciseFilter, WorkoutsCriteria};
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::fixture::{Fixture, all_time, everything, json, source};

fn workout(id: &str, start_at: &str, exercises: &Value) -> Value {
    json!({
        "type": "workout", "providerRecordId": id, "startAt": start_at, "endAt": "2026-02-28T12:00:00Z",
        "title": "Push", "notes": "tired", "exercises": exercises, "details": { "calories": 300 }
    })
}

fn exercise(title: &str, template: Option<&str>, sets: &Value) -> Value {
    json!({ "title": title, "exerciseTemplateId": template, "notes": "slow", "sets": sets })
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn workouts_filter_by_one_exercise_and_hide_notes_when_asked(pool: PgPool) {
    let db = Fixture::new(pool).await;
    let hevy = db.source("hevy").await;
    let sets = json!([
        { "type": "normal", "weightKg": 60.5, "reps": 10 },
        { "type": "normal", "weightKg": -20.0, "reps": 5 },
        { "type": "normal", "durationSeconds": 30.0 }
    ]);
    let bench = db
        .record(
            hevy,
            workout("a", "2026-02-28T11:00:00Z", &json!([exercise("Bench Press", Some("T1"), &sets)])),
        )
        .await;
    let other =
        json!([exercise("Bench Press", Some("T2"), &json!([])), exercise("Squat", Some("T1"), &json!([]))]);
    db.record(hevy, workout("b", "2026-02-28T11:30:00Z", &other)).await;

    let exercise = ExerciseFilter { title: Some("bENCH".into()), template_id: Some("T1".into()) };
    let criteria = WorkoutsCriteria { exercise, list: everything() };
    let mut page = workouts::list(&db.pool, &criteria).await.expect("workouts");
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].notes.as_deref(), Some("tired"));
    page.items[0].redact_notes();
    assert_eq!(
        json(&page.items[0]),
        json!({
            "id": bench, "providerRecordId": "a", "startAt": "2026-02-28T11:00:00Z",
            "endAt": "2026-02-28T12:00:00Z", "durationSeconds": 3600, "title": "Push",
            "setCount": 3, "repCount": 15, "volumeKg": 605.0,
            "exercises": [{ "title": "Bench Press", "exerciseTemplateId": "T1", "sets": sets }],
            "source": source("hevy")
        })
    );

    let summaries =
        exercises::summaries(&db.pool, &ExerciseFilter::default(), &all_time()).await.expect("summaries");
    assert_eq!(
        json(summaries),
        json!({ "items": [{
            "title": "Bench Press", "exerciseTemplateId": "T1", "workoutCount": 1, "setCount": 3, "repCount": 15,
            "maxWeightKg": 60.5, "volumeKg": 605.0, "lastAt": "2026-02-28T11:00:00Z", "source": source("hevy")
        }] })
    );
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn progress_compares_sets_of_equal_effort_with_the_session_before(pool: PgPool) {
    let db = Fixture::new(pool).await;
    let hevy = db.source("hevy").await;
    let bench = |sets: &Value| json!([exercise("Bench Press", Some("T1"), sets)]);
    let too_old = json!([{ "type": "normal", "weightKg": 100.0, "reps": 1 }]);
    db.record(hevy, workout("a", "2026-02-01T10:00:00Z", &bench(&too_old))).await;
    let before = json!([
        { "type": "normal", "weightKg": 60.0, "reps": 8, "rpe": 8.0 },
        { "type": "normal", "weightKg": 57.5, "reps": 10 }
    ]);
    db.record(hevy, workout("b", "2026-02-08T10:00:00Z", &bench(&before))).await;
    db.record(hevy, workout("c", "2026-02-09T10:00:00Z", &json!([exercise("Row", None, &json!([]))]))).await;
    let warmup = json!({ "type": "warmup", "weightKg": 20.0, "reps": 10 });
    let assisted = json!({ "type": "normal", "weightKg": -10.0, "reps": 10 });
    let working = json!([
        { "type": "normal", "weightKg": 60.0, "reps": 7, "rpe": 8.0 },
        { "type": "normal", "weightKg": 60.0, "reps": 9, "rpe": 8.0 },
        { "type": "normal", "weightKg": 60.0, "reps": 10 }
    ]);
    let mut sets = vec![warmup.clone(), assisted.clone()];
    sets.extend(working.as_array().expect("array").clone());
    db.record(hevy, workout("d", "2026-02-15T10:00:00Z", &bench(&json!(sets)))).await;

    let exercise = ExerciseFilter { title: Some("bench".into()), template_id: None };
    let report = exercises::progress(&db.pool, &exercise, &all_time(), 2).await.expect("progress");
    assert_eq!(
        json(report),
        json!({
            "items": [{
                "title": "Bench Press", "exerciseTemplateId": "T1", "source": source("hevy"),
                "sessions": [
                    { "startAt": "2026-02-15T10:00:00Z", "workingSets": working, "warmupSets": [warmup],
                      "assistedSets": [assisted], "workingVolumeKg": 1560.0 },
                    { "startAt": "2026-02-08T10:00:00Z", "workingSets": before, "warmupSets": [],
                      "assistedSets": [], "workingVolumeKg": 1055.0 }
                ],
                "comparisons": [{
                    "startAt": "2026-02-15T10:00:00Z", "previousStartAt": "2026-02-08T10:00:00Z",
                    "changes": [
                        { "type": "normal", "rpe": 8.0, "effortRecorded": true, "weightKg": 60.0, "reps": 9,
                          "repDelta": 1 },
                        { "type": "normal", "effortRecorded": false, "weightKg": 60.0, "reps": 10,
                          "weightDeltaKg": 2.5 }
                    ]
                }]
            }],
            "workoutsConsidered": 2,
            "hasMoreWorkouts": true
        })
    );
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn data_points_return_what_the_client_sent(pool: PgPool) {
    let db = Fixture::new(pool).await;
    let phone = db.source("health_connect").await;
    for (id, data_type, start_at) in [
        ("a", "steps", "2026-01-01T00:00:00Z"),
        ("b", "steps", "2026-01-02T00:00:00Z"),
        ("c", "hydration", "2026-01-03T00:00:00Z"),
    ] {
        let data = json!({ "count": 0, "nested": { "z": 1, "a": [1.5, null] } });
        let record = json!({
            "type": "data_point", "providerRecordId": id, "dataType": data_type, "startAt": start_at, "data": data
        });
        db.record(phone, record).await;
    }
    let criteria = DataPointsCriteria { data_type: "hydration".into(), list: everything() };
    let page = data_points::list(&db.pool, &criteria).await.expect("data points");
    assert_eq!(
        json(page.items),
        json!([{
            "id": 3, "providerRecordId": "c", "dataType": "hydration", "startAt": "2026-01-03T00:00:00Z",
            "data": { "count": 0, "nested": { "z": 1, "a": [1.5, null] } }, "source": source("health_connect")
        }])
    );
    assert_eq!(
        json(data_points::catalog(&db.pool).await.expect("catalog")),
        json!({ "items": [
            { "dataType": "hydration", "source": source("health_connect"), "count": 1,
              "firstAt": "2026-01-03T00:00:00Z", "lastAt": "2026-01-03T00:00:00Z" },
            { "dataType": "steps", "source": source("health_connect"), "count": 2,
              "firstAt": "2026-01-01T00:00:00Z", "lastAt": "2026-01-02T00:00:00Z" }
        ] })
    );
}
