use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aqt_core::status::{AccountStatus, SyncStatus};
use aqt_providers::{ErrorKind, Fetched, ProviderError};
use aqt_services::Error;
use aqt_services::sync::{SyncEngine, SyncReport, SyncRequest};
use chrono::TimeDelta;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::support::{Calls, FAKE, FakeProvider, Fixture, at, fetched, steps, tokens};

struct Syncs {
    fixture: Fixture,
    engine: SyncEngine,
    calls: Arc<Calls>,
}

impl Syncs {
    async fn new(pool: PgPool, (provider, calls): (FakeProvider, Arc<Calls>)) -> Self {
        let fixture = Fixture::with_providers(pool, vec![Box::new(provider)]).await;
        fixture.connect_account().await;
        let (pool, clock) = (fixture.pool.clone(), fixture.app.clock.clone());
        let engine = SyncEngine::new(pool, clock, fixture.app.workload.clone());
        Self { fixture, engine, calls }
    }

    async fn sync(&self, request: &SyncRequest) -> Result<SyncReport, Error> {
        let provider = self.fixture.app.providers.find(FAKE.code).expect("the provider");
        self.engine.sync(provider, request, None).await
    }
}

fn request(data_type: &str, from: &str, to: &str) -> SyncRequest {
    SyncRequest {
        provider_instance_id: None,
        from: at(from),
        to: at(to),
        data_types: Some(vec![data_type.to_owned()]),
        page_size: None,
        refresh: false,
    }
}

fn day() -> SyncRequest {
    request("days", "2026-04-19T00:00:00Z", "2026-04-20T00:00:00Z")
}

fn refresh(request: SyncRequest) -> SyncRequest {
    SyncRequest { refresh: true, ..request }
}

fn walk(count: i32) -> Value {
    steps("walk", "2026-04-19T08:00:00Z", "2026-04-19T09:00:00Z", count)
}

/// A provider that answers every window with the current records.
fn answering(records: Value) -> ((FakeProvider, Arc<Calls>), Arc<Mutex<Value>>) {
    let records = Arc::new(Mutex::new(records));
    let answer = Arc::clone(&records);
    (FakeProvider::new(move |_, _| Ok(fetched(answer.lock().expect("records").clone()))), records)
}

fn failing(kind: ErrorKind) -> (FakeProvider, Arc<Calls>) {
    FakeProvider::new(move |_, _| Err(ProviderError::new(kind, "fake_down", "secret upstream detail")))
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_stored_window_is_fetched_again_only_by_a_refresh(pool: PgPool) {
    let (provider, records) = answering(json!([]));
    let syncs = Syncs::new(pool, provider).await;
    let first = syncs.sync(&day()).await.expect("synced");
    assert_eq!((first.batches.len(), first.empty_data_types.len()), (1, 1));
    assert!(!first.batches[0].duplicate_batch);
    assert!(syncs.sync(&day()).await.expect("synced").batches[0].duplicate_batch);
    assert_eq!(syncs.calls.fetches(), 1);

    *records.lock().expect("records") = json!([walk(100)]);
    let late = syncs.sync(&refresh(day())).await.expect("synced");
    assert_eq!(late.batches[0].ingestion_records_stored, 1);
    // The open day grows, but the content is the same.
    let longer = SyncRequest { to: at("2026-04-19T23:00:00Z"), ..refresh(day()) };
    let unchanged = syncs.sync(&longer).await.expect("synced");
    assert_eq!(
        (unchanged.batches[0].duplicate_batch, unchanged.batches[0].batch_id),
        (true, late.batches[0].batch_id)
    );
    assert_eq!(syncs.calls.fetches(), 3);
    assert_eq!(syncs.fixture.steps_by_day().await, json!({"2026-04-19": 100}));
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_window_counts_as_changed_when_its_record_moved_in_the_meantime(pool: PgPool) {
    let (provider, _records) = answering(json!([walk(100)]));
    let syncs = Syncs::new(pool, provider).await;
    let first = syncs.sync(&refresh(day())).await.expect("synced").batches[0].batch_id;
    let moved = json!([steps("walk", "2026-04-20T08:00:00Z", "2026-04-20T09:00:00Z", 100)]);
    let mut batch = crate::support::batch(FAKE.code, moved);
    batch["providerInstanceId"] = FAKE.default_instance_id.into();
    syncs.fixture.try_ingest(batch, None).await.expect("ingested");
    let returned = syncs.sync(&refresh(day())).await.expect("synced");
    assert!(!returned.batches[0].duplicate_batch && returned.batches[0].batch_id != first);
    assert_eq!(syncs.fixture.steps_by_day().await, json!({"2026-04-19": 100}));
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_window_without_usable_records_is_not_marked_as_done(pool: PgPool) {
    let provider = FakeProvider::new(|_, _| {
        Ok(Fetched { source_records: vec![json!({"unknown": true})], ..Fetched::default() })
    });
    let syncs = Syncs::new(pool, provider).await;
    for _ in 0..2 {
        assert_eq!(syncs.sync(&day()).await.expect("synced").batches, []);
    }
    assert_eq!(syncs.calls.fetches(), 2);
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn deferred_records_reopen_a_window_that_a_running_sync_completes(pool: PgPool) {
    let provider = FakeProvider::new(|_, window| {
        let is_refresh = window.to == at("2026-04-20T00:00:00Z");
        Ok(Fetched { has_deferred_records: is_refresh, ..fetched(json!([walk(100)])) })
    });
    let syncs = Syncs::new(pool, provider).await;
    let manual = SyncRequest { to: at("2026-04-19T10:00:00Z"), ..day() };
    syncs.sync(&manual).await.expect("synced");
    syncs.sync(&refresh(day())).await.expect("synced");
    syncs.sync(&manual).await.expect("synced");
    assert_eq!(syncs.calls.fetches(), 3);
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn overlapping_syncs_of_a_clipped_day_write_in_the_order_they_started(pool: PgPool) {
    let provider = FakeProvider::new(|_, window| {
        let count = if window.from == at("2026-04-19T01:00:00Z") { 100 } else { 200 };
        Ok(fetched(json!([walk(count)])))
    });
    let syncs = Syncs::new(pool, provider).await;
    let clipped = |from| request("clipped", from, "2026-04-20T00:00:00Z");
    let (first, second) = (clipped("2026-04-19T01:00:00Z"), clipped("2026-04-19T00:00:00Z"));
    syncs.calls.hold_answers();
    let (first, second) = tokio::join!(syncs.sync(&first), async {
        syncs.calls.wait_for(1).await;
        let answer = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            syncs.calls.answer_all();
        };
        tokio::join!(syncs.sync(&second), answer).0
    });
    assert_ne!(first.expect("synced").batches[0].batch_id, second.expect("synced").batches[0].batch_id);
    assert_eq!(syncs.fixture.steps_by_day().await, json!({"2026-04-19": 200}));
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn the_last_record_of_a_repeated_id_is_stored(pool: PgPool) {
    let (provider, _) = answering(json!([walk(100), walk(300)]));
    let syncs = Syncs::new(pool, provider).await;
    let report = syncs.sync(&day()).await.expect("synced");
    assert_eq!(report.batches[0].records_received, 1);
    assert_eq!(syncs.fixture.steps_by_day().await, json!({"2026-04-19": 300}));
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_failed_token_refresh_costs_one_window(pool: PgPool) {
    let (provider, calls) = FakeProvider::new(|token, _| match token {
        "access-2" => Ok(fetched(json!([]))),
        _ => Err(ProviderError::new(ErrorKind::Unauthorized, "fake_unauthorized", "refused")),
    });
    let is_first = AtomicBool::new(true);
    let provider = provider.on_refresh(move || match is_first.swap(false, Ordering::Relaxed) {
        true => Err(ProviderError::new(ErrorKind::Retryable, "fake_down", "timed out")),
        false => Ok(tokens("access-2")),
    });
    let syncs = Syncs::new(pool, (provider, calls)).await;
    let report = syncs.sync(&request("days", "2026-04-17T00:00:00Z", "2026-04-20T00:00:00Z")).await;
    assert_eq!(report.expect("synced").batches.len(), 2);
    assert_eq!(syncs.calls.refreshes(), 2);
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn parallel_syncs_replace_a_refused_token_once(pool: PgPool) {
    let provider = FakeProvider::new(|token, _| match token {
        "access-2" => Ok(fetched(json!([walk(100)]))),
        _ => Err(ProviderError::new(ErrorKind::Unauthorized, "fake_unauthorized", "refused")),
    });
    let syncs = Syncs::new(pool, provider).await;
    let (days, whole) = (day(), request("whole", "2026-04-19T00:00:00Z", "2026-04-20T00:00:00Z"));
    syncs.calls.hold_answers();
    let (days, whole, ()) = tokio::join!(syncs.sync(&days), syncs.sync(&whole), async {
        syncs.calls.wait_for(2).await;
        syncs.calls.answer_all();
    });
    assert_eq!((days.expect("synced").errors, whole.expect("synced").errors), (Vec::new(), Vec::new()));
    assert_eq!((syncs.calls.refreshes(), syncs.calls.fetches()), (1, 4));
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_refused_refresh_token_waits_for_the_user(pool: PgPool) {
    let (provider, calls) = answering(json!([])).0;
    let provider = provider.on_refresh(|| {
        Err(ProviderError::new(ErrorKind::InvalidRefreshToken, "fake_token", "secret detail"))
    });
    let syncs = Syncs::new(pool, (provider, calls)).await;
    syncs.fixture.advance(TimeDelta::days(365));
    for _ in 0..2 {
        let error = syncs.sync(&day()).await.expect_err("needs the user");
        assert!(matches!(&error, Error::Conflict { code, .. } if code == "fake_needs_reauth"), "{error:?}");
        assert_eq!(error.to_string(), "Fake needs reconnect before syncing");
    }
    assert_eq!((syncs.calls.refreshes(), syncs.calls.fetches()), (1, 0));
    assert_eq!(syncs.fixture.count("provider_sync_runs").await, 0);
    let status: AccountStatus =
        syncs.fixture.value("SELECT account_status FROM provider_oauth_accounts").await;
    assert_eq!(status, AccountStatus::NeedsReauth);
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn tokens_of_a_disconnected_account_are_not_saved(pool: PgPool) {
    let (provider, calls) = answering(json!([])).0;
    let syncs = Syncs::new(pool, (provider.on_refresh(|| Ok(tokens("late"))), calls)).await;
    syncs.fixture.advance(TimeDelta::days(365));
    syncs.calls.hold_answers();
    let day = day();
    let (result, ()) = tokio::join!(syncs.sync(&day), async {
        syncs.calls.wait_for(1).await;
        let connections = &syncs.fixture.app.connections;
        connections.disconnect(FAKE.code, FAKE.default_instance_id).await.expect("disconnected");
        syncs.calls.answer_all();
    });
    let error = result.expect_err("the account changed");
    assert!(
        matches!(&error, Error::Upstream { code, .. } if code == "provider_account_changed"),
        "{error:?}"
    );
    assert!(error.is_retryable());
    assert_eq!(syncs.calls.fetches(), 0);
    assert_eq!(syncs.fixture.count("provider_oauth_accounts WHERE access_token_ciphertext <> ''").await, 0);
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn failures_are_reported_without_their_cause(pool: PgPool) {
    let syncs = Syncs::new(pool.clone(), failing(ErrorKind::Retryable)).await;
    let error = syncs.sync(&day()).await.expect_err("failed");
    assert_eq!(error.to_string(), "Fake sync failed");
    assert!(matches!(&error, Error::Upstream { code, .. } if code == "fake_down"), "{error:?}");
    let run: String =
        syncs.fixture.value("SELECT status || ' ' || error_message FROM provider_sync_runs").await;
    assert_eq!(run, "failed days: Fake sync failed");
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_sync_goes_on_after_a_failed_window(pool: PgPool) {
    let provider = FakeProvider::new(|_, window| match window.from == at("2026-04-19T00:00:00Z") {
        true => Err(ProviderError::new(ErrorKind::Retryable, "fake_down", "down")),
        false => Ok(fetched(json!([]))),
    });
    let syncs = Syncs::new(pool, provider).await;
    let two_days = SyncRequest { to: at("2026-04-21T00:00:00Z"), ..day() };
    let report = syncs.sync(&two_days).await.expect("partly synced");
    assert_eq!((report.status, report.batches.len(), report.errors.len()), (SyncStatus::PartialFailed, 1, 1));
}
