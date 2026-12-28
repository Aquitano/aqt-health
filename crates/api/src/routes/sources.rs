use std::sync::Arc;

use aqt_providers::{Access, Provider};
use aqt_queries::sources::{self, SourceReport};
use aqt_queries::syncs::{self, Sync};
use aqt_services::App;
use aqt_services::sources::{Callback, Connected, ConnectionStarted, SourceUpdate};
use aqt_services::syncs::SyncRequest;
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::{Items, page};
use crate::error::ApiError;
use crate::extract::{JsonBody, Path, Query};
use crate::openapi::SOURCES;

pub fn public() -> OpenApiRouter<Arc<App>> {
    OpenApiRouter::new().routes(routes!(finish_connection))
}

pub fn readable() -> OpenApiRouter<Arc<App>> {
    OpenApiRouter::new().routes(routes!(list_sources)).routes(routes!(list_providers))
}

pub fn managed() -> OpenApiRouter<Arc<App>> {
    OpenApiRouter::new()
        .routes(routes!(update_source, disconnect_source))
        .routes(routes!(start_connection))
        .routes(routes!(list_syncs, start_sync))
        .routes(routes!(get_sync))
}

/// Every source with the state of its streams
#[utoipa::path(get, path = "/sources", tag = SOURCES, responses((status = 200, body = Items<SourceReport>)))]
async fn list_sources(State(app): State<Arc<App>>) -> Result<Json<Items<SourceReport>>, ApiError> {
    Ok(Json(Items { items: sources::reports(&app.pool).await? }))
}

/// A service the server can fetch from.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct ProviderReport {
    #[schema(value_type = String)]
    code: &'static str,
    #[schema(value_type = String)]
    name: &'static str,
    /// Whether the server has the settings it needs.
    is_configured: bool,
    /// Whether an account is connected with `POST /connections/{provider}`. Others use a key from the settings.
    needs_connection: bool,
    #[schema(value_type = Vec<String>)]
    streams: Vec<&'static str>,
}

impl ProviderReport {
    fn new(provider: &dyn Provider) -> Self {
        let access = provider.access();
        Self {
            code: provider.code(),
            name: provider.name(),
            is_configured: access.is_configured(),
            needs_connection: matches!(access, Access::OAuth(_)),
            streams: provider.streams().iter().map(|stream| stream.code).collect(),
        }
    }
}

/// The services the server can fetch from
#[utoipa::path(get, path = "/providers", tag = SOURCES, responses((status = 200, body = Items<ProviderReport>)))]
async fn list_providers(State(app): State<Arc<App>>) -> Json<Items<ProviderReport>> {
    Json(Items { items: app.providers.iter().map(|provider| ProviderReport::new(&**provider)).collect() })
}

/// Change how a source syncs
#[utoipa::path(
    patch, path = "/sources/{id}", tag = SOURCES, params(("id" = i16, Path)), request_body = SourceUpdate,
    responses((status = 204, description = "Changed"), (status = 404)),
)]
async fn update_source(
    State(app): State<Arc<App>>,
    Path(id): Path<i16>,
    JsonBody(update): JsonBody<SourceUpdate>,
) -> Result<StatusCode, ApiError> {
    app.sources.configure(id, update).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Disconnect an account
///
/// Forgets its tokens. Its health data stays.
#[utoipa::path(
    delete, path = "/sources/{id}", tag = SOURCES, params(("id" = i16, Path)),
    responses((status = 204, description = "Disconnected"), (status = 404), (status = 409)),
)]
async fn disconnect_source(State(app): State<Arc<App>>, Path(id): Path<i16>) -> Result<StatusCode, ApiError> {
    app.sources.disconnect(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Start connecting an account, new or again
#[utoipa::path(
    post, path = "/connections/{provider}", tag = SOURCES, params(("provider" = String, Path)),
    responses((status = 201, body = ConnectionStarted), (status = 404), (status = 409)),
)]
async fn start_connection(
    State(app): State<Arc<App>>,
    Path(provider): Path<String>,
) -> Result<(StatusCode, Json<ConnectionStarted>), ApiError> {
    Ok((StatusCode::CREATED, Json(app.sources.connect(&provider).await?)))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

/// Where a provider sends the user back to
#[utoipa::path(
    get, path = "/connections/{provider}/callback", tag = SOURCES, security(()),
    params(("provider" = String, Path), CallbackQuery),
    responses(
        (status = 200, content((Connected = "application/json"), (String = "text/html"))),
        (status = 400, body = String, content_type = "text/html"),
        (status = 404, body = String, content_type = "text/html"),
        (status = 409, body = String, content_type = "text/html"),
        (status = 500, body = String, content_type = "text/html"),
        (status = 502, body = String, content_type = "text/html"),
    ),
)]
async fn finish_connection(
    State(app): State<Arc<App>>,
    Path(provider): Path<String>,
    query: Result<Query<CallbackQuery>, ApiError>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let result = match query {
        Ok(Query(CallbackQuery { code, state, error })) => {
            app.sources.complete(&provider, Callback { code, state, error }).await.map_err(ApiError::from)
        }
        Err(error) => Err(error),
    };
    let accept = headers.get(header::ACCEPT).and_then(|accept| accept.to_str().ok()).unwrap_or_default();
    if !accept.contains("text/html") {
        return Ok(Json(result?).into_response());
    }
    let (status, title, advice) = match result {
        Ok(_) => (StatusCode::OK, "Connected", "You can close this tab and return to aqt-health."),
        Err(error) => {
            error.log();
            (error.status(), "Connection failed", "Return to aqt-health and try connecting again.")
        }
    };
    let body = format!(
        "<!doctype html><meta charset=\"utf-8\"><title>{title}</title><h1>{title}</h1><p>{advice}</p>"
    );
    let headers =
        [(header::CACHE_CONTROL, "no-store"), (header::CONTENT_SECURITY_POLICY, "default-src 'none'")];
    Ok((status, headers, Html(body)).into_response())
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct SyncsQuery {
    #[param(minimum = 1, maximum = 1000, default = 100)]
    limit: Option<i64>,
}

/// Syncs, newest first
#[utoipa::path(
    get, path = "/syncs", tag = SOURCES, params(SyncsQuery), responses((status = 200, body = Items<Sync>)),
)]
async fn list_syncs(
    State(app): State<Arc<App>>,
    Query(query): Query<SyncsQuery>,
) -> Result<Json<Items<Sync>>, ApiError> {
    let (limit, _) = page(query.limit, None, 1000)?;
    Ok(Json(Items { items: syncs::list(&app.pool, None, limit).await? }))
}

/// Sync now
///
/// Starts one sync per source and returns at once. `GET /syncs/{id}` tells how it goes.
#[utoipa::path(
    post, path = "/syncs", tag = SOURCES, request_body = SyncRequest,
    responses((status = 202, body = Items<Sync>), (status = 404), (status = 409)),
)]
async fn start_sync(
    State(app): State<Arc<App>>,
    JsonBody(request): JsonBody<SyncRequest>,
) -> Result<(StatusCode, Json<Items<Sync>>), ApiError> {
    let ids = app.syncs.request(request).await?;
    let items = syncs::list(&app.pool, Some(&ids), ids.len() as i64).await?;
    Ok((StatusCode::ACCEPTED, Json(Items { items })))
}

/// One sync
#[utoipa::path(
    get, path = "/syncs/{id}", tag = SOURCES, params(("id" = i32, Path)),
    responses((status = 200, body = Sync), (status = 404)),
)]
async fn get_sync(State(app): State<Arc<App>>, Path(id): Path<i32>) -> Result<Json<Sync>, ApiError> {
    let sync = syncs::list(&app.pool, Some(&[id]), 1).await?.pop();
    sync.map(Json).ok_or_else(|| ApiError::not_found("There is no such sync"))
}
