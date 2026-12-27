//! Fetching from providers. Every sync is a row, whether the schedule or a user started it, and one source
//! runs one sync at a time.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};

use aqt_core::facts::Request;
use aqt_core::time::{Clock, Timestamp, utc_day};
use aqt_core::validation::IssueCode;
use aqt_providers::{Answer, ErrorKind, Fetching, Provider, ProviderError, Stream};
use aqt_storage::log::Content;
use aqt_storage::sources::{self, Source, SourceStatus};
use aqt_storage::streams;
use aqt_storage::syncs::{self, StreamReport, Sync, SyncStatus, Trigger};
use aqt_storage::{facts, streams::Stream as StoredStream};
use chrono::{NaiveDate, TimeDelta};
use serde::Deserialize;
use sqlx::PgPool;
use tracing::{error, info, warn};
use utoipa::ToSchema;

use crate::credentials::{Failure, Session};
use crate::heartbeat::Heartbeat;
use crate::sources::unknown_source;
use crate::store::{Incoming, store};
use crate::token_cipher::TokenCipher;
use crate::{Error, Providers, Workload};

/// The first scheduled sync of a stream. A longer history takes a manual sync.
const FIRST_DAYS: TimeDelta = TimeDelta::days(30);
/// Changes are asked for from a little before the last ones, because clocks differ.
const CHANGES_OVERLAP: TimeDelta = TimeDelta::minutes(10);
/// How often a sync may be interrupted without getting anything done.
const MAX_ATTEMPTS: i32 = 3;
const FIRST_RETRY: TimeDelta = TimeDelta::minutes(5);
/// A stream is due this much before a whole cadence has passed. Where a timer wakes the server, the sync would
/// otherwise come due just after the server has gone again.
const EARLY: TimeDelta = TimeDelta::minutes(10);
const REPORTED_EXAMPLES: usize = 10;

/// A sync to start now.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct SyncRequest {
    /// All sources when left out.
    pub source_id: Option<i16>,
    /// All streams of the source when left out.
    pub streams: Option<Vec<String>>,
    /// Where to start, for example years ago for the whole history. When left out, every stream continues where
    /// it was.
    pub first: Option<NaiveDate>,
    /// Today when left out.
    pub last: Option<NaiveDate>,
}

#[derive(Clone)]
pub struct Syncs(Arc<Engine>);

struct Engine {
    pool: PgPool,
    clock: Clock,
    workload: Workload,
    providers: Providers,
    cipher: Arc<TokenCipher>,
    heartbeat: Option<Heartbeat>,
    /// Held while syncs are picked, so that nobody picks the same one.
    picking: tokio::sync::Mutex<()>,
    busy: Mutex<HashSet<i16>>,
}

impl Syncs {
    pub(crate) fn new(
        pool: PgPool,
        clock: Clock,
        workload: Workload,
        providers: Providers,
        cipher: Arc<TokenCipher>,
        heartbeat: Option<Heartbeat>,
    ) -> Self {
        let (picking, busy) = (tokio::sync::Mutex::default(), Mutex::default());
        Self(Arc::new(Engine { pool, clock, workload, providers, cipher, heartbeat, picking, busy }))
    }

    /// Queues syncs and starts them. Returns their IDs.
    pub async fn request(&self, request: SyncRequest) -> Result<Vec<i32>, Error> {
        let pool = &self.0.pool;
        let now = self.0.clock.now();
        let days = days(&request, now.date_naive())?;
        let chosen = match request.source_id {
            Some(id) => {
                let source = sources::find(pool, id).await?.ok_or_else(unknown_source)?;
                if source.status != SourceStatus::Connected {
                    return Err(Error::conflict("Connect this source again before syncing it"));
                }
                vec![source]
            }
            None => sources::list(pool).await?,
        };
        let mut ids = Vec::new();
        for source in chosen {
            let is_ready = source.status == SourceStatus::Connected;
            if !is_ready || self.0.providers.find(&source.provider).is_none() {
                continue;
            }
            let streams = wanted_streams(pool, &source, request.streams.as_deref()).await?;
            if !streams.is_empty() {
                ids.push(syncs::insert(pool, source.id, &streams, days, now).await?);
            }
        }
        if ids.is_empty() {
            return Err(Error::conflict("No connected source has anything to sync"));
        }
        self.wake();
        Ok(ids)
    }

    /// Starts what is due without waiting for it.
    pub fn wake(&self) {
        let syncs = self.clone();
        self.0.workload.spawn(async move { syncs.dispatch().await });
    }

    /// Queues scheduled syncs that are due, and starts queued ones whose source is not busy.
    pub(crate) async fn dispatch(&self) {
        if let Err(cause) = self.try_dispatch().await {
            error!(error = %cause, "sync_dispatch_failed");
        }
    }

    async fn try_dispatch(&self) -> Result<(), sqlx::Error> {
        let engine = &self.0;
        let _picking = engine.picking.lock().await;
        // Read before the queue: a sync that finishes in between looks open, and its source looks busy.
        let mut busy = engine.busy.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let providers: Vec<&str> = engine.providers.iter().map(|provider| provider.code()).collect();
        syncs::insert_due(&engine.pool, &providers, engine.clock.now()).await?;
        for sync in syncs::open(&engine.pool).await? {
            if !busy.insert(sync.source_id) {
                continue;
            }
            let busy = Busy::new(self.clone(), sync.source_id);
            let engine = Arc::clone(engine);
            self.0.workload.spawn(async move {
                let id = sync.id;
                match engine.run(sync).await {
                    Ok(()) => busy.finish(),
                    // The next tick continues it. Doing that at once could go on without a pause.
                    Err(cause) => error!(sync = id, error = %cause, "sync_failed"),
                }
            });
        }
        Ok(())
    }
}

/// Marks a source as busy until it is dropped.
struct Busy {
    syncs: Syncs,
    source_id: i16,
}

impl Busy {
    fn new(syncs: Syncs, source_id: i16) -> Self {
        syncs.0.busy.lock().unwrap_or_else(PoisonError::into_inner).insert(source_id);
        Self { syncs, source_id }
    }

    /// Lets the next sync of the source start.
    fn finish(self) {
        let syncs = self.syncs.clone();
        drop(self);
        syncs.wake();
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.syncs.0.busy.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.source_id);
    }
}

fn days(request: &SyncRequest, today: NaiveDate) -> Result<Option<(NaiveDate, NaiveDate)>, Error> {
    let Some(first) = request.first else {
        return match request.last {
            Some(_) => Err(Error::invalid("first", IssueCode::Required, "is required together with last")),
            None => Ok(None),
        };
    };
    let last = request.last.unwrap_or(today).min(today);
    if first > last {
        return Err(Error::invalid("first", IssueCode::InvalidRange, "must not be after last or today"));
    }
    Ok(Some((first, last)))
}

async fn wanted_streams(
    pool: &PgPool,
    source: &Source,
    requested: Option<&[String]>,
) -> Result<Vec<String>, Error> {
    let known = streams::of_source(pool, source.id).await?;
    let Some(requested) = requested else {
        let enabled = known.into_iter().filter(|stream| stream.enabled && stream.is_offered);
        return Ok(enabled.map(|stream| stream.code).collect());
    };
    for code in requested {
        if !known.iter().any(|stream| stream.code == *code) {
            let message = format!("{} has no stream '{code}'", source.provider);
            return Err(Error::invalid("streams", IssueCode::UnsupportedValue, message));
        }
    }
    Ok(requested.to_vec())
}

/// One stream of a running sync and the requests it needs.
struct Plan {
    stream: &'static Stream,
    stored: StoredStream,
    requests: Vec<Request>,
    /// Whether the requests reach today, so that the result says how the stream is doing.
    is_current: bool,
    /// Whether they start where the stream is synced to, or earlier.
    continues: bool,
}

impl Engine {
    async fn run(&self, sync: Sync) -> Result<(), sqlx::Error> {
        let now = self.clock.now();
        syncs::start(&self.pool, sync.id, now).await?;
        let Some(source) = sources::find(&self.pool, sync.source_id).await? else { return Ok(()) };
        let provider = self.providers.find(&source.provider).cloned();
        let Some(provider) = provider.filter(|_| source.status == SourceStatus::Connected) else {
            return syncs::finish(&self.pool, sync.id, SyncStatus::Failed, &[], now).await;
        };
        let plans = self.plan(&*provider, &source, &sync).await?;
        let requests = plans.iter().map(|plan| plan.requests.len()).sum::<usize>();
        syncs::set_planned(&self.pool, sync.id, i32::try_from(requests).unwrap_or(i32::MAX)).await?;

        let mut reports = Vec::with_capacity(plans.len());
        // A failure that every other stream would run into as well.
        let mut stopped_by = (sync.attempts >= MAX_ATTEMPTS)
            .then(|| "it was interrupted too often without getting anything done".to_owned());
        let session = Session::open(
            self.pool.clone(),
            self.clock.clone(),
            self.workload.clone(),
            Arc::clone(&self.cipher),
            Arc::clone(&provider),
            source.clone(),
        );
        let mut session = match session {
            Ok(session) => Some(session),
            Err(cause) => {
                self.note_refusal(&source, cause.kind).await?;
                stopped_by.get_or_insert(cause.message);
                None
            }
        };
        let mut last_kind = None;
        for plan in plans {
            let mut report = StreamReport { stream: plan.stream.code.to_owned(), ..StreamReport::default() };
            let mut kind = None;
            if let (Some(session), None) = (&mut session, &stopped_by) {
                if let Err(cause) = self.run_stream(session, &provider, &sync, &plan, &mut report).await {
                    warn!(
                        sync = sync.id, provider = provider.code(), stream = plan.stream.code, error = %cause,
                        "stream_failed"
                    );
                    report.error = Some(cause.to_string());
                    kind = cause.kind();
                    self.note_refusal(session.source(), kind.unwrap_or(ErrorKind::Rejected)).await?;
                    // One stream can have a problem of its own. Two in a row show that it is the provider.
                    let is_general = match kind {
                        Some(ErrorKind::CredentialsRefused) => true,
                        Some(ErrorKind::RateLimited | ErrorKind::Unreachable) => kind == last_kind,
                        _ => false,
                    };
                    if is_general {
                        stopped_by = report.error.clone();
                    }
                }
                last_kind = kind;
            } else {
                report.error.clone_from(&stopped_by);
            }
            self.note_result(&source, &sync, &plan, report.error.as_deref()).await?;
            reports.push(report);
        }
        let status = status(&reports);
        syncs::finish(&self.pool, sync.id, status, &reports, self.clock.now()).await?;
        info!(
            sync = sync.id,
            provider = provider.code(),
            status = status.into_str(),
            requests,
            "sync_finished"
        );
        if let (Trigger::Schedule, Some(heartbeat)) = (sync.trigger, &self.heartbeat) {
            heartbeat.send(&self.pool).await?;
        }
        Ok(())
    }

    async fn plan(
        &self,
        provider: &dyn Provider,
        source: &Source,
        sync: &Sync,
    ) -> Result<Vec<Plan>, sqlx::Error> {
        let today = self.clock.now().date_naive();
        let stored = streams::of_source(&self.pool, source.id).await?;
        let wanted = stored.into_iter().filter(|stream| sync.streams.contains(&stream.code));
        Ok(wanted
            .filter_map(|stored| {
                let stream = provider.streams().iter().find(|stream| stream.code == stored.code)?;
                let lookback = TimeDelta::days(source.lookback_days.into());
                let (first, last) = sync.days.unwrap_or_else(|| {
                    let first =
                        stored.synced_until.map_or(today - FIRST_DAYS, |until| until.date_naive() - lookback);
                    (first, today)
                });
                let is_current = last >= today;
                let continues = stored.synced_until.map_or(is_current, |until| utc_day(first).0 <= until);
                let requests = match stream.fetching {
                    Fetching::Days(at_most) => split(first, last, at_most),
                    Fetching::Snapshot => vec![Request::Current],
                    Fetching::Changes => vec![Request::Since(stored.synced_until.map_or(
                        // The first sync reads everything.
                        Timestamp::UNIX_EPOCH,
                        |until| (until - CHANGES_OVERLAP).min(utc_day(first).0),
                    ))],
                };
                Some(Plan { stream, stored, requests, is_current, continues })
            })
            .collect())
    }

    async fn run_stream(
        &self,
        session: &mut Session,
        provider: &Arc<dyn Provider>,
        sync: &Sync,
        plan: &Plan,
        report: &mut StreamReport,
    ) -> Result<(), Failure> {
        let mut unreadable = None;
        for request in &plan.requests {
            let by_days = matches!(request, Request::Days(..));
            let is_done = match request {
                Request::Days(first, last) if sync.is_interrupted => {
                    let (since, today) = (sync.created_at, self.clock.now().date_naive());
                    facts::were_checked_since(&self.pool, plan.stored.id, (*first, *last), since, today)
                        .await?
                }
                _ => false,
            };
            let mut is_new = false;
            if !is_done {
                let is_continuous = unreadable.is_none();
                let result =
                    match self.run_request(session, provider, plan, request, is_continuous, report).await {
                        Err(Failure::Provider(error)) if error.kind == ErrorKind::InvalidAnswer => {
                            match request {
                                Request::Days(first, last) if first < last => {
                                    self.retry_days(session, provider, plan, request, is_continuous, report)
                                        .await
                                }
                                _ => Err(Failure::Provider(error)),
                            }
                        }
                        result => result,
                    };
                match result {
                    // The other days may be fine, and the next sync starts at this one again.
                    Err(Failure::Provider(error)) if error.kind == ErrorKind::InvalidAnswer => {
                        if let (Request::Days(first, _), true) = (request, plan.continues && is_continuous) {
                            streams::advance(&self.pool, plan.stored.id, utc_day(*first).0).await?;
                        }
                        unreadable.get_or_insert(error);
                    }
                    result => {
                        result?;
                        // What an interrupted sync repeats is no progress.
                        is_new = by_days || !sync.is_interrupted;
                    }
                }
            }
            syncs::count_completed(&self.pool, sync.id, is_new).await?;
        }
        unreadable.map_or(Ok(()), |error| Err(error.into()))
    }

    /// A bad item can make a multi-day answer incomplete without telling us its day. Retry each day so the good
    /// ones still make progress while the bad day remains pending.
    async fn retry_days(
        &self,
        session: &mut Session,
        provider: &Arc<dyn Provider>,
        plan: &Plan,
        range: &Request,
        mut is_continuous: bool,
        report: &mut StreamReport,
    ) -> Result<(), Failure> {
        let Request::Days(first, last) = range else { unreachable!("only day ranges are retried") };
        let mut day = *first;
        let mut unreadable = None;
        while day <= *last {
            let request = Request::Days(day, day);
            match self.run_request(session, provider, plan, &request, is_continuous, report).await {
                Ok(()) => {}
                Err(Failure::Provider(error)) if error.kind == ErrorKind::InvalidAnswer => {
                    is_continuous = false;
                    unreadable.get_or_insert(error);
                }
                Err(error) => return Err(error),
            }
            day += TimeDelta::days(1);
        }
        unreadable.map_or(Ok(()), |error| Err(Failure::Provider(error)))
    }

    async fn run_request(
        &self,
        session: &mut Session,
        provider: &Arc<dyn Provider>,
        plan: &Plan,
        request: &Request,
        is_continuous: bool,
        report: &mut StreamReport,
    ) -> Result<(), Failure> {
        let asked_at = self.clock.now();
        let pages = session.fetch(plan.stream.code, request).await?;
        let answer = Answer { request: request.clone(), received_at: self.clock.now(), pages };
        let synced_until = plan.synced_until(request, asked_at).filter(|_| is_continuous);
        let stream_id = plan.stored.id;

        let (provider, stream) = (Arc::clone(provider), plan.stream.code);
        let read = tokio::task::spawn_blocking(move || {
            let json = serde_json::to_vec(&answer.pages).expect("pages always serialize");
            let normalized = provider.normalize(stream, &answer);
            (Content::new(&json), normalized, answer.received_at)
        });
        let (content, normalized, received_at) = read
            .await
            .map_err(|_| ProviderError::invalid_answer("reading the answer failed, which is a bug"))?;
        let (content, normalized) = (content?, normalized?);
        report.skipped += normalized.skipped.len();
        let room = REPORTED_EXAMPLES.saturating_sub(report.examples.len());
        report.examples.extend(normalized.skipped.iter().take(room).cloned());
        let source = session.source();
        let incoming = Incoming {
            stream_id,
            source: (&source.provider, &source.account),
            request,
            received_at,
            content: &content,
            normalized,
            synced_until,
        };
        let applied = store(&self.pool, incoming).await?;
        report.added += applied.added;
        report.removed += applied.removed;
        report.held_back += applied.held_back;
        Ok(())
    }

    /// Stops the schedule of a source whose credentials are refused, until the user connects it again.
    async fn note_refusal(&self, source: &Source, kind: ErrorKind) -> Result<(), sqlx::Error> {
        if kind == ErrorKind::CredentialsRefused && sources::mark_refused(&self.pool, source).await? {
            warn!(source = source.id, provider = source.provider, "source_needs_reauth");
        }
        Ok(())
    }

    async fn note_result(
        &self,
        source: &Source,
        sync: &Sync,
        plan: &Plan,
        error: Option<&str>,
    ) -> Result<(), sqlx::Error> {
        if !plan.is_current {
            return Ok(());
        }
        let now = self.clock.now();
        let cadence = TimeDelta::minutes(source.cadence_minutes.into());
        match error {
            None => {
                // Counted from the start of the sync, so that all of its streams are due together again.
                let next = sync.created_at + cadence - EARLY.min(cadence / 10);
                streams::succeeded(&self.pool, plan.stored.id, now, next).await
            }
            Some(error) => {
                let next = now + retry_after(plan.stored.failures, cadence);
                streams::failed(&self.pool, plan.stored.id, error, next).await
            }
        }
    }
}

impl Plan {
    /// How far the stream is synced once a request is stored.
    fn synced_until(&self, request: &Request, asked_at: Timestamp) -> Option<Timestamp> {
        match request {
            Request::Days(_, last) if self.continues => Some(utc_day(*last).1.min(asked_at)),
            Request::Since(_) => Some(asked_at),
            _ => None,
        }
    }
}

fn split(first: NaiveDate, last: NaiveDate, at_most: u16) -> Vec<Request> {
    let mut requests = Vec::new();
    let mut start = first;
    while start <= last {
        let end = last.min(start + TimeDelta::days(i64::from(at_most) - 1));
        requests.push(Request::Days(start, end));
        start = end + TimeDelta::days(1);
    }
    requests
}

/// Waits 5, 10, 20, ... minutes, and at most as long as after a success.
fn retry_after(failures: i32, cadence: TimeDelta) -> TimeDelta {
    (FIRST_RETRY * (1 << failures.clamp(0, 10))).min(cadence)
}

fn status(reports: &[StreamReport]) -> SyncStatus {
    match reports.iter().filter(|report| report.error.is_some()).count() {
        0 => SyncStatus::Succeeded,
        failed if failed == reports.len() => SyncStatus::Failed,
        _ => SyncStatus::Partial,
    }
}
