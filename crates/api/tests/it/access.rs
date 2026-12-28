use axum::http::{Method, StatusCode, header};
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::support::{OWNER_KEY, SETTINGS, start, start_with};

/// Every documented operation, as method, example path and operation.
fn operations() -> Vec<(Method, String, Value)> {
    let document = serde_json::to_value(aqt_api::document()).unwrap();
    let mut operations = Vec::new();
    for (path, methods) in document["paths"].as_object().unwrap() {
        let path = path.replace("{date}", "2026-01-01").replace("{metric}", "weight");
        let path =
            path.split('/').map(|part| if part.starts_with('{') { "1" } else { part }).collect::<Vec<_>>();
        for (method, operation) in methods.as_object().unwrap() {
            operations.push((method.to_uppercase().parse().unwrap(), path.join("/"), operation.clone()));
        }
    }
    operations
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn every_role_reaches_its_own_endpoints_only(pool: PgPool) {
    let server = start(pool).await;
    let (reader, ingest) = (server.key("reader").await, server.key("ingest").await);
    let (mut public, mut readable, mut sendable) = (Vec::new(), Vec::new(), Vec::new());
    for (method, path, operation) in operations() {
        let name = format!("{method} {path}");
        if operation["security"] == json!([{}]) {
            public.push(name);
            continue;
        }
        let anonymous = server.send(method.clone(), &path, None, None).await;
        assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED, "{name}");
        let is_let_in = async |key: &str| {
            server.send(method.clone(), &path, Some(key), None).await.status != StatusCode::FORBIDDEN
        };
        assert!(is_let_in(OWNER_KEY).await, "{name}");
        if is_let_in(&reader).await {
            assert_eq!(method, Method::GET, "{name}");
            readable.push(path.clone());
        }
        if is_let_in(&ingest).await {
            sendable.push(name);
        }
    }
    assert_eq!(public, ["GET /connections/1/callback", "GET /health"]);
    assert_eq!(sendable, ["POST /records"]);
    let private = ["/batches", "/documents", "/keys", "/syncs"];
    assert!(!readable.iter().any(|path| private.iter().any(|start| path.starts_with(start))), "{readable:?}");
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_reader_sees_workouts_without_notes(pool: PgPool) {
    let server = start(pool).await;
    let reader = server.key("reader").await;
    let workout = json!([{"key": "w", "facts": [{
        "type": "workout", "start": "2026-04-19T10:00:00Z", "end": "2026-04-19T11:00:00Z", "data": {
            "title": "Push", "notes": "private workout", "details": {"route": "private place"},
            "exercises": [{"title": "Bench press", "notes": "private exercise",
                           "sets": [{"type": "normal", "weightKg": 80, "reps": 5}]}],
        },
    }]}]);
    server.push("hevy", &workout).await;
    let id = server.get("/workouts").await["items"][0]["id"].as_str().unwrap().to_owned();
    for path in [format!("/workouts/{id}"), "/days/2026-04-19".to_owned()] {
        let owner = server.get(&path).await.to_string();
        let reader = server.send(Method::GET, &path, Some(&reader), None).await.body.to_string();
        assert_eq!(owner.matches("private").count(), 3, "{owner}");
        assert!(!reader.contains("private") && reader.contains(r#""reps":5"#), "{reader}");
    }
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_revoked_key_stops_working_and_the_configured_one_cannot_be_revoked(pool: PgPool) {
    let server = start(pool).await;
    let reader = server.key("reader").await;
    let keys = server.get("/keys").await;
    let names: Vec<_> = keys["items"].as_array().unwrap().iter().map(|key| &key["name"]).collect();
    assert_eq!(names, ["configured", "reader"]);
    let revoke = async |key: &Value| {
        server.send(Method::DELETE, &format!("/keys/{}", key["id"]), Some(OWNER_KEY), None).await.status
    };
    assert_eq!(revoke(&keys["items"][0]).await, StatusCode::NOT_FOUND);
    assert_eq!(revoke(&keys["items"][1]).await, StatusCode::NO_CONTENT);
    let refused = server.send(Method::GET, "/days", Some(&reader), None).await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn errors_have_one_shape_and_name_the_request(pool: PgPool) {
    let server = start(pool).await;
    let refused = server.send(Method::GET, "/days", Some("wrong"), None).await;
    assert_eq!(refused.headers[header::WWW_AUTHENTICATE], "Bearer");
    let request_id = refused.headers["x-request-id"].to_str().unwrap();
    let error =
        json!({"code": "unauthorized", "message": "Missing or invalid API key", "requestId": request_id});
    assert_eq!(refused.body, json!({"error": error}));

    for (method, path, status, code) in [
        (Method::GET, "/nothing", StatusCode::NOT_FOUND, "not_found"),
        (Method::GET, "/metrics/mood", StatusCode::NOT_FOUND, "not_found"),
        (Method::PUT, "/days", StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed"),
        (Method::GET, "/days?form=2026-01-01", StatusCode::BAD_REQUEST, "invalid_request"),
        (Method::GET, "/days?first=2026-06-01", StatusCode::BAD_REQUEST, "invalid_request"),
        (Method::GET, "/days?timezone=Mars", StatusCode::BAD_REQUEST, "invalid_request"),
        (Method::POST, "/connections/fitbit", StatusCode::NOT_FOUND, "not_found"),
        (Method::POST, "/records", StatusCode::BAD_REQUEST, "invalid_request"),
    ] {
        let answer = server.send(method, path, Some(OWNER_KEY), None).await;
        assert_eq!((answer.status, answer.body["error"]["code"].as_str()), (status, Some(code)), "{path}");
        assert_eq!(answer.headers[header::CONTENT_TYPE], "application/json");
    }
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_browser_gets_an_html_error_for_a_malformed_oauth_callback(pool: PgPool) {
    let server = start(pool).await;
    let answer = server
        .send_with_accept(
            Method::GET,
            "/connections/google/callback?code=one&code=two",
            None,
            None,
            Some("text/html"),
        )
        .await;

    assert_eq!(answer.status, StatusCode::BAD_REQUEST);
    assert_eq!(answer.headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(answer.headers[header::CONTENT_TYPE], "text/html; charset=utf-8");
    assert!(answer.body.as_str().unwrap().contains("Connection failed"));
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_production_server_shows_its_document_to_clients_only(pool: PgPool) {
    let private = aqt_api::ApiSettings { public_docs: false, ..SETTINGS };
    let production = start_with(pool.clone(), private).await;
    let anonymous =
        async |server: &crate::support::Server, path| server.send(Method::GET, path, None, None).await.status;
    assert_eq!(anonymous(&production, "/openapi").await, StatusCode::UNAUTHORIZED);
    assert_eq!(anonymous(&production, "/docs").await, StatusCode::NOT_FOUND);
    assert_eq!(production.get("/openapi").await["openapi"], "3.1.0");
    let local = start(pool).await;
    assert_eq!(anonymous(&local, "/openapi").await, StatusCode::OK);
}
