use aqt_core::metrics::ScalarMetric;
use aqt_core::pagination::{Cursor, SortOrder};
use aqt_queries::criteria::{ListCriteria, LocalDateCriteria};
use aqt_queries::page::Paging;
use aqt_queries::scalars::DaysCriteria;
use aqt_queries::source::SourceFilter;
use aqt_queries::{scalars, sleep, steps};
use serde_json::json;
use sqlx::PgPool;

use crate::fixture::{Fixture, day, everything, json, source, zone};

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn scalar_days_follow_the_clock_of_the_zone(pool: PgPool) {
    let db = Fixture::new(pool).await;
    let withings = db.source("withings").await;
    // Vienna moves its clock forward on March 29, so that day lasts from 23:00Z to 22:00Z.
    for (at, value) in [
        ("2026-03-28T22:59:59Z", 50.0),
        ("2026-03-28T23:00:00Z", 60.0),
        ("2026-03-29T21:59:59Z", 60.25),
        ("2026-03-29T22:00:00Z", 70.0),
    ] {
        db.scalar(withings, "heart_rate", at, value).await;
    }
    let days = async |zone_id, from: Option<&str>, to: Option<&str>| {
        let criteria = DaysCriteria {
            metric: ScalarMetric::find("heart_rate").expect("metric"),
            from: from.map(day),
            to: to.map(day),
            zone: zone(zone_id),
            source: SourceFilter::default(),
        };
        scalars::days(&db.pool, &criteria).await.expect("days")
    };
    let counts = async |zone_id, from, to| {
        let page = days(zone_id, from, to).await;
        page.items.iter().map(|item| (item.date.to_string(), item.count)).collect::<Vec<_>>()
    };
    let expect =
        |rows: &[(&str, i64)]| rows.iter().map(|(date, n)| ((*date).to_owned(), *n)).collect::<Vec<_>>();

    let clock_change = days("Europe/Vienna", Some("2026-03-29"), Some("2026-03-29")).await;
    assert_eq!(
        json(clock_change),
        json!({
            "items": [{
                "date": "2026-03-29", "unit": "bpm", "count": 2,
                "minValue": 60.0, "maxValue": 60.25, "avgValue": 60.12
            }],
            "meta": { "count": 1, "limit": 1, "sort": "date", "order": "asc" }
        })
    );
    assert_eq!(
        counts("Europe/Vienna", Some("2026-03-28"), None).await,
        expect(&[("2026-03-28", 1), ("2026-03-29", 2), ("2026-03-30", 1)])
    );
    assert_eq!(counts("-01:00", None, Some("2026-03-28")).await, expect(&[("2026-03-28", 2)]));
    assert_eq!(counts("+02:00", None, Some("2026-03-29")).await, expect(&[("2026-03-29", 3)]));
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn step_days_name_a_source_only_when_it_counted_every_step(pool: PgPool) {
    let db = Fixture::new(pool).await;
    let google = db.source("google_health").await;
    let phone = db.source("health_connect").await;
    db.steps(google, "2026-10-24T22:00:00Z", 100).await;
    // Vienna moves its clock back on October 25, so that day lasts until 23:00Z.
    db.steps(google, "2026-10-25T22:45:00Z", 20).await;
    db.steps(google, "2026-10-25T23:00:00Z", 3).await;
    db.steps(phone, "2026-10-26T10:00:00Z", 4).await;

    for order in [SortOrder::Asc, SortOrder::Desc] {
        let page = async |after| {
            let paging = Paging::Page { limit: 1, order, after };
            let criteria = LocalDateCriteria {
                zone: zone("Europe/Vienna"),
                list: ListCriteria { paging, ..everything() },
            };
            steps::days(&db.pool, &criteria).await.expect("days")
        };
        let first = page(None).await;
        let cursor = first.meta.next_cursor.as_deref().expect("a second page");
        let second = page(Some(Cursor::decode(cursor, order).expect("cursor"))).await;
        assert_eq!(second.meta.next_cursor, None);
        let mut items = vec![json(&first.items[0]), json(&second.items[0])];
        if order == SortOrder::Desc {
            items.reverse();
        }
        assert_eq!(
            items,
            [
                json!({ "date": "2026-10-25", "steps": 120, "sampleCount": 2, "source": source("google_health") }),
                json!({ "date": "2026-10-26", "steps": 7, "sampleCount": 2 }),
            ]
        );
    }
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn a_sleep_night_has_the_local_date_the_session_ended_on(pool: PgPool) {
    let db = Fixture::new(pool).await;
    let withings = db.source("withings").await;
    let google = db.source("google_health").await;
    let night = db
        .sleep(withings, "2026-01-01T21:00:00Z", "2026-01-01T23:30:00Z", &[("light", 90), ("rem", 60)])
        .await;
    db.sleep(google, "2026-01-01T22:00:00Z", "2026-01-02T05:00:00Z", &[]).await;
    let nap = db.sleep(google, "2026-01-02T12:00:00Z", "2026-01-02T12:30:00Z", &[]).await;

    let nights = async |zone_id, date, paging| {
        let list = ListCriteria { from: Some(day(date)), to: Some(day(date)), paging, ..everything() };
        sleep::nights(&db.pool, &LocalDateCriteria { zone: zone(zone_id), list }).await.expect("nights")
    };
    let page = |after| Paging::Page { limit: 1, order: SortOrder::Desc, after };
    let first = nights("Europe/Vienna", "2026-01-02", page(None)).await;
    assert_eq!(first.items[0].session.id, nap);
    let cursor = first.meta.next_cursor.as_deref().expect("a second page");
    let after = Cursor::decode(cursor, SortOrder::Desc).expect("cursor");
    let second = nights("Europe/Vienna", "2026-01-02", page(Some(after))).await;
    assert_eq!(
        json(second),
        json!({
            "items": [{
                "date": "2026-01-02", "timezone": "Europe/Vienna",
                "session": {
                    "id": night, "startAt": "2026-01-01T21:00:00Z", "endAt": "2026-01-01T23:30:00Z",
                    "durationSeconds": 9000,
                    "stages": [
                        { "stage": "light", "startAt": "2026-01-01T21:00:00Z", "endAt": "2026-01-01T22:30:00Z",
                          "durationSeconds": 5400 },
                        { "stage": "rem", "startAt": "2026-01-01T22:30:00Z", "endAt": "2026-01-01T23:30:00Z",
                          "durationSeconds": 3600 }
                    ],
                    "source": source("withings")
                }
            }],
            "meta": { "count": 1, "limit": 1, "sort": "date", "order": "desc" }
        })
    );
    assert_eq!(nights("Z", "2026-01-01", Paging::Latest).await.items[0].session.id, night);
}
