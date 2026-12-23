use std::sync::{Arc, Mutex};
use std::time::Duration;

use aqt_core::ingestion::{IngestionBatchRequest, InvalidRecords, Snapshot};
use aqt_core::status::ReplayJobStatus;
use aqt_core::time::{Clock, Timestamp, parse_instant};
use aqt_core::validation::ValidationIssue;
use aqt_providers::{
    Connection, DataType, Fetched, OAuth, OAuthSettings, Provider, ProviderError, ProviderInfo, Tokens,
    Window, Windowing,
};
use aqt_services::connections::Callback;
use aqt_services::ingestion::{IngestionReport, ingest};
use aqt_services::replay::{ReplayJobReport, ReplayRequest};
use aqt_services::{App, Error};
use aqt_storage::catalog;
use async_trait::async_trait;
use chrono::TimeDelta;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::sync::Semaphore;

pub fn at(instant: &str) -> Timestamp {
    parse_instant(instant).expect("an instant")
}

/// An application on its own database, with a clock that only moves when told to.
pub struct Fixture {
    pub pool: PgPool,
    pub app: App,
    now: Arc<Mutex<Timestamp>>,
}

impl Fixture {
    pub async fn new(pool: PgPool) -> Self {
        Self::with_providers(pool, Vec::new()).await
    }

    pub async fn with_providers(pool: PgPool, clients: Vec<Box<dyn Provider>>) -> Self {
        catalog::sync(&pool).await.expect("catalog");
        let now = Arc::new(Mutex::new(at("2026-05-01T12:00:00Z")));
        let clock = Clock::from_fn({
            let now = Arc::clone(&now);
            move || *now.lock().expect("clock")
        });
        Self { app: App::new(pool.clone(), clock, clients), pool, now }
    }

    pub fn advance(&self, by: TimeDelta) {
        *self.now.lock().expect("clock") += by;
    }

    pub async fn ingest(&self, provider: &str, records: Value) -> IngestionReport {
        self.try_ingest(batch(provider, records), None).await.expect("ingested")
    }

    pub async fn try_ingest(
        &self,
        batch: Value,
        snapshot: Option<Snapshot>,
    ) -> Result<IngestionReport, Error> {
        let request: IngestionBatchRequest = serde_json::from_str(&batch.to_string()).expect("a batch");
        let batch = request.validate(InvalidRecords::Refuse).map_err(Error::Validation)?;
        ingest(&self.pool, batch, snapshot, self.app.clock.now()).await
    }

    /// Runs a replay to its end.
    pub async fn replay(&self, request: ReplayRequest) -> ReplayJobReport {
        let job = self.app.replays.start(request, None).await.expect("a replay job");
        self.settle().await;
        let job = self.app.replays.find(&job.job_id).await.expect("the job");
        assert_eq!(job.status, ReplayJobStatus::Completed, "{:?}", job.error_message);
        job
    }

    pub async fn wipe_and_replay(&self) -> ReplayJobReport {
        self.replay(ReplayRequest { wipe: true, ..ReplayRequest::default() }).await
    }

    /// Waits for the background jobs.
    pub async fn settle(&self) {
        self.app.workload.wait_until_idle(Duration::ZERO).await;
    }

    pub async fn count(&self, from_where: &str) -> i64 {
        self.value(&format!("SELECT count(*) FROM {from_where}")).await
    }

    pub async fn value<T>(&self, sql: &str) -> T
    where
        T: for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres> + Send + Unpin,
    {
        let sql = sqlx::AssertSqlSafe(sql.to_owned());
        sqlx::query_scalar(sql).fetch_one(&self.pool).await.expect("a value")
    }

    pub async fn execute(&self, sql: &'static str) {
        sqlx::raw_sql(sql).execute(&self.pool).await.expect("a statement");
    }

    /// The canonical steps of each day.
    pub async fn steps_by_day(&self) -> Value {
        self.value(
            "SELECT coalesce(jsonb_object_agg(date, steps), '{}')
             FROM (SELECT date, sum(value)::int AS steps FROM canonical_step_day_bucket_contributions GROUP BY date)",
        )
        .await
    }

    /// Everything the projections hold, without the ids and times that a rebuild changes.
    pub async fn projections(&self) -> Value {
        const TABLES: [&str; 11] = [
            "step_samples",
            "sleep_sessions",
            "sleep_stages",
            "sleep_summaries",
            "activity_summaries",
            "daily_metric_values",
            "blood_pressure_measurements",
            "scalar_samples",
            "record_details",
            "canonical_step_samples",
            "canonical_step_day_bucket_contributions",
        ];
        let mut projections = serde_json::Map::new();
        for table in TABLES {
            let rows = self
                .value(&format!(
                    "SELECT coalesce(jsonb_agg(row ORDER BY row::text), '[]') FROM (
                         SELECT to_jsonb(t) - '{{id,created_at,computed_at,sleep_session_id,step_sample_id}}'::text[]
                         FROM {table} t
                     ) AS stored(row)"
                ))
                .await;
            projections.insert(table.to_owned(), rows);
        }
        projections.into()
    }

    /// Connects an account of [`FakeProvider`].
    pub async fn connect_account(&self) {
        let started = self.app.connections.start(FAKE.code).await.expect("started");
        let state = Some(started.authorization_url);
        let callback = Callback { code: Some("code".into()), state, error: None };
        self.app.connections.complete(FAKE.code, callback).await.expect("connected");
    }
}

pub fn batch(provider: &str, records: Value) -> Value {
    json!({
        "provider": provider, "providerInstanceId": "me", "ingestedAt": "2026-05-01T12:00:00Z",
        "sourcePayload": {}, "records": records,
    })
}

pub fn steps(id: &str, from: &str, to: &str, steps: i32) -> Value {
    json!({"type": "step_interval", "providerRecordId": id, "startAt": from, "endAt": to, "steps": steps})
}

pub fn weight(id: &str, measured_at: &str, value: f64) -> Value {
    json!({
        "type": "scalar", "providerRecordId": id, "measuredAt": measured_at, "metricType": "weight", "value": value,
    })
}

pub static FAKE: ProviderInfo = ProviderInfo {
    code: "fake",
    display_name: "Fake",
    vendor: "Fake Inc",
    setup_advice: "Configure Fake.",
    default_instance_id: "fake-me",
    data_types: &[
        DataType { code: "days", cache_key: "days:v1", windowing: Windowing::UtcDays, always_refresh: false },
        DataType {
            code: "clipped",
            cache_key: "clipped:v1",
            windowing: Windowing::ClippedUtcDays,
            always_refresh: false,
        },
        DataType {
            code: "whole",
            cache_key: "whole:v1",
            windowing: Windowing::FullRange,
            always_refresh: true,
        },
    ],
    max_sync_range_days: 31,
    supports_page_size: false,
    reports_empty_data_types: true,
    syncs_whole_history_first: false,
};

type FetchAnswer = Box<dyn Fn(&str, &Window) -> Result<Fetched, ProviderError> + Send + Sync>;
type RefreshAnswer = Box<dyn Fn() -> Result<Tokens, ProviderError> + Send + Sync>;

/// A provider whose answers a test decides. It knows the access token `access-1` after connecting.
pub struct FakeProvider {
    settings: OAuthSettings,
    fetch: FetchAnswer,
    refresh: RefreshAnswer,
    calls: Arc<Calls>,
}

pub struct Calls {
    /// The access token, data type and start of every fetched window.
    pub fetches: Mutex<Vec<(String, &'static str, Timestamp)>>,
    pub refreshes: Mutex<usize>,
    /// Every call to the provider takes a permit.
    gate: Semaphore,
}

impl Calls {
    pub fn fetches(&self) -> usize {
        self.fetches.lock().expect("fetches").len()
    }

    pub fn refreshes(&self) -> usize {
        *self.refreshes.lock().expect("refreshes")
    }

    /// Keeps the provider from answering until [`Self::answer_all`].
    pub fn hold_answers(&self) {
        self.gate.forget_permits(Semaphore::MAX_PERMITS);
    }

    pub fn answer_all(&self) {
        self.gate.add_permits(1_000);
    }

    /// Waits until the provider was asked for this many windows and tokens.
    pub async fn wait_for(&self, calls: usize) {
        while self.fetches() + self.refreshes() < calls {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

impl FakeProvider {
    pub fn new(
        fetch: impl Fn(&str, &Window) -> Result<Fetched, ProviderError> + Send + Sync + 'static,
    ) -> (Self, Arc<Calls>) {
        let calls = Arc::new(Calls {
            fetches: Mutex::default(),
            refreshes: Mutex::default(),
            gate: Semaphore::new(1_000),
        });
        let setting = || "set".to_owned();
        let settings = OAuthSettings {
            client_id: setting(),
            client_secret: setting(),
            redirect_uri: setting(),
            token_encryption_key: setting(),
            api_base_url: setting(),
            token_url: setting(),
            authorization_url: setting(),
        };
        let provider = Self {
            settings,
            fetch: Box::new(fetch),
            refresh: Box::new(|| Ok(tokens("access-2"))),
            calls: Arc::clone(&calls),
        };
        (provider, calls)
    }

    pub fn on_refresh(
        self,
        refresh: impl Fn() -> Result<Tokens, ProviderError> + Send + Sync + 'static,
    ) -> Self {
        Self { refresh: Box::new(refresh), ..self }
    }
}

pub fn tokens(access_token: &str) -> Tokens {
    Tokens {
        access_token: access_token.to_owned(),
        refresh_token: Some(format!("refresh for {access_token}")),
        token_type: "Bearer".into(),
        expires_at: at("2027-01-01T00:00:00Z"),
        scope: None,
    }
}

/// A fetched window with these records, which also count as the source records.
pub fn fetched(records: Value) -> Fetched {
    let Value::Array(source_records) = records else { panic!("expected an array of records") };
    let records = source_records
        .iter()
        .map(|record| serde_json::from_value(record.clone()).expect("a record"))
        .collect();
    Fetched { source_records, records, ..Fetched::default() }
}

#[async_trait]
impl Provider for FakeProvider {
    fn info(&self) -> &'static ProviderInfo {
        &FAKE
    }

    fn missing_settings(&self) -> Vec<ValidationIssue> {
        Vec::new()
    }

    fn oauth(&self) -> Option<&dyn OAuth> {
        Some(self)
    }

    async fn fetch(&self, access_token: &str, window: &Window) -> Result<Fetched, ProviderError> {
        let call = (access_token.to_owned(), window.data_type.code, window.from);
        self.calls.fetches.lock().expect("fetches").push(call);
        self.calls.gate.acquire().await.expect("an open gate").forget();
        (self.fetch)(access_token, window)
    }
}

#[async_trait]
impl OAuth for FakeProvider {
    fn settings(&self) -> &OAuthSettings {
        &self.settings
    }

    fn authorization_url(&self, state: &str) -> String {
        state.to_owned()
    }

    async fn exchange_code(&self, _code: &str, _now: Timestamp) -> Result<Connection, ProviderError> {
        Ok(Connection {
            provider_user_id: "user".into(),
            provider_instance_id: FAKE.default_instance_id.into(),
            access_token: "access-1".into(),
            refresh_token: "refresh-1".into(),
            token_type: "Bearer".into(),
            expires_at: at("2027-01-01T00:00:00Z"),
            scope: "everything".into(),
        })
    }

    async fn refresh(&self, _refresh_token: &str, _now: Timestamp) -> Result<Tokens, ProviderError> {
        *self.calls.refreshes.lock().expect("refreshes") += 1;
        self.calls.gate.acquire().await.expect("an open gate").forget();
        (self.refresh)()
    }

    fn granted_data_types(&self, _scope: &str) -> Vec<&'static DataType> {
        FAKE.data_types.iter().collect()
    }
}
