use std::sync::Arc;

use aqt_core::ingestion::{IngestionBatchRequest, InvalidRecords};
use aqt_services::App;
use aqt_services::ingestion::{IngestionReport, ingest};
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use tokio::task::spawn_blocking;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::error::ApiError;
use crate::extract::Body;
use crate::openapi::INGESTION;
use crate::params::{FromQuery, Params, Query};

pub fn owned() -> OpenApiRouter<Arc<App>> {
    OpenApiRouter::new().routes(routes!(ingest_batch))
}

impl FromQuery for InvalidRecords {
    fn read(query: &mut Query<'_>) -> Self {
        let description = "Store the valid records and list the invalid ones in `rejectedRecords` instead of \
                           refusing the whole batch. Problems with the batch itself, such as a duplicated \
                           providerRecordId, still refuse it.";
        match query.flag("skipInvalidRecords", description) {
            true => Self::Skip,
            false => Self::Refuse,
        }
    }
}

/// Ingest a normalized health data batch
///
/// Stores the batch and its source payload in the event log and writes the metric tables. A repeated batch
/// identifier has no second effect: it returns 200 with `duplicateBatch=true`, while a new batch returns 201.
/// A batch needs a provider, a providerInstanceId, an ingestedAt, a sourcePayload and at least one record.
#[utoipa::path(
    post, path = "/api/v2/ingestion/batches", tag = INGESTION,
    params(Params<InvalidRecords>),
    request_body(content = IngestionBatchRequest, example = json!({
        "provider": "withings",
        "providerInstanceId": "withings:123456",
        "batchExternalId": "withings-2026-04-02T00:00:00Z",
        "ingestedAt": "2026-04-02T08:15:30Z",
        "sourcePayload": {"job": "daily-sync"},
        "records": [
            {
                "type": "step_interval", "providerRecordId": "steps-1", "steps": 1200,
                "startAt": "2026-04-02T07:00:00Z", "endAt": "2026-04-02T08:00:00Z",
            },
            {
                "type": "scalar", "providerRecordId": "weight-1", "metricType": "weight",
                "measuredAt": "2026-04-02T06:50:00Z", "value": 78.4, "unit": "kg",
            },
        ],
    })),
    responses(
        (status = 201, description = "Batch stored and processed", body = IngestionReport),
        (status = 200, description = "The batch was stored before", body = IngestionReport),
        (status = 409),
        (status = 413),
    ),
)]
async fn ingest_batch(
    State(app): State<Arc<App>>,
    Params(invalid_records): Params<InvalidRecords>,
    body: Body,
) -> Result<(StatusCode, Json<IngestionReport>), ApiError> {
    // A body near the size limit takes half a second of CPU time, which must not hold up other requests.
    let batch = spawn_blocking(move || {
        let request: IngestionBatchRequest = body.json()?;
        request.validate(invalid_records).map_err(ApiError::from)
    })
    .await
    .expect("neither parsing nor validation panics")?;
    let report = ingest(&app.pool, batch, None, app.clock.now()).await?;
    let status = if report.duplicate_batch { StatusCode::OK } else { StatusCode::CREATED };
    Ok((status, Json(report)))
}
