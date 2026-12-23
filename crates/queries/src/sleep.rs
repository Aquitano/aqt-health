use aqt_core::record::SleepStageKind;
use aqt_core::time::Timestamp;
use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;
use sqlx::{FromRow, PgPool};
use utoipa::ToSchema;

use crate::criteria::{ListCriteria, LocalDateCriteria, SOURCE, SOURCE_FILTER, join_source, within};
use crate::page::Page;
use crate::source::Source;

#[serde_with::skip_serializing_none]
#[derive(Debug, Clone, Serialize, ToSchema, FromRow)]
#[serde(rename_all = "camelCase")]
#[schema(as = SleepSessionResponse)]
pub struct SleepSession {
    pub id: i32,
    pub start_at: DateTime<Utc>,
    pub end_at: DateTime<Utc>,
    pub duration_seconds: i64,
    pub stages: Vec<SleepStage>,
    pub source: Option<Source>,
}

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::Type)]
#[serde(rename_all = "camelCase")]
#[sqlx(type_name = "record")]
#[schema(as = SleepStageResponse)]
pub struct SleepStage {
    pub stage: SleepStageKind,
    pub start_at: DateTime<Utc>,
    pub end_at: DateTime<Utc>,
    pub duration_seconds: i64,
}

/// A sleep session under the local date it ended on.
#[derive(Debug, Serialize, ToSchema, FromRow)]
#[schema(as = SleepNightResponse)]
pub struct SleepNight {
    pub date: NaiveDate,
    pub timezone: String,
    #[sqlx(flatten)]
    pub session: SleepSession,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema, FromRow)]
#[serde(rename_all = "camelCase")]
#[schema(as = SleepSummaryResponse)]
pub struct SleepSummary {
    pub id: i32,
    pub start_at: DateTime<Utc>,
    pub end_at: DateTime<Utc>,
    pub time_in_bed_seconds: Option<i64>,
    pub total_sleep_seconds: Option<i64>,
    pub light_sleep_seconds: Option<i64>,
    pub deep_sleep_seconds: Option<i64>,
    pub rem_sleep_seconds: Option<i64>,
    pub sleep_efficiency_percent: Option<f64>,
    pub sleep_latency_seconds: Option<i64>,
    pub wakeup_latency_seconds: Option<i64>,
    pub wakeup_duration_seconds: Option<i64>,
    pub wakeup_count: Option<i32>,
    pub waso_seconds: Option<i64>,
    pub sleep_score: Option<i32>,
    #[sqlx(rename = "rem_episodes_count")]
    pub rem_episode_count: Option<i32>,
    pub out_of_bed_count: Option<i32>,
    pub awake_duration_seconds: Option<i64>,
    #[sqlx(rename = "overnight_hrv_rmssd")]
    pub overnight_hrv_rmssd_ms: Option<f64>,
    #[sqlx(rename = "respiratory_rhythm")]
    pub avg_wellness_respiratory_rate_breaths_per_minute: Option<f64>,
    pub breathing_quality: Option<i32>,
    pub snoring_duration_seconds: Option<i64>,
    pub apnea_hypopnea_index: Option<f64>,
    pub movement_score: Option<f64>,
    pub snoring_episode_count: Option<i32>,
    #[sqlx(rename = "hr_average_bpm")]
    pub avg_heart_rate_bpm: Option<i32>,
    #[sqlx(rename = "hr_min_bpm")]
    pub min_heart_rate_bpm: Option<i32>,
    #[sqlx(rename = "hr_max_bpm")]
    pub max_heart_rate_bpm: Option<i32>,
    #[sqlx(rename = "rr_average")]
    pub avg_respiratory_rate_breaths_per_minute: Option<f64>,
    #[sqlx(rename = "rr_min")]
    pub min_respiratory_rate_breaths_per_minute: Option<f64>,
    #[sqlx(rename = "rr_max")]
    pub max_respiratory_rate_breaths_per_minute: Option<f64>,
    pub source: Option<Source>,
}

const SESSION: &str = "session.id, session.start_at, session.end_at, session.duration_seconds,
    ARRAY(
        SELECT ROW(stage.stage, stage.start_at, stage.end_at, stage.duration_seconds)
        FROM sleep_stages stage WHERE stage.sleep_session_id = session.id ORDER BY stage.start_at, stage.stage
    ) AS stages";

/// Sessions sorted by `startAt`. Where sources overlap, the one that ranks best is listed.
pub async fn sessions(
    pool: &PgPool,
    criteria: &ListCriteria<Timestamp>,
) -> Result<Page<SleepSession>, sqlx::Error> {
    let join_source = join_source("canonical");
    let range = criteria.range("canonical.start_at", "canonical.id");
    let order_by = criteria.order_by("canonical.start_at", "canonical.id");
    let sql = format!(
        "SELECT {SESSION}, {SOURCE}
         FROM canonical_sleep_sessions canonical
         JOIN sleep_sessions session ON session.id = canonical.sleep_session_id {join_source}
         WHERE {range} AND {SOURCE_FILTER}
         {order_by}"
    );
    let rows = criteria.query(sql, (criteria.from, criteria.to)).fetch_all(pool).await?;
    Ok(Page::new(&criteria.paging, "startAt", rows, |row: &SleepSession| (row.start_at, row.id.into())))
}

pub async fn nights(pool: &PgPool, criteria: &LocalDateCriteria) -> Result<Page<SleepNight>, sqlx::Error> {
    const DATE: &str = "(canonical.end_at AT TIME ZONE $10)::date";
    let LocalDateCriteria { zone, list } = criteria;
    let join_source = join_source("canonical");
    let (range, keyset) = (within("canonical.end_at"), list.keyset(DATE, "canonical.id"));
    let order_by = list.order_by(DATE, "canonical.id");
    let sql = format!(
        "SELECT {DATE} AS date, $9::text AS timezone, {SESSION}, {SOURCE}
         FROM canonical_sleep_sessions canonical
         JOIN sleep_sessions session ON session.id = canonical.sleep_session_id {join_source}
         WHERE {range} AND {SOURCE_FILTER} AND {keyset}
         {order_by}"
    );
    let rows =
        list.query(sql, criteria.instants()).bind(zone.id()).bind(zone.sql_name()).fetch_all(pool).await?;
    Ok(Page::new(&list.paging, "date", rows, |night: &SleepNight| (night.date, night.session.id.into())))
}

/// Provider summaries sorted by `endAt`. The range filters `startAt`.
pub async fn summaries(
    pool: &PgPool,
    criteria: &ListCriteria<Timestamp>,
) -> Result<Page<SleepSummary>, sqlx::Error> {
    let join_source = join_source("canonical");
    let (range, keyset) = (within("canonical.start_at"), criteria.keyset("canonical.end_at", "canonical.id"));
    let order_by = criteria.order_by("canonical.end_at", "canonical.id");
    let sql = format!(
        "SELECT summary.*, {SOURCE}
         FROM canonical_sleep_summaries canonical
         JOIN sleep_summaries summary ON summary.id = canonical.sleep_summary_id {join_source}
         WHERE {range} AND {SOURCE_FILTER} AND {keyset}
         {order_by}"
    );
    let rows = criteria.query(sql, (criteria.from, criteria.to)).fetch_all(pool).await?;
    Ok(Page::new(&criteria.paging, "endAt", rows, |row: &SleepSummary| (row.end_at, row.id.into())))
}
