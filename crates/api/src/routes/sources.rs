use std::sync::Arc;

use aqt_core::validation::IssueCode;
use aqt_providers::{Access, Provider};
use aqt_queries::sources::{self, SourceReport};
use aqt_queries::syncs::{self, Sync};
use aqt_services::App;
use aqt_services::sources::{Callback, Connected, ConnectionStarted, SourceUpdate};
use aqt_services::syncs::SyncRequest;
use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use url::form_urlencoded;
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

#[derive(Debug, Deserialize, IntoParams)]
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
    responses((status = 200, body = Connected), (status = 400), (status = 404), (status = 409), (status = 502)),
)]
async fn finish_connection(
    State(app): State<Arc<App>>,
    Path(provider): Path<String>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let wants_html = accepts_html(&headers);
    let CallbackQuery { code, state, error } = match callback_query(raw_query.as_deref()) {
        Ok(callback) => callback,
        Err(error) if wants_html => {
            let status = error.status();
            error.log();
            return Ok(connection_page(status, false));
        }
        Err(error) => return Err(error),
    };
    match app.sources.complete(&provider, Callback { code, state, error }).await {
        Ok(_connected) if wants_html => Ok(connection_page(StatusCode::OK, true)),
        Ok(connected) => Ok(Json(connected).into_response()),
        Err(error) if wants_html => {
            let error: ApiError = error.into();
            let status = error.status();
            error.log();
            Ok(connection_page(status, false))
        }
        Err(error) => Err(error.into()),
    }
}

fn callback_query(raw_query: Option<&str>) -> Result<CallbackQuery, ApiError> {
    let mut callback = CallbackQuery { code: None, state: None, error: None };
    for (name, value) in form_urlencoded::parse(raw_query.unwrap_or_default().as_bytes()) {
        let target = match name.as_ref() {
            "code" => &mut callback.code,
            "state" => &mut callback.state,
            "error" => &mut callback.error,
            _ => continue,
        };
        if target.is_some() {
            return Err(ApiError::invalid_field(
                name.as_ref(),
                IssueCode::InvalidFormat,
                "must be provided at most once",
            ));
        }
        *target = Some(value.into_owned());
    }
    Ok(callback)
}

fn accepts_html(headers: &HeaderMap) -> bool {
    headers.get(header::ACCEPT).and_then(|value| value.to_str().ok()).is_some_and(|accept| {
        accept.split(',').any(|entry| {
            let mut parts = entry.split(';');
            let media_type = parts.next().unwrap_or_default().trim();
            if !media_type.eq_ignore_ascii_case("text/html") {
                return false;
            }
            !parts.any(|parameter| {
                let Some((name, value)) = parameter.trim().split_once('=') else { return false };
                name.trim().eq_ignore_ascii_case("q")
                    && value.trim().parse::<f32>().ok().is_some_and(|quality| quality <= 0.0)
            })
        })
    })
}

fn connection_page(status: StatusCode, connected: bool) -> Response {
    let body = if connected {
        "<!doctype html><meta charset=\"utf-8\"><title>Connected</title><h1>Connected</h1><p>You can close this tab and return to aqt-health.</p>"
    } else {
        "<!doctype html><meta charset=\"utf-8\"><title>Connection failed</title><h1>Connection failed</h1><p>Return to aqt-health and try connecting again.</p>"
    };
    (
        status,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            (header::CONTENT_SECURITY_POLICY, "default-src 'none'; style-src 'unsafe-inline'"),
        ],
        body,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use axum::http::{HeaderMap, HeaderValue};

    use super::{accepts_html, callback_query};

    #[test]
    fn accepts_only_a_positive_text_html_media_type() {
        let accepts = |value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert("accept", HeaderValue::from_str(value).unwrap());
            accepts_html(&headers)
        };

        assert!(accepts("application/json, text/html"));
        assert!(accepts("TEXT/HTML; q=0.5"));
        assert!(!accepts("text/html; q=0"));
        assert!(!accepts("text/html; Q=0.0"));
        assert!(!accepts("text/htmlish"));
    }

    #[test]
    fn callback_query_rejects_duplicate_values() {
        let error = callback_query(Some("code=one&code=two")).unwrap_err();
        assert_eq!(error.status(), axum::http::StatusCode::BAD_REQUEST);
    }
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
