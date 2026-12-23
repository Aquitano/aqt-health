use axum::http::{Method, StatusCode, header};
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::support::{OWNER_KEY, SETTINGS, Server, batch};

/// Every documented operation, as method, example path and operation.
fn operations() -> Vec<(Method, String, Value)> {
    let document = serde_json::to_value(aqt_api::document()).expect("a document");
    let mut operations = Vec::new();
    for (path, methods) in document["paths"].as_object().expect("paths") {
        let path = path.replace("{providerCode}", "withings").replace("{metricType}", "weight");
        let path =
            path.split('/').map(|part| if part.starts_with('{') { "1" } else { part }).collect::<Vec<_>>();
        for (method, operation) in methods.as_object().expect("methods") {
            let method = method.to_uppercase().parse().expect("a method");
            operations.push((method, path.join("/"), operation.clone()));
        }
    }
    operations
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn every_endpoint_enforces_the_access_it_documents(pool: PgPool) {
    let server = Server::new(pool).await;
    let (_, agent) = server.agent_key("agent").await;
    let mut public = Vec::new();
    for (method, path, operation) in operations() {
        if operation["security"] == json!([{}]) {
            public.push(path);
            continue;
        }
        let anonymous = server.send(method.clone(), &path, None, None).await;
        assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED, "{method} {path}");
        let is_owned = operation["responses"].get("403").is_some();
        let refused = server.send(method.clone(), &path, Some(&agent), None).await;
        assert_eq!(refused.status == StatusCode::FORBIDDEN, is_owned, "{method} {path}: {}", refused.body);
        assert!(method == Method::GET || is_owned, "{method} {path} is not a read");
    }
    assert_eq!(public.len(), 2, "{public:?}");
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn errors_have_one_shape_and_name_the_request(pool: PgPool) {
    let server = Server::new(pool).await;
    let refused = server.send(Method::GET, "/api/v2/steps", Some("wrong"), None).await;
    assert_eq!(refused.headers[header::WWW_AUTHENTICATE], "Bearer");
    let request_id = refused.headers["x-request-id"].to_str().expect("an ID");
    let error =
        json!({"code": "unauthorized", "message": "Missing or invalid API key", "requestId": request_id});
    assert_eq!(refused.body, json!({"error": error}));

    for (method, path, status, code) in [
        (Method::GET, "/api/v2/nothing", StatusCode::NOT_FOUND, "not_found"),
        (Method::GET, "/api/v2/metrics/mood", StatusCode::NOT_FOUND, "not_found"),
        (Method::PUT, "/api/v2/steps", StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed"),
        (Method::GET, "/api/v2/providers/fitbit/status", StatusCode::NOT_FOUND, "not_found"),
    ] {
        let answer = server.send(method, path, Some(OWNER_KEY), None).await;
        assert_eq!((answer.status, answer.error_code()), (status, code), "{path}");
        assert_eq!(answer.headers[header::CONTENT_TYPE], "application/json");
    }
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn revoking_an_agent_key_leaves_the_others(pool: PgPool) {
    let server = Server::new(pool).await;
    let ((first, first_key), (_, second_key)) =
        (server.agent_key("first").await, server.agent_key("second").await);
    let taken = server.post("/api/v2/admin/agent-keys", json!({"name": "first"})).await;
    assert_eq!((taken.status, taken.error_code()), (StatusCode::CONFLICT, "agent_key_exists"));

    let path = format!("/api/v2/admin/agent-keys/{first}");
    let revoked = server.send(Method::DELETE, &path, Some(OWNER_KEY), None).await;
    assert_eq!(revoked.body, json!({"revokedId": first}));
    let status = async |key: &str| server.send(Method::GET, "/api/v2/steps", Some(key), None).await.status;
    assert_eq!(
        (status(&first_key).await, status(&second_key).await),
        (StatusCode::UNAUTHORIZED, StatusCode::OK)
    );
    let keys = server.get("/api/v2/admin/agent-keys").await;
    assert_eq!(keys.body["items"].as_array().map(Vec::len), Some(1));
    assert!(!keys.body.to_string().contains(&second_key));
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn agents_see_workouts_without_notes_and_details(pool: PgPool) {
    let server = Server::new(pool).await;
    let (_, agent) = server.agent_key("agent").await;
    let workout = json!({
        "type": "workout", "providerRecordId": "w", "title": "Push", "notes": "private workout",
        "startAt": "2026-04-19T10:00:00Z", "endAt": "2026-04-19T11:00:00Z", "details": {"gps": "private place"},
        "exercises": [{"title": "Bench press", "notes": "private exercise",
                       "sets": [{"type": "normal", "weightKg": 80, "reps": 5}]}],
    });
    assert_eq!(server.ingest("hevy", json!([workout])).await.status, StatusCode::CREATED);
    for path in ["/api/v2/workouts", "/api/v2/health/day?date=2026-04-19&modules=workouts"] {
        let owner = server.get(path).await.body.to_string();
        let agent = server.send(Method::GET, path, Some(&agent), None).await.body.to_string();
        assert_eq!(owner.matches("private").count(), 3, "{owner}");
        assert!(!agent.contains("private") && agent.contains(r#""reps":5"#), "{agent}");
    }
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_production_server_shows_its_document_to_clients_only(pool: PgPool) {
    let private = aqt_api::ApiSettings { public_docs: false, ..SETTINGS };
    let production = Server::with_settings(pool.clone(), private).await;
    let anonymous = async |server: &Server, path| server.send(Method::GET, path, None, None).await.status;
    assert_eq!(anonymous(&production, "/openapi").await, StatusCode::UNAUTHORIZED);
    assert_eq!(anonymous(&production, "/swagger").await, StatusCode::NOT_FOUND);
    let (_, agent) = production.agent_key("agent").await;
    let document = production.send(Method::GET, "/openapi", Some(&agent), None).await;
    assert_eq!(document.body["openapi"], "3.1.0");

    let local = Server::new(pool).await;
    assert_eq!(anonymous(&local, "/openapi").await, StatusCode::OK);
    assert_eq!(anonymous(&local, "/swagger").await, StatusCode::OK);
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_body_over_the_limit_is_refused(pool: PgPool) {
    let server = Server::new(pool).await;
    let mut large = batch("withings", json!([]));
    large["sourcePayload"] = "x".repeat(SETTINGS.max_body_bytes).into();
    let refused = server.post("/api/v2/ingestion/batches", large).await;
    assert_eq!((refused.status, refused.error_code()), (StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large"));
}
