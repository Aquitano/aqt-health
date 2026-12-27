//! The HTTP API: routes, authentication and the OpenAPI document.

use std::sync::{Arc, LazyLock};

use aqt_services::App;
use aqt_storage::keys::Role;
use axum::extract::DefaultBodyLimit;
use axum::http::header;
use axum::middleware::from_fn_with_state;
use axum::response::Html;
use axum::{Router, routing};
use bytes::Bytes;
use utoipa::openapi::OpenApi;
use utoipa_axum::router::OpenApiRouter;

use crate::error::ApiError;
use crate::routes::{read, records, server, sources};

mod auth;
mod context;
mod error;
mod extract;
mod openapi;
mod routes;

/// Answers without a key.
pub const HEALTH_PATH: &str = "/health";

/// A database-backed readiness check without a key.
pub const READY_PATH: &str = "/ready";

#[derive(Debug, Clone, Copy)]
pub struct ApiSettings {
    /// The largest push in bytes.
    pub max_body_bytes: usize,
    /// Serve the OpenAPI document without a key, and a page to try it with.
    pub public_docs: bool,
}

static DOCUMENT: LazyLock<Bytes> =
    LazyLock::new(|| document().to_json().expect("the OpenAPI document always serializes").into());

/// Endpoints and the roles that may use them. Without any, they need no key.
struct Group {
    endpoints: OpenApiRouter<Arc<App>>,
    roles: &'static [Role],
}

fn groups() -> [Group; 4] {
    [
        Group { endpoints: server::public().merge(sources::public()), roles: &[] },
        Group {
            endpoints: read::endpoints().merge(sources::readable()),
            roles: &[Role::Reader, Role::Owner],
        },
        Group { endpoints: records::sent(), roles: &[Role::Ingest, Role::Owner] },
        Group {
            endpoints: records::stored().merge(sources::managed()).merge(server::managed()),
            roles: &[Role::Owner],
        },
    ]
}

/// Builds the server's router.
pub fn router(app: Arc<App>, settings: ApiSettings) -> Router {
    let document = routing::get(async || ([(header::CONTENT_TYPE, "application/json")], DOCUMENT.clone()));
    let mut router = Router::new();
    let mut documented = Router::new().route("/openapi", document);
    if settings.public_docs {
        let page = routing::get(async || Html(include_str!("swagger.html")));
        documented = documented.route("/docs", page);
    } else {
        let any: &[Role] = &[Role::Reader, Role::Ingest, Role::Owner];
        documented = documented.route_layer(from_fn_with_state((Arc::clone(&app), any), auth::require));
    }
    for Group { endpoints, roles } in groups() {
        let mut endpoints = Router::from(endpoints);
        if !roles.is_empty() {
            endpoints = endpoints.route_layer(from_fn_with_state((Arc::clone(&app), roles), auth::require));
        }
        router = router.merge(endpoints);
    }
    router
        .merge(documented)
        .fallback(async || ApiError::not_found("There is nothing at this path"))
        .method_not_allowed_fallback(async || ApiError::method_not_allowed())
        .layer(DefaultBodyLimit::max(settings.max_body_bytes))
        .layer(from_fn_with_state(Arc::clone(&app), context::track))
        .with_state(app)
}

/// Describes every endpoint.
pub fn document() -> OpenApi {
    let mut document = openapi::base();
    for Group { endpoints, roles } in groups() {
        let errors: &[u16] = if roles.is_empty() { &[500] } else { &[400, 401, 403, 500] };
        document.merge(openapi::with_errors(endpoints, errors).into_openapi());
    }
    openapi::complete(&mut document);
    document
}
