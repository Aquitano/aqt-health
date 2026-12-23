use std::collections::BTreeMap;
use std::ops::RangeInclusive;

use chrono::{DateTime, NaiveDate, TimeDelta};
use serde_json::Value;

use super::{
    ActivitySummary, BloodPressure, DailyValue, Deletion, Detail, HealthRecord, MAX_WORKOUT_WEIGHT_KG,
    RecordData, RecordType, ScalarSample, SeriesSample, SleepSession, SleepStage, SleepSummary, StepInterval,
    wire,
};
use crate::metrics::{BODY_SEGMENTS, DailyMetric, ScalarMetric, UNKNOWN_CONTEXT, scalar};
use crate::number::round_to_scalar_precision;
use crate::time::{Timestamp, parse_date, parse_instant};
use crate::validation::{IssueCode, Issues, Path, ValidationIssue};

/// Heart rates outside of this are measurement errors.
pub const HEART_RATE_BPM: RangeInclusive<i32> = 25..=250;
const SUMMARY_BREATHS_PER_MINUTE: RangeInclusive<f64> = 5.0..=40.0;

/// Validates one record of a batch. The issues, if any, carry the record's own ID.
pub fn map_record(index: usize, record: &wire::Record) -> Result<HealthRecord, Vec<ValidationIssue>> {
    let mut issues = Issues::default();
    let data = map_data(Path::root_at("records", index), record, &mut issues);
    match (data, issues.is_empty()) {
        (Some(data), true) => {
            Ok(HealthRecord { provider_record_id: record.provider_record_id().map(str::to_owned), data })
        }
        _ => {
            let mut issues = issues.into_vec();
            for issue in &mut issues {
                issue.provider_record_id = record.provider_record_id().map(str::to_owned);
            }
            Err(issues)
        }
    }
}

fn map_data(at: Path, record: &wire::Record, issues: &mut Issues) -> Option<RecordData> {
    match record {
        wire::Record::StepInterval(record) => map_step_interval(at, record, issues),
        wire::Record::SleepSession(record) => map_sleep_session(at, record, issues),
        wire::Record::ActivitySummary(record) => map_activity_summary(at, record, issues),
        wire::Record::SleepSummary(record) => map_sleep_summary(at, record, issues),
        wire::Record::BloodPressure(record) => map_blood_pressure(at, record, issues),
        wire::Record::Scalar(record) => map_scalar(at, record, issues),
        wire::Record::DailyMetric(record) => map_daily_metric(at, record, issues),
        wire::Record::Workout(record) => map_workout(at, record, issues),
        wire::Record::DataPoint(record) => map_data_point(at, record, issues),
        wire::Record::WorkoutDeletion(deleted)
        | wire::Record::StepIntervalDeletion(deleted)
        | wire::Record::SleepSessionDeletion(deleted)
        | wire::Record::BloodPressureDeletion(deleted) => {
            deletion(at, &deleted.provider_record_id, &deleted.deleted_at, record.record_type(), issues)
        }
        wire::Record::DataPointDeletion(record) => {
            non_blank(at.field("dataType"), &record.data_type, issues);
            deletion(at, &record.provider_record_id, &record.deleted_at, RecordType::DataPoint, issues)
        }
        wire::Record::ScalarDeletion(record) => {
            // A context or segment that no stored sample can carry would match nothing.
            if let Some(metric) = scalar_metric(at, &record.metric_type, issues) {
                scalar_context(at, metric, record.context.as_deref(), issues);
                scalar_segment(at, metric, record.segment.as_deref(), issues);
            }
            deletion(at, &record.provider_record_id, &record.deleted_at, RecordType::Scalar, issues)
        }
    }
}

fn map_step_interval(at: Path, record: &wire::StepInterval, issues: &mut Issues) -> Option<RecordData> {
    let start_at = instant(at.field("startAt"), &record.start_at, issues);
    let end_at = instant(at.field("endAt"), &record.end_at, issues);
    require_before(at, start_at, end_at, issues);
    if record.steps <= 0 {
        issues.report(at.field("steps"), IssueCode::OutOfRange, "must be greater than 0");
    }
    Some(RecordData::StepInterval(StepInterval { start_at: start_at?, end_at: end_at?, steps: record.steps }))
}

fn map_sleep_session(at: Path, record: &wire::SleepSession, issues: &mut Issues) -> Option<RecordData> {
    let start_at = instant(at.field("startAt"), &record.start_at, issues);
    let end_at = instant(at.field("endAt"), &record.end_at, issues);
    require_whole_second(at, start_at, end_at, issues);
    let session = start_at.zip(end_at);
    let stages = record
        .stages
        .iter()
        .enumerate()
        .filter_map(|(index, stage)| map_sleep_stage(at.item("stages", index), stage, session, issues))
        .collect();
    Some(RecordData::SleepSession(SleepSession { start_at: start_at?, end_at: end_at?, stages }))
}

fn map_sleep_stage(
    at: Path,
    record: &wire::SleepStage,
    session: Option<(Timestamp, Timestamp)>,
    issues: &mut Issues,
) -> Option<SleepStage> {
    let start_at = instant(at.field("startAt"), &record.start_at, issues);
    let end_at = instant(at.field("endAt"), &record.end_at, issues);
    let stage = record.stage.parse().ok();
    if stage.is_none() {
        issues.report(at.field("stage"), IssueCode::UnsupportedValue, "unsupported sleep stage");
    }
    require_whole_second(at, start_at, end_at, issues);
    let (start_at, end_at) = (start_at?, end_at?);
    if session.is_some_and(|(session_start, session_end)| start_at < session_start || end_at > session_end) {
        issues.report(at, IssueCode::InvalidRange, "must be within the sleep session");
    }
    Some(SleepStage { stage: stage?, start_at, end_at })
}

fn map_activity_summary(at: Path, record: &wire::ActivitySummary, issues: &mut Issues) -> Option<RecordData> {
    let date = date(at.field("date"), &record.date, issues);
    for (name, value) in [
        ("distanceMeters", record.distance_meters),
        ("activeEnergyKcal", record.active_energy_kcal),
        ("totalEnergyKcal", record.total_energy_kcal),
        ("elevationMeters", record.elevation_meters),
        ("softMinutes", record.soft_minutes.map(f64::from)),
        ("moderateMinutes", record.moderate_minutes.map(f64::from)),
        ("intenseMinutes", record.intense_minutes.map(f64::from)),
        ("activeMinutes", record.active_minutes.map(f64::from)),
    ] {
        non_negative(at.field(name), value, issues);
    }
    let (min, average, max) =
        (record.min_heart_rate_bpm, record.average_heart_rate_bpm, record.max_heart_rate_bpm);
    heart_rate(at.field("averageHeartRateBpm"), average, issues);
    heart_rate(at.field("minHeartRateBpm"), min, issues);
    heart_rate(at.field("maxHeartRateBpm"), max, issues);
    if min.zip(average).is_some_and(|(min, average)| min > average) {
        let message = "must be less than or equal to averageHeartRateBpm";
        issues.report(at.field("minHeartRateBpm"), IssueCode::InvalidRange, message);
    }
    if average.zip(max).is_some_and(|(average, max)| average > max) {
        let message = "must be less than or equal to maxHeartRateBpm";
        issues.report(at.field("averageHeartRateBpm"), IssueCode::InvalidRange, message);
    }
    if !record.has_any_metric() {
        issues.report(at, IssueCode::Required, "at least one activity summary metric is required");
    }
    Some(RecordData::ActivitySummary(ActivitySummary { date: date? }))
}

fn map_sleep_summary(at: Path, record: &wire::SleepSummary, issues: &mut Issues) -> Option<RecordData> {
    let start_at = instant(at.field("startAt"), &record.start_at, issues);
    let end_at = instant(at.field("endAt"), &record.end_at, issues);
    require_before(at, start_at, end_at, issues);

    let seconds = |value: Option<i64>| value.map(|seconds| seconds as f64);
    for (name, value) in [
        ("timeInBedSeconds", seconds(record.time_in_bed_seconds)),
        ("totalSleepSeconds", seconds(record.total_sleep_seconds)),
        ("lightSleepSeconds", seconds(record.light_sleep_seconds)),
        ("deepSleepSeconds", seconds(record.deep_sleep_seconds)),
        ("remSleepSeconds", seconds(record.rem_sleep_seconds)),
        ("sleepLatencySeconds", seconds(record.sleep_latency_seconds)),
        ("wakeupLatencySeconds", seconds(record.wakeup_latency_seconds)),
        ("wakeupDurationSeconds", seconds(record.wakeup_duration_seconds)),
        ("wakeupCount", record.wakeup_count.map(f64::from)),
        ("wasoSeconds", seconds(record.waso_seconds)),
        ("remEpisodesCount", record.rem_episodes_count.map(f64::from)),
        ("outOfBedCount", record.out_of_bed_count.map(f64::from)),
        ("awakeDurationSeconds", seconds(record.awake_duration_seconds)),
        ("respiratoryRhythm", record.respiratory_rhythm),
        ("snoringDurationSeconds", seconds(record.snoring_duration_seconds)),
        ("apneaHypopneaIndex", record.apnea_hypopnea_index),
        ("movementScore", record.movement_score),
        ("snoringEpisodeCount", record.snoring_episode_count.map(f64::from)),
    ] {
        non_negative(at.field(name), value, issues);
    }
    for (name, value) in [
        ("sleepEfficiencyPercent", record.sleep_efficiency_percent),
        ("sleepScore", record.sleep_score.map(f64::from)),
        ("breathingQuality", record.breathing_quality.map(f64::from)),
    ] {
        within(at.field(name), value, 0.0..=100.0, issues);
    }
    if record.overnight_hrv_rmssd.is_some_and(|value| value <= 0.0) {
        issues.report(at.field("overnightHrvRmssd"), IssueCode::OutOfRange, "must be greater than 0");
    }
    for (name, value) in [
        ("hrAverageBpm", record.hr_average_bpm),
        ("hrMinBpm", record.hr_min_bpm),
        ("hrMaxBpm", record.hr_max_bpm),
    ] {
        heart_rate(at.field(name), value, issues);
    }
    for (name, value) in
        [("rrAverage", record.rr_average), ("rrMin", record.rr_min), ("rrMax", record.rr_max)]
    {
        within(at.field(name), value, SUMMARY_BREATHS_PER_MINUTE, issues);
    }
    if !record.has_any_metric() {
        issues.report(at, IssueCode::Required, "at least one sleep summary metric is required");
    }
    Some(RecordData::SleepSummary(SleepSummary { start_at: start_at?, end_at: end_at? }))
}

fn map_blood_pressure(at: Path, record: &wire::BloodPressure, issues: &mut Issues) -> Option<RecordData> {
    let measured_at = instant(at.field("measuredAt"), &record.measured_at, issues);
    let (systolic, diastolic) = (record.systolic_mmhg, record.diastolic_mmhg);
    within(at.field("systolicMmhg"), Some(systolic.into()), 60.0..=300.0, issues);
    within(at.field("diastolicMmhg"), Some(diastolic.into()), 30.0..=200.0, issues);
    if systolic <= diastolic {
        issues.report(
            at.field("systolicMmhg"),
            IssueCode::InvalidRange,
            "must be greater than diastolicMmhg",
        );
    }
    heart_rate(at.field("heartRateBpm"), record.heart_rate_bpm, issues);
    Some(RecordData::BloodPressure(BloodPressure {
        measured_at: measured_at?,
        systolic_mmhg: systolic,
        diastolic_mmhg: diastolic,
        heart_rate_bpm: record.heart_rate_bpm,
    }))
}

fn map_daily_metric(at: Path, record: &wire::DailyMetric, issues: &mut Issues) -> Option<RecordData> {
    let date = date(at.field("date"), &record.date, issues);
    let Some(metric) = DailyMetric::find(&record.metric_type) else {
        issues.report(at.field("metricType"), IssueCode::UnsupportedValue, "unsupported daily metric type");
        return None;
    };
    if !metric.range.contains(record.value) {
        let message = format!("out of range for {}", metric.metric_type);
        issues.report(at.field("value"), IssueCode::OutOfRange, message);
    }
    let value = round_to_scalar_precision(record.value);
    Some(RecordData::DailyMetric(DailyValue { date: date?, metric_type: metric.metric_type, value }))
}

fn map_scalar(at: Path, record: &wire::ScalarSample, issues: &mut Issues) -> Option<RecordData> {
    let measured_at = instant(at.field("measuredAt"), &record.measured_at, issues);
    let metric = scalar_metric(at, &record.metric_type, issues)?;
    if record.unit.as_deref().is_some_and(|unit| unit != metric.unit) {
        issues.report(at.field("unit"), IssueCode::UnsupportedValue, format!("must be {}", metric.unit));
    }
    if !metric.range.contains(record.value) {
        let message = format!("out of range for {}", metric.metric_type);
        issues.report(at.field("value"), IssueCode::OutOfRange, message);
    }
    let context = scalar_context(at, metric, record.context.as_deref(), issues);
    let segment = scalar_segment(at, metric, record.segment.as_deref(), issues);
    let value = round_to_scalar_precision(record.value);
    Some(RecordData::Scalar(ScalarSample { measured_at: measured_at?, metric, value, context, segment }))
}

fn scalar_metric(at: Path, metric_type: &str, issues: &mut Issues) -> Option<&'static ScalarMetric> {
    let metric = ScalarMetric::find(metric_type);
    if metric.is_none() {
        issues.report(at.field("metricType"), IssueCode::UnsupportedValue, "unsupported scalar metric type");
    }
    metric
}

/// The context a sample is stored with, which is `unknown` when the metric has contexts and the sample
/// names none.
fn scalar_context(
    at: Path,
    metric: &ScalarMetric,
    context: Option<&str>,
    issues: &mut Issues,
) -> Option<&'static str> {
    let metric_type = metric.metric_type;
    let Some(allowed) = metric.contexts else {
        if context.is_some() {
            let message = format!("{metric_type} does not support a context");
            issues.report(at.field("context"), IssueCode::UnsupportedValue, message);
        }
        return None;
    };
    let context = context.unwrap_or(UNKNOWN_CONTEXT);
    let stored = allowed.iter().copied().find(|allowed| *allowed == context);
    if stored.is_none() {
        let message = format!("unsupported context for {metric_type}");
        issues.report(at.field("context"), IssueCode::UnsupportedValue, message);
    }
    stored
}

fn scalar_segment(
    at: Path,
    metric: &ScalarMetric,
    segment: Option<&str>,
    issues: &mut Issues,
) -> Option<&'static str> {
    let segment = segment?;
    if !metric.supports_segment {
        let message = format!("{} does not support a segment", metric.metric_type);
        issues.report(at.field("segment"), IssueCode::UnsupportedValue, message);
    }
    let stored = BODY_SEGMENTS.iter().copied().find(|supported| *supported == segment);
    if stored.is_none() {
        issues.report(at.field("segment"), IssueCode::UnsupportedValue, "unsupported body segment");
    }
    stored
}

fn map_workout(at: Path, record: &wire::Workout, issues: &mut Issues) -> Option<RecordData> {
    non_blank(at.field("providerRecordId"), &record.provider_record_id, issues);
    non_blank(at.field("title"), &record.title, issues);
    let start_at = instant(at.field("startAt"), &record.start_at, issues);
    let end_at = instant(at.field("endAt"), &record.end_at, issues);
    if start_at.zip(end_at).is_some_and(|(start_at, end_at)| end_at < start_at) {
        issues.report(at.field("startAt"), IssueCode::InvalidRange, "must be on or before endAt");
    }
    for (index, exercise) in record.exercises.iter().enumerate() {
        let at = at.item("exercises", index);
        non_blank(at.field("title"), &exercise.title, issues);
        for (index, set) in exercise.sets.iter().enumerate() {
            validate_set(at.item("sets", index), set, issues);
        }
    }
    Some(RecordData::Workout(Detail {
        start_at: start_at?,
        end_at: Some(end_at?),
        data_type: RecordType::Workout.into_str().to_owned(),
        series: Vec::new(),
    }))
}

fn validate_set(at: Path, set: &wire::WorkoutSet, issues: &mut Issues) {
    non_blank(at.field("type"), &set.kind, issues);
    if set.weight_kg.is_some_and(|weight| !(-MAX_WORKOUT_WEIGHT_KG..=MAX_WORKOUT_WEIGHT_KG).contains(&weight))
    {
        let message = format!("absolute weight must not exceed {MAX_WORKOUT_WEIGHT_KG:.1} kg");
        issues.report(at.field("weightKg"), IssueCode::OutOfRange, message);
    }
    non_negative(at.field("reps"), set.reps.map(f64::from), issues);
    non_negative(at.field("distanceMeters"), set.distance_meters, issues);
    non_negative(at.field("durationSeconds"), set.duration_seconds, issues);
    within(at.field("rpe"), set.rpe, 0.0..=10.0, issues);
}

fn map_data_point(at: Path, record: &wire::DataPoint, issues: &mut Issues) -> Option<RecordData> {
    non_blank(at.field("providerRecordId"), &record.provider_record_id, issues);
    non_blank(at.field("dataType"), &record.data_type, issues);
    let start_at = instant(at.field("startAt"), &record.start_at, issues)?;
    let end_at = record.end_at.as_deref().and_then(|end_at| instant(at.field("endAt"), end_at, issues));
    if end_at.is_some_and(|end_at| end_at < start_at) {
        issues.report(at.field("endAt"), IssueCode::InvalidRange, "must be on or after startAt");
    }
    Some(RecordData::DataPoint(Detail {
        start_at,
        end_at,
        data_type: record.data_type.clone(),
        series: heart_rate_series(record),
    }))
}

/// The readings inside a Health Connect heart rate record. A later reading replaces an earlier one at
/// the same millisecond.
fn heart_rate_series(record: &wire::DataPoint) -> Vec<SeriesSample> {
    if record.data_type != "heart-rate" {
        return Vec::new();
    }
    let Some(Value::Array(series)) = record.data.get("heart_rate_record_series_table") else {
        return Vec::new();
    };
    let metric = ScalarMetric::find(scalar::HEART_RATE).expect("heart rate is a registered metric");
    let readings: BTreeMap<i64, f64> = series
        .iter()
        .filter_map(|reading| {
            Some((lenient_i64(reading.get("epoch_millis")?)?, lenient_f64(reading.get("beats_per_minute")?)?))
        })
        .filter(|(_, bpm)| metric.range.contains(*bpm))
        .collect();
    readings
        .into_iter()
        .filter_map(|(millis, value)| {
            let sample = ScalarSample {
                measured_at: DateTime::from_timestamp_millis(millis)?,
                metric,
                value,
                context: Some(UNKNOWN_CONTEXT),
                segment: None,
            };
            Some(SeriesSample {
                provider_record_id: format!("{}:{millis}", record.provider_record_id),
                sample,
            })
        })
        .collect()
}

fn lenient_i64(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_str()?.parse().ok())
}

fn lenient_f64(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.parse().ok())
}

fn deletion(
    at: Path,
    provider_record_id: &str,
    deleted_at: &str,
    record_type: RecordType,
    issues: &mut Issues,
) -> Option<RecordData> {
    non_blank(at.field("providerRecordId"), provider_record_id, issues);
    let deleted_at = instant(at.field("deletedAt"), deleted_at, issues)?;
    Some(RecordData::Deletion(Deletion { record_type, deleted_at }))
}

fn instant(at: Path, value: &str, issues: &mut Issues) -> Option<Timestamp> {
    let instant = parse_instant(value);
    if instant.is_none() {
        issues.report(at, IssueCode::InvalidFormat, "must be an ISO-8601 instant");
    }
    instant
}

fn date(at: Path, value: &str, issues: &mut Issues) -> Option<NaiveDate> {
    let date = parse_date(value);
    if date.is_none() {
        issues.report(at, IssueCode::InvalidFormat, "must be an ISO-8601 date");
    }
    date
}

fn non_blank(at: Path, value: &str, issues: &mut Issues) {
    if value.trim().is_empty() {
        issues.report(at, IssueCode::InvalidFormat, "must not be blank");
    }
}

fn non_negative(at: Path, value: Option<f64>, issues: &mut Issues) {
    if value.is_some_and(|value| value < 0.0) {
        issues.report(at, IssueCode::OutOfRange, "must be greater than or equal to 0");
    }
}

fn within(at: Path, value: Option<f64>, range: RangeInclusive<f64>, issues: &mut Issues) {
    if value.is_some_and(|value| !range.contains(&value)) {
        let message = format!("must be between {} and {}", range.start(), range.end());
        issues.report(at, IssueCode::OutOfRange, message);
    }
}

fn heart_rate(at: Path, value: Option<i32>, issues: &mut Issues) {
    if value.is_some_and(|value| !HEART_RATE_BPM.contains(&value)) {
        let message = format!("must be between {} and {}", HEART_RATE_BPM.start(), HEART_RATE_BPM.end());
        issues.report(at, IssueCode::OutOfRange, message);
    }
}

fn require_before(at: Path, start_at: Option<Timestamp>, end_at: Option<Timestamp>, issues: &mut Issues) {
    if start_at.zip(end_at).is_some_and(|(start_at, end_at)| start_at >= end_at) {
        issues.report(at.field("startAt"), IssueCode::InvalidRange, "must be before endAt");
    }
}

/// Sleep rows store whole seconds and the database requires more than zero of them.
fn require_whole_second(
    at: Path,
    start_at: Option<Timestamp>,
    end_at: Option<Timestamp>,
    issues: &mut Issues,
) {
    let Some((start_at, end_at)) = start_at.zip(end_at) else { return };
    if start_at >= end_at {
        issues.report(at.field("startAt"), IssueCode::InvalidRange, "must be before endAt");
    } else if end_at - start_at < TimeDelta::seconds(1) {
        let message = "must be at least one second after startAt";
        issues.report(at.field("endAt"), IssueCode::InvalidRange, message);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn map(record: Value) -> Result<HealthRecord, Vec<String>> {
        let record: wire::Record = serde_json::from_value(record).expect("wire record");
        map_record(3, &record).map_err(|issues| {
            issues.into_iter().map(|issue| format!("{} {}", issue.field, issue.message)).collect()
        })
    }

    #[test]
    fn reports_every_issue_with_its_path() {
        let issues = map(json!({
            "type": "sleep_session", "providerRecordId": "s1",
            "startAt": "2026-01-01T22:00:00Z", "endAt": "2026-01-02T06:00:00Z",
            "stages": [
                {"stage": "light", "startAt": "2026-01-01T22:00:00Z", "endAt": "2026-01-01T23:00:00Z"},
                {"stage": "dozing", "startAt": "yesterday", "endAt": "2026-01-02T07:00:00Z"},
                {"stage": "rem", "startAt": "2026-01-02T05:00:00Z", "endAt": "2026-01-02T07:00:00Z"},
            ],
        }));
        assert_eq!(
            issues,
            Err(vec![
                "records[3].stages[1].startAt must be an ISO-8601 instant".to_owned(),
                "records[3].stages[1].stage unsupported sleep stage".to_owned(),
                "records[3].stages[2] must be within the sleep session".to_owned(),
            ])
        );
    }

    #[test]
    fn stores_scalars_rounded_and_with_a_default_context() {
        let record = map(json!({
            "type": "scalar", "measuredAt": "2026-01-01T08:00:00Z", "metricType": "heart_rate", "value": 61.0000000004,
        }))
        .expect("valid");
        let RecordData::Scalar(sample) = record.data else { panic!("not a scalar") };
        assert_eq!((sample.value, sample.context), (61.0, Some("unknown")));
    }

    #[test]
    fn refuses_a_context_or_segment_the_metric_does_not_have() {
        let record = json!({
            "type": "scalar", "measuredAt": "2026-01-01T08:00:00Z", "metricType": "weight", "value": 80,
            "unit": "lb", "context": "sleep", "segment": "tail",
        });
        assert_eq!(
            map(record),
            Err(vec![
                "records[3].unit must be kg".to_owned(),
                "records[3].context weight does not support a context".to_owned(),
                "records[3].segment weight does not support a segment".to_owned(),
                "records[3].segment unsupported body segment".to_owned(),
            ])
        );
    }

    #[test]
    fn requires_a_metric_in_a_summary() {
        let summary = json!({"type": "activity_summary", "providerRecordId": "a", "date": "2026-01-01"});
        assert_eq!(
            map(summary),
            Err(vec!["records[3] at least one activity summary metric is required".to_owned()])
        );
    }

    #[test]
    fn extracts_the_series_of_a_heart_rate_data_point() {
        let record = map(json!({
            "type": "data_point", "providerRecordId": "hr", "dataType": "heart-rate",
            "startAt": "2026-01-01T08:00:00Z",
            "data": {"heart_rate_record_series_table": [
                {"epoch_millis": 1_767_254_400_000_i64, "beats_per_minute": 60},
                {"epoch_millis": 1_767_254_400_000_i64, "beats_per_minute": 62},
                {"epoch_millis": 1_767_254_401_000_i64, "beats_per_minute": 900},
                "noise",
            ]},
        }))
        .expect("valid");
        let RecordData::DataPoint(detail) = record.data else { panic!("not a data point") };
        assert_eq!(detail.series.len(), 1);
        assert_eq!(detail.series[0].provider_record_id, "hr:1767254400000");
        assert_eq!(detail.series[0].sample.value, 62.0);
    }

    #[test]
    fn refuses_unknown_fields() {
        let record = json!({"type": "step_interval", "startAt": "", "endAt": "", "steps": 1, "stepz": 1});
        assert!(serde_json::from_value::<wire::Record>(record).is_err());
    }
}
