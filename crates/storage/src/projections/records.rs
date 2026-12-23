//! Inserts for every projection except steps and scalar samples. Each returns how many rows are new.

use std::collections::HashMap;

use aqt_core::record::{BloodPressure, DailyValue, Detail, SleepSession};
use aqt_core::time::Timestamp;
use sqlx::PgConnection;

use super::Row;

/// Returns the numbers of new sessions and of their stages.
pub(super) async fn insert_sleep_sessions(
    db: &mut PgConnection,
    source_instance_id: i32,
    rows: &[Row<'_, SleepSession>],
    now: Timestamp,
) -> Result<(usize, usize), sqlx::Error> {
    if rows.is_empty() {
        return Ok((0, 0));
    }
    let ingestion_record_ids: Vec<i32> = rows.iter().map(|row| row.ingestion_record_id).collect();
    let provider_record_ids: Vec<_> = rows.iter().map(|row| row.provider_record_id).collect();
    let start_at: Vec<_> = rows.iter().map(|row| row.data.start_at).collect();
    let end_at: Vec<_> = rows.iter().map(|row| row.data.end_at).collect();
    let durations: Vec<i64> =
        rows.iter().map(|row| (row.data.end_at - row.data.start_at).num_seconds()).collect();
    let sessions = sqlx::query!(
        r#"INSERT INTO sleep_sessions (
               source_instance_id, ingestion_record_id, provider_record_id, start_at, end_at, duration_seconds,
               created_at
           )
           SELECT $1, r.*, $7
           FROM UNNEST($2::int[], $3::text[], $4::timestamptz[], $5::timestamptz[], $6::bigint[]) r
           ON CONFLICT DO NOTHING
           RETURNING id, ingestion_record_id AS "ingestion_record_id!""#,
        source_instance_id,
        &ingestion_record_ids,
        &provider_record_ids as _,
        &start_at,
        &end_at,
        &durations,
        now
    )
    .fetch_all(&mut *db)
    .await?;

    let new: HashMap<i32, i32> =
        sessions.into_iter().map(|session| (session.ingestion_record_id, session.id)).collect();
    let stages = rows.iter().filter_map(|row| Some((*new.get(&row.ingestion_record_id)?, &row.data.stages)));
    let (mut session_ids, mut kinds, mut start_at, mut end_at, mut durations) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (session_id, stage) in stages.flat_map(|(id, stages)| stages.iter().map(move |stage| (id, stage))) {
        session_ids.push(session_id);
        kinds.push(stage.stage);
        start_at.push(stage.start_at);
        end_at.push(stage.end_at);
        durations.push((stage.end_at - stage.start_at).num_seconds());
    }
    if !session_ids.is_empty() {
        // Some sources repeat a stage. The unique index keeps repeats from inflating the totals.
        sqlx::query!(
            "INSERT INTO sleep_stages (sleep_session_id, stage, start_at, end_at, duration_seconds)
             SELECT * FROM UNNEST($1::int[], $2::text[], $3::timestamptz[], $4::timestamptz[], $5::bigint[])
             ON CONFLICT DO NOTHING",
            &session_ids,
            &kinds as _,
            &start_at,
            &end_at,
            &durations
        )
        .execute(db)
        .await?;
    }
    Ok((new.len(), session_ids.len()))
}

/// Reads the values from the event log, where the records of this batch are already stored.
pub(super) async fn insert_sleep_summaries(
    db: &mut PgConnection,
    source_instance_id: i32,
    ingestion_record_ids: &[i32],
    now: Timestamp,
) -> Result<usize, sqlx::Error> {
    if ingestion_record_ids.is_empty() {
        return Ok(0);
    }
    let result = sqlx::query!(
        r#"INSERT INTO sleep_summaries (
               source_instance_id, ingestion_record_id, provider_record_id, start_at, end_at,
               time_in_bed_seconds, total_sleep_seconds, light_sleep_seconds, deep_sleep_seconds,
               rem_sleep_seconds, sleep_efficiency_percent, sleep_latency_seconds, wakeup_latency_seconds,
               wakeup_duration_seconds, wakeup_count, waso_seconds, sleep_score, rem_episodes_count,
               out_of_bed_count, awake_duration_seconds, overnight_hrv_rmssd, respiratory_rhythm,
               breathing_quality, snoring_duration_seconds, apnea_hypopnea_index, movement_score,
               snoring_episode_count, hr_average_bpm, hr_min_bpm, hr_max_bpm, rr_average, rr_min, rr_max,
               created_at
           )
           SELECT $1, record.id, record.provider_record_id, record.record_start_at, record.record_end_at,
                  summary.*, $3
           FROM ingestion_records record
           CROSS JOIN LATERAL jsonb_to_record(record.normalized_record_json) AS summary(
               "timeInBedSeconds" bigint, "totalSleepSeconds" bigint, "lightSleepSeconds" bigint,
               "deepSleepSeconds" bigint, "remSleepSeconds" bigint, "sleepEfficiencyPercent" float8,
               "sleepLatencySeconds" bigint, "wakeupLatencySeconds" bigint, "wakeupDurationSeconds" bigint,
               "wakeupCount" int, "wasoSeconds" bigint, "sleepScore" int, "remEpisodesCount" int,
               "outOfBedCount" int, "awakeDurationSeconds" bigint, "overnightHrvRmssd" float8,
               "respiratoryRhythm" float8, "breathingQuality" int, "snoringDurationSeconds" bigint,
               "apneaHypopneaIndex" float8, "movementScore" float8, "snoringEpisodeCount" int,
               "hrAverageBpm" int, "hrMinBpm" int, "hrMaxBpm" int, "rrAverage" float8, "rrMin" float8,
               "rrMax" float8
           )
           WHERE record.id = ANY($2)
           ON CONFLICT DO NOTHING"#,
        source_instance_id,
        ingestion_record_ids,
        now
    )
    .execute(db)
    .await?;
    Ok(result.rows_affected() as usize)
}

/// Reads the values from the event log, where the records of this batch are already stored.
pub(super) async fn insert_activity_summaries(
    db: &mut PgConnection,
    source_instance_id: i32,
    ingestion_record_ids: &[i32],
    now: Timestamp,
) -> Result<usize, sqlx::Error> {
    if ingestion_record_ids.is_empty() {
        return Ok(0);
    }
    let result = sqlx::query!(
        r#"INSERT INTO activity_summaries (
               source_instance_id, ingestion_record_id, provider_record_id, date, distance_meters,
               active_energy_kcal, total_energy_kcal, elevation_meters, soft_minutes, moderate_minutes,
               intense_minutes, active_minutes, avg_heart_rate_bpm, min_heart_rate_bpm, max_heart_rate_bpm,
               created_at
           )
           SELECT $1, record.id, record.provider_record_id, (record.record_start_at AT TIME ZONE 'UTC')::date,
                  summary.*, $3
           FROM ingestion_records record
           CROSS JOIN LATERAL jsonb_to_record(record.normalized_record_json) AS summary(
               "distanceMeters" float8, "activeEnergyKcal" float8, "totalEnergyKcal" float8,
               "elevationMeters" float8, "softMinutes" int, "moderateMinutes" int, "intenseMinutes" int,
               "activeMinutes" int, "averageHeartRateBpm" int, "minHeartRateBpm" int, "maxHeartRateBpm" int
           )
           WHERE record.id = ANY($2)
           ON CONFLICT DO NOTHING"#,
        source_instance_id,
        ingestion_record_ids,
        now
    )
    .execute(db)
    .await?;
    Ok(result.rows_affected() as usize)
}

pub(super) async fn insert_daily_values(
    db: &mut PgConnection,
    source_instance_id: i32,
    rows: &[Row<'_, DailyValue>],
    now: Timestamp,
) -> Result<usize, sqlx::Error> {
    if rows.is_empty() {
        return Ok(0);
    }
    let ingestion_record_ids: Vec<i32> = rows.iter().map(|row| row.ingestion_record_id).collect();
    let provider_record_ids: Vec<_> = rows.iter().map(|row| row.provider_record_id).collect();
    let dates: Vec<_> = rows.iter().map(|row| row.data.date).collect();
    let metric_types: Vec<_> = rows.iter().map(|row| row.data.metric_type).collect();
    let values: Vec<f64> = rows.iter().map(|row| row.data.value).collect();
    let result = sqlx::query!(
        "INSERT INTO daily_metric_values (
            source_instance_id, ingestion_record_id, provider_record_id, date, metric_type, value, created_at
         )
         SELECT $1, r.*, $7 FROM UNNEST($2::int[], $3::text[], $4::date[], $5::text[], $6::float8[]) r
         ON CONFLICT DO NOTHING",
        source_instance_id,
        &ingestion_record_ids,
        &provider_record_ids as _,
        &dates,
        &metric_types as _,
        &values,
        now
    )
    .execute(db)
    .await?;
    Ok(result.rows_affected() as usize)
}

pub(super) async fn insert_blood_pressure(
    db: &mut PgConnection,
    source_instance_id: i32,
    rows: &[Row<'_, BloodPressure>],
    now: Timestamp,
) -> Result<usize, sqlx::Error> {
    if rows.is_empty() {
        return Ok(0);
    }
    let ingestion_record_ids: Vec<i32> = rows.iter().map(|row| row.ingestion_record_id).collect();
    let provider_record_ids: Vec<_> = rows.iter().map(|row| row.provider_record_id).collect();
    let measured_at: Vec<_> = rows.iter().map(|row| row.data.measured_at).collect();
    let systolic: Vec<i32> = rows.iter().map(|row| row.data.systolic_mmhg).collect();
    let diastolic: Vec<i32> = rows.iter().map(|row| row.data.diastolic_mmhg).collect();
    let heart_rates: Vec<_> = rows.iter().map(|row| row.data.heart_rate_bpm).collect();
    let result = sqlx::query!(
        "INSERT INTO blood_pressure_measurements (
            source_instance_id, ingestion_record_id, provider_record_id, measured_at, systolic_mmhg,
            diastolic_mmhg, heart_rate_bpm, created_at
         )
         SELECT $1, r.*, $8 FROM UNNEST($2::int[], $3::text[], $4::timestamptz[], $5::int[], $6::int[], $7::int[]) r
         ON CONFLICT DO NOTHING",
        source_instance_id,
        &ingestion_record_ids,
        &provider_record_ids as _,
        &measured_at,
        &systolic,
        &diastolic,
        &heart_rates as _,
        now
    )
    .execute(db)
    .await?;
    Ok(result.rows_affected() as usize)
}

pub(super) async fn insert_details(
    db: &mut PgConnection,
    source_instance_id: i32,
    record_type: &str,
    rows: &[Row<'_, Detail>],
) -> Result<usize, sqlx::Error> {
    if rows.is_empty() {
        return Ok(0);
    }
    let ingestion_record_ids: Vec<i32> = rows.iter().map(|row| row.ingestion_record_id).collect();
    let provider_record_ids: Vec<_> = rows.iter().map(|row| row.provider_record_id).collect();
    let data_types: Vec<_> = rows.iter().map(|row| row.data.data_type.as_str()).collect();
    let start_at: Vec<_> = rows.iter().map(|row| row.data.start_at).collect();
    let end_at: Vec<_> = rows.iter().map(|row| row.data.end_at).collect();
    let result = sqlx::query!(
        "INSERT INTO record_details (
            source_instance_id, record_type, ingestion_record_id, provider_record_id, data_type, start_at, end_at
         )
         SELECT $1, $2, r.* FROM UNNEST($3::int[], $4::text[], $5::text[], $6::timestamptz[], $7::timestamptz[]) r",
        source_instance_id,
        record_type,
        &ingestion_record_ids,
        &provider_record_ids as _,
        &data_types as _,
        &start_at,
        &end_at as _
    )
    .execute(db)
    .await?;
    Ok(result.rows_affected() as usize)
}
