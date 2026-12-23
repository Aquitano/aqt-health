use aqt_services::Error;
use aqt_services::records::{Pushed, push};
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::support::{Server, day, start};

async fn send(server: &Server, records: &Value) -> Pushed {
    let body = json!({"source": "phone", "records": records});
    push(&server.app, body.to_string().into_bytes()).await.unwrap()
}

fn steps(start: &str, end: &str, value: i32) -> Value {
    json!({"type": "interval", "metric": "steps", "start": format!("2026-04-01T{start}:00Z"),
           "end": format!("2026-04-01T{end}:00Z"), "value": value})
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn a_record_replaces_what_its_key_had_and_an_empty_one_deletes_it(pool: PgPool) {
    let server = start(pool).await;
    let batches = server.count("batches").await;
    let walk =
        json!([{"key": "walk", "facts": [steps("10:00", "10:30", 900), steps("11:00", "11:10", 100)]}]);
    assert_eq!(send(&server, &walk).await.added, 2);
    assert_eq!(send(&server, &walk).await, Pushed { added: 0, removed: 0, rejected: vec![] });
    assert_eq!(server.count("batches").await, batches + 1);

    let shorter = json!([{"key": "walk", "facts": [steps("10:00", "10:30", 900)]}]);
    assert_eq!(send(&server, &shorter).await.removed, 1);
    assert_eq!(server.steps().await, [(day("2026-04-01"), 900.0)]);

    send(&server, &json!([{"key": "walk", "facts": []}])).await;
    assert_eq!(server.steps().await, []);
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn an_invalid_record_keeps_what_is_stored_and_holds_up_no_other(pool: PgPool) {
    let server = start(pool).await;
    send(&server, &json!([{"key": "a", "facts": [steps("10:00", "10:30", 900)]}])).await;
    let pushed = send(
        &server,
        &json!([
            {"key": "a", "facts": [steps("10:30", "10:00", 900)]},
            {"key": "b", "facts": [steps("12:00", "12:30", 50)]},
        ]),
    )
    .await;
    assert_eq!((pushed.added, pushed.removed), (1, 0));
    assert_eq!(pushed.rejected[0].key.as_deref(), Some("a"));
    assert_eq!(server.steps().await, [(day("2026-04-01"), 950.0)]);
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn a_deletion_after_an_unreadable_version_stays_in_the_log(pool: PgPool) {
    let server = start(pool).await;
    let batches = server.count("batches").await;
    let unknown = json!({"type": "sample", "metric": "mood", "at": "2026-04-01T10:00:00Z", "value": 5});
    send(&server, &json!([{"key": "a", "facts": [unknown]}])).await;
    // Otherwise the record would come back once a later version knows the metric.
    for _ in 0..2 {
        send(&server, &json!([{"key": "a", "facts": []}])).await;
    }
    assert_eq!(server.count("batches").await, batches + 2);
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn a_document_keeps_its_id_and_loses_characters_that_postgres_cannot_store(pool: PgPool) {
    let server = start(pool).await;
    let workout = |title: &str| {
        json!([{"key": "w1", "facts": [{"type": "workout", "start": "2026-04-01T17:00:00Z",
                "end": "2026-04-01T18:00:00Z", "data": {"title": title}}]}])
    };
    let stored = || async {
        sqlx::query_as::<_, (String, Value)>("SELECT id::text, data FROM documents")
            .fetch_all(&server.app.pool)
            .await
            .unwrap()
    };
    send(&server, &workout("Push\0 day")).await;
    let before = stored().await;
    assert_eq!(before[0].1, json!({"title": "Push day"}));
    send(&server, &workout("Pull day")).await;
    let after = stored().await;
    assert_eq!(after, [(before[0].0.clone(), json!({"title": "Pull day"}))]);
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn a_client_cannot_push_as_a_provider_that_the_server_syncs(pool: PgPool) {
    let server = start(pool).await;
    for source in ["fake", "Phone"] {
        let body = json!({"source": source, "records": []}).to_string().into_bytes();
        assert!(matches!(push(&server.app, body).await, Err(Error::Validation(_))), "{source}");
    }
}
