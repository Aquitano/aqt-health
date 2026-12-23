use std::sync::Arc;

use aqt_core::pagination::SortOrder;
use aqt_core::status::BatchStatus;
use aqt_core::time::Timestamp;
use aqt_core::validation::IssueCode;
use aqt_queries::batches::{self, Batch, BatchDetail, BatchesCriteria, IncludedPayloads};
use aqt_queries::page::Page;
use aqt_services::App;
use aqt_services::api_keys::{self, AgentKeyList, IssuedAgentKey, NewAgentKey, RevokedAgentKey};
use aqt_services::replay::{ReplayJobReport, ReplayJobStarted, ReplayRequest};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderName, StatusCode, header};
use chrono::{DateTime, Utc};
use serde::Serialize;
use strum::VariantNames;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::error::ApiError;
use crate::extract::{IdempotencyKey, JsonBody, Path, RowId};
use crate::filters::instants;
use crate::openapi::ADMIN;
use crate::params::{FromQuery, Limits, Params, Query};

pub fn public() -> OpenApiRouter<Arc<App>> {
    OpenApiRouter::new().routes(routes!(get_health))
}

pub fn owned() -> OpenApiRouter<Arc<App>> {
    OpenApiRouter::new()
        .routes(routes!(list_ingestion_batches))
        .routes(routes!(get_ingestion_batch))
        .routes(routes!(list_ingestion_failures))
        .routes(routes!(start_replay))
        .routes(routes!(get_latest_replay_job))
        .routes(routes!(get_replay_job))
        .routes(routes!(list_agent_keys, create_agent_key))
        .routes(routes!(revoke_agent_key))
}

#[derive(Serialize, ToSchema)]
pub struct Health {
    #[schema(example = "ok")]
    status: &'static str,
    service: &'static str,
    time: DateTime<Utc>,
}

/// Health check
///
/// Public liveness check for local process and dependency monitoring.
#[utoipa::path(
    get, path = crate::HEALTH_PATH, tag = ADMIN, security(()),
    responses((status = 200, description = "The server is up", body = Health)),
)]
async fn get_health(State(app): State<Arc<App>>) -> Json<Health> {
    let time: Timestamp = app.clock.now();
    Json(Health { status: "ok", service: "aqt-health", time })
}

impl FromQuery for BatchesCriteria {
    fn read(query: &mut Query<'_>) -> Self {
        let status = query.choice("status", "Only batches with this status.", BatchStatus::VARIANTS);
        let status = status.and_then(|status| {
            let known = status.parse().ok();
            if known.is_none() {
                query.refuse("status", IssueCode::UnsupportedValue, "unsupported batch status");
            }
            known
        });
        Self { status, ..FailuresCriteria::read(query).0 }
    }
}

struct FailuresCriteria(BatchesCriteria);

impl FromQuery for FailuresCriteria {
    fn read(query: &mut Query<'_>) -> Self {
        let (from, to) = instants(query);
        let limit = Limits { default: 100, min: 1, max: 1000 };
        Self(BatchesCriteria {
            status: Some(BatchStatus::Failed),
            from,
            to,
            limit: query.integer("limit", "Maximum number of batches.", limit),
            after: query.cursor(SortOrder::Desc),
        })
    }
}

/// List ingestion batches
///
/// Lists batches by the time the server received them, newest first.
#[utoipa::path(
    get, path = "/api/v2/admin/ingestion/batches", tag = ADMIN, params(Params<BatchesCriteria>),
    responses((status = 200, description = "The batches", body = Page<Batch>)),
)]
async fn list_ingestion_batches(
    State(app): State<Arc<App>>,
    Params(criteria): Params<BatchesCriteria>,
) -> Result<Json<Page<Batch>>, ApiError> {
    Ok(Json(batches::list(&app.pool, &criteria).await?))
}

/// List failed ingestion batches
///
/// Lists failed batches by the time the server received them, newest first.
#[utoipa::path(
    get, path = "/api/v2/admin/ingestion/failures", tag = ADMIN, params(Params<FailuresCriteria>),
    responses((status = 200, description = "The failed batches", body = Page<Batch>)),
)]
async fn list_ingestion_failures(
    State(app): State<Arc<App>>,
    Params(FailuresCriteria(criteria)): Params<FailuresCriteria>,
) -> Result<Json<Page<Batch>>, ApiError> {
    Ok(Json(batches::list(&app.pool, &criteria).await?))
}

impl FromQuery for IncludedPayloads {
    fn read(query: &mut Query<'_>) -> Self {
        Self {
            source: query.flag("includeSourcePayload", "Include the payload as the client sent it."),
            normalized: query.flag("includeNormalizedPayload", "Include every record as it was stored."),
        }
    }
}

/// Get ingestion batch detail
///
/// Returns a batch and its stored records for debugging.
#[utoipa::path(
    get, path = "/api/v2/admin/ingestion/batches/{id}", tag = ADMIN,
    params(("id" = i32, Path, description = "Ingestion batch ID", minimum = 1), Params<IncludedPayloads>),
    responses((status = 200, description = "The batch", body = BatchDetail), (status = 404)),
)]
async fn get_ingestion_batch(
    State(app): State<Arc<App>>,
    RowId(id): RowId,
    Params(payloads): Params<IncludedPayloads>,
) -> Result<Json<BatchDetail>, ApiError> {
    let batch = batches::find(&app.pool, id, payloads).await?;
    batch.map(Json).ok_or_else(|| ApiError::not_found("Ingestion batch not found"))
}

/// Replay projections from the raw event log
///
/// Starts a background job that rebuilds metric projections, derived tables or both from stored ingestion
/// records for the requested date range. Without a range it replays all history. Replay is idempotent. With
/// `wipe=true` the affected projection rows are deleted and written again. Without it the job verifies them:
/// its counters show how many writes were missing. Repeating the request with the same Idempotency-Key returns
/// the first job.
#[utoipa::path(
    post, path = "/api/v2/admin/replay", tag = ADMIN,
    params(IdempotencyKey),
    request_body = ReplayRequest,
    responses((status = 202, description = "Replay job accepted", body = ReplayJobStarted), (status = 409)),
)]
async fn start_replay(
    State(app): State<Arc<App>>,
    IdempotencyKey(key): IdempotencyKey,
    JsonBody(request): JsonBody<ReplayRequest>,
) -> Result<(StatusCode, Json<ReplayJobStarted>), ApiError> {
    Ok((StatusCode::ACCEPTED, Json(app.replays.start(request, key.as_deref()).await?)))
}

/// Get latest replay job
///
/// Returns the most recently created replay job.
#[utoipa::path(
    get, path = "/api/v2/admin/replay/latest", tag = ADMIN,
    responses((status = 200, description = "The job", body = ReplayJobReport), (status = 404)),
)]
async fn get_latest_replay_job(State(app): State<Arc<App>>) -> Result<Json<ReplayJobReport>, ApiError> {
    let job = app.replays.latest().await?;
    job.map(Json).ok_or_else(|| ApiError::not_found("Replay job not found"))
}

/// Get replay job progress
///
/// Returns progress counters (records replayed, metrics written, duplicates skipped, mapping failures) and the
/// day being replayed.
#[utoipa::path(
    get, path = "/api/v2/admin/replay/{jobId}", tag = ADMIN,
    params(("jobId" = String, Path, description = "Replay job ID returned by startReplay")),
    responses((status = 200, description = "The job", body = ReplayJobReport), (status = 404)),
)]
async fn get_replay_job(
    State(app): State<Arc<App>>,
    Path(job_id): Path<String>,
) -> Result<Json<ReplayJobReport>, ApiError> {
    Ok(Json(app.replays.find(&job_id).await?))
}

/// List active read-only keys without their secrets
#[utoipa::path(
    get, path = "/api/v2/admin/agent-keys", tag = ADMIN,
    responses((status = 200, description = "The keys", body = AgentKeyList)),
)]
async fn list_agent_keys(State(app): State<Arc<App>>, _: Params<()>) -> Result<Json<AgentKeyList>, ApiError> {
    Ok(Json(api_keys::list_agent_keys(&app.pool).await?))
}

/// Issue a named read-only key for one agent
#[utoipa::path(
    post, path = "/api/v2/admin/agent-keys", tag = ADMIN,
    request_body = NewAgentKey,
    responses(
        (status = 201, description = "The key. It is returned only this once.", body = IssuedAgentKey),
        (status = 409),
    ),
)]
async fn create_agent_key(
    State(app): State<Arc<App>>,
    JsonBody(new): JsonBody<NewAgentKey>,
) -> Result<(StatusCode, [(HeaderName, &'static str); 1], Json<IssuedAgentKey>), ApiError> {
    let issued = api_keys::issue_agent_key(&app.pool, new, app.clock.now()).await?;
    Ok((StatusCode::CREATED, [(header::CACHE_CONTROL, "no-store")], Json(issued)))
}

/// Revoke a read-only key immediately
#[utoipa::path(
    delete, path = "/api/v2/admin/agent-keys/{id}", tag = ADMIN,
    params(("id" = i32, Path, description = "ID from the list of active agent keys", minimum = 1)),
    responses((status = 200, description = "The key no longer works", body = RevokedAgentKey), (status = 404)),
)]
async fn revoke_agent_key(
    State(app): State<Arc<App>>,
    RowId(id): RowId,
) -> Result<Json<RevokedAgentKey>, ApiError> {
    Ok(Json(api_keys::revoke_agent_key(&app.pool, id).await?))
}
