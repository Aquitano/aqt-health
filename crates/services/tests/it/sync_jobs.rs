use aqt_core::status::SyncJobStatus;
use aqt_services::Error;
use aqt_services::sync_jobs::SyncJobRequest;
use serde_json::json;
use sqlx::PgPool;

use crate::support::{FAKE, FakeProvider, Fixture, fetched};

fn request() -> SyncJobRequest {
    serde_json::from_value(
        json!({"dataTypes": ["days"], "from": "2026-04-19T00:00:00Z", "to": "2026-04-20T00:00:00Z"}),
    )
    .expect("a request")
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_repeated_key_runs_the_sync_once(pool: PgPool) {
    let (provider, calls) = FakeProvider::new(|_, _| Ok(fetched(json!([]))));
    let fixture = Fixture::with_providers(pool, vec![Box::new(provider)]).await;
    fixture.connect_account().await;
    let jobs = &fixture.app.sync_jobs;
    let start = || jobs.start(FAKE.code, request(), Some("key"));
    let started = futures::future::try_join_all((0..5).map(|_| start())).await.expect("started");
    fixture.settle().await;
    assert!(started.iter().all(|job| job.job_id == started[0].job_id));
    assert_eq!(calls.fetches(), 1);

    let job = jobs.find(FAKE.code, &started[0].job_id).await.expect("the job");
    assert_eq!((job.status, job.terminal, job.completed_items), (SyncJobStatus::Processed, true, 1));
    assert_eq!(job.provider_instance_id.as_deref(), Some(FAKE.default_instance_id));
    let summary = job.summary.expect("a summary");
    assert!(summary.get().contains(r#""emptyDataTypes":[{"dataType":"days","#), "{summary}");

    let other =
        jobs.start(FAKE.code, SyncJobRequest::default(), Some("key")).await.expect_err("another request");
    assert!(matches!(other, Error::Conflict { code, .. } if code == "idempotency_key_conflict"));
    assert!(matches!(jobs.find("withings", &started[0].job_id).await, Err(Error::NotFound(_))));
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn an_interrupted_job_is_resumed_until_it_was_restarted_too_often(pool: PgPool) {
    let (provider, calls) = FakeProvider::new(|_, _| Ok(fetched(json!([]))));
    let fixture = Fixture::with_providers(pool, vec![Box::new(provider)]).await;
    fixture.connect_account().await;
    fixture
        .execute(
            "INSERT INTO provider_sync_jobs (
                 id, provider_code, requested_from, requested_to, data_types, status, restart_count, created_at,
                 updated_at
             )
             SELECT 'restarted ' || restarts, 'fake', '2026-04-19Z', '2026-04-20Z', 'days', 'running', restarts,
                 now(), now()
             FROM generate_series(2, 3) restarts",
        )
        .await;
    fixture.app.start().await.expect("started");
    fixture.settle().await;
    let status = async |id| fixture.app.sync_jobs.find(FAKE.code, id).await.expect("the job").status;
    assert_eq!(status("restarted 2").await, SyncJobStatus::Processed);
    assert_eq!(status("restarted 3").await, SyncJobStatus::Failed);
    assert_eq!(calls.fetches(), 1);
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn the_latest_job_is_the_running_one(pool: PgPool) {
    let fixture =
        Fixture::with_providers(pool, vec![Box::new(FakeProvider::new(|_, _| unreachable!()).0)]).await;
    fixture
        .execute(
            "INSERT INTO provider_sync_jobs (id, provider_code, requested_from, requested_to, status, created_at, updated_at)
             VALUES ('running', 'fake', '2026-04-19Z', '2026-04-20Z', 'running', '2026-04-20Z', '2026-04-20Z'),
                    ('newer', 'fake', '2026-04-19Z', '2026-04-20Z', 'processed', '2026-04-21Z', '2026-04-21Z')",
        )
        .await;
    let latest = fixture.app.sync_jobs.latest(FAKE.code).await.expect("query").expect("a job");
    assert_eq!(latest.job_id, "running");
}
