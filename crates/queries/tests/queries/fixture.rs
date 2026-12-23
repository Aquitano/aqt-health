use aqt_core::pagination::SortOrder;
use aqt_core::time::{Timestamp, Zone, parse_instant};
use aqt_queries::criteria::{ListCriteria, SummaryCriteria};
use aqt_queries::page::Paging;
use aqt_queries::source::SourceFilter;
use chrono::NaiveDate;
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::PgPool;

pub fn at(value: &str) -> Timestamp {
    parse_instant(value).expect("test instant")
}

pub fn day(value: &str) -> NaiveDate {
    value.parse().expect("test date")
}

pub fn zone(value: &str) -> Zone {
    Zone::parse(value).expect("test zone")
}

pub fn json(value: impl Serialize) -> Value {
    serde_json::to_value(value).expect("json")
}

/// The first page of everything, oldest first and with sources.
pub fn everything<S>() -> ListCriteria<S> {
    ListCriteria {
        from: None,
        to: None,
        source: SourceFilter::default(),
        include_source: true,
        paging: Paging::Page { limit: 100, order: SortOrder::Asc, after: None },
    }
}

pub fn all_time() -> SummaryCriteria {
    SummaryCriteria { include_source: true, ..SummaryCriteria::default() }
}

pub fn source(provider: &str) -> Value {
    json!({ "provider": provider, "providerInstanceId": "me" })
}

pub struct Fixture {
    pub pool: PgPool,
}

impl Fixture {
    pub async fn new(pool: PgPool) -> Self {
        aqt_storage::catalog::sync(&pool).await.expect("catalog");
        Self { pool }
    }

    /// The account `me` at a provider.
    pub async fn source(&self, provider: &str) -> i32 {
        sqlx::query_scalar(
            "WITH source AS (
                 INSERT INTO sources (code, created_at) VALUES ($1, now())
                 ON CONFLICT (code) DO UPDATE SET code = EXCLUDED.code RETURNING id
             )
             INSERT INTO source_instances (source_id, provider_instance_id, created_at, updated_at)
             SELECT id, 'me', now(), now() FROM source RETURNING id",
        )
        .bind(provider)
        .fetch_one(&self.pool)
        .await
        .expect("source")
    }

    pub async fn scalar(&self, source: i32, metric_type: &str, measured_at: &str, value: f64) -> i64 {
        sqlx::query_scalar(
            "INSERT INTO scalar_samples (source_instance_id, metric_type, measured_at, value, created_at)
             VALUES ($1, $2, $3, $4, now()) RETURNING id",
        )
        .bind(source)
        .bind(metric_type)
        .bind(at(measured_at))
        .bind(value)
        .fetch_one(&self.pool)
        .await
        .expect("scalar")
    }

    pub async fn choose_canonical_scalars(&self) {
        let mut tx = self.pool.begin().await.expect("transaction");
        aqt_storage::projections::refresh_all_canonical(&mut tx).await.expect("canonical flags");
        tx.commit().await.expect("commit");
    }

    /// A step sample of one quarter hour that no other source overlaps.
    pub async fn steps(&self, source: i32, start_at: &str, steps: i32) {
        sqlx::query(
            "WITH raw AS (
                 INSERT INTO step_samples (source_instance_id, start_at, end_at, steps, created_at)
                 VALUES ($1, $2, $2 + interval '15 minutes', $3, now()) RETURNING *
             ), sample AS (
                 INSERT INTO canonical_step_samples
                     (date, source_instance_id, step_sample_id, start_at, end_at, steps, algorithm_version,
                      computed_at)
                 SELECT (start_at AT TIME ZONE 'UTC')::date, $1, id, start_at, end_at, steps, 1, now()
                 FROM raw
             )
             INSERT INTO canonical_step_day_bucket_contributions
                 (date, source_instance_id, step_sample_id, bucket_start_at, bucket_end_at, value,
                  algorithm_version, computed_at)
             SELECT (start_at AT TIME ZONE 'UTC')::date, $1, id, start_at, end_at, steps, 1, now() FROM raw",
        )
        .bind(source)
        .bind(at(start_at))
        .bind(steps)
        .execute(&self.pool)
        .await
        .expect("steps");
    }

    /// `stages` follow each other from the start of the session and last the given minutes.
    pub async fn sleep(&self, source: i32, start_at: &str, end_at: &str, stages: &[(&str, i32)]) -> i32 {
        let id = sqlx::query_scalar(
            "INSERT INTO sleep_sessions (source_instance_id, start_at, end_at, duration_seconds, created_at)
             VALUES ($1, $2, $3, EXTRACT(epoch FROM $3 - $2)::bigint, now()) RETURNING id",
        )
        .bind(source)
        .bind(at(start_at))
        .bind(at(end_at))
        .fetch_one(&self.pool)
        .await
        .expect("sleep session");
        let mut offset = 0;
        for (stage, minutes) in stages {
            sqlx::query(
                "INSERT INTO sleep_stages (sleep_session_id, stage, start_at, end_at, duration_seconds)
                 VALUES ($1, $2, $3 + make_interval(mins => $4), $3 + make_interval(mins => $4 + $5),
                         $5 * 60)",
            )
            .bind(id)
            .bind(stage)
            .bind(at(start_at))
            .bind(offset)
            .bind(minutes)
            .execute(&self.pool)
            .await
            .expect("sleep stage");
            offset += minutes;
        }
        id
    }

    pub async fn sleep_summary(
        &self,
        source: i32,
        start_at: &str,
        end_at: &str,
        asleep: i64,
        hrv: Option<f64>,
    ) {
        sqlx::query(
            "INSERT INTO sleep_summaries
                 (source_instance_id, start_at, end_at, total_sleep_seconds, overnight_hrv_rmssd, created_at)
             VALUES ($1, $2, $3, $4, $5, now())",
        )
        .bind(source)
        .bind(at(start_at))
        .bind(at(end_at))
        .bind(asleep)
        .bind(hrv)
        .execute(&self.pool)
        .await
        .expect("sleep summary");
    }

    pub async fn daily(&self, source: i32, metric_type: &str, date: &str, value: f64) {
        sqlx::query(
            "INSERT INTO daily_metric_values (source_instance_id, metric_type, date, value, created_at)
             VALUES ($1, $2, $3, $4, now())",
        )
        .bind(source)
        .bind(metric_type)
        .bind(day(date))
        .bind(value)
        .execute(&self.pool)
        .await
        .expect("daily metric");
    }

    /// A workout or data point in a batch of its own. Its `startAt` and `endAt` place it in time.
    pub async fn record(&self, source: i32, record: Value) -> i32 {
        let text = |field: &str| record[field].as_str().map(str::to_owned);
        let record_type = text("type").expect("type");
        sqlx::query_scalar(
            "WITH batch AS (
                 INSERT INTO ingestion_batches
                     (source_instance_id, source_payload_json, status, ingested_at, received_at, created_at,
                      updated_at)
                 VALUES ($1, '{}', 'processed', $5, $5, now(), now()) RETURNING id
             ), record AS (
                 INSERT INTO ingestion_records
                     (batch_id, record_type, provider_record_id, normalized_record_json, record_start_at,
                      created_at)
                 SELECT id, $2, $4, $7, $5, now() FROM batch RETURNING id
             )
             INSERT INTO record_details
                 (source_instance_id, ingestion_record_id, provider_record_id, record_type, data_type,
                  start_at, end_at)
             SELECT $1, id, $4, $2, $3, $5, $6 FROM record RETURNING id",
        )
        .bind(source)
        .bind(&record_type)
        .bind(text("dataType").unwrap_or(record_type.clone()))
        .bind(text("providerRecordId"))
        .bind(text("startAt").map(|value| at(&value)))
        .bind(text("endAt").map(|value| at(&value)))
        .bind(&record)
        .fetch_one(&self.pool)
        .await
        .expect("record")
    }
}
