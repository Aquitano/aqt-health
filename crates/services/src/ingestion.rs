//! Stores batches in the event log and projects their records.

use aqt_core::idempotency::request_hash;
use aqt_core::ingestion::{IngestionBatch, MetricCounts, RejectedRecord, Snapshot};
use aqt_core::provider::HEALTH_CONNECT;
use aqt_core::status::BatchStatus;
use aqt_core::time::Timestamp;
use aqt_storage::batches::{self, ExistingBatch};
use aqt_storage::projections::{self, Projectable, Projected, Source};
use aqt_storage::rebuilds::PendingRebuild;
use aqt_storage::sources;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use sqlx::{Connection, PgConnection, PgPool};
use tracing::{error, info, warn};
use utoipa::ToSchema;

use crate::{Error, rebuilds};

/// What storing a batch did.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct IngestionReport {
    pub batch_id: i32,
    pub status: BatchStatus,
    /// The batch was stored before and nothing changed.
    pub duplicate_batch: bool,
    pub records_received: usize,
    pub ingestion_records_stored: usize,
    /// Created rows, keyed by table or scalar metric type.
    #[schema(value_type = std::collections::BTreeMap<String, usize>)]
    pub metrics_created: MetricCounts,
    pub metrics_skipped: MetricsSkipped,
    pub affected_step_summary_dates: Vec<NaiveDate>,
    /// Records left out of the batch because `skipInvalidRecords` was set.
    pub rejected_records: Vec<RejectedRecord>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, ToSchema)]
pub struct MetricsSkipped {
    pub duplicates: usize,
}

/// Stores a batch, projects its records and rebuilds the step days it touched.
///
/// `snapshot` identifies the content of a sync window. Nothing is stored twice for an external ID that was
/// already processed, or for an export import with the content of the latest one.
pub async fn ingest(
    pool: &PgPool,
    mut batch: IngestionBatch,
    snapshot: Option<Snapshot>,
    now: Timestamp,
) -> Result<IngestionReport, Error> {
    info!(
        provider = %batch.provider,
        provider_instance_id = batch.provider_instance_id,
        records = batch.records.len(),
        has_external_id = batch.batch_external_id.is_some(),
        "ingestion_batch_received"
    );
    if !batch.rejected.is_empty() {
        warn!(
            provider_instance_id = batch.provider_instance_id,
            fields = ?batch.rejected.iter().flat_map(|record| &record.details).map(|issue| &issue.field).collect::<Vec<_>>(),
            provider_record_ids = ?batch.rejected.iter().map(|record| &record.provider_record_id).collect::<Vec<_>>(),
            "ingestion_records_rejected"
        );
    }

    let import = export_snapshot(&batch);
    let mut tx = pool.begin().await?;
    let source_id = sources::resolve(&mut tx, &batch.provider, &batch.provider_instance_id, now).await?;
    if let Some(batch_id) = claim_external_id(&mut tx, source_id, &batch, import.as_ref(), now).await? {
        tx.commit().await?;
        info!(batch_id, "ingestion_batch_duplicate");
        return Ok(IngestionReport {
            batch_id,
            status: BatchStatus::Processed,
            duplicate_batch: true,
            records_received: batch.records_received(),
            ingestion_records_stored: 0,
            metrics_created: MetricCounts::default(),
            metrics_skipped: MetricsSkipped::default(),
            affected_step_summary_dates: Vec::new(),
            rejected_records: batch.rejected,
        });
    }

    let snapshot = snapshot.or(import);
    let batch_id = insert(&mut tx, source_id, &batch, snapshot.as_ref(), now).await?;
    let record_ids =
        batches::insert_records(&mut *tx, batch_id, &batch.records, snapshot.as_ref(), now).await?;
    let records_received = batch.records_received();
    let records: Vec<Projectable> = std::iter::zip(record_ids, std::mem::take(&mut batch.records))
        .map(|(ingestion_record_id, new)| Projectable { ingestion_record_id, record: new.record })
        .collect();
    let source = Source { provider: &batch.provider, instance_id: source_id };
    let projected = match project(&mut tx, source, &records, now).await {
        Ok(projected) => projected,
        Err(cause) => {
            batches::mark_failed(&mut *tx, batch_id, &cause.to_string(), now).await?;
            tx.commit().await?;
            error!(batch_id, error = %cause, "ingestion_batch_failed");
            return Err(cause.into());
        }
    };
    batches::mark_processed(&mut *tx, batch_id, now).await?;
    let pending = aqt_storage::rebuilds::enqueue(&mut *tx, source_id, &projected.step_dates, now).await?;
    tx.commit().await?;

    rebuild_steps(pool, batch_id, &pending, now).await?;
    let report = IngestionReport {
        batch_id,
        status: BatchStatus::Processed,
        duplicate_batch: false,
        records_received,
        ingestion_records_stored: records.len(),
        metrics_created: projected.created,
        metrics_skipped: MetricsSkipped { duplicates: projected.duplicates },
        affected_step_summary_dates: projected.step_dates.into_iter().collect(),
        rejected_records: batch.rejected,
    };
    info!(
        batch_id,
        records_stored = report.ingestion_records_stored,
        metrics_created = ?report.metrics_created,
        duplicates = report.metrics_skipped.duplicates,
        "ingestion_batch_processed"
    );
    Ok(report)
}

/// The processed batch that already covers this one. Otherwise the external ID is free to use afterwards.
async fn claim_external_id(
    db: &mut PgConnection,
    source_id: i32,
    batch: &IngestionBatch,
    import: Option<&Snapshot>,
    now: Timestamp,
) -> Result<Option<i32>, Error> {
    let external_id = batch.batch_external_id.as_deref();
    let mut existing = None;
    if let Some(external_id) = external_id {
        if import.is_some() {
            batches::lock_import(&mut *db, source_id, external_id).await?;
        }
        existing = batches::find_by_external_id(&mut *db, source_id, external_id).await?;
    }
    match (existing, import) {
        (Some(ExistingBatch { id, status: BatchStatus::Processed }), _) => Ok(Some(id)),
        (Some(ExistingBatch { id, status: BatchStatus::Failed }), _) => {
            batches::release_failed(&mut *db, id, now).await?;
            info!(batch_id = id, "ingestion_batch_failed_external_id_released");
            Ok(None)
        }
        (Some(ExistingBatch { status: BatchStatus::Received, .. }), _) => {
            Err(in_progress(external_id.unwrap_or_default()))
        }
        (None, Some(import)) => Ok(batches::find_reusable_import(db, source_id, external_id, import).await?),
        (None, None) => Ok(None),
    }
}

async fn insert(
    db: &mut PgConnection,
    source_id: i32,
    batch: &IngestionBatch,
    snapshot: Option<&Snapshot>,
    now: Timestamp,
) -> Result<i32, Error> {
    batches::insert(db, source_id, batch, snapshot, now).await.map_err(|error| {
        let raced = error.as_database_error().is_some_and(|error| error.is_unique_violation());
        match &batch.batch_external_id {
            Some(external_id) if raced => in_progress(external_id),
            _ => error.into(),
        }
    })
}

fn in_progress(external_id: &str) -> Error {
    Error::Conflict {
        code: "ingestion_batch_in_progress".into(),
        message: format!("Batch '{external_id}' already exists with status 'received'"),
        retryable: true,
    }
}

/// Projects in a savepoint. After a failure the batch can still be marked as failed, and a retry finds
/// none of its rows.
async fn project(
    db: &mut PgConnection,
    source: Source<'_>,
    records: &[Projectable],
    now: Timestamp,
) -> Result<Projected, sqlx::Error> {
    let mut savepoint = db.begin().await?;
    let projected = async {
        let projected = projections::write(&mut savepoint, source, records, now).await?;
        projections::refresh_canonical(&mut savepoint, &projected.touched).await?;
        Ok(projected)
    }
    .await;
    match projected {
        Ok(projected) => {
            savepoint.commit().await?;
            Ok(projected)
        }
        Err(error) => {
            savepoint.rollback().await?;
            Err(error)
        }
    }
}

/// Rebuilds the queued days now. After a failure they stay queued and the batch stays processed.
async fn rebuild_steps(
    pool: &PgPool,
    batch_id: i32,
    pending: &[PendingRebuild],
    now: Timestamp,
) -> Result<(), sqlx::Error> {
    if let Err(cause) = rebuilds::complete(pool, pending, now).await {
        error!(batch_id, error = %cause, "ingestion_derived_rebuild_failed");
        batches::mark_rebuild_failed(pool, batch_id, &cause.to_string(), now).await?;
    }
    Ok(())
}

/// Uploading the same Health Connect export again changes nothing, whatever ID the upload has. The same
/// content after a different export can be a correction, so only the latest import counts.
fn export_snapshot(batch: &IngestionBatch) -> Option<Snapshot> {
    #[derive(Deserialize)]
    struct Payload {
        format: String,
    }
    if batch.provider.as_str() != HEALTH_CONNECT {
        return None;
    }
    let payload: Payload = serde_json::from_str(batch.source_payload.get()).ok()?;
    (payload.format == "health_connect_export.db").then(|| {
        let content_hash =
            request_hash(batch.records.iter().map(|record| Some(record.normalized_json.as_str())));
        Snapshot { window_key: format!("health-connect:{content_hash}"), content_hash, ..Snapshot::default() }
    })
}
