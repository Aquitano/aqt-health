//! Fetches data from a provider and ingests it, window by window.

mod access;
mod plan;

use std::collections::HashMap;
use std::sync::Arc;

use aqt_core::ingestion::{IngestionBatch, MetricCounts, NewRecord, Snapshot};
use aqt_core::record::wire::Record;
use aqt_core::status::{BatchStatus, SyncStatus};
use aqt_core::time::{Clock, Timestamp, format_instant, utc_day_start};
use aqt_providers::{Fetched, Window, Windowing};
use aqt_storage::sync_jobs::{self, SyncItem};
use aqt_storage::{accounts, batches, sources};
use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;
use serde_json::value::{RawValue, to_raw_value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tracing::{info, warn};
use utoipa::ToSchema;

use self::access::Access;
use crate::ingestion::{self, IngestionReport};
use crate::keyed_locks::KeyedLocks;
use crate::providers::KnownProvider;
use crate::{Error, Workload};

/// What to sync. Data types and account default to everything the provider can give.
#[derive(Debug, Clone, PartialEq)]
pub struct SyncRequest {
    pub provider_instance_id: Option<String>,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub data_types: Option<Vec<String>>,
    pub page_size: Option<i32>,
    /// Fetch windows again that were fetched before, to find records the provider added late.
    pub refresh: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SyncReport {
    pub provider_code: String,
    pub provider_instance_id: String,
    pub requested_from: DateTime<Utc>,
    pub requested_to: DateTime<Utc>,
    pub status: SyncStatus,
    pub batches: Vec<SyncedBatch>,
    /// Windows without records, for providers that report them.
    pub empty_data_types: Vec<EmptyDataType>,
    pub errors: Vec<SyncError>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SyncedBatch {
    pub data_type: String,
    pub batch_id: i32,
    /// The window was stored before and nothing changed.
    pub duplicate_batch: bool,
    pub records_received: usize,
    pub ingestion_records_stored: usize,
    /// Created rows, keyed by table or scalar metric type.
    #[schema(value_type = std::collections::BTreeMap<String, usize>)]
    pub metrics_created: MetricCounts,
    pub duplicate_metrics_skipped: usize,
    pub affected_step_summary_dates: Vec<NaiveDate>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EmptyDataType {
    pub data_type: String,
    pub pages_fetched: usize,
    pub source_records_received: usize,
    pub normalized_records: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SyncError {
    pub data_type: String,
    pub code: String,
    pub message: String,
    #[serde(skip)]
    pub retryable: bool,
}

/// Runs syncs. Clones share their locks, so every sync in the process has to use the same engine.
#[derive(Clone)]
pub struct SyncEngine(Arc<Engine>);

struct Engine {
    pool: PgPool,
    clock: Clock,
    workload: Workload,
    /// One token refresh per account at a time. A provider that replaces the refresh token on each use
    /// would otherwise revoke the one that a second run is about to save.
    token_locks: KeyedLocks,
    window_locks: KeyedLocks,
}

/// One sync of one account.
struct Run<'a> {
    engine: &'a Engine,
    provider: &'a KnownProvider,
    provider_instance_id: String,
    source_id: i32,
    run_id: i32,
    refresh: bool,
    job_id: Option<&'a str>,
}

impl SyncEngine {
    pub fn new(pool: PgPool, clock: Clock, workload: Workload) -> Self {
        let (token_locks, window_locks) = (KeyedLocks::default(), KeyedLocks::default());
        Self(Arc::new(Engine { pool, clock, workload, token_locks, window_locks }))
    }

    /// Syncs every window of a request and reports what happened to each. Fails when no window worked.
    ///
    /// Progress is written to the sync job `job_id`.
    pub async fn sync(
        &self,
        provider: &Arc<KnownProvider>,
        request: &SyncRequest,
        job_id: Option<&str>,
    ) -> Result<SyncReport, Error> {
        let engine = &self.0;
        plan::validate_data_types(provider.info(), request)?;
        let mut access = Access::open(engine, provider, request.provider_instance_id.as_deref()).await?;
        let windows = plan::windows(provider, request, access.granted_data_types())?;
        access.prepare().await?;

        let provider_instance_id = access.provider_instance_id().to_owned();
        let started_at = engine.clock.now();
        let source_id = {
            let mut db = engine.pool.acquire().await?;
            sources::resolve(&mut db, &provider.code, &provider_instance_id, started_at).await?
        };
        let requested = (request.from, request.to);
        let run_id =
            accounts::start_run(&engine.pool, &provider.code, &provider_instance_id, requested, started_at)
                .await?;
        info!(
            provider = %provider.code, provider_instance_id, run_id, from = %request.from, to = %request.to,
            windows = windows.len(), "provider_sync_started"
        );
        let refresh = request.refresh;
        let run = Run { engine, provider, provider_instance_id, source_id, run_id, refresh, job_id };
        run.sync(&windows, &mut access, requested).await
    }
}

impl Run<'_> {
    async fn sync(
        &self,
        windows: &[Window],
        access: &mut Access<'_>,
        (requested_from, requested_to): (Timestamp, Timestamp),
    ) -> Result<SyncReport, Error> {
        let mut report = SyncReport {
            provider_code: self.provider.code.to_string(),
            provider_instance_id: self.provider_instance_id.clone(),
            requested_from,
            requested_to,
            status: SyncStatus::Processed,
            batches: Vec::new(),
            empty_data_types: Vec::new(),
            errors: Vec::new(),
        };
        self.report_plan(windows.len()).await?;
        for window in windows {
            let item =
                SyncItem { data_type: window.data_type.code.to_owned(), from: window.from, to: window.to };
            self.report_started(&item).await?;
            if let Err(error) = self.sync_window(window, access, &mut report).await {
                report.errors.push(self.sync_error(window, &error));
            }
            self.report_completed(&item).await?;
        }
        report.status = match (report.errors.is_empty(), report.batches.is_empty()) {
            (true, _) => SyncStatus::Processed,
            (false, true) => SyncStatus::Failed,
            (false, false) => SyncStatus::PartialFailed,
        };
        self.finish(&report).await?;
        match report.errors.first() {
            Some(error) if report.status == SyncStatus::Failed => Err(Error::Upstream {
                code: error.code.clone().into(),
                message: error.message.clone(),
                retryable: error.retryable,
            }),
            _ => Ok(report),
        }
    }

    async fn sync_window(
        &self,
        window: &Window,
        access: &mut Access<'_>,
        report: &mut SyncReport,
    ) -> Result<(), Error> {
        let engine = self.engine;
        let data_type = window.data_type;
        let prefix = format!("{}:{}:{}", self.provider.code, self.provider_instance_id, data_type.cache_key);
        let window_key = format!("{prefix}:{}", format_instant(window.from));
        // Windows that can contain the same record share a lock.
        let lock_key = match data_type.windowing {
            Windowing::UtcDays => &window_key,
            Windowing::ClippedUtcDays => &format!("{prefix}:{}", window.from.date_naive()),
            Windowing::FullRange => &prefix,
        };
        let _lock = engine.window_locks.lock(lock_key).await;
        let external_id = format!("{window_key}:{}", format_instant(window.to));
        let refresh = self.refresh || data_type.always_refresh;
        if !refresh {
            let stored = batches::find_by_external_id(&engine.pool, self.source_id, &external_id).await?;
            if let Some(batch) = stored.filter(|batch| batch.status == BatchStatus::Processed) {
                report.batches.push(SyncedBatch::unchanged(data_type.code, batch.id));
                return Ok(());
            }
        }

        let Fetched { pages, source_records, mut records, groups, changed_at, has_deferred_records } =
            access.fetch(window).await?;
        if has_deferred_records {
            batches::release_manual_window(&engine.pool, self.source_id, &window_key).await?;
        }
        if records.is_empty() && self.provider.info().reports_empty_data_types {
            report.empty_data_types.push(EmptyDataType {
                data_type: data_type.code.to_owned(),
                pages_fetched: pages.len(),
                source_records_received: source_records.len(),
                normalized_records: 0,
            });
        }
        // An empty window is stored, so a manual sync does not fetch it again. A window whose records were
        // all dropped is not: it would hide them even after a fix, because replay cannot bring them back.
        if records.is_empty() && !source_records.is_empty() {
            warn!(
                provider = %self.provider.code, data_type = data_type.code, from = %window.from, to = %window.to,
                source_records = source_records.len(), "provider_source_records_all_dropped"
            );
            return Ok(());
        }

        let received = records.len();
        keep_last_of_each_id(&mut records);
        let records = NewRecord::validate_all(&records).map_err(Error::Validation)?;
        let snapshot =
            Snapshot { content_hash: content_hash(&records, source_records), window_key, groups, changed_at };
        // A window with deferred records has to be fetched again by the next manual sync.
        let is_final = !refresh && !has_deferred_records;
        if !is_final && let Some(batch_id) = self.reusable_batch(&snapshot).await? {
            report.batches.push(SyncedBatch::unchanged(data_type.code, batch_id));
            return Ok(());
        }
        let now = engine.clock.now();
        let page_count = pages.len();
        let batch = IngestionBatch {
            provider: self.provider.code.clone(),
            provider_instance_id: self.provider_instance_id.clone(),
            batch_external_id: Some(match is_final {
                true => external_id,
                false => format!("{external_id}:run:{}", self.run_id),
            }),
            ingested_at: now,
            source_payload: self.source_payload(window, pages),
            records,
            rejected: Vec::new(),
        };
        let stored = ingestion::ingest(&engine.pool, batch, Some(snapshot), now).await?;
        info!(
            provider = %self.provider.code, data_type = data_type.code, pages = page_count,
            records = stored.records_received, duplicates_collapsed = received - stored.records_received,
            batch_id = stored.batch_id, "provider_data_type_synced"
        );
        report.batches.push(SyncedBatch::new(data_type.code, stored));
        Ok(())
    }

    /// The latest batch of the window, if it has the same content.
    async fn reusable_batch(&self, snapshot: &Snapshot) -> Result<Option<i32>, sqlx::Error> {
        let mut db = self.engine.pool.acquire().await?;
        batches::find_reusable_window(&mut db, self.source_id, &snapshot.window_key, &snapshot.content_hash)
            .await
    }

    fn source_payload(&self, window: &Window, pages: Vec<Box<RawValue>>) -> Box<RawValue> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Payload<'a> {
            provider: &'a str,
            provider_instance_id: &'a str,
            requested_from: Timestamp,
            requested_to: Timestamp,
            data_type: &'a str,
            pages: Vec<Box<RawValue>>,
        }
        to_raw_value(&Payload {
            provider: self.provider.code.as_str(),
            provider_instance_id: &self.provider_instance_id,
            requested_from: window.from,
            requested_to: window.to,
            data_type: window.data_type.code,
            pages,
        })
        .expect("strings and parsed JSON always serialize")
    }

    /// Logs a failed window and describes it for the client. Clients only get the provider's advice or a
    /// general message, because the error itself can quote the database or the provider.
    fn sync_error(&self, window: &Window, error: &Error) -> SyncError {
        let info = self.provider.info();
        let mut message = None;
        let (code, context) = match error {
            Error::Provider(cause) => {
                message = cause.advice.map(str::to_owned);
                (cause.code.to_owned(), cause.context.as_slice())
            }
            Error::Upstream { code, .. } => (code.to_string(), [].as_slice()),
            _ => (self.provider.error_code("sync_failed"), [].as_slice()),
        };
        warn!(
            provider = %self.provider.code, data_type = window.data_type.code, from = %window.from, to = %window.to,
            error_code = code, error = %error, provider_error = ?context, "provider_data_type_failed"
        );
        SyncError {
            data_type: window.data_type.code.to_owned(),
            code,
            message: message.unwrap_or_else(|| format!("{} sync failed", info.display_name)),
            retryable: error.is_retryable(),
        }
    }

    async fn finish(&self, report: &SyncReport) -> Result<(), sqlx::Error> {
        let engine = self.engine;
        let errors = report.error_summary();
        accounts::finish_run(&engine.pool, self.run_id, report.status, errors.as_deref(), engine.clock.now())
            .await?;
        info!(
            provider = %self.provider.code, run_id = self.run_id, status = report.status.into_str(),
            batches = report.batches.len(), errors = report.errors.len(), "provider_sync_completed"
        );
        Ok(())
    }

    async fn report_plan(&self, windows: usize) -> Result<(), sqlx::Error> {
        let Some(job_id) = self.job_id else { return Ok(()) };
        let now = self.engine.clock.now();
        sync_jobs::mark_planned(&self.engine.pool, job_id, &self.provider_instance_id, windows as i32, now)
            .await
    }

    async fn report_started(&self, item: &SyncItem) -> Result<(), sqlx::Error> {
        let Some(job_id) = self.job_id else { return Ok(()) };
        sync_jobs::mark_item_started(&self.engine.pool, job_id, item, self.engine.clock.now()).await
    }

    async fn report_completed(&self, item: &SyncItem) -> Result<(), sqlx::Error> {
        let Some(job_id) = self.job_id else { return Ok(()) };
        sync_jobs::mark_item_completed(&self.engine.pool, job_id, item, self.engine.clock.now()).await
    }
}

impl SyncReport {
    /// Every error in one line, or `None` without errors.
    pub fn error_summary(&self) -> Option<String> {
        let errors: Vec<String> =
            self.errors.iter().map(|error| format!("{}: {}", error.data_type, error.message)).collect();
        (!errors.is_empty()).then(|| errors.join("; "))
    }
}

impl SyncedBatch {
    fn new(data_type: &str, stored: IngestionReport) -> Self {
        Self {
            data_type: data_type.to_owned(),
            batch_id: stored.batch_id,
            duplicate_batch: stored.duplicate_batch,
            records_received: stored.records_received,
            ingestion_records_stored: stored.ingestion_records_stored,
            metrics_created: stored.metrics_created,
            duplicate_metrics_skipped: stored.metrics_skipped.duplicates,
            affected_step_summary_dates: stored.affected_step_summary_dates,
        }
    }

    fn unchanged(data_type: &str, batch_id: i32) -> Self {
        Self {
            data_type: data_type.to_owned(),
            batch_id,
            duplicate_batch: true,
            records_received: 0,
            ingestion_records_stored: 0,
            metrics_created: MetricCounts::default(),
            duplicate_metrics_skipped: 0,
            affected_step_summary_dates: Vec::new(),
        }
    }
}

/// Providers send one record twice in a window: Withings has an activity entry per tracking device and
/// overlapping pages repeat rows. Ingestion refuses a batch with a repeated ID.
fn keep_last_of_each_id(records: &mut Vec<Record>) {
    let mut last = HashMap::new();
    for (index, record) in records.iter().enumerate() {
        if let Some(id) = record.provider_record_id() {
            last.insert(id.to_owned(), index);
        }
    }
    let mut index = 0;
    records.retain(|record| {
        let is_last = record.provider_record_id().is_none_or(|id| last.get(id) == Some(&index));
        index += 1;
        is_last
    });
}

/// Hashes every record of a window, before and after normalization. The order of the records and of the
/// provider's fields does not matter.
fn content_hash(records: &[NewRecord], mut source_records: Vec<serde_json::Value>) -> String {
    let mut digest = Sha256::new();
    let mut add = |mut records: Vec<&str>| {
        records.sort_unstable();
        for record in records {
            digest.update(record);
            digest.update(b"\n");
        }
        digest.update([0]);
    };
    add(records.iter().map(|record| record.normalized_json.as_str()).collect());
    source_records.iter_mut().for_each(serde_json::Value::sort_all_objects);
    let source_records: Vec<String> = source_records.iter().map(ToString::to_string).collect();
    add(source_records.iter().map(String::as_str).collect());
    hex::encode(digest.finalize())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn deletion(id: &str, deleted_at: &str) -> Record {
        let record = json!({"type": "workout_deletion", "providerRecordId": id, "deletedAt": deleted_at});
        serde_json::from_value(record).expect("record")
    }

    #[test]
    fn the_last_record_of_an_id_wins_in_its_place() {
        let mut records = vec![deletion("a", "1"), deletion("b", "2"), deletion("a", "3")];
        keep_last_of_each_id(&mut records);
        assert_eq!(records, [deletion("b", "2"), deletion("a", "3")]);
    }

    #[test]
    fn the_content_hash_ignores_order_but_not_values() {
        let hash = |records: [&str; 2]| {
            content_hash(&[], records.map(|record| serde_json::from_str(record).expect("json")).into())
        };
        assert_eq!(hash([r#"{"a":1,"b":2}"#, "{}"]), hash(["{}", r#"{"b":2,"a":1}"#]));
        assert_ne!(hash([r#"{"a":1}"#, "{}"]), hash([r#"{"a":2}"#, "{}"]));
    }
}
