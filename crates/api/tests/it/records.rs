use axum::http::{Method, StatusCode};
use serde_json::json;
use sqlx::PgPool;

use crate::support::{OWNER_KEY, SETTINGS, start};

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_push_reports_what_it_changed_and_what_it_left_out(pool: PgPool) {
    let server = start(pool).await;
    let body = json!({"source": "phone", "records": [
        {"key": "a", "facts": [{"type": "sample", "metric": "weight", "at": "2026-04-30T07:00:00Z", "value": 80.1}]},
        {"key": "b", "facts": [{"type": "sample", "metric": "mood", "at": "2026-04-30T07:00:00Z", "value": 3}]},
    ]});
    let answer = server.send(Method::POST, "/records", Some(OWNER_KEY), Some(body)).await;
    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!((&answer.body["added"], &answer.body["removed"]), (&json!(1), &json!(0)));
    assert_eq!(answer.body["rejected"][0]["key"], "b");
    assert!(answer.body["rejected"][0]["reason"].as_str().unwrap().contains("there is no metric 'mood'"));
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_document_leads_to_the_batch_it_came_with(pool: PgPool) {
    let server = start(pool).await;
    let meal = json!([{"key": "m", "facts": [{"type": "document", "kind": "meal", "start": "2026-04-30T12:00:00Z",
                       "data": {"food": "rice"}}]}]);
    server.push("phone", &meal).await;
    let page = server.get("/documents?kind=meal&limit=1").await;
    assert_eq!((&page["items"][0]["data"], &page["next"]), (&json!({"food": "rice"}), &json!(null)));
    let batch = server.get(&format!("/batches/{}", page["items"][0]["batchId"])).await;
    assert_eq!(batch["records"], meal);
    assert_eq!(server.get("/documents/kinds").await["items"][0]["count"], 1);
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_body_over_the_limit_is_refused(pool: PgPool) {
    let server = start(pool).await;
    let large = json!({"source": "x".repeat(SETTINGS.max_body_bytes), "records": []});
    let refused = server.send(Method::POST, "/records", Some(OWNER_KEY), Some(large)).await;
    assert_eq!(refused.status, StatusCode::PAYLOAD_TOO_LARGE);
}
