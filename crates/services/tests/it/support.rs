use std::sync::{Arc, Mutex};
use std::time::Duration;

use aqt_core::facts::{Fact, Invalid, Normalized, Quantity, Reading, Request};
use aqt_core::metrics::STEPS;
use aqt_core::time::{Clock, Timestamp, Zone, parse_date, parse_instant, utc_day_start};
use aqt_providers::{Access, Answer, ErrorKind, Fetching, Page, Provider, ProviderError, Stream};
use aqt_services::{App, Settings};
use async_trait::async_trait;
use chrono::{NaiveDate, TimeDelta};
use serde_json::value::to_raw_value;
use serde_json::{Value, json};
use sqlx::PgPool;

pub const NOW: &str = "2026-04-10T12:00:00Z";

static STREAMS: &[Stream] = &[
    Stream { code: "steps", fetching: Fetching::Days(7) },
    Stream { code: "naps", fetching: Fetching::Days(31) },
];

/// A provider whose answers the tests decide. It answers every requested day with the steps set for it.
#[derive(Default)]
pub struct Fake(Mutex<State>);

#[derive(Default)]
struct State {
    requests: Vec<(String, Request)>,
    steps: Vec<(NaiveDate, Value)>,
    failure: Option<(&'static str, ErrorKind)>,
    normalize_failure: bool,
    normalized_steps: Option<Value>,
}

impl Fake {
    pub fn set_steps(&self, date: &str, steps: impl Into<Value>) {
        let date = day(date);
        let steps = steps.into();
        let mut state = self.0.lock().unwrap();
        state.steps.retain(|(known, _)| *known != date);
        state.steps.push((date, steps));
    }

    /// Answers without a day from now on, as if the provider had lost it.
    pub fn forget(&self, date: &str) {
        self.0.lock().unwrap().steps.retain(|(known, _)| *known != day(date));
    }

    /// Lets a stream fail from now on, or no stream at all.
    pub fn fail(&self, failure: Option<(&'static str, ErrorKind)>) {
        self.0.lock().unwrap().failure = failure;
    }

    pub fn fail_normalize(&self, failing: bool) {
        self.0.lock().unwrap().normalize_failure = failing;
    }

    pub fn set_normalized_steps(&self, steps: impl Into<Value>) {
        self.0.lock().unwrap().normalized_steps = Some(steps.into());
    }

    /// What was asked for one stream since the last call.
    pub fn take_requests(&self, stream: &str) -> Vec<Request> {
        let requests = std::mem::take(&mut self.0.lock().unwrap().requests);
        requests.into_iter().filter(|(code, _)| code == stream).map(|(_, request)| request).collect()
    }
}

#[async_trait]
impl Provider for Fake {
    fn code(&self) -> &'static str {
        "fake"
    }

    fn name(&self) -> &'static str {
        "Fake"
    }

    fn streams(&self) -> &'static [Stream] {
        STREAMS
    }

    fn access(&self) -> Access<'_> {
        Access::Key { account: "me", is_configured: true }
    }

    async fn fetch(&self, stream: &str, request: &Request, _: &str) -> Result<Vec<Page>, ProviderError> {
        let mut state = self.0.lock().unwrap();
        state.requests.push((stream.to_owned(), request.clone()));
        if let Some((_, kind)) = state.failure.filter(|(failing, _)| *failing == stream) {
            return Err(ProviderError::new(kind, "it failed"));
        }
        let Request::Days(first, last) = request else { panic!("{request:?}") };
        let wanted =
            state.steps.iter().filter(|(date, _)| stream == "steps" && first <= date && date <= last);
        let days: Vec<_> = wanted.map(|(date, steps)| json!({"date": date, "steps": steps})).collect();
        Ok(vec![Page { call: stream.to_owned(), body: to_raw_value(&days).unwrap() }])
    }

    fn normalize(&self, _: &str, answer: &Answer) -> Result<Normalized, ProviderError> {
        let state = self.0.lock().unwrap();
        if state.normalize_failure {
            return Err(ProviderError::invalid_answer("the test normalizer failed"));
        }
        let normalized_steps = state.normalized_steps.clone();
        drop(state);
        let Request::Days(first, last) = answer.request else { panic!("only days are requested") };
        let mut reading = Reading::default();
        for day in serde_json::from_str::<Vec<Value>>(answer.pages[0].body.get()).unwrap() {
            let start = utc_day_start(parse_date(day["date"].as_str().unwrap()).unwrap());
            let fact = normalized_steps
                .as_ref()
                .and_then(Value::as_f64)
                .or_else(|| day["steps"].as_f64())
                .ok_or_else(|| Invalid::from("steps are not a number"));
            let end = start + TimeDelta::hours(1);
            reading.add(None, fact.and_then(|steps| Fact::interval(Quantity::of(STEPS), start, end, steps)));
        }
        Normalized::by_day(first..=last, reading).map_err(ProviderError::invalid_answer)
    }
}

pub fn day(date: &str) -> NaiveDate {
    parse_date(date).unwrap()
}

pub fn days(first: &str, last: &str) -> Request {
    Request::Days(day(first), day(last))
}

pub struct Server {
    pub app: App,
    pub fake: Arc<Fake>,
    now: Arc<Mutex<Timestamp>>,
}

/// Starts the application as it runs in production, with a clock that the test moves.
pub async fn start(pool: PgPool) -> Server {
    start_with(pool, Arc::default()).await
}

pub async fn start_with(pool: PgPool, fake: Arc<Fake>) -> Server {
    let now = Arc::new(Mutex::new(parse_instant(NOW).unwrap()));
    let clock = Clock::from_fn({
        let now = Arc::clone(&now);
        move || *now.lock().unwrap()
    });
    let provider: Arc<dyn Provider> = Arc::clone(&fake) as _;
    let app = App::new(
        pool,
        clock,
        reqwest::Client::new(),
        vec![provider],
        Settings { zone: Zone::UTC, encryption_key: "secret".to_owned(), heartbeat_url: None },
    );
    app.start().await.unwrap();
    let server = Server { app, fake, now };
    server.settle().await;
    server
}

impl Server {
    /// Waits until no job runs any more.
    pub async fn settle(&self) {
        const LIMIT: Duration = Duration::from_secs(20);
        let idle = self.app.workload.wait_until_idle(Duration::from_millis(40));
        tokio::time::timeout(LIMIT, idle).await.expect("the jobs should finish");
    }

    /// Moves the clock and lets the syncs run that are due by then.
    pub async fn pass(&self, time: TimeDelta) {
        *self.now.lock().unwrap() += time;
        self.app.syncs.wake();
        self.settle().await;
    }

    pub async fn sync(&self, request: aqt_services::syncs::SyncRequest) {
        self.app.syncs.request(request).await.unwrap();
        self.settle().await;
    }

    /// The steps of every day that has some, from the buckets.
    pub async fn steps(&self) -> Vec<(NaiveDate, f64)> {
        sqlx::query_as(
            "SELECT (at AT TIME ZONE 'UTC')::date AS day, sum(sum) FROM buckets GROUP BY day ORDER BY day",
        )
        .fetch_all(&self.app.pool)
        .await
        .unwrap()
    }

    pub async fn count(&self, table: &str) -> i64 {
        let query = sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}"));
        sqlx::query_scalar(query).fetch_one(&self.app.pool).await.unwrap()
    }

    /// The status of the last sync, and its report by stream.
    pub async fn last_sync(&self) -> (String, Value) {
        sqlx::query_as("SELECT status, report FROM syncs ORDER BY id DESC LIMIT 1")
            .fetch_one(&self.app.pool)
            .await
            .unwrap()
    }
}
