use std::time::Duration;

use axum::http::{Method, Request, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::support::{OWNER_KEY, Server, batch};

fn steps(id: &str, hour: u32, steps: i32) -> Value {
    json!({
        "type": "step_interval", "providerRecordId": id, "steps": steps,
        "startAt": format!("2026-04-19T{hour:02}:00:00Z"), "endAt": format!("2026-04-19T{:02}:00:00Z", hour + 1),
    })
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn an_ingested_batch_can_be_read_back_page_by_page(pool: PgPool) {
    let server = Server::new(pool).await;
    let records = json!([steps("a", 8, 100), steps("b", 9, 200), steps("c", 10, 300)]);
    let created = server.ingest("google-health", records).await;
    assert_eq!(created.status, StatusCode::CREATED);
    assert_eq!(created.body["metricsCreated"], json!({"step_samples": 3}));
    assert_eq!(created.body["affectedStepSummaryDates"], json!(["2026-04-19"]));

    let first = server.get("/api/v2/steps?limit=2&order=desc&includeSource=true").await.body;
    assert_eq!(first["items"][0]["steps"], 300);
    assert_eq!(first["items"][0]["source"], json!({"provider": "google_health", "providerInstanceId": "me"}));
    let cursor = first["meta"]["nextCursor"].as_str().expect("another page");
    let second = server.get(&format!("/api/v2/steps?limit=2&order=desc&cursor={cursor}")).await.body;
    assert_eq!((&second["items"][0]["steps"], &second["meta"]["nextCursor"]), (&json!(100), &Value::Null));
    let other_order = server.get(&format!("/api/v2/steps?cursor={cursor}")).await;
    assert_eq!(
        (other_order.status, other_order.error_code()),
        (StatusCode::BAD_REQUEST, "validation_failed")
    );

    let detail =
        server.get(&format!("/api/v2/admin/ingestion/batches/{}", created.body["batchId"])).await.body;
    assert_eq!((&detail["recordCount"], &detail["status"]), (&json!(3), &json!("processed")));
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn an_invalid_batch_is_refused_with_every_issue(pool: PgPool) {
    let server = Server::new(pool).await;
    let records = json!([steps("a", 8, 0), {"type": "scalar", "providerRecordId": "b", "metricType": "mood",
                         "measuredAt": "yesterday", "value": 1}]);
    let refused = server.ingest("withings", records.clone()).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    let details = refused.body["error"]["details"].as_array().expect("details");
    let fields: Vec<_> = details.iter().map(|issue| (&issue["field"], &issue["providerRecordId"])).collect();
    assert_eq!(fields.len(), 3, "{details:?}");
    assert_eq!(fields[0], (&json!("records[0].steps"), &json!("a")));

    let with_unknown_key = json!({"provider": "withings", "note": "x"});
    let unknown = server.post("/api/v2/ingestion/batches", with_unknown_key).await;
    assert_eq!(unknown.body["error"]["details"][0]["field"], "body");

    let mut records = records;
    records.as_array_mut().expect("records").push(steps("c", 9, 100));
    let skipping = "/api/v2/ingestion/batches?skipInvalidRecords=true";
    let partial = server.post(skipping, batch("withings", records)).await;
    assert_eq!(partial.status, StatusCode::CREATED);
    assert_eq!(partial.body["rejectedRecords"].as_array().map(Vec::len), Some(2));
    assert_eq!(
        (&partial.body["recordsReceived"], &partial.body["ingestionRecordsStored"]),
        (&json!(3), &json!(1))
    );
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_repeated_idempotency_key_returns_the_first_job(pool: PgPool) {
    let server = Server::new(pool).await;
    let start = async |body: Value| {
        let request = Request::post("/api/v2/admin/replay")
            .header("authorization", format!("Bearer {OWNER_KEY}"))
            .header("idempotency-key", " key ");
        server.request(request.body(body.to_string().into()).expect("a request")).await
    };
    let first = start(json!({})).await;
    assert_eq!(first.status, StatusCode::ACCEPTED);
    assert_eq!(start(json!({})).await.body["jobId"], first.body["jobId"]);
    let other = start(json!({"scope": "derived"})).await;
    assert_eq!((other.status, other.error_code()), (StatusCode::CONFLICT, "idempotency_key_conflict"));
    let latest = server.get("/api/v2/admin/replay/latest").await;
    assert_eq!(latest.body["jobId"], first.body["jobId"]);
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn unusable_parameters_are_refused_together(pool: PgPool) {
    let server = Server::new(pool).await;
    let refused = server.get("/api/v2/steps?latest=true&limit=9999&form=2026-01-01").await;
    let details = refused.body["error"]["details"].as_array().expect("details");
    let issues: Vec<_> = details.iter().map(|issue| (&issue["field"], &issue["code"])).collect();
    assert_eq!(
        issues,
        [
            (&json!("limit"), &json!("out_of_range")),
            (&json!("limit"), &json!("invalid_state")),
            (&json!("form"), &json!("unknown_parameter")),
        ]
    );
    for uri in [
        "/api/v2/steps?from=2026-01-02T00:00:00Z&to=2026-01-01T00:00:00Z",
        "/api/v2/steps/daily?date=today&toDate=2026-01-01",
        "/api/v2/steps/daily?timezone=Mars/Base",
        "/api/v2/metrics/weight/daily",
        "/api/v2/metrics/samples?metricTypes=weight,mood",
        "/api/v2/health/day?date=today&modules=mood",
        "/api/v2/dashboard/summary",
        "/api/v2/admin/ingestion/batches?status=lost",
        "/api/v2/admin/ingestion/batches/0",
    ] {
        let answer = server.get(uri).await;
        assert_eq!(
            (answer.status, answer.error_code()),
            (StatusCode::BAD_REQUEST, "validation_failed"),
            "{uri}"
        );
    }
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_client_can_choose_the_request_id(pool: PgPool) {
    let server = Server::new(pool).await;
    let request =
        Request::builder().method(Method::GET).uri("/api/v2/admin/health").header("x-request-id", "mine");
    let answer = server.request(request.body(String::new().into()).expect("a request")).await;
    assert_eq!((answer.status, &answer.body["status"]), (StatusCode::OK, &json!("ok")));
    assert_eq!(answer.headers["x-request-id"], "mine");
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_client_that_gives_up_does_not_undo_its_batch(pool: PgPool) {
    let server = Server::new(pool).await;
    let mut upload = Box::pin(server.ingest("withings", json!([steps("a", 8, 100)])));
    assert!(futures::poll!(&mut upload).is_pending());
    drop(upload);
    let stored = async {
        while server.get("/api/v2/steps/daily").await.body["items"] == json!([]) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), stored).await.expect("the batch is stored");
}
