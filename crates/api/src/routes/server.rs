use std::sync::Arc;

use aqt_services::App;
use aqt_services::keys::{self, IssuedKey, NewKey};
use aqt_storage::keys::Key;
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::Serialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::Items;
use crate::error::ApiError;
use crate::extract::{JsonBody, Path};
use crate::openapi::SERVER;

pub fn public() -> OpenApiRouter<Arc<App>> {
    OpenApiRouter::new().routes(routes!(get_health)).routes(routes!(get_ready))
}

pub fn managed() -> OpenApiRouter<Arc<App>> {
    OpenApiRouter::new().routes(routes!(list_keys, create_key)).routes(routes!(revoke_key))
}

#[derive(Serialize, ToSchema)]
struct Health {
    #[schema(value_type = String, example = "ok")]
    status: &'static str,
    #[schema(value_type = String)]
    version: &'static str,
    time: DateTime<Utc>,
}

/// Whether the server is up
#[utoipa::path(
    get, path = crate::HEALTH_PATH, tag = SERVER, security(()), responses((status = 200, body = Health)),
)]
async fn get_health(State(app): State<Arc<App>>) -> Json<Health> {
    Json(Health { status: "ok", version: env!("CARGO_PKG_VERSION"), time: app.clock.now() })
}

/// Whether the server and its database are ready to answer requests
#[utoipa::path(
    get, path = crate::READY_PATH, tag = SERVER, security(()),
    responses((status = 200, body = Health), (status = 503)),
)]
async fn get_ready(State(app): State<Arc<App>>) -> Result<Json<Health>, ApiError> {
    sqlx::query_scalar::<_, i32>("SELECT 1").fetch_one(&app.pool).await.map_err(ApiError::not_ready)?;
    Ok(Json(Health { status: "ready", version: env!("CARGO_PKG_VERSION"), time: app.clock.now() }))
}

/// Every API key, without the keys themselves
#[utoipa::path(get, path = "/keys", tag = SERVER, responses((status = 200, body = Items<Key>)))]
async fn list_keys(State(app): State<Arc<App>>) -> Result<Json<Items<Key>>, ApiError> {
    Ok(Json(Items { items: keys::list(&app.pool).await? }))
}

/// Create an API key
///
/// Give every client its own, so that one can be revoked without the others.
#[utoipa::path(
    post, path = "/keys", tag = SERVER, request_body = NewKey,
    responses((status = 201, body = IssuedKey), (status = 409)),
)]
async fn create_key(
    State(app): State<Arc<App>>,
    JsonBody(new): JsonBody<NewKey>,
) -> Result<(StatusCode, Json<IssuedKey>), ApiError> {
    Ok((StatusCode::CREATED, Json(keys::issue(&app, new).await?)))
}

/// Revoke an API key
#[utoipa::path(
    delete, path = "/keys/{id}", tag = SERVER, params(("id" = i32, Path)),
    responses((status = 204, description = "Revoked"), (status = 404)),
)]
async fn revoke_key(State(app): State<Arc<App>>, Path(id): Path<i32>) -> Result<StatusCode, ApiError> {
    keys::revoke(&app.pool, id).await?;
    Ok(StatusCode::NO_CONTENT)
}
