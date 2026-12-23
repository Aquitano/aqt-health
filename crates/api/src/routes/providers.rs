use std::sync::Arc;

use aqt_core::validation::IssueCode;
use aqt_services::App;
use aqt_services::connections::{Callback, Connected, Disconnected, OAuthStarted};
use aqt_services::provider_reports::{
    AccountList, AccountReport, ProviderDescription, ProviderList, ProviderStatus, ProviderStatusList,
};
use aqt_services::schedules::{ScheduleReport, ScheduleRunReport, ScheduleUpdate};
use aqt_services::sync_jobs::{SyncJobReport, SyncJobRequest, SyncJobStarted};
use axum::Json;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use utoipa::IntoParams;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::error::ApiError;
use crate::extract::{IdempotencyKey, JsonBody, Path};
use crate::openapi::PROVIDERS;

pub fn public() -> OpenApiRouter<Arc<App>> {
    OpenApiRouter::new().routes(routes!(complete_provider_oauth))
}

pub fn readable() -> OpenApiRouter<Arc<App>> {
    OpenApiRouter::new()
        .routes(routes!(list_providers))
        .routes(routes!(list_provider_statuses))
        .routes(routes!(get_provider))
        .routes(routes!(get_provider_status))
        .routes(routes!(list_provider_accounts))
        .routes(routes!(get_provider_account))
        .routes(routes!(get_scheduled_provider_sync))
        .routes(routes!(get_latest_provider_sync_job))
        .routes(routes!(get_provider_sync_job))
}

pub fn owned() -> OpenApiRouter<Arc<App>> {
    OpenApiRouter::new()
        .routes(routes!(update_scheduled_provider_sync))
        .routes(routes!(run_scheduled_provider_sync_now))
        .routes(routes!(disconnect_provider_account))
        .routes(routes!(reconnect_provider_account))
        .routes(routes!(start_provider_oauth))
        .routes(routes!(start_provider_sync_job))
}

#[derive(Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Path)]
struct ProviderPath {
    /// Provider code: google-health, hevy or withings. Hevy uses an API key on the server, so only Google Health
    /// and Withings have OAuth routes.
    #[param(example = "withings")]
    provider_code: String,
}

#[derive(Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Path)]
struct AccountPath {
    /// Provider code.
    #[param(example = "withings")]
    provider_code: String,
    /// Account ID from the provider's account list.
    #[param(example = "withings:123456")]
    provider_instance_id: String,
}

#[derive(Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Path)]
struct SyncJobPath {
    /// Provider code.
    #[param(example = "withings")]
    provider_code: String,
    /// Provider sync job ID returned by startProviderSyncJob.
    job_id: String,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct CallbackQuery {
    /// OAuth authorization code.
    code: Option<String>,
    /// OAuth state value.
    state: Option<String>,
    /// Why the provider refused, when it did.
    error: Option<String>,
}

/// List provider discovery metadata
///
/// Returns provider capabilities, supported data types, and default sync selections for client discovery.
#[utoipa::path(
    get, path = "/api/v2/providers", tag = PROVIDERS,
    responses((status = 200, description = "Every provider", body = ProviderList)),
)]
async fn list_providers(State(app): State<Arc<App>>) -> Json<ProviderList> {
    Json(app.provider_reports.describe_all())
}

/// List provider authentication and account status
///
/// Returns provider configuration, OAuth connection state, accounts, token status, and the next action to take.
#[utoipa::path(
    get, path = "/api/v2/providers/status", tag = PROVIDERS,
    responses((status = 200, description = "The status of every provider", body = ProviderStatusList)),
)]
async fn list_provider_statuses(State(app): State<Arc<App>>) -> Result<Json<ProviderStatusList>, ApiError> {
    Ok(Json(app.provider_reports.status_of_all().await?))
}

/// Get provider discovery metadata
///
/// Returns discovery metadata for one provider code.
#[utoipa::path(
    get, path = "/api/v2/providers/{providerCode}", tag = PROVIDERS,
    params(ProviderPath),
    responses((status = 200, description = "The provider", body = ProviderDescription), (status = 404)),
)]
async fn get_provider(
    State(app): State<Arc<App>>,
    Path(path): Path<ProviderPath>,
) -> Result<Json<ProviderDescription>, ApiError> {
    Ok(Json(app.provider_reports.describe(&path.provider_code)?))
}

/// Get provider authentication and account status
///
/// Returns configuration, connection, account, and token status for one provider code.
#[utoipa::path(
    get, path = "/api/v2/providers/{providerCode}/status", tag = PROVIDERS,
    params(ProviderPath),
    responses((status = 200, description = "The status", body = ProviderStatus), (status = 404)),
)]
async fn get_provider_status(
    State(app): State<Arc<App>>,
    Path(path): Path<ProviderPath>,
) -> Result<Json<ProviderStatus>, ApiError> {
    Ok(Json(app.provider_reports.status(&path.provider_code).await?))
}

/// List provider OAuth accounts
///
/// Returns the lifecycle status of a provider's accounts. Stored tokens are never returned.
#[utoipa::path(
    get, path = "/api/v2/providers/{providerCode}/accounts", tag = PROVIDERS,
    params(ProviderPath),
    responses((status = 200, description = "The accounts", body = AccountList), (status = 404)),
)]
async fn list_provider_accounts(
    State(app): State<Arc<App>>,
    Path(path): Path<ProviderPath>,
) -> Result<Json<AccountList>, ApiError> {
    Ok(Json(app.provider_reports.accounts(&path.provider_code).await?))
}

/// Get provider OAuth account status
///
/// Returns the lifecycle status of one account. Stored tokens are never returned.
#[utoipa::path(
    get, path = "/api/v2/providers/{providerCode}/accounts/{providerInstanceId}", tag = PROVIDERS,
    params(AccountPath),
    responses((status = 200, description = "The account", body = AccountReport), (status = 404)),
)]
async fn get_provider_account(
    State(app): State<Arc<App>>,
    Path(AccountPath { provider_code, provider_instance_id }): Path<AccountPath>,
) -> Result<Json<AccountReport>, ApiError> {
    Ok(Json(app.provider_reports.account(&provider_code, &provider_instance_id).await?))
}

/// Get scheduled provider sync configuration
///
/// Returns the background sync of one account: cadence, lookback window, data types with their checkpoints, and
/// the last success or failure. An account without a stored configuration returns the disabled defaults.
#[utoipa::path(
    get, path = "/api/v2/providers/{providerCode}/accounts/{providerInstanceId}/scheduled-sync", tag = PROVIDERS,
    params(AccountPath),
    responses((status = 200, description = "The schedule", body = ScheduleReport), (status = 404)),
)]
async fn get_scheduled_provider_sync(
    State(app): State<Arc<App>>,
    Path(AccountPath { provider_code, provider_instance_id }): Path<AccountPath>,
) -> Result<Json<ScheduleReport>, ApiError> {
    Ok(Json(app.schedules.find(&provider_code, &provider_instance_id).await?))
}

/// Update scheduled provider sync configuration
///
/// Creates or changes the background sync of one account. Omitted fields keep their current or default values.
/// Enabling the schedule makes its next run due now.
#[utoipa::path(
    put, path = "/api/v2/providers/{providerCode}/accounts/{providerInstanceId}/scheduled-sync", tag = PROVIDERS,
    params(AccountPath),
    request_body = ScheduleUpdate,
    responses((status = 200, description = "The new schedule", body = ScheduleReport), (status = 404)),
)]
async fn update_scheduled_provider_sync(
    State(app): State<Arc<App>>,
    Path(AccountPath { provider_code, provider_instance_id }): Path<AccountPath>,
    JsonBody(update): JsonBody<ScheduleUpdate>,
) -> Result<Json<ScheduleReport>, ApiError> {
    Ok(Json(app.schedules.update(&provider_code, &provider_instance_id, update).await?))
}

/// Run scheduled provider sync immediately
///
/// Runs the configured sync of one account now with its stored data types and checkpoints. Returns 409 when no
/// sync is configured or a run is in progress.
#[utoipa::path(
    post, path = "/api/v2/providers/{providerCode}/accounts/{providerInstanceId}/scheduled-sync/run",
    tag = PROVIDERS,
    params(AccountPath),
    responses(
        (status = 200, description = "What the run did", body = ScheduleRunReport),
        (status = 404), (status = 409), (status = 502),
    ),
)]
async fn run_scheduled_provider_sync_now(
    State(app): State<Arc<App>>,
    Path(AccountPath { provider_code, provider_instance_id }): Path<AccountPath>,
) -> Result<Json<ScheduleRunReport>, ApiError> {
    Ok(Json(app.schedules.run_now(&provider_code, &provider_instance_id).await?))
}

/// Disconnect a provider OAuth account locally
///
/// Deletes the stored tokens and marks the account disconnected. This does not revoke the tokens upstream.
#[utoipa::path(
    post, path = "/api/v2/providers/{providerCode}/accounts/{providerInstanceId}/disconnect", tag = PROVIDERS,
    params(AccountPath),
    responses(
        (status = 200, description = "The account is disconnected", body = Disconnected),
        (status = 404), (status = 409),
    ),
)]
async fn disconnect_provider_account(
    State(app): State<Arc<App>>,
    Path(AccountPath { provider_code, provider_instance_id }): Path<AccountPath>,
) -> Result<Json<Disconnected>, ApiError> {
    Ok(Json(app.connections.disconnect(&provider_code, &provider_instance_id).await?))
}

/// Start provider OAuth reconnect flow
///
/// Starts the OAuth flow again for an existing account.
#[utoipa::path(
    post, path = "/api/v2/providers/{providerCode}/accounts/{providerInstanceId}/reconnect", tag = PROVIDERS,
    params(AccountPath),
    responses(
        (status = 200, description = "Where to grant access", body = OAuthStarted),
        (status = 404), (status = 409),
    ),
)]
async fn reconnect_provider_account(
    State(app): State<Arc<App>>,
    Path(AccountPath { provider_code, provider_instance_id }): Path<AccountPath>,
) -> Result<Json<OAuthStarted>, ApiError> {
    Ok(Json(app.connections.reconnect(&provider_code, &provider_instance_id).await?))
}

/// Start provider OAuth flow
///
/// Creates an OAuth state and returns the authorization URL that connects an account. The state expires at
/// `expiresAt`.
#[utoipa::path(
    get, path = "/api/v2/providers/{providerCode}/oauth/start", tag = PROVIDERS,
    operation_id = "startProviderOAuth",
    params(ProviderPath),
    responses(
        (status = 200, description = "Where to grant access", body = OAuthStarted),
        (status = 404), (status = 409),
    ),
)]
async fn start_provider_oauth(
    State(app): State<Arc<App>>,
    Path(path): Path<ProviderPath>,
) -> Result<Json<OAuthStarted>, ApiError> {
    Ok(Json(app.connections.start(&path.provider_code).await?))
}

/// Complete provider OAuth flow
///
/// Public OAuth redirect target. Exchanges the authorization code for tokens and stores them encrypted. Returns an
/// error when the provider redirects with `error`.
#[utoipa::path(
    get, path = "/api/v2/providers/{providerCode}/oauth/callback", tag = PROVIDERS, security(()),
    operation_id = "completeProviderOAuth",
    params(ProviderPath, CallbackQuery),
    responses(
        (status = 200, description = "The account is connected", body = Connected),
        (status = 400), (status = 404), (status = 409), (status = 502),
    ),
)]
async fn complete_provider_oauth(
    State(app): State<Arc<App>>,
    Path(path): Path<ProviderPath>,
    query: Result<Query<CallbackQuery>, QueryRejection>,
) -> Result<Json<Connected>, ApiError> {
    let Query(CallbackQuery { code, state, error }) = query.map_err(|rejection| {
        ApiError::invalid_field("query", IssueCode::InvalidFormat, rejection.body_text())
    })?;
    let present = |value: Option<String>| value.filter(|value| !value.trim().is_empty());
    let callback = Callback { code: present(code), state: present(state), error: present(error) };
    Ok(Json(app.connections.complete(&path.provider_code, callback).await?))
}

/// Start a background provider sync job
///
/// Creates a sync job that survives restarts, and returns at once. Poll the job for progress and the final
/// summary. Without `from` and `to`, Hevy syncs all workout changes, and Google Health and Withings sync seven
/// days. A range may span 1095 days. Hevy ranges select update and deletion times. Repeating the request with the
/// same Idempotency-Key returns the first job.
#[utoipa::path(
    post, path = "/api/v2/providers/{providerCode}/sync-jobs", tag = PROVIDERS,
    params(ProviderPath, IdempotencyKey),
    request_body = SyncJobRequest,
    responses(
        (status = 202, description = "Sync job accepted", body = SyncJobStarted),
        (status = 404), (status = 409),
    ),
)]
async fn start_provider_sync_job(
    State(app): State<Arc<App>>,
    Path(path): Path<ProviderPath>,
    IdempotencyKey(key): IdempotencyKey,
    JsonBody(request): JsonBody<SyncJobRequest>,
) -> Result<(StatusCode, Json<SyncJobStarted>), ApiError> {
    let started = app.sync_jobs.start(&path.provider_code, request, key.as_deref()).await?;
    Ok((StatusCode::ACCEPTED, Json(started)))
}

/// Get latest provider sync job
///
/// Returns the latest manual sync job of a provider.
#[utoipa::path(
    get, path = "/api/v2/providers/{providerCode}/sync-jobs/latest", tag = PROVIDERS,
    params(ProviderPath),
    responses((status = 200, description = "The job", body = SyncJobReport), (status = 404)),
)]
async fn get_latest_provider_sync_job(
    State(app): State<Arc<App>>,
    Path(path): Path<ProviderPath>,
) -> Result<Json<SyncJobReport>, ApiError> {
    let job = app.sync_jobs.latest(&path.provider_code).await?;
    job.map(Json).ok_or_else(|| ApiError::not_found("Provider sync job not found"))
}

/// Get provider sync job progress
///
/// Returns progress counters, the window being synced, and the summary once the job has ended. `terminal` turns
/// true when the job has its final status. A job of another provider returns 404.
#[utoipa::path(
    get, path = "/api/v2/providers/{providerCode}/sync-jobs/{jobId}", tag = PROVIDERS,
    params(SyncJobPath),
    responses((status = 200, description = "The job", body = SyncJobReport), (status = 404)),
)]
async fn get_provider_sync_job(
    State(app): State<Arc<App>>,
    Path(SyncJobPath { provider_code, job_id }): Path<SyncJobPath>,
) -> Result<Json<SyncJobReport>, ApiError> {
    Ok(Json(app.sync_jobs.find(&provider_code, &job_id).await?))
}
