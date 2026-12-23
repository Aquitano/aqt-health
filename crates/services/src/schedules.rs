//! Accounts that sync on their own.

use std::collections::HashMap;
use std::sync::Arc;

use aqt_core::status::{AccountStatus, SyncStatus};
use aqt_core::time::{Clock, Timestamp};
use aqt_core::validation::{IssueCode, Issues};
use aqt_storage::accounts;
use aqt_storage::schedules::{self, Checkpoint, Schedule, ScheduleSettings};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use tracing::{error, info, warn};
use utoipa::ToSchema;

use crate::connections::account_not_found;
use crate::keyed_locks::KeyedLocks;
use crate::providers::KnownProvider;
use crate::sync::{SyncEngine, SyncReport, SyncRequest};
use crate::sync_jobs::first_sync_from;
use crate::{Error, Providers, Workload};

const DEFAULT_CADENCE_MINUTES: i32 = 1_440;
const DEFAULT_LOOKBACK_DAYS: i32 = 7;
const FAILURES_BEFORE_PARKING: i32 = 3;

/// Changes to a schedule. Absent fields keep their value.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct ScheduleUpdate {
    pub enabled: Option<bool>,
    pub data_types: Option<Vec<String>>,
    #[schema(minimum = 15, maximum = 43_200)]
    pub cadence_minutes: Option<i32>,
    /// How many days before its checkpoint each run fetches again.
    #[schema(minimum = 1)]
    pub lookback_days: Option<i32>,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleReport {
    pub provider_code: String,
    pub provider_instance_id: String,
    pub enabled: bool,
    pub data_types: Vec<String>,
    pub cadence_minutes: i32,
    pub lookback_days: i32,
    pub last_successful_from: Option<DateTime<Utc>>,
    pub last_successful_to: Option<DateTime<Utc>>,
    pub last_success_at: Option<DateTime<Utc>>,
    pub last_attempted_at: Option<DateTime<Utc>>,
    pub failure_count: i32,
    /// Absent while the schedule is disabled, or stopped until someone fixes the last error.
    pub next_run_at: Option<DateTime<Utc>>,
    pub last_error_message: Option<String>,
    pub checkpoints: Vec<CheckpointReport>,
}

/// How far a data type is synced.
#[serde_with::skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointReport {
    pub data_type: String,
    pub checkpoint_at: Option<DateTime<Utc>>,
    pub last_successful_from: Option<DateTime<Utc>>,
    pub last_successful_to: Option<DateTime<Utc>>,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleRunReport {
    pub provider_code: String,
    pub provider_instance_id: String,
    pub status: SyncStatus,
    pub requested_from: Option<DateTime<Utc>>,
    pub requested_to: Option<DateTime<Utc>>,
    pub errors: Vec<String>,
    pub summaries: Vec<SyncReport>,
}

#[derive(Clone)]
pub struct Schedules {
    pool: PgPool,
    clock: Clock,
    workload: Workload,
    providers: Providers,
    engine: SyncEngine,
    running: Arc<KeyedLocks>,
}

impl Schedules {
    pub fn new(
        pool: PgPool,
        clock: Clock,
        workload: Workload,
        providers: Providers,
        engine: SyncEngine,
    ) -> Self {
        Self { pool, clock, workload, providers, engine, running: Arc::default() }
    }

    /// The schedule of an account. An account without one gets the disabled default.
    pub async fn find(&self, provider_code: &str, account: &str) -> Result<ScheduleReport, Error> {
        let provider = self.providers.find(provider_code)?;
        let schedule = schedules::find(&self.pool, &provider.code, account).await?;
        self.require_account(provider, account, schedule.is_some()).await?;
        let Some(schedule) = schedule else {
            return Ok(ScheduleReport {
                provider_code: provider.code.to_string(),
                provider_instance_id: account.to_owned(),
                enabled: false,
                data_types: default_data_types(provider),
                cadence_minutes: DEFAULT_CADENCE_MINUTES,
                lookback_days: DEFAULT_LOOKBACK_DAYS,
                last_successful_from: None,
                last_successful_to: None,
                last_success_at: None,
                last_attempted_at: None,
                failure_count: 0,
                next_run_at: None,
                last_error_message: None,
                checkpoints: Vec::new(),
            });
        };
        let checkpoints = schedules::checkpoints(&self.pool, schedule.id).await?;
        Ok(ScheduleReport::new(schedule, checkpoints))
    }

    pub async fn update(
        &self,
        provider_code: &str,
        account: &str,
        update: ScheduleUpdate,
    ) -> Result<ScheduleReport, Error> {
        let provider = self.providers.find(provider_code)?;
        let existing = schedules::find(&self.pool, &provider.code, account).await?;
        let only_disables = existing.is_some() && update.enabled == Some(false);
        self.require_account(provider, account, only_disables).await?;

        let now = self.clock.now();
        let update = update.or(existing.as_ref());
        let enabled = update.enabled.unwrap_or(false);
        let data_types = update.data_types.unwrap_or_else(|| default_data_types(provider));
        let data_types = validate_data_types(provider, &data_types)?;
        let cadence_minutes = update.cadence_minutes.unwrap_or(DEFAULT_CADENCE_MINUTES);
        require_between("cadenceMinutes", cadence_minutes, 15, 43_200)?;
        let lookback_days = update.lookback_days.unwrap_or(DEFAULT_LOOKBACK_DAYS);
        require_between("lookbackDays", lookback_days, 1, provider.info().max_sync_range_days)?;

        let planned = existing.and_then(|schedule| schedule.next_run_at);
        let settings = ScheduleSettings {
            enabled,
            data_types: &data_types,
            cadence_minutes,
            lookback_days,
            next_run_at: enabled.then(|| planned.unwrap_or(now)),
            reset_failures: enabled && planned.is_none(),
        };
        let mut tx = self.pool.begin().await?;
        schedules::save(&mut tx, &provider.code, account, &settings, now).await?;
        tx.commit().await?;
        self.find(provider_code, account).await
    }

    /// Runs a schedule now. The run continues when the caller goes away.
    pub async fn run_now(&self, provider_code: &str, account: &str) -> Result<ScheduleRunReport, Error> {
        let provider = Arc::clone(self.providers.find(provider_code)?);
        let schedule = schedules::find(&self.pool, &provider.code, account).await?.ok_or_else(|| {
            let message = "Scheduled sync is not configured for this provider account";
            Error::conflict("scheduled_sync_not_configured", message)
        })?;
        let schedules = self.clone();
        self.workload
            .run_to_completion(async move { schedules.run(&provider, &schedule).await })
            .await?
            .ok_or_else(|| {
                let message = "A scheduled sync is already running for this provider account";
                Error::conflict("scheduled_sync_already_running", message)
            })
    }

    /// Runs every schedule whose time has come, one after the other.
    pub async fn run_due(&self) {
        if let Err(cause) = self.try_run_due().await {
            error!(error = %cause, "scheduled_provider_sync_tick_failed");
        }
    }

    async fn try_run_due(&self) -> Result<(), Error> {
        const LIMIT: i64 = 10;
        let due = schedules::due(&self.pool, self.clock.now(), LIMIT).await?;
        for schedule in &due {
            match self.providers.find(schedule.provider.as_str()) {
                Ok(provider) => {
                    self.run(provider, schedule).await?;
                }
                Err(cause) => {
                    let failures = schedule.failure_count + 1;
                    let now = self.clock.now();
                    schedules::mark_failure(&self.pool, schedule.id, failures, None, &cause.to_string(), now)
                        .await?;
                }
            }
        }
        if !due.is_empty() {
            info!(count = due.len(), "scheduled_provider_sync_due_processed");
        }
        Ok(())
    }

    /// `None` when the schedule is already running.
    async fn run(
        &self,
        provider: &Arc<KnownProvider>,
        schedule: &Schedule,
    ) -> Result<Option<ScheduleRunReport>, Error> {
        let key = format!("{}:{}", schedule.provider, schedule.provider_instance_id);
        let Some(_running) = self.running.try_lock(&key) else { return Ok(None) };
        let now = self.clock.now();
        schedules::mark_attempt(&self.pool, schedule.id, now).await?;
        let checkpoints: HashMap<String, Timestamp> = schedules::checkpoints(&self.pool, schedule.id)
            .await?
            .into_iter()
            .filter_map(|checkpoint| Some((checkpoint.data_type, checkpoint.checkpoint_at?)))
            .collect();
        let mut run = ScheduleRunReport {
            provider_code: provider.code.to_string(),
            provider_instance_id: schedule.provider_instance_id.clone(),
            status: SyncStatus::Processed,
            requested_from: None,
            requested_to: None,
            errors: Vec::new(),
            summaries: Vec::new(),
        };
        let mut needs_user = false;
        let selected = self.granted_data_types(provider, schedule).await?;
        if selected.is_empty() {
            let name = provider.info().display_name;
            run.errors.push(format!("Reconnect {name} to grant access to the scheduled data types"));
            needs_user = true;
        }
        for data_type in selected {
            let (from, to) = window(provider, schedule, checkpoints.get(data_type).copied(), now);
            run.requested_from = Some(run.requested_from.map_or(from, |earliest| earliest.min(from)));
            run.requested_to = Some(run.requested_to.map_or(to, |latest| latest.max(to)));
            let request = SyncRequest {
                provider_instance_id: Some(schedule.provider_instance_id.clone()),
                from,
                to,
                data_types: Some(vec![data_type.to_owned()]),
                page_size: None,
                refresh: true,
            };
            match self.engine.sync(provider, &request, None).await {
                Ok(report) => {
                    match report.error_summary() {
                        None => {
                            schedules::mark_data_type_synced(
                                &self.pool,
                                schedule.id,
                                data_type,
                                (from, to),
                                now,
                            )
                            .await?;
                        }
                        Some(errors) => run.errors.push(errors),
                    }
                    needs_user |= report.errors.iter().any(|error| !error.retryable);
                    run.summaries.push(report);
                }
                Err(cause) => {
                    needs_user |= !cause.is_retryable();
                    run.errors.push(format!("{data_type}: {cause}"));
                }
            }
        }
        if run.errors.is_empty() {
            let synced = (run.requested_from.unwrap_or(now), run.requested_to.unwrap_or(now));
            let next = now + TimeDelta::minutes(schedule.cadence_minutes.into());
            schedules::mark_success(&self.pool, schedule.id, synced, next, now).await?;
        } else {
            run.status = SyncStatus::Failed;
            self.record_failure(provider, schedule, &run.errors, needs_user, now).await?;
        }
        Ok(Some(run))
    }

    /// Plans the next attempt. A schedule that only the user can fix is parked after a few failures, and at
    /// once when its account has to be connected again.
    async fn record_failure(
        &self,
        provider: &KnownProvider,
        schedule: &Schedule,
        errors: &[String],
        needs_user: bool,
        now: Timestamp,
    ) -> Result<(), Error> {
        let failures = schedule.failure_count + 1;
        let account = accounts::find(&self.pool, &provider.code, &schedule.provider_instance_id).await?;
        let needs_reauth =
            account.is_some_and(|account| account.account_status == AccountStatus::NeedsReauth);
        let parked = needs_reauth || (needs_user && failures >= FAILURES_BEFORE_PARKING);
        let next = (!parked).then(|| next_run_after_failure(now, failures));
        schedules::mark_failure(&self.pool, schedule.id, failures, next, &errors.join("; "), now).await?;
        warn!(
            provider = %provider.code, provider_instance_id = schedule.provider_instance_id,
            errors = errors.len(), failures, parked, "scheduled_provider_sync_failed"
        );
        Ok(())
    }

    /// The scheduled data types that the account still gives access to. Without a usable account all of them
    /// stay selected, and the sync reports what is wrong.
    async fn granted_data_types<'a>(
        &self,
        provider: &KnownProvider,
        schedule: &'a Schedule,
    ) -> Result<Vec<&'a str>, sqlx::Error> {
        let account = accounts::find(&self.pool, &provider.code, &schedule.provider_instance_id).await?;
        let granted = provider
            .client
            .oauth()
            .zip(account.filter(accounts::Account::can_sync))
            .map(|(oauth, account)| oauth.granted_data_types(&account.scope));
        let is_granted = |code: &str| {
            granted.as_ref().is_none_or(|granted| granted.iter().any(|data_type| data_type.code == code))
        };
        Ok(schedule.data_types.iter().map(String::as_str).filter(|code| is_granted(code)).collect())
    }

    /// `despite_missing_key` keeps the schedule of a provider visible after its API key was removed.
    async fn require_account(
        &self,
        provider: &KnownProvider,
        account: &str,
        despite_missing_key: bool,
    ) -> Result<(), Error> {
        let exists = if provider.client.oauth().is_some() {
            accounts::find(&self.pool, &provider.code, account).await?.is_some()
        } else {
            account == provider.info().default_instance_id
                && (despite_missing_key || provider.is_configured())
        };
        if exists { Ok(()) } else { Err(account_not_found(account)) }
    }
}

/// From the lookback before the checkpoint to now. After a long pause a run stops at the largest range one
/// sync may have, so it still makes progress.
fn window(
    provider: &KnownProvider,
    schedule: &Schedule,
    checkpoint: Option<Timestamp>,
    now: Timestamp,
) -> (Timestamp, Timestamp) {
    let lookback = TimeDelta::days(schedule.lookback_days.into());
    match checkpoint {
        None => (first_sync_from(provider.info(), now, lookback), now),
        Some(at) => {
            let max_range = TimeDelta::days(provider.info().max_sync_range_days.into());
            (at - lookback, now.min(at + max_range))
        }
    }
}

/// Waits 1, 2, 4, ... minutes, at most a day.
fn next_run_after_failure(now: Timestamp, failures: i32) -> Timestamp {
    const LONGEST_WAIT_MINUTES: i64 = 1_440;
    let doublings = (failures - 1).clamp(0, 11);
    now + TimeDelta::minutes(LONGEST_WAIT_MINUTES.min(1 << doublings))
}

fn default_data_types(provider: &KnownProvider) -> Vec<String> {
    provider.info().data_types.iter().map(|data_type| data_type.code.to_owned()).collect()
}

fn validate_data_types(provider: &KnownProvider, data_types: &[String]) -> Result<Vec<String>, Error> {
    let mut issues = Issues::default();
    let mut selected: Vec<String> = Vec::new();
    for code in data_types.iter().map(|code| code.trim()).filter(|code| !code.is_empty()) {
        if provider.info().data_type(code).is_none() {
            issues.report("dataTypes", IssueCode::UnsupportedValue, format!("'{code}' is not supported"));
        } else if !selected.iter().any(|known| known == code) {
            selected.push(code.to_owned());
        }
    }
    if selected.is_empty() && issues.is_empty() {
        issues.report("dataTypes", IssueCode::Required, "must include at least one data type");
    }
    issues.finish(selected).map_err(Error::Validation)
}

fn require_between(field: &str, value: i32, min: i32, max: i32) -> Result<(), Error> {
    if (min..=max).contains(&value) {
        return Ok(());
    }
    Err(Error::invalid(field, IssueCode::OutOfRange, format!("must be between {min} and {max}")))
}

impl ScheduleUpdate {
    fn or(self, existing: Option<&Schedule>) -> Self {
        let Some(existing) = existing else { return self };
        Self {
            enabled: self.enabled.or(Some(existing.enabled)),
            data_types: self.data_types.or_else(|| Some(existing.data_types.clone())),
            cadence_minutes: self.cadence_minutes.or(Some(existing.cadence_minutes)),
            lookback_days: self.lookback_days.or(Some(existing.lookback_days)),
        }
    }
}

impl ScheduleReport {
    fn new(schedule: Schedule, checkpoints: Vec<Checkpoint>) -> Self {
        Self {
            provider_code: schedule.provider.to_string(),
            provider_instance_id: schedule.provider_instance_id,
            enabled: schedule.enabled,
            data_types: schedule.data_types,
            cadence_minutes: schedule.cadence_minutes,
            lookback_days: schedule.lookback_days,
            last_successful_from: schedule.last_successful_from,
            last_successful_to: schedule.last_successful_to,
            last_success_at: schedule.last_success_at,
            last_attempted_at: schedule.last_attempted_at,
            failure_count: schedule.failure_count,
            next_run_at: schedule.next_run_at,
            last_error_message: schedule.last_error_message,
            checkpoints: checkpoints
                .into_iter()
                .map(|checkpoint| CheckpointReport {
                    data_type: checkpoint.data_type,
                    checkpoint_at: checkpoint.checkpoint_at,
                    last_successful_from: checkpoint.last_successful_from,
                    last_successful_to: checkpoint.checkpoint_at,
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use aqt_core::time::parse_instant;

    use super::*;

    #[test]
    fn waits_twice_as_long_after_each_failure_up_to_a_day() {
        let now = parse_instant("2026-01-01T00:00:00Z").expect("instant");
        let wait = |failures| (next_run_after_failure(now, failures) - now).num_minutes();
        assert_eq!([1, 2, 3, 11, 12, 500].map(wait), [1, 2, 4, 1024, 1440, 1440]);
    }
}
