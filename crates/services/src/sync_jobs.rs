//! Syncs that a client starts and then follows. They survive a restart of the server.

use std::sync::Arc;

use aqt_core::idempotency::{list_part, request_hash};
use aqt_core::provider::ProviderCode;
use aqt_core::status::SyncJobStatus;
use aqt_core::time::{Clock, Timestamp, parse_instant};
use aqt_core::validation::{IssueCode, Issues};
use aqt_providers::ProviderInfo;
use aqt_storage::sync_jobs::{self, NewSyncJob, Outcome, SyncItem, SyncJob};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use sqlx::PgPool;
use tracing::{error, info, warn};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::providers::KnownProvider;
use crate::sync::{SyncEngine, SyncReport, SyncRequest};
use crate::{Error, Providers, Workload};

/// How often a restart may interrupt a job before it is given up.
const MAX_RESTARTS: i32 = 3;
/// Longer histories need several requests. Every day is at least one throttled upstream request.
const MAX_RANGE: TimeDelta = TimeDelta::days(1095);
const DEFAULT_RANGE: TimeDelta = TimeDelta::days(7);

/// Without `from` and `to` the last seven days are synced.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct SyncJobRequest {
    pub provider_instance_id: Option<String>,
    #[schema(format = DateTime)]
    pub from: Option<String>,
    #[schema(format = DateTime)]
    pub to: Option<String>,
    pub data_types: Option<Vec<String>>,
    #[schema(minimum = 1)]
    pub page_size: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SyncJobStarted {
    pub job_id: String,
    pub status: SyncJobStatus,
    pub created_at: DateTime<Utc>,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SyncJobReport {
    pub job_id: String,
    pub provider_code: String,
    pub provider_instance_id: Option<String>,
    pub requested_from: DateTime<Utc>,
    pub requested_to: DateTime<Utc>,
    pub data_types: Option<Vec<String>>,
    pub status: SyncJobStatus,
    /// The job has reached its final status, so polling can stop.
    pub terminal: bool,
    pub total_items: i32,
    pub completed_items: i32,
    pub current_item: Option<SyncJobItem>,
    pub last_completed_item: Option<SyncJobItem>,
    pub batches_count: i32,
    pub empty_count: i32,
    pub error_count: i32,
    /// How many server restarts the job has survived.
    pub restart_count: i32,
    pub error_message: Option<String>,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    #[schema(value_type = Option<SyncReport>)]
    pub summary: Option<Box<RawValue>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SyncJobItem {
    pub data_type: String,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
}

#[derive(Clone)]
pub struct SyncJobs {
    pool: PgPool,
    clock: Clock,
    workload: Workload,
    providers: Providers,
    engine: SyncEngine,
}

impl SyncJobs {
    pub fn new(
        pool: PgPool,
        clock: Clock,
        workload: Workload,
        providers: Providers,
        engine: SyncEngine,
    ) -> Self {
        Self { pool, clock, workload, providers, engine }
    }

    /// Starts a sync in the background. Repeating a request with the same key returns the first job.
    pub async fn start(
        &self,
        provider_code: &str,
        request: SyncJobRequest,
        idempotency_key: Option<&str>,
    ) -> Result<SyncJobStarted, Error> {
        let provider = self.providers.find(provider_code)?;
        let hash = request.hash();
        let created_at = self.clock.now();
        let request = request.validate(provider.info(), created_at)?;
        let id = Uuid::new_v4().to_string();
        let new = NewSyncJob {
            id: &id,
            provider: &provider.code,
            provider_instance_id: request.provider_instance_id.as_deref(),
            requested_from: request.from,
            requested_to: request.to,
            data_types: request.data_types.as_deref(),
            page_size: request.page_size,
            idempotency_key,
            idempotency_request_hash: idempotency_key.map(|_| hash.as_str()),
        };
        if sync_jobs::insert(&self.pool, &new, created_at).await? {
            self.spawn(id.clone(), Arc::clone(provider), request);
            return Ok(SyncJobStarted { job_id: id, status: SyncJobStatus::Queued, created_at });
        }
        let existing = sync_jobs::find_by_idempotency_key(
            &self.pool,
            &provider.code,
            idempotency_key.unwrap_or_default(),
        )
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
        require_same_request(existing.idempotency_request_hash.as_deref(), &hash, "provider sync")?;
        info!(provider = %provider.code, job_id = existing.id, "provider_sync_job_idempotent_replay");
        Ok(SyncJobStarted { job_id: existing.id, status: existing.status, created_at: existing.created_at })
    }

    pub async fn find(&self, provider_code: &str, job_id: &str) -> Result<SyncJobReport, Error> {
        let provider = ProviderCode::new(provider_code);
        let job = sync_jobs::find(&self.pool, job_id).await?.filter(|job| job.provider == provider);
        job.map(Into::into).ok_or_else(|| Error::NotFound(format!("Provider sync job '{job_id}' not found")))
    }

    pub async fn latest(&self, provider_code: &str) -> Result<Option<SyncJobReport>, Error> {
        let job = sync_jobs::latest(&self.pool, &ProviderCode::new(provider_code)).await?;
        Ok(job.map(Into::into))
    }

    /// Starts the jobs again that were running when the process last stopped. Windows that were already
    /// stored are skipped or stored without a second effect.
    pub async fn resume_interrupted(&self) -> Result<(), sqlx::Error> {
        let now = self.clock.now();
        let abandoned = sync_jobs::abandon_interrupted(&self.pool, MAX_RESTARTS, now).await?;
        if abandoned > 0 {
            warn!(jobs = abandoned, "provider_sync_jobs_abandoned");
        }
        for job in sync_jobs::requeue_interrupted(&self.pool, now).await? {
            let request = SyncRequest {
                provider_instance_id: job.provider_instance_id,
                from: job.requested_from,
                to: job.requested_to,
                data_types: job.data_types,
                page_size: job.page_size,
                refresh: false,
            };
            match self.providers.find(job.provider.as_str()) {
                Ok(provider) => {
                    info!(
                        provider = %job.provider, job_id = job.id, restarts = job.restart_count,
                        "provider_sync_job_resumed"
                    );
                    self.spawn(job.id, Arc::clone(provider), request);
                }
                Err(cause) => self.finish(&job.id, &Err(cause)).await?,
            }
        }
        Ok(())
    }

    fn spawn(&self, job_id: String, provider: Arc<KnownProvider>, request: SyncRequest) {
        let jobs = self.clone();
        self.workload.spawn(async move {
            if let Err(cause) = jobs.run(&job_id, &provider, &request).await {
                error!(job_id, error = %cause, "provider_sync_job_update_failed");
            }
        });
    }

    async fn run(
        &self,
        job_id: &str,
        provider: &Arc<KnownProvider>,
        request: &SyncRequest,
    ) -> Result<(), sqlx::Error> {
        sync_jobs::mark_running(&self.pool, job_id, self.clock.now()).await?;
        info!(provider = %provider.code, job_id, "provider_sync_job_started");
        let result = self.engine.sync(provider, request, Some(job_id)).await;
        match &result {
            Ok(report) => {
                info!(provider = %provider.code, job_id, status = report.status.into_str(), "provider_sync_job_completed");
            }
            Err(cause) => {
                warn!(provider = %provider.code, job_id, error = %cause, "provider_sync_job_failed");
            }
        }
        self.finish(job_id, &result).await
    }

    async fn finish(&self, job_id: &str, result: &Result<SyncReport, Error>) -> Result<(), sqlx::Error> {
        let (summary, error) = match result {
            Ok(report) => {
                let summary = serde_json::to_string(report).expect("a report always serializes");
                (Some(summary), report.error_summary())
            }
            Err(cause) => (None, Some(cause.to_string())),
        };
        let outcome = match result {
            Ok(report) => Outcome {
                status: report.status.into(),
                batches_count: report.batches.len() as i32,
                empty_count: report.empty_data_types.len() as i32,
                error_count: report.errors.len() as i32,
                summary_json: summary.as_deref(),
                error_message: error.as_deref(),
            },
            Err(_) => Outcome {
                status: SyncJobStatus::Failed,
                batches_count: 0,
                empty_count: 0,
                error_count: 1,
                summary_json: None,
                error_message: error.as_deref(),
            },
        };
        sync_jobs::finish(&self.pool, job_id, &outcome, self.clock.now()).await
    }
}

/// Refuses an idempotency key that was used for another request. `kind` names the request in the message.
pub(crate) fn require_same_request(stored: Option<&str>, hash: &str, kind: &str) -> Result<(), Error> {
    if stored == Some(hash) {
        return Ok(());
    }
    let message = format!("Idempotency-Key was already used for a different {kind} request.");
    Err(Error::conflict("idempotency_key_conflict", message))
}

impl SyncJobRequest {
    /// Hashes the request as the client wrote it, before defaults depend on the current time.
    fn hash(&self) -> String {
        let account = self.provider_instance_id.as_deref().filter(|id| !id.trim().is_empty());
        let data_types = self.data_types.as_deref().map(list_part);
        let page_size = self.page_size.map(|size| size.to_string());
        request_hash([
            account,
            self.from.as_deref(),
            self.to.as_deref(),
            data_types.as_deref(),
            page_size.as_deref(),
        ])
    }

    fn validate(self, provider: &ProviderInfo, now: Timestamp) -> Result<SyncRequest, Error> {
        let mut issues = Issues::default();
        let mut instant = |value: Option<&str>, field, other| {
            let parsed = value.and_then(parse_instant);
            match value {
                Some(_) if parsed.is_none() => {
                    issues.report(field, IssueCode::InvalidFormat, "must be an ISO-8601 instant");
                }
                None if (&self.from, &self.to) != (&None, &None) => {
                    issues.report(
                        field,
                        IssueCode::Required,
                        format!("is required when {other} is provided"),
                    );
                }
                _ => {}
            }
            parsed
        };
        let from = instant(self.from.as_deref(), "from", "to");
        let to = instant(self.to.as_deref(), "to", "from");
        if let (Some(from), Some(to)) = (from, to) {
            if from >= to {
                issues.report("from", IssueCode::InvalidRange, "must be before to");
            } else if to - from > MAX_RANGE {
                let message = format!("range must not exceed {} days", MAX_RANGE.num_days());
                issues.report("from", IssueCode::InvalidRange, message);
            }
        }
        if self.page_size.is_some_and(|size| size <= 0) {
            issues.report("pageSize", IssueCode::OutOfRange, "must be greater than 0");
        }
        let account = self.provider_instance_id.filter(|id| !id.trim().is_empty());
        if account.as_deref().is_some_and(|id| id.trim() != id) {
            let message = "must not have leading or trailing whitespace";
            issues.report("providerInstanceId", IssueCode::InvalidFormat, message);
        }
        issues.finish(()).map_err(Error::Validation)?;
        Ok(SyncRequest {
            provider_instance_id: account,
            from: from.unwrap_or_else(|| first_sync_from(provider, now, DEFAULT_RANGE)),
            to: to.unwrap_or(now),
            data_types: self.data_types,
            page_size: self.page_size,
            refresh: false,
        })
    }
}

/// Where a first sync starts when nobody asked for a time.
pub(crate) fn first_sync_from(provider: &ProviderInfo, now: Timestamp, lookback: TimeDelta) -> Timestamp {
    if provider.syncs_whole_history_first { DateTime::UNIX_EPOCH } else { now - lookback }
}

impl From<SyncJob> for SyncJobReport {
    fn from(job: SyncJob) -> Self {
        Self {
            job_id: job.id,
            provider_code: job.provider.wire(),
            provider_instance_id: job.provider_instance_id,
            requested_from: job.requested_from,
            requested_to: job.requested_to,
            data_types: job.data_types,
            status: job.status,
            terminal: job.status.is_terminal(),
            total_items: job.total_items,
            completed_items: job.completed_items,
            current_item: job.current_item.map(Into::into),
            last_completed_item: job.last_completed_item.map(Into::into),
            batches_count: job.batches_count,
            empty_count: job.empty_count,
            error_count: job.error_count,
            restart_count: job.restart_count,
            error_message: job.error_message,
            created_at: job.created_at,
            started_at: job.started_at,
            updated_at: job.updated_at,
            finished_at: job.finished_at,
            summary: job.summary_json.and_then(|summary| RawValue::from_string(summary).ok()),
        }
    }
}

impl From<SyncItem> for SyncJobItem {
    fn from(item: SyncItem) -> Self {
        Self { data_type: item.data_type, from: item.from, to: item.to }
    }
}
