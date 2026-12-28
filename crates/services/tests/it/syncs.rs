use std::sync::Arc;

use aqt_providers::ErrorKind;
use aqt_services::syncs::SyncRequest;
use chrono::TimeDelta;
use sqlx::PgPool;

use crate::support::{Fake, day, days, start, start_with};

const HOUR: TimeDelta = TimeDelta::hours(1);

#[sqlx::test(migrations = "../storage/migrations")]
async fn a_new_source_gets_a_month_and_then_the_days_since_the_last_sync(pool: PgPool) {
    let fake = Arc::new(Fake::default());
    fake.set_steps("2026-03-15", 5_000);
    fake.set_steps("2026-04-10", 800);
    let server = start_with(pool, fake).await;
    let first = server.fake.take_requests("steps");
    assert_eq!(first.first(), Some(&days("2026-03-11", "2026-03-17")));
    assert_eq!(first.last(), Some(&days("2026-04-08", "2026-04-10")));
    assert_eq!(server.steps().await, [(day("2026-03-15"), 5_000.0), (day("2026-04-10"), 800.0)]);

    server.pass(HOUR).await;
    assert_eq!(server.fake.take_requests("steps"), []);

    server.fake.set_steps("2026-04-10", 4_000);
    server.pass(HOUR * 5).await;
    assert_eq!(
        server.fake.take_requests("steps"),
        [days("2026-04-03", "2026-04-09"), days("2026-04-10", "2026-04-10")]
    );
    assert_eq!(server.steps().await[1], (day("2026-04-10"), 4_000.0));
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn an_answer_that_did_not_change_is_not_stored_again(pool: PgPool) {
    let server = start(pool).await;
    let history = || SyncRequest {
        first: Some(day("2026-01-01")),
        last: Some(day("2026-01-31")),
        ..Default::default()
    };
    server.sync(history()).await;
    let batches = server.count("batches").await;
    server.sync(history()).await;
    assert_eq!(server.count("batches").await, batches);
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn a_day_is_emptied_only_when_two_answers_in_a_row_have_nothing(pool: PgPool) {
    let fake = Arc::new(Fake::default());
    fake.set_steps("2026-04-09", 5_000);
    fake.set_steps("2026-04-10", 800);
    let server = start_with(pool, fake).await;
    server.fake.set_steps("2026-04-10", 900);
    server.fake.forget("2026-04-09");
    server.pass(HOUR * 6).await;
    assert_eq!(server.steps().await, [(day("2026-04-09"), 5_000.0), (day("2026-04-10"), 900.0)]);
    server.pass(HOUR * 6).await;
    assert_eq!(server.steps().await, [(day("2026-04-10"), 900.0)]);
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn an_unreadable_answer_keeps_the_stored_facts_and_fails_its_stream_only(pool: PgPool) {
    let fake = Arc::new(Fake::default());
    fake.set_steps("2026-04-10", 800);
    let server = start_with(pool, fake).await;
    server.fake.set_steps("2026-04-10", "many");
    server.pass(HOUR * 6).await;
    assert_eq!(server.steps().await, [(day("2026-04-10"), 800.0)]);
    let (status, report) = server.last_sync().await;
    assert_eq!(status, "partial");
    assert_eq!(report[0]["error"], "cannot read 1 of its items: steps are not a number");
    assert_eq!(report[1]["error"], serde_json::Value::Null);
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn an_unreadable_day_holds_up_no_later_one_and_is_fetched_until_it_can_be_read(pool: PgPool) {
    let fake = Arc::new(Fake::default());
    fake.set_steps("2026-03-12", "many");
    fake.set_steps("2026-04-10", 800);
    let server = start_with(pool, fake).await;
    assert_eq!(server.steps().await, [(day("2026-04-10"), 800.0)]);
    assert_eq!(server.last_sync().await.0, "partial");

    // By then the first month of a new stream would start after that day.
    server.pass(TimeDelta::days(3)).await;
    server.fake.set_steps("2026-03-12", 700);
    server.pass(HOUR).await;
    assert_eq!(server.steps().await, [(day("2026-03-12"), 700.0), (day("2026-04-10"), 800.0)]);
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn halving_a_range_finds_its_unreadable_day_and_stores_the_others(pool: PgPool) {
    let fake = Arc::new(Fake::default());
    fake.set_steps("2026-04-05", 800);
    fake.set_steps("2026-04-06", "many");
    fake.set_steps("2026-04-07", 900);
    let server = start_with(pool, fake).await;

    assert_eq!(server.steps().await, [(day("2026-04-05"), 800.0), (day("2026-04-07"), 900.0)]);
    let requests = server.fake.take_requests("steps");
    let refused = requests.iter().position(|request| *request == days("2026-04-01", "2026-04-07")).unwrap();
    assert_eq!(
        requests[refused + 1..],
        [
            days("2026-04-01", "2026-04-04"),
            days("2026-04-05", "2026-04-07"),
            days("2026-04-05", "2026-04-06"),
            days("2026-04-05", "2026-04-05"),
            days("2026-04-06", "2026-04-06"),
            days("2026-04-07", "2026-04-07"),
            days("2026-04-08", "2026-04-10"),
        ]
    );
    assert_eq!(server.last_sync().await.0, "partial");
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn a_stream_that_cannot_be_reached_holds_up_no_other(pool: PgPool) {
    let fake = Arc::new(Fake::default());
    fake.fail(Some(("steps", ErrorKind::Unreachable)));
    let server = start_with(pool, fake).await;
    assert_eq!(server.fake.take_requests("naps").len(), 1);
    assert_eq!(server.last_sync().await.0, "partial");
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn a_start_uses_up_no_ids(pool: PgPool) {
    let server = start(pool.clone()).await;
    let last_id =
        || sqlx::query_scalar::<_, i64>("SELECT pg_sequence_last_value('streams_id_seq')").fetch_one(&pool);
    let before = last_id().await.unwrap();
    start_with(pool.clone(), Arc::clone(&server.fake)).await;
    assert_eq!(last_id().await.unwrap(), before);
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn a_failed_stream_waits_longer_each_time_and_recovers(pool: PgPool) {
    let server = start(pool).await;
    server.fake.fail(Some(("steps", ErrorKind::Unavailable)));
    server.pass(HOUR * 6).await;
    server.fake.take_requests("steps");
    // 5 minutes after the first failure, and 10 after the second.
    server.pass(TimeDelta::minutes(5)).await;
    assert_eq!(server.fake.take_requests("steps").len(), 1);
    server.pass(TimeDelta::minutes(5)).await;
    assert_eq!(server.fake.take_requests("steps").len(), 0);
    server.fake.fail(None);
    server.pass(TimeDelta::minutes(5)).await;
    assert_eq!(server.last_sync().await.0, "succeeded");
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn refused_credentials_stop_the_source_until_it_is_set_up_again(pool: PgPool) {
    let fake = Arc::new(Fake::default());
    fake.fail(Some(("steps", ErrorKind::CredentialsRefused)));
    let server = start_with(pool.clone(), Arc::clone(&fake)).await;
    // The first failure tells enough about the second stream.
    assert_eq!(server.last_sync().await.0, "failed");
    assert_eq!(fake.take_requests("naps"), []);
    server.pass(HOUR * 24).await;
    assert_eq!(server.count("syncs").await, 1);

    fake.fail(None);
    start_with(pool, fake).await;
    assert_eq!(server.last_sync().await.0, "succeeded");
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn an_interrupted_sync_continues_with_what_is_missing(pool: PgPool) {
    let server = start(pool.clone()).await;
    let history = SyncRequest {
        first: Some(day("2026-01-01")),
        last: Some(day("2026-01-14")),
        streams: Some(vec!["steps".to_owned()]),
        ..Default::default()
    };
    server.sync(history).await;
    server.fake.take_requests("steps");
    // As if the server had stopped between the two weeks.
    for sql in [
        "UPDATE syncs SET status = 'running' WHERE id = (SELECT max(id) FROM syncs)",
        "UPDATE origins SET checked_at = '2026-01-01' WHERE key >= '2026-01-08' AND key <= '2026-01-14'",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    let restarted = start_with(pool, Arc::clone(&server.fake)).await;
    assert_eq!(restarted.fake.take_requests("steps"), [days("2026-01-08", "2026-01-14")]);
    assert_eq!(restarted.last_sync().await.0, "succeeded");
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn a_new_version_of_the_normalizers_reads_the_log_again(pool: PgPool) {
    let fake = Arc::new(Fake::default());
    fake.set_steps("2026-04-10", 800);
    let server = start_with(pool.clone(), Arc::clone(&fake)).await;
    // As if an older version had misread the day.
    for sql in [
        "UPDATE batches SET normalizer_version = 0",
        "UPDATE intervals SET value = 8",
        "UPDATE buckets SET sum = 8",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    let restarted = start_with(pool, fake).await;
    assert_eq!(restarted.steps().await, server.steps().await);
    assert_eq!(restarted.steps().await, [(day("2026-04-10"), 800.0)]);
    assert_eq!(restarted.count("batches WHERE normalizer_version = 0").await, 0);
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn an_unreadable_batch_stays_retryable_until_a_later_normalizer_can_read_it(pool: PgPool) {
    let fake = Arc::new(Fake::default());
    fake.set_steps("2026-04-10", 800);
    let server = start_with(pool.clone(), Arc::clone(&fake)).await;
    let steps_batches =
        server.count("batches WHERE stream_id = (SELECT id FROM streams WHERE code = 'steps')").await;
    sqlx::query(
        "UPDATE batches SET normalizer_version = 0 WHERE stream_id = (SELECT id FROM streams WHERE code = 'steps')",
    )
    .execute(&pool)
    .await
    .unwrap();

    fake.fail_normalize(true);
    let unreadable = start_with(pool.clone(), Arc::clone(&fake)).await;
    assert_eq!(unreadable.steps().await, [(day("2026-04-10"), 800.0)]);
    assert_eq!(
        unreadable.count("batches WHERE normalizer_version = 0 AND stream_id = (SELECT id FROM streams WHERE code = 'steps')").await,
        steps_batches
    );

    fake.fail_normalize(false);
    fake.set_normalized_steps(900);
    let readable = start_with(pool, fake).await;
    assert_eq!(readable.steps().await, [(day("2026-04-10"), 900.0)]);
    assert_eq!(readable.count("batches WHERE normalizer_version = 0").await, 0);
    drop(server);
}
