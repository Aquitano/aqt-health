use aqt_core::pagination::{Cursor, SortOrder};
use aqt_core::status::BatchStatus;
use aqt_queries::batches::{self, BatchesCriteria, IncludedPayloads};
use serde_json::json;
use sqlx::PgPool;

use crate::fixture::{Fixture, json};

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn batches_page_newest_first_and_show_payloads_on_request(pool: PgPool) {
    let db = Fixture::new(pool).await;
    let google = db.source("google_health").await;
    let record = |id: &str, start_at: &str| {
        json!({
            "type": "data_point", "providerRecordId": id, "dataType": "steps", "startAt": start_at,
            "data": { "count": 1 }
        })
    };
    for (id, start_at) in
        [("a", "2026-01-01T00:00:00Z"), ("b", "2026-01-02T00:00:00Z"), ("c", "2026-01-02T00:00:00Z")]
    {
        db.record(google, record(id, start_at)).await;
    }
    sqlx::query("UPDATE ingestion_batches SET status = 'failed', error_message = 'broken' WHERE id = 1")
        .execute(&db.pool)
        .await
        .expect("failure");

    let page = async |status, after| {
        let criteria = BatchesCriteria { status, from: None, to: None, limit: 2, after };
        batches::list(&db.pool, &criteria).await.expect("batches")
    };
    let first = page(None, None).await;
    assert_eq!(first.items.iter().map(|batch| batch.id).collect::<Vec<_>>(), [3, 2]);
    let cursor = first.meta.next_cursor.as_deref().expect("a second page");
    let second = page(None, Some(Cursor::decode(cursor, SortOrder::Desc).expect("cursor"))).await;
    let failed = json!({
        "items": [{
            "id": 1, "provider": "google_health", "providerInstanceId": "me", "status": "failed",
            "ingestedAt": "2026-01-01T00:00:00Z", "receivedAt": "2026-01-01T00:00:00Z", "errorMessage": "broken",
            "recordCount": 1
        }],
        "meta": { "count": 1, "limit": 2, "sort": "receivedAt", "order": "desc" }
    });
    assert_eq!(json(second), failed);
    assert_eq!(json(page(Some(BatchStatus::Failed), None).await), failed);

    let find = async |id, source, normalized| {
        batches::find(&db.pool, id, IncludedPayloads { source, normalized }).await.expect("batch")
    };
    assert!(find(4, true, true).await.is_none());
    let plain = json(find(2, false, false).await);
    let mut full = json(find(2, true, true).await);
    let normalized = record("b", "2026-01-02T00:00:00Z");
    assert_eq!(full["sourcePayload"], json!({}));
    assert_eq!(
        full["normalizedPayload"],
        json!({
            "provider": "google_health", "providerInstanceId": "me", "ingestedAt": "2026-01-02T00:00:00Z",
            "records": [normalized]
        })
    );
    assert_eq!(full["records"][0]["normalizedRecord"], normalized);
    let detail = full.as_object_mut().expect("object");
    detail.remove("sourcePayload");
    detail.remove("normalizedPayload");
    full["records"][0].as_object_mut().expect("object").remove("normalizedRecord");
    assert_eq!(full, plain);
    assert_eq!(plain["recordCount"], json!(1));
}
