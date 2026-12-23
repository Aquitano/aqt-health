use std::net::SocketAddr;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, LazyLock};
use std::time::Instant;

use aqt_services::App;
use aqt_storage::clients::ApiClient;
use axum::body::Body;
use axum::extract::{ConnectInfo, MatchedPath, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use futures::FutureExt;
use opentelemetry::metrics::Histogram;
use opentelemetry::{KeyValue, global};
use tracing::{Instrument, info, info_span};
use uuid::Uuid;

use crate::HEALTH_PATH;
use crate::error::ApiError;

const REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");

/// Named and bucketed after OpenTelemetry's conventions for HTTP servers.
static DURATION: LazyLock<Histogram<f64>> = LazyLock::new(|| {
    global::meter("aqt-health")
        .f64_histogram("http.server.request.duration")
        .with_unit("s")
        .with_boundaries(vec![
            0.005, 0.01, 0.025, 0.05, 0.075, 0.1, 0.25, 0.5, 0.75, 1.0, 2.5, 5.0, 7.5, 10.0,
        ])
        .build()
});

/// Gives a request its ID, renders its error, logs how it ended, and keeps the process up while it runs.
///
/// Docker and systemd poll the health check, so it counts as work neither while it runs nor afterwards.
pub async fn track(State(app): State<Arc<App>>, request: Request, next: Next) -> Response {
    let started = Instant::now();
    let is_work = request.uri().path() != HEALTH_PATH;
    let request_id = request_id(request.headers());
    let method = request.method().clone();
    let route = request.extensions().get::<MatchedPath>().cloned();
    let span = info_span!(
        "request",
        request_id = text(&request_id),
        method = %request.method(),
        path = request.uri().path(),
        client_ip = client_ip(&request),
        user_agent = request.headers().get(header::USER_AGENT).map(text),
    );
    let workload = app.workload.clone();
    let answer = async move {
        let outcome = AssertUnwindSafe(next.run(request)).catch_unwind().await;
        let mut response = outcome.unwrap_or_else(|_| ApiError::internal().into_response());
        if let Some(error) = response.extensions_mut().remove::<Arc<ApiError>>() {
            error.log();
            *response.body_mut() = Body::from(error.render(text(&request_id)));
            let json = HeaderValue::from_static("application/json");
            response.headers_mut().insert(header::CONTENT_TYPE, json);
        }
        log_completion(&response, started);
        measure(&method, route.as_ref(), response.status(), started);
        if is_work && response.status().as_u16() < 400 {
            app.workload.touch();
        }
        response.headers_mut().insert(REQUEST_ID, request_id);
        response
    }
    .instrument(span);
    // A client that gives up must not undo a long import. When it tries again, the batch is there.
    if is_work { workload.run_to_completion(answer).await } else { answer.await }
}

fn request_id(headers: &HeaderMap) -> HeaderValue {
    let sent = headers.get(REQUEST_ID).filter(|id| !text(id).trim().is_empty());
    sent.cloned().unwrap_or_else(|| {
        HeaderValue::try_from(Uuid::new_v4().to_string()).expect("a UUID is a valid header value")
    })
}

fn text(value: &HeaderValue) -> &str {
    value.to_str().unwrap_or_default()
}

fn client_ip(request: &Request) -> Option<String> {
    let ConnectInfo(address) = request.extensions().get::<ConnectInfo<SocketAddr>>()?;
    Some(address.ip().to_string())
}

fn measure(method: &Method, route: Option<&MatchedPath>, status: StatusCode, started: Instant) {
    let mut attributes = vec![
        KeyValue::new("http.request.method", method.to_string()),
        KeyValue::new("http.response.status_code", i64::from(status.as_u16())),
    ];
    attributes.extend(route.map(|route| KeyValue::new("http.route", route.as_str().to_owned())));
    DURATION.record(started.elapsed().as_secs_f64(), &attributes);
}

fn log_completion(response: &Response, started: Instant) {
    let client = response.extensions().get::<ApiClient>();
    info!(
        status = response.status().as_u16(),
        duration_ms = started.elapsed().as_millis() as u64,
        client_id = client.map(|client| match client.read_only {
            true => format!("agent:{}", client.id),
            false => client.id.to_string(),
        }),
        client_name = client.map(|client| &*client.name),
        "request_completed"
    );
}
