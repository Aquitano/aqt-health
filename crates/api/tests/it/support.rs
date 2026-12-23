use std::sync::Arc;

use aqt_api::{ApiSettings, router};
use aqt_core::time::{Clock, parse_instant};
use aqt_services::{App, api_keys};
use aqt_storage::catalog;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

pub const OWNER_KEY: &str = "owner-key";

pub const SETTINGS: ApiSettings = ApiSettings { max_body_bytes: 10_000, public_docs: true };

pub struct Server(Router);

pub struct Answer {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Value,
}

impl Server {
    pub async fn new(pool: PgPool) -> Self {
        Self::with_settings(pool, SETTINGS).await
    }

    pub async fn with_settings(pool: PgPool, settings: ApiSettings) -> Self {
        let clock = Clock::fixed(parse_instant("2026-05-01T12:00:00Z").expect("instant"));
        catalog::sync(&pool).await.expect("catalog");
        api_keys::bootstrap(&pool, "owner", OWNER_KEY, clock.now()).await.expect("owner key");
        let app = Arc::new(App::new(pool, clock, Vec::new()));
        Self(router(app, settings))
    }

    pub async fn send(&self, method: Method, uri: &str, key: Option<&str>, body: Option<Value>) -> Answer {
        let mut request = Request::builder().method(method).uri(uri);
        if let Some(key) = key {
            request = request.header("authorization", format!("Bearer {key}"));
        }
        let body = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
        self.request(request.body(body).expect("a request")).await
    }

    pub async fn request(&self, request: Request<Body>) -> Answer {
        let response = self.0.clone().oneshot(request).await.expect("a response");
        let (parts, body) = response.into_parts();
        let bytes = to_bytes(body, usize::MAX).await.expect("a body");
        let text = || Value::String(String::from_utf8_lossy(&bytes).into_owned());
        let body = serde_json::from_slice(&bytes).unwrap_or_else(|_| text());
        Answer { status: parts.status, headers: parts.headers, body }
    }

    pub async fn get(&self, uri: &str) -> Answer {
        self.send(Method::GET, uri, Some(OWNER_KEY), None).await
    }

    pub async fn post(&self, uri: &str, body: Value) -> Answer {
        self.send(Method::POST, uri, Some(OWNER_KEY), Some(body)).await
    }

    pub async fn ingest(&self, provider: &str, records: Value) -> Answer {
        self.post("/api/v2/ingestion/batches", batch(provider, records)).await
    }

    /// Issues a read-only key.
    pub async fn agent_key(&self, name: &str) -> (Value, String) {
        let issued = self.post("/api/v2/admin/agent-keys", json!({"name": name})).await;
        assert_eq!(issued.status, StatusCode::CREATED, "{}", issued.body);
        let key = issued.body["apiKey"].as_str().expect("a key").to_owned();
        (issued.body["id"].clone(), key)
    }
}

impl Answer {
    pub fn error_code(&self) -> &str {
        self.body["error"]["code"].as_str().unwrap_or_default()
    }
}

pub fn batch(provider: &str, records: Value) -> Value {
    json!({
        "provider": provider, "providerInstanceId": "me", "ingestedAt": "2026-05-01T12:00:00Z",
        "sourcePayload": {}, "records": records,
    })
}
