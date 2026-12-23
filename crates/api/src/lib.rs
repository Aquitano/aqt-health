//! The HTTP API: routes, authentication, request validation and the OpenAPI document.

use std::sync::{Arc, LazyLock};

use aqt_services::App;
use axum::extract::DefaultBodyLimit;
use axum::http::header;
use axum::middleware::from_fn_with_state;
use axum::response::Html;
use axum::{Router, routing};
use bytes::Bytes;
use utoipa::openapi::OpenApi;
use utoipa_axum::router::OpenApiRouter;

use crate::error::ApiError;
use crate::routes::{admin, health, ingestion, metrics, providers, records, workouts};

mod auth;
mod context;
mod error;
mod extract;
mod filters;
mod openapi;
mod params;
mod routes;

/// Answers without a key.
pub const HEALTH_PATH: &str = "/api/v2/admin/health";

#[derive(Debug, Clone, Copy)]
pub struct ApiSettings {
    /// The largest ingestion batch in bytes.
    pub max_body_bytes: usize,
    /// Serve the OpenAPI document without a key, and Swagger UI with it.
    pub public_docs: bool,
}

static DOCUMENT: LazyLock<Bytes> =
    LazyLock::new(|| document().to_json().expect("the OpenAPI document always serializes").into());

/// Builds the server's router.
pub fn router(app: Arc<App>, settings: ApiSettings) -> Router {
    let (public, readable, owned) = endpoints(settings.max_body_bytes);
    let mut public = Router::from(public);
    let mut readable = Router::from(readable);
    let document = routing::get(async || ([(header::CONTENT_TYPE, "application/json")], DOCUMENT.clone()));
    if settings.public_docs {
        let page = routing::get(async || Html(include_str!("swagger.html")));
        public = public.route("/openapi", document).route("/swagger", page);
    } else {
        readable = readable.route("/openapi", document);
    }
    public
        .merge(readable.route_layer(from_fn_with_state(Arc::clone(&app), auth::require_key)))
        .merge(Router::from(owned).route_layer(from_fn_with_state(Arc::clone(&app), auth::require_owner)))
        .fallback(async || ApiError::not_found("Resource not found"))
        .method_not_allowed_fallback(async || ApiError::method_not_allowed())
        .layer(from_fn_with_state(Arc::clone(&app), context::track))
        .with_state(app)
}

/// Describes every endpoint.
pub fn document() -> OpenApi {
    let (public, readable, owned) = endpoints(0);
    let mut document = openapi::base();
    for endpoints in [
        openapi::with_errors(public, &[500]),
        openapi::with_errors(readable, &[400, 401, 500]),
        openapi::with_errors(owned, &[400, 401, 403, 500]),
    ] {
        document.merge(endpoints.into_openapi());
    }
    openapi::complete(&mut document);
    document
}

type Endpoints = OpenApiRouter<Arc<App>>;

/// The endpoints by who may use them: anyone, every key, and only owner keys.
fn endpoints(max_body_bytes: usize) -> (Endpoints, Endpoints, Endpoints) {
    let public = admin::public().merge(providers::public());
    let readable = providers::readable()
        .merge(health::readable())
        .merge(metrics::readable())
        .merge(records::readable())
        .merge(workouts::readable());
    let owned = admin::owned()
        .merge(ingestion::owned().layer(DefaultBodyLimit::max(max_body_bytes)))
        .merge(providers::owned())
        .merge(records::owned());
    (public, readable, owned)
}
