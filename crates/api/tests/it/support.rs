use std::sync::Arc;

use aqt_api::{ApiSettings, router};
use aqt_core::time::{Clock, Zone, parse_instant};
use aqt_services::{App, Settings, keys};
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

/// A server without providers, so that records can be pushed as if they came from any of them.
pub async fn start(pool: PgPool) -> Server {
    start_with(pool, SETTINGS).await
}

pub async fn start_with(pool: PgPool, settings: ApiSettings) -> Server {
    let clock = Clock::fixed(parse_instant("2026-05-01T12:00:00Z").unwrap());
    let zone = Zone::parse("Europe/Vienna").unwrap();
    let services = Settings { zone, encryption_key: String::new(), heartbeat_url: None };
    let app = Arc::new(App::new(pool, clock, reqwest::Client::new(), Vec::new(), services));
    keys::configure(&app, OWNER_KEY).await.unwrap();
    Server(router(app, settings))
}

impl Server {
    pub async fn send(&self, method: Method, uri: &str, key: Option<&str>, body: Option<Value>) -> Answer {
        self.send_with_accept(method, uri, key, body, None).await
    }

    pub async fn send_with_accept(
        &self,
        method: Method,
        uri: &str,
        key: Option<&str>,
        body: Option<Value>,
        accept: Option<&str>,
    ) -> Answer {
        let mut request = Request::builder().method(method).uri(uri);
        if let Some(key) = key {
            request = request.header("authorization", format!("Bearer {key}"));
        }
        if let Some(accept) = accept {
            request = request.header("accept", accept);
        }
        let body = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
        let response = self.0.clone().oneshot(request.body(body).unwrap()).await.unwrap();
        let (parts, body) = response.into_parts();
        let bytes = to_bytes(body, usize::MAX).await.unwrap();
        let text = || Value::String(String::from_utf8_lossy(&bytes).into_owned());
        let body = serde_json::from_slice(&bytes).unwrap_or_else(|_| text());
        Answer { status: parts.status, headers: parts.headers, body }
    }

    /// Reads with the owner key.
    pub async fn get(&self, uri: &str) -> Value {
        let answer = self.send(Method::GET, uri, Some(OWNER_KEY), None).await;
        assert_eq!(answer.status, StatusCode::OK, "{uri}: {}", answer.body);
        answer.body
    }

    /// Sends records as the owner, all of which must be taken in.
    pub async fn push(&self, source: &str, records: &Value) {
        let body = json!({"source": source, "records": records});
        let answer = self.send(Method::POST, "/records", Some(OWNER_KEY), Some(body)).await;
        assert_eq!(
            (answer.status, &answer.body["rejected"]),
            (StatusCode::OK, &json!([])),
            "{}",
            answer.body
        );
    }

    pub async fn key(&self, role: &str) -> String {
        let body = json!({"name": role, "role": role});
        let issued = self.send(Method::POST, "/keys", Some(OWNER_KEY), Some(body)).await;
        assert_eq!(issued.status, StatusCode::CREATED, "{}", issued.body);
        issued.body["key"].as_str().unwrap().to_owned()
    }
}
