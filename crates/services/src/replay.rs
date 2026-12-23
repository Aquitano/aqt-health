//! Rebuilds projections and derived steps from the event log, one UTC day at a time.

use std::collections::{BTreeMap, BTreeSet};

use aqt_core::idempotency::{list_part, request_hash};
use aqt_core::record::wire::Record;
use aqt_core::record::{RecordType, map_record};
use aqt_core::status::{ReplayJobStatus, ReplayScope};
use aqt_core::steps::affected_dates;
use aqt_core::time::{Clock, parse_date, utc_day};
use aqt_core::validation::{IssueCode, Issues};
use aqt_storage::begin_repeatable;
use aqt_storage::projections::{self, Projectable, Source};
use aqt_storage::rebuilds::enqueue;
use aqt_storage::replay::{self, StoredRecord};
use aqt_storage::replay_jobs::{self, DayResult, NewReplayJob, ReplayJob};
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use strum::VariantArray;
use tracing::{error, info, warn};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::sync_jobs::require_same_request;
use crate::{Error, Workload, rebuilds};

#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct ReplayRequest {
    pub scope: ReplayScope,
    /// Record types to replay. Every type when absent.
    pub metric_types: Option<Vec<String>>,
    #[schema(format = Date)]
    pub from_date: Option<String>,
    #[schema(format = Date)]
    pub to_date: Option<String>,
    /// Delete the projections of each day before they are written again.
    pub wipe: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReplayJobStarted {
    pub job_id: String,
    pub status: ReplayJobStatus,
    pub created_at: DateTime<Utc>,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReplayJobReport {
    pub job_id: String,
    pub scope: ReplayScope,
    pub metric_types: Option<Vec<String>>,
    pub from_date: Option<NaiveDate>,
    pub to_date: Option<NaiveDate>,
    pub wipe: bool,
    pub status: ReplayJobStatus,
    /// Days to replay.
    pub total_items: i32,
    pub completed_items: i32,
    /// The day being replayed.
    pub current_item: Option<String>,
    pub records_replayed: i32,
    pub metrics_written: i32,
    pub duplicates_skipped: i32,
    /// Stored records that no longer pass validation.
    pub mapping_failures: i32,
    pub error_message: Option<String>,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

/// A validated [`ReplayRequest`].
#[derive(Debug, Clone, PartialEq)]
struct Plan {
    scope: ReplayScope,
    record_types: Option<Vec<RecordType>>,
    from_date: Option<NaiveDate>,
    to_date: Option<NaiveDate>,
    wipe: bool,
}

#[derive(Clone)]
pub struct Replays {
    pool: PgPool,
    clock: Clock,
    workload: Workload,
}

impl Replays {
    pub fn new(pool: PgPool, clock: Clock, workload: Workload) -> Self {
        Self { pool, clock, workload }
    }

    /// Starts a replay in the background. Repeating a request with the same key returns the first job.
    pub async fn start(
        &self,
        request: ReplayRequest,
        idempotency_key: Option<&str>,
    ) -> Result<ReplayJobStarted, Error> {
        let plan = Plan::new(request)?;
        let hash = plan.request_hash();
        let id = Uuid::new_v4().to_string();
        let new = NewReplayJob {
            id: &id,
            scope: plan.scope,
            record_types: plan.record_types.as_deref(),
            from_date: plan.from_date,
            to_date: plan.to_date,
            wipe: plan.wipe,
            idempotency_key,
            idempotency_request_hash: idempotency_key.map(|_| hash.as_str()),
        };
        let created_at = self.clock.now();
        if replay_jobs::insert(&self.pool, &new, created_at).await? {
            let (replays, job_id) = (self.clone(), id.clone());
            self.workload.spawn(async move { replays.run(&job_id, &plan).await });
            return Ok(ReplayJobStarted { job_id: id, status: ReplayJobStatus::Queued, created_at });
        }
        let existing = replay_jobs::find_by_idempotency_key(&self.pool, idempotency_key.unwrap_or_default())
            .await?
            .ok_or(sqlx::Error::RowNotFound)?;
        require_same_request(existing.idempotency_request_hash.as_deref(), &hash, "replay")?;
        info!(job_id = existing.id, "replay_job_idempotent_replay");
        Ok(ReplayJobStarted { job_id: existing.id, status: existing.status, created_at: existing.created_at })
    }

    pub async fn find(&self, job_id: &str) -> Result<ReplayJobReport, Error> {
        let job = replay_jobs::find(&self.pool, job_id).await?;
        job.map(Into::into).ok_or_else(|| Error::NotFound(format!("Replay job '{job_id}' not found")))
    }

    pub async fn latest(&self) -> Result<Option<ReplayJobReport>, Error> {
        Ok(replay_jobs::latest(&self.pool).await?.map(Into::into))
    }

    /// Fails the jobs that were running when the process last stopped.
    pub async fn fail_interrupted(&self) -> Result<(), sqlx::Error> {
        let jobs = replay_jobs::fail_interrupted(&self.pool, self.clock.now()).await?;
        if jobs > 0 {
            warn!(jobs, "replay_jobs_interrupted");
        }
        Ok(())
    }

    async fn run(&self, job_id: &str, plan: &Plan) {
        let failure = self.replay(job_id, plan).await.err().map(|error| error.to_string());
        let status = match &failure {
            None => ReplayJobStatus::Completed,
            Some(_) => ReplayJobStatus::Failed,
        };
        match &failure {
            None => info!(job_id, "replay_job_completed"),
            Some(error) => warn!(job_id, error, "replay_job_failed"),
        }
        let finished =
            replay_jobs::finish(&self.pool, job_id, status, failure.as_deref(), self.clock.now()).await;
        if let Err(cause) = finished {
            error!(job_id, error = %cause, "replay_job_finish_failed");
        }
    }

    async fn replay(&self, job_id: &str, plan: &Plan) -> Result<(), Error> {
        let days = self.days(plan).await?;
        replay_jobs::mark_running(&self.pool, job_id, &days, self.clock.now()).await?;
        info!(
            job_id,
            scope = plan.scope.into_str(),
            days = days.len(),
            wipe = plan.wipe,
            "replay_job_started"
        );
        for (index, day) in days.iter().enumerate() {
            let result = self.replay_day(*day, plan).await?;
            let next = days.get(index + 1).copied();
            replay_jobs::mark_day_completed(&self.pool, job_id, result, next, self.clock.now()).await?;
        }
        Ok(())
    }

    /// The requested days that lie between the first and the last record.
    async fn days(&self, plan: &Plan) -> Result<Vec<NaiveDate>, sqlx::Error> {
        let Some((first, last)) = replay::bounds(&self.pool, plan.record_types()).await? else {
            return Ok(Vec::new());
        };
        let (first, last) = (first.date_naive(), last.date_naive());
        let first = plan.from_date.map_or(first, |from| from.max(first));
        let last = plan.to_date.map_or(last, |to| to.min(last));
        Ok(first.iter_days().take_while(|day| *day <= last).collect())
    }

    async fn replay_day(&self, day: NaiveDate, plan: &Plan) -> Result<DayResult, Error> {
        const ATTEMPTS: usize = 3;
        for _ in 0..ATTEMPTS {
            if let Some(result) = self.try_replay_day(day, plan).await? {
                return Ok(result);
            }
        }
        Err(Error::conflict(
            "replay_source_changed",
            format!("Ingestion changed repeatedly while preparing replay for {day}. Retry the replay."),
        ))
    }

    /// `None` when the event log changed between reading the day and wiping it.
    async fn try_replay_day(&self, day: NaiveDate, plan: &Plan) -> Result<Option<DayResult>, Error> {
        let record_types = plan.record_types();
        let now = self.clock.now();
        let rows = replay::records(&self.pool, utc_day(day), record_types).await?;
        let mut step_dates: BTreeMap<i32, BTreeSet<NaiveDate>> = BTreeMap::new();
        if plan.scope.includes_derived() {
            for row in rows.iter().filter(|row| row.record_type == RecordType::StepInterval) {
                let dates = affected_dates(row.start_at, row.end_at);
                step_dates.entry(row.source_instance_id).or_default().extend(dates);
            }
        }

        let row_count = rows.len();
        let sources = if plan.scope.includes_projections() { by_source(rows) } else { BTreeMap::new() };

        let mut result = DayResult::default();
        let mut tx = begin_repeatable(&self.pool).await?;
        if plan.scope.includes_projections() {
            let mut touched = Vec::new();
            if plan.wipe {
                replay::lock_event_log(&mut *tx).await?;
                if replay::count(&mut *tx, utc_day(day), record_types).await? != row_count as i64 {
                    return Ok(None);
                }
                touched = projections::wipe(&mut tx, day, record_types).await?;
            }
            for ((source_id, provider), records) in &sources {
                result.records_replayed += records.len();
                let source = Source { provider, instance_id: *source_id };
                let projected = projections::write(&mut tx, source, records, now).await?;
                result.metrics_written += projected.created.total();
                result.duplicates_skipped += projected.duplicates;
                touched.extend(projected.touched);
                if plan.scope.includes_derived() {
                    step_dates.entry(*source_id).or_default().extend(projected.step_dates);
                }
            }
            result.mapping_failures = row_count - result.records_replayed;
            projections::refresh_canonical(&mut tx, &touched).await?;
        }
        let mut pending = Vec::new();
        for (source_id, dates) in &step_dates {
            pending.extend(enqueue(&mut *tx, *source_id, dates, now).await?);
        }
        tx.commit().await?;

        rebuilds::complete(&self.pool, &pending, self.clock.now()).await?;
        Ok(Some(result))
    }
}

/// Groups the records that still map by source. Sources come in ascending order, which is the order every
/// writer locks them in.
fn by_source(rows: Vec<StoredRecord>) -> BTreeMap<(i32, aqt_core::provider::ProviderCode), Vec<Projectable>> {
    let mut sources: BTreeMap<_, Vec<Projectable>> = BTreeMap::new();
    for row in rows {
        let record = match serde_json::from_str::<Record>(&row.normalized_json) {
            Ok(record) => map_record(0, &record).ok(),
            Err(cause) => {
                warn!(ingestion_record_id = row.id, error = %cause, "replay_record_decode_failed");
                continue;
            }
        };
        let Some(record) = record else {
            warn!(ingestion_record_id = row.id, "replay_record_mapping_failed");
            continue;
        };
        let records = sources.entry((row.source_instance_id, row.provider)).or_default();
        records.push(Projectable { ingestion_record_id: row.id, record });
    }
    sources
}

impl Plan {
    fn new(request: ReplayRequest) -> Result<Self, Error> {
        let mut issues = Issues::default();
        let record_types = request.metric_types.map(|names| {
            let mut types = BTreeSet::new();
            for name in names {
                match name.parse::<RecordType>() {
                    Ok(record_type) => {
                        types.insert(record_type);
                    }
                    Err(_) => issues.report(
                        "metricTypes",
                        IssueCode::UnsupportedValue,
                        format!("unsupported record type '{name}'"),
                    ),
                }
            }
            types.into_iter().collect()
        });
        let mut date = |value: Option<String>, field| {
            let value = value?;
            let date = parse_date(&value);
            if date.is_none() {
                issues.report(field, IssueCode::InvalidFormat, "must be an ISO-8601 date");
            }
            date
        };
        let from_date = date(request.from_date, "fromDate");
        let to_date = date(request.to_date, "toDate");
        if from_date.zip(to_date).is_some_and(|(from, to)| from > to) {
            issues.report("fromDate", IssueCode::InvalidRange, "must not be after toDate");
        }
        if request.wipe && !request.scope.includes_projections() {
            issues.report("wipe", IssueCode::InvalidState, "wipe requires the projections stage");
        }
        let plan = Self { scope: request.scope, record_types, from_date, to_date, wipe: request.wipe };
        issues.finish(plan).map_err(Error::Validation)
    }

    fn record_types(&self) -> &[RecordType] {
        self.record_types.as_deref().unwrap_or(RecordType::VARIANTS)
    }

    fn request_hash(&self) -> String {
        let record_types = self.record_types.as_ref().map(|types| {
            let names: Vec<&str> = types.iter().map(RecordType::into_str).collect();
            list_part(&names)
        });
        let from_date = self.from_date.map(|date| date.to_string());
        let to_date = self.to_date.map(|date| date.to_string());
        request_hash([
            Some(self.scope.into_str()),
            record_types.as_deref(),
            from_date.as_deref(),
            to_date.as_deref(),
            Some(if self.wipe { "true" } else { "false" }),
        ])
    }
}

impl From<ReplayJob> for ReplayJobReport {
    fn from(job: ReplayJob) -> Self {
        Self {
            metric_types: job.metric_types,
            job_id: job.id,
            scope: job.scope,
            from_date: job.from_date,
            to_date: job.to_date,
            wipe: job.wipe,
            status: job.status,
            total_items: job.total_items,
            completed_items: job.completed_items,
            current_item: job.current_item,
            records_replayed: job.records_replayed,
            metrics_written: job.metrics_written,
            duplicates_skipped: job.duplicates_skipped,
            mapping_failures: job.mapping_failures,
            error_message: job.error_message,
            created_at: job.created_at,
            started_at: job.started_at,
            updated_at: job.updated_at,
            finished_at: job.finished_at,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_unknown_types_reversed_dates_and_a_wipe_without_projections() {
        let request = ReplayRequest {
            scope: ReplayScope::Derived,
            metric_types: Some(vec!["scalar".into(), "mood".into()]),
            from_date: Some("2026-02-01".into()),
            to_date: Some("2026-01-01".into()),
            wipe: true,
        };
        let Err(Error::Validation(issues)) = Plan::new(request) else { panic!("expected issues") };
        let fields: Vec<&str> = issues.iter().map(|issue| issue.field.as_str()).collect();
        assert_eq!(fields, ["metricTypes", "fromDate", "wipe"]);
    }

    #[test]
    fn the_request_hash_ignores_the_order_of_types() {
        let plan = |types: &[&str]| {
            let metric_types = Some(types.iter().map(|name| (*name).to_owned()).collect());
            Plan::new(ReplayRequest { metric_types, ..ReplayRequest::default() }).expect("plan")
        };
        assert_eq!(plan(&["workout", "scalar"]).request_hash(), plan(&["scalar", "workout"]).request_hash());
        assert_ne!(plan(&["scalar"]).request_hash(), plan(&["workout"]).request_hash());
    }
}
