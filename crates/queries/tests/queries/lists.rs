use aqt_core::metrics::{DailyMetric, ScalarMetric};
use aqt_core::pagination::{Cursor, SortOrder};
use aqt_core::provider::ProviderCode;
use aqt_queries::criteria::ListCriteria;
use aqt_queries::daily_metrics::DailyMetricsCriteria;
use aqt_queries::page::Paging;
use aqt_queries::scalars::SamplesCriteria;
use aqt_queries::source::SourceFilter;
use aqt_queries::{activity, daily_metrics, scalars, steps};
use serde_json::json;
use sqlx::PgPool;

use crate::fixture::{Fixture, all_time, at, day, everything, json, source};

fn metric(metric_type: &str) -> &'static ScalarMetric {
    ScalarMetric::find(metric_type).expect("metric")
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn pages_visit_samples_at_the_same_time_once_in_both_orders(pool: PgPool) {
    let db = Fixture::new(pool).await;
    let withings = db.source("withings").await;
    let mut ids = Vec::new();
    for metric_type in ["weight", "body_fat", "muscle", "fat_mass"] {
        ids.push(db.scalar(withings, metric_type, "2026-01-02T07:00:00.123456Z", 20.0).await);
    }
    ids.push(db.scalar(withings, "weight", "2026-01-03T07:00:00Z", 80.0).await);
    for outside in ["2026-01-02T07:00:00.123455Z", "2026-01-03T07:00:01Z"] {
        db.scalar(withings, "weight", outside, 70.0).await;
    }

    for order in [SortOrder::Asc, SortOrder::Desc] {
        let mut seen = Vec::new();
        let mut after = None;
        loop {
            let criteria = SamplesCriteria {
                metrics: ["weight", "body_fat", "muscle", "fat_mass"].map(metric).to_vec(),
                raw: false,
                list: ListCriteria {
                    from: Some(at("2026-01-02T07:00:00.123456Z")),
                    to: Some(at("2026-01-03T07:00:01Z")),
                    paging: Paging::Page { limit: 2, order, after },
                    ..everything()
                },
            };
            let page = scalars::samples(&db.pool, &criteria).await.expect("page");
            assert_eq!(page.meta.count, page.items.len());
            seen.extend(page.items.iter().map(|sample| sample.id));
            let Some(cursor) = page.meta.next_cursor else { break };
            after = Some(Cursor::decode(&cursor, order).expect("cursor"));
        }
        if order == SortOrder::Desc {
            seen.reverse();
        }
        assert_eq!(seen, ids);
    }
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn canonical_reads_prefer_one_provider_and_raw_reads_show_all(pool: PgPool) {
    let db = Fixture::new(pool).await;
    let withings = db.source("withings").await;
    let google = db.source("google_health").await;
    db.scalar(withings, "heart_rate", "2026-01-02T07:00:00Z", 61.0).await;
    let preferred = db.scalar(google, "heart_rate", "2026-01-02T07:00:10Z", 60.0).await;
    let alone = db.scalar(withings, "heart_rate", "2026-01-02T08:00:00Z", 65.0).await;
    db.choose_canonical_scalars().await;

    let read = async |raw, list| {
        let criteria = SamplesCriteria { metrics: vec![metric("heart_rate")], raw, list };
        scalars::samples(&db.pool, &criteria).await.expect("samples")
    };
    let canonical = read(false, everything()).await;
    assert_eq!(canonical.items.iter().map(|sample| sample.id).collect::<Vec<_>>(), [preferred, alone]);
    assert_eq!(read(true, everything()).await.items.len(), 3);

    let withings_only = SourceFilter { provider: Some(ProviderCode::new("withings")), ..Default::default() };
    let latest =
        ListCriteria { source: withings_only, include_source: false, paging: Paging::Latest, ..everything() };
    assert_eq!(
        json(read(false, latest).await),
        json!({
            "items": [{
                "id": alone, "measuredAt": "2026-01-02T08:00:00Z", "metricType": "heart_rate",
                "value": 65.0, "unit": "bpm"
            }],
            "meta": { "count": 1, "limit": 1, "sort": "measuredAt", "order": "desc" }
        })
    );

    let summary = scalars::summary(&db.pool, metric("heart_rate"), &all_time()).await.expect("summary");
    assert_eq!(
        json(summary),
        json!({
            "metricType": "heart_rate", "unit": "bpm", "count": 2,
            "minValue": 60.0, "maxValue": 65.0, "avgValue": 62.5,
            "latest": {
                "id": alone, "measuredAt": "2026-01-02T08:00:00Z", "metricType": "heart_rate",
                "value": 65.0, "unit": "bpm", "source": source("withings")
            }
        })
    );
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_source_filter_hides_dates_that_another_provider_wins(pool: PgPool) {
    let db = Fixture::new(pool).await;
    let withings = db.source("withings").await;
    let google = db.source("google_health").await;
    for (source, date, meters) in
        [(withings, "2026-01-01", 900.0), (withings, "2026-01-02", 1000.0), (google, "2026-01-02", 1100.0)]
    {
        sqlx::query(
            "INSERT INTO activity_summaries (source_instance_id, date, distance_meters, created_at)
             VALUES ($1, $2, $3, now())",
        )
        .bind(source)
        .bind(day(date))
        .bind(meters)
        .execute(&db.pool)
        .await
        .expect("activity");
        db.daily(source, "resting_heart_rate", date, meters / 20.0).await;
    }
    let withings_only = || ListCriteria {
        source: SourceFilter { provider: Some(ProviderCode::new("withings")), ..Default::default() },
        ..everything()
    };
    let distances = async |criteria| {
        let page = activity::list(&db.pool, &criteria).await.expect("activity");
        page.items.iter().map(|item| (item.date, item.distance_meters)).collect::<Vec<_>>()
    };
    assert_eq!(
        distances(everything()).await,
        [(day("2026-01-01"), Some(900.0)), (day("2026-01-02"), Some(1100.0))]
    );
    assert_eq!(distances(withings_only()).await, [(day("2026-01-01"), Some(900.0))]);

    let resting = DailyMetric::find("resting_heart_rate").expect("metric");
    let criteria = DailyMetricsCriteria { metrics: vec![resting], list: withings_only() };
    let page = daily_metrics::list(&db.pool, &criteria).await.expect("daily metrics");
    assert_eq!(
        json(page.items),
        json!([{
            "id": 1, "date": "2026-01-01", "metricType": "resting_heart_rate", "value": 45.0, "unit": "bpm",
            "source": source("withings")
        }])
    );
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_step_sample_stored_for_two_dates_is_listed_once(pool: PgPool) {
    let db = Fixture::new(pool).await;
    let google = db.source("google_health").await;
    db.steps(google, "2026-01-01T23:50:00Z", 300).await;
    sqlx::query(
        "INSERT INTO canonical_step_samples
             (date, source_instance_id, step_sample_id, start_at, end_at, steps, algorithm_version,
              computed_at)
         SELECT date + 1, source_instance_id, step_sample_id, start_at, end_at, steps, algorithm_version,
                now()
         FROM canonical_step_samples",
    )
    .execute(&db.pool)
    .await
    .expect("second date");
    let page = steps::samples(&db.pool, &everything()).await.expect("steps");
    assert_eq!(
        json(page.items),
        json!([{
            "id": 1, "startAt": "2026-01-01T23:50:00Z", "endAt": "2026-01-02T00:05:00Z", "steps": 300,
            "source": source("google_health")
        }])
    );
}
