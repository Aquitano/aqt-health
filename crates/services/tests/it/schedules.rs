use std::sync::{Arc, Mutex};

use aqt_core::status::SyncStatus;
use aqt_providers::{ErrorKind, Fetched, Provider, ProviderError};
use aqt_services::Error;
use aqt_services::schedules::{ScheduleReport, ScheduleUpdate};
use chrono::TimeDelta;
use serde_json::json;
use sqlx::PgPool;

use crate::support::{FAKE, FakeProvider, Fixture, at, fetched};

const ACCOUNT: &str = FAKE.default_instance_id;

async fn scheduled(pool: PgPool, provider: impl Provider + 'static, update: ScheduleUpdate) -> Fixture {
    let fixture = Fixture::with_providers(pool, vec![Box::new(provider)]).await;
    fixture.connect_account().await;
    let update = ScheduleUpdate { enabled: Some(true), data_types: Some(vec!["whole".into()]), ..update };
    fixture.app.schedules.update(FAKE.code, ACCOUNT, update).await.expect("saved");
    fixture
}

async fn schedule(fixture: &Fixture) -> ScheduleReport {
    fixture.app.schedules.find(FAKE.code, ACCOUNT).await.expect("a schedule")
}

fn empty() -> Result<Fetched, ProviderError> {
    Ok(fetched(json!([])))
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn each_run_starts_the_lookback_before_the_last_one(pool: PgPool) {
    let (provider, calls) = FakeProvider::new(|_, _| empty());
    let update = ScheduleUpdate { lookback_days: Some(3), ..ScheduleUpdate::default() };
    let fixture = scheduled(pool, provider, update).await;
    fixture.app.schedules.run_due().await;
    fixture.app.schedules.run_due().await;
    fixture.advance(TimeDelta::days(1));
    fixture.app.schedules.run_due().await;
    let starts: Vec<_> = calls.fetches.lock().expect("fetches").iter().map(|(.., from)| *from).collect();
    assert_eq!(starts, [at("2026-04-28T12:00:00Z"), at("2026-04-28T12:00:00Z")]);
    let schedule = schedule(&fixture).await;
    assert_eq!(schedule.checkpoints[0].checkpoint_at, Some(at("2026-05-02T12:00:00Z")));
    assert_eq!(schedule.next_run_at, Some(at("2026-05-03T12:00:00Z")));
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_long_pause_is_caught_up_in_steps(pool: PgPool) {
    let fixture = scheduled(pool, FakeProvider::new(|_, _| empty()).0, ScheduleUpdate::default()).await;
    let run = async || fixture.app.schedules.run_now(FAKE.code, ACCOUNT).await.expect("ran").requested_to;
    assert_eq!(run().await, Some(at("2026-05-01T12:00:00Z")));
    fixture.advance(TimeDelta::days(70));
    assert_eq!(run().await, Some(at("2026-06-01T12:00:00Z")));
    assert_eq!(run().await, Some(at("2026-07-02T12:00:00Z")));
    assert_eq!(run().await, Some(at("2026-07-10T12:00:00Z")));
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_schedule_runs_once_at_a_time(pool: PgPool) {
    let (provider, calls) = FakeProvider::new(|_, _| empty());
    let fixture = scheduled(pool, provider, ScheduleUpdate::default()).await;
    calls.hold_answers();
    tokio::join!(fixture.app.schedules.run_due(), async {
        calls.wait_for(1).await;
        let error = fixture.app.schedules.run_now(FAKE.code, ACCOUNT).await.expect_err("busy");
        assert!(matches!(error, Error::Conflict { code, .. } if code == "scheduled_sync_already_running"));
        calls.answer_all();
    });
    assert_eq!(calls.fetches(), 1);
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_failing_schedule_backs_off_and_waits_for_the_user_only_when_they_can_help(pool: PgPool) {
    let kind = Arc::new(Mutex::new(ErrorKind::Retryable));
    let provider = FakeProvider::new({
        let kind = Arc::clone(&kind);
        move |_, _| Err(ProviderError::new(*kind.lock().expect("kind"), "fake_down", "down"))
    });
    let fixture = scheduled(pool, provider.0, ScheduleUpdate::default()).await;
    for minutes in [1, 2, 4] {
        fixture.app.schedules.run_due().await;
        let next = fixture.app.clock.now() + TimeDelta::minutes(minutes);
        assert_eq!(schedule(&fixture).await.next_run_at, Some(next));
        fixture.advance(TimeDelta::minutes(minutes));
    }

    *kind.lock().expect("kind") = ErrorKind::Permanent;
    let failed = fixture.app.schedules.run_now(FAKE.code, ACCOUNT).await.expect("ran");
    assert_eq!((failed.status, failed.errors.len()), (SyncStatus::Failed, 1));
    let parked = schedule(&fixture).await;
    assert_eq!((parked.next_run_at, parked.failure_count, parked.enabled), (None, 4, true));

    // Saving the schedule and connecting the account again both start it over.
    fixture.app.schedules.update(FAKE.code, ACCOUNT, ScheduleUpdate::default()).await.expect("saved");
    let resumed = schedule(&fixture).await;
    assert_eq!((resumed.next_run_at, resumed.failure_count), (Some(fixture.app.clock.now()), 0));
    for _ in 0..3 {
        fixture.app.schedules.run_now(FAKE.code, ACCOUNT).await.expect("ran");
    }
    assert_eq!(schedule(&fixture).await.next_run_at, None);
    fixture.connect_account().await;
    assert_eq!(schedule(&fixture).await.next_run_at, Some(fixture.app.clock.now()));
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_schedule_stops_at_once_when_its_account_needs_the_user(pool: PgPool) {
    let provider = FakeProvider::new(|_, _| empty())
        .0
        .on_refresh(|| Err(ProviderError::new(ErrorKind::InvalidRefreshToken, "fake_token", "refused")));
    let fixture = scheduled(pool, provider, ScheduleUpdate::default()).await;
    fixture.advance(TimeDelta::days(365));
    fixture.app.schedules.run_due().await;
    let schedule = schedule(&fixture).await;
    assert_eq!((schedule.next_run_at, schedule.failure_count), (None, 1));
    let message = schedule.last_error_message.expect("a message");
    assert_eq!(message, "whole: Fake needs reconnect before syncing");
}
