use serde_json::{Value, json};
use wiremock::{MockServer, ResponseTemplate};

use super::*;
use crate::testing::{answer_in_order, at, client, json, query, records_json, requests, window};

const EPOCH: &str = "1970-01-01T00:00:00Z";
const NOW: &str = "2026-04-20T12:00:00Z";

async fn start(answers: impl IntoIterator<Item = ResponseTemplate>) -> (MockServer, Hevy) {
    let server = MockServer::start().await;
    answer_in_order(&server, answers).await;
    let hevy = Hevy::new(client(), "key-1".to_owned(), server.uri());
    (server, hevy)
}

fn page(page: i32, page_count: i32, events: Value) -> ResponseTemplate {
    let mut body = json!({ "page": page, "page_count": page_count });
    body["events"] = events;
    json(body)
}

fn updated(id: &str, updated_at: &str, weight: Value) -> Value {
    let mut set = json!({ "index": 1, "type": "normal", "reps": 8, "rpe": 8.5 });
    set["weight_kg"] = weight;
    json!({
        "type": "updated",
        "workout": {
            "id": id,
            "title": " ",
            "description": "Felt good",
            "updated_at": updated_at,
            "start_time": "2020-04-18T12:00:00+02:00",
            "end_time": "2020-04-18T11:00:00Z",
            "exercises": [{
                "title": "Bench Press",
                "exercise_template_id": "t1",
                "supersets_id": 3,
                "sets": [set, { "index": 0, "type": "warmup", "weight_kg": null, "reps": 10 }],
            }],
        },
    })
}

#[tokio::test(start_paused = true)]
async fn the_newest_change_of_each_workout_in_the_window_is_kept() {
    let deleted = json!({ "type": "deleted", "id": "w2", "deleted_at": "2026-04-20T10:00:00Z" });
    let after = updated("w1", NOW, json!(70));
    let newest = updated("w1", "2026-04-20T09:00:00Z", json!(65));
    let older = [updated("w2", "2026-04-20T08:00:00Z", json!(60)), updated("w1", EPOCH, json!(55))];
    let first = page(1, 2, json!([after, deleted, newest]));
    let (server, hevy) = start([first, page(2, 2, json!(older)), page(1, 0, json!([]))]).await;
    let fetched = hevy.fetch("", &window(&hevy, "workouts", EPOCH, NOW)).await.unwrap();

    assert_eq!(
        records_json(&fetched),
        json!([
            { "type": "workout_deletion", "providerRecordId": "w2", "deletedAt": "2026-04-20T10:00:00Z" },
            {
                "type": "workout",
                "providerRecordId": "w1",
                "startAt": "2020-04-18T10:00:00Z",
                "endAt": "2020-04-18T11:00:00Z",
                "title": "Workout",
                "notes": "Felt good",
                "exercises": [{
                    "title": "Bench Press",
                    "exerciseTemplateId": "t1",
                    "supersetId": 3,
                    "sets": [
                        { "type": "warmup", "reps": 10 },
                        { "type": "normal", "weightKg": 65.0, "reps": 8, "rpe": 8.5 },
                    ],
                }],
            },
        ]),
    );
    assert_eq!((fetched.pages.len(), fetched.source_records.len()), (2, 2));
    assert_eq!(fetched.changed_at["w2"], at("2026-04-20T10:00:00Z"));

    let later = Window { page_size: Some(50), ..window(&hevy, "workouts", "2026-04-20T09:00:00.500Z", NOW) };
    assert!(hevy.fetch("", &later).await.unwrap().records.is_empty());
    let requests = requests(&server).await;
    assert_eq!(requests[0].url.path(), "/v1/workouts/events");
    assert_eq!(requests[0].headers["api-key"], "key-1");
    let queries: Vec<_> = requests.iter().map(query).collect();
    assert_eq!((&*queries[0]["since"], &*queries[0]["page"], &*queries[0]["pageSize"]), (EPOCH, "1", "10"));
    assert_eq!(queries[1]["page"], "2");
    assert_eq!((&*queries[2]["since"], &*queries[2]["pageSize"]), ("2026-04-20T08:59:59Z", "10"));
}

#[tokio::test(start_paused = true)]
async fn failed_requests_are_repeated_only_when_that_can_help() {
    let status = ResponseTemplate::new;
    let (server, hevy) = start([status(429), status(500), status(502), page(1, 1, json!([]))]).await;
    hevy.fetch("", &window(&hevy, "workouts", EPOCH, NOW)).await.unwrap();
    assert_eq!(requests(&server).await.len(), 4);

    let table = [
        (vec![status(401)], ErrorKind::Permanent, "hevy_key_rejected", true),
        (vec![status(404)], ErrorKind::Permanent, "hevy_upstream_failed", false),
        (vec![status(429); 4], ErrorKind::Retryable, "hevy_rate_limited", true),
        (vec![status(503); 4], ErrorKind::Retryable, "hevy_upstream_failed", false),
    ];
    for (answers, kind, code, has_advice) in table {
        let expected_requests = answers.len();
        let (server, hevy) = start(answers).await;
        let error = hevy.fetch("", &window(&hevy, "workouts", EPOCH, NOW)).await.unwrap_err();
        assert_eq!((error.kind, error.code, error.advice.is_some()), (kind, code, has_advice));
        assert_eq!(requests(&server).await.len(), expected_requests);
    }
}

#[tokio::test(start_paused = true)]
async fn an_unreadable_page_fails_the_sync_instead_of_losing_data() {
    let mut without_sets = updated("w1", "2026-04-20T09:00:00Z", json!(60));
    without_sets["workout"]["exercises"][0]["sets"].take();
    let table = [
        json(json!([])),
        page(2, 2, json!([])),
        page(1, 2, json!([])),
        page(1, 1, json!([{ "type": "renamed" }])),
        page(1, 1, json!([updated("w1", "today", json!(60))])),
        page(1, 1, json!([updated("w1", "2026-04-20T09:00:00Z", json!("heavy"))])),
        page(1, 1, json!([without_sets])),
    ];
    for answer in table {
        let (_server, hevy) = start([answer]).await;
        let error = hevy.fetch("", &window(&hevy, "workouts", EPOCH, NOW)).await.unwrap_err();
        assert_eq!((error.kind, error.code), (ErrorKind::Retryable, "hevy_invalid_response"));
    }
}

#[tokio::test]
async fn a_redirect_does_not_carry_the_key_to_another_host() {
    let other = MockServer::start().await;
    let server = MockServer::start().await;
    answer_in_order(&server, [ResponseTemplate::new(302).insert_header("location", other.uri())]).await;
    let hevy = Hevy::new(http::http_client().unwrap(), "key-1".to_owned(), server.uri());
    let error = hevy.fetch("", &window(&hevy, "workouts", EPOCH, NOW)).await.unwrap_err();
    assert_eq!((error.kind, error.code), (ErrorKind::Permanent, "hevy_upstream_failed"));
    assert!(requests(&other).await.is_empty());
}
