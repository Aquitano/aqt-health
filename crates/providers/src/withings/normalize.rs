use std::collections::HashSet;
use std::ops::RangeInclusive;

use aqt_core::metrics::{BODY_SEGMENTS, ScalarMetric, scalar};
use aqt_core::record::HEART_RATE_BPM;
use aqt_core::record::wire::{self, Record};
use aqt_core::time::{Timestamp, format_instant, parse_date, parse_instant, utc_day};
use chrono::{DateTime, TimeDelta};
use serde_json::Value;

use crate::json::{Fields, number};

const SUMMARY_BREATHS_PER_MINUTE: RangeInclusive<f64> = 5.0..=40.0;
const SCORE: RangeInclusive<i32> = 0..=100;
const PERCENT: RangeInclusive<f64> = 0.0..=100.0;

/// Two stretches of sleep further apart than this are separate sessions.
const SESSION_GAP: TimeDelta = TimeDelta::hours(2);

pub fn activity(days: &[Value]) -> Vec<Record> {
    let mut records = Vec::new();
    for day in days {
        let Some(date) = day.text("date").and_then(|date| parse_date(&date)) else { continue };
        if let Some(steps) = day.int("steps").filter(|steps| *steps > 0) {
            let (start, end) = utc_day(date);
            records.push(Record::StepInterval(wire::StepInterval {
                provider_record_id: Some(format!("withings:activity:{date}")),
                start_at: format_instant(start),
                end_at: format_instant(end),
                steps,
            }));
        }
        let summary = wire::ActivitySummary {
            provider_record_id: Some(format!("withings:activity:{date}:summary")),
            date: date.to_string(),
            distance_meters: non_negative_double(day, "distance"),
            active_energy_kcal: non_negative_double(day, "calories"),
            total_energy_kcal: non_negative_double(day, "totalcalories"),
            elevation_meters: non_negative_double(day, "elevation"),
            soft_minutes: non_negative_int(day, "soft"),
            moderate_minutes: non_negative_int(day, "moderate"),
            intense_minutes: non_negative_int(day, "intense"),
            active_minutes: non_negative_int(day, "active"),
            average_heart_rate_bpm: heart_rate(day, "hr_average"),
            min_heart_rate_bpm: heart_rate(day, "hr_min"),
            max_heart_rate_bpm: heart_rate(day, "hr_max"),
        };
        if summary.has_any_metric() {
            records.push(Record::ActivitySummary(Box::new(summary)));
        }
    }
    records
}

pub fn measures(groups: &[Value]) -> Vec<Record> {
    groups.iter().flat_map(measure_group).collect()
}

/// Reads one weighing or blood pressure reading. A group can repeat a measure, and then the last one wins.
fn measure_group(group: &Value) -> Vec<Record> {
    let Some(second) = group.long("date").or_else(|| group.long("created")) else { return Vec::new() };
    let Some(measured_at) = DateTime::from_timestamp(second, 0).map(format_instant) else {
        return Vec::new();
    };
    let group_id = group.text("grpid").unwrap_or_else(|| format!("at-{second}").into());

    let mut samples: Vec<wire::ScalarSample> = Vec::new();
    let mut add = |metric: &str, value: f64, segment: Option<&str>, context: Option<&str>| {
        let suffix = segment.map(|segment| format!(":{segment}")).unwrap_or_default();
        let sample = wire::ScalarSample {
            provider_record_id: Some(format!("withings:measure:{group_id}:{metric}{suffix}")),
            measured_at: measured_at.clone(),
            metric_type: metric.to_owned(),
            value,
            unit: None,
            context: context.map(str::to_owned),
            segment: segment.map(str::to_owned),
        };
        match samples.iter_mut().find(|known| known.provider_record_id == sample.provider_record_id) {
            Some(known) => *known = sample,
            None => samples.push(sample),
        }
    };
    let (mut systolic, mut diastolic, mut pulse) = (None, None, None);
    let (mut weight_kg, mut hydration_kg) = (None, None);
    for measure in group.items("measures") {
        let (Some(kind), Some(value)) = (measure.int("type"), measure_value(measure)) else { continue };
        let whole = |range: RangeInclusive<i32>| Some(value as i32).filter(|value| range.contains(value));
        match kind {
            9 => diastolic = whole(30..=200).or(diastolic),
            10 => systolic = whole(60..=300).or(systolic),
            11 => pulse = whole(HEART_RATE_BPM).or(pulse),
            77 => hydration_kg = Some(value).filter(|kg| *kg > 0.0).or(hydration_kg),
            _ => {
                let Some(metric) = scalar_measure(kind).filter(|metric| metric.range.contains(value)) else {
                    continue;
                };
                if metric.metric_type == scalar::WEIGHT {
                    weight_kg = Some(value);
                }
                if !metric.supports_segment {
                    add(metric.metric_type, value, None, None);
                } else if let Some(zone) =
                    measure.text("zone").filter(|zone| BODY_SEGMENTS.contains(&&**zone))
                {
                    add(metric.metric_type, value, Some(&zone), None);
                }
            }
        }
    }
    // Withings measures body water in kilograms. The metric is its share of the body weight.
    if let (Some(water), Some(weight)) = (hydration_kg, weight_kg) {
        let percent = water / weight * 100.0;
        if percent <= 100.0 {
            add(scalar::WATER, percent, None, None);
        }
    }
    let blood_pressure = systolic.zip(diastolic).filter(|(systolic, diastolic)| systolic > diastolic);
    if let (None, Some(bpm)) = (blood_pressure, pulse) {
        add(scalar::HEART_RATE, f64::from(bpm), None, Some("general"));
    }
    let blood_pressure = blood_pressure.map(|(systolic_mmhg, diastolic_mmhg)| {
        Record::BloodPressure(wire::BloodPressure {
            provider_record_id: Some(format!("withings:measure:{group_id}:bp")),
            measured_at: measured_at.clone(),
            systolic_mmhg,
            diastolic_mmhg,
            heart_rate_bpm: pulse,
        })
    });
    blood_pressure.into_iter().chain(samples.into_iter().map(Record::Scalar)).collect()
}

fn scalar_measure(kind: i32) -> Option<&'static ScalarMetric> {
    ScalarMetric::find(match kind {
        1 => scalar::WEIGHT,
        5 => scalar::FAT_FREE_MASS,
        6 => scalar::BODY_FAT,
        8 => scalar::FAT_MASS,
        76 => scalar::MUSCLE,
        88 => scalar::BONE_MASS,
        91 => scalar::PULSE_WAVE_VELOCITY,
        155 => scalar::VASCULAR_AGE,
        168 => scalar::EXTRACELLULAR_WATER,
        169 => scalar::INTRACELLULAR_WATER,
        170 => scalar::VISCERAL_FAT,
        173 => scalar::SEGMENTAL_FAT_FREE_MASS,
        174 => scalar::SEGMENTAL_FAT_MASS,
        175 => scalar::SEGMENTAL_MUSCLE_MASS,
        226 => scalar::BASAL_METABOLIC_RATE,
        _ => return None,
    })
}

/// Withings sends 80.136 as the value 80136 and the power of ten -3. Scaling the decimal text gives the
/// nearest double, which a multiplication does not.
fn measure_value(measure: &Value) -> Option<f64> {
    let value = measure.double("value")?;
    let power = measure.int("unit").unwrap_or_default();
    format!("{value}e{power}").parse().ok()
}

pub fn sleep_summary(nights: &[Value]) -> Vec<Record> {
    nights.iter().filter_map(night_summary).collect()
}

fn night_summary(night: &Value) -> Option<Record> {
    let (start, end) = (night.long("startdate")?, night.long("enddate")?);
    if start >= end {
        return None;
    }
    let data = night.object("data").unwrap_or(night);
    let seconds = |key: &str| data.non_negative(key);
    let count = |key: &str| non_negative_int(data, key);
    let score = |key: &str| data.int(key).filter(|score| SCORE.contains(score));
    let breaths = |key: &str| data.double(key).filter(|rate| SUMMARY_BREATHS_PER_MINUTE.contains(rate));
    let summary = wire::SleepSummary {
        provider_record_id: Some(format!("withings:sleep-summary:{start}:{end}:summary")),
        start_at: format_instant(DateTime::from_timestamp(start, 0)?),
        end_at: format_instant(DateTime::from_timestamp(end, 0)?),
        time_in_bed_seconds: seconds("total_timeinbed"),
        total_sleep_seconds: seconds("total_sleep_time").or_else(|| seconds("asleepduration")),
        light_sleep_seconds: seconds("lightsleepduration"),
        deep_sleep_seconds: seconds("deepsleepduration"),
        rem_sleep_seconds: seconds("remsleepduration"),
        sleep_efficiency_percent: data.double("sleep_efficiency").filter(|percent| PERCENT.contains(percent)),
        sleep_latency_seconds: seconds("sleep_latency").or_else(|| seconds("durationtosleep")),
        wakeup_latency_seconds: seconds("wakeup_latency").or_else(|| seconds("durationtowakeup")),
        wakeup_duration_seconds: seconds("wakeupduration"),
        wakeup_count: count("wakeupcount"),
        waso_seconds: seconds("waso"),
        sleep_score: score("sleep_score"),
        rem_episodes_count: count("nb_rem_episodes"),
        out_of_bed_count: count("out_of_bed_count"),
        // Withings does not document this field, so it is not requested, but some answers have it.
        awake_duration_seconds: seconds("awake_duration"),
        overnight_hrv_rmssd: data.double("rmssd_start_avg"),
        respiratory_rhythm: data.double("chest_movement_rate_wellness_average"),
        breathing_quality: score("breathing_quality_assessment"),
        snoring_duration_seconds: seconds("snoring"),
        apnea_hypopnea_index: non_negative_double(data, "apnea_hypopnea_index"),
        movement_score: data.double("mvt_score_avg"),
        snoring_episode_count: count("snoringepisodecount"),
        hr_average_bpm: heart_rate(data, "hr_average"),
        hr_min_bpm: heart_rate(data, "hr_min"),
        hr_max_bpm: heart_rate(data, "hr_max"),
        rr_average: breaths("rr_average"),
        rr_min: breaths("rr_min"),
        rr_max: breaths("rr_max"),
    };
    summary.has_any_metric().then(|| Record::SleepSummary(Box::new(summary)))
}

struct Segment {
    start: Timestamp,
    end: Timestamp,
    stage: &'static str,
}

struct Session {
    start: Timestamp,
    end: Timestamp,
    stages: Vec<wire::SleepStage>,
}

/// The sessions that end in `[from, to)` and the samples measured in it. The records reach back a day
/// further, and what lies outside belongs to the window before.
pub fn sleep(records: &[Value], from: Timestamp, to: Timestamp) -> Vec<Record> {
    let is_in_window = |at: Timestamp| from <= at && at < to;
    let mut segments: Vec<Segment> = records.iter().filter_map(segment).collect();
    segments.sort_by_key(|segment| segment.start);
    let sessions = if segments.is_empty() { state_sessions(records) } else { segment_sessions(&segments) };
    let mut normalized: Vec<Record> = sessions
        .into_iter()
        .filter(|session| is_in_window(session.end))
        .map(|session| {
            let (start, end) = (session.start.timestamp(), session.end.timestamp());
            Record::SleepSession(wire::SleepSession {
                provider_record_id: Some(format!("withings:sleep:{start}:{end}")),
                start_at: format_instant(session.start),
                end_at: format_instant(session.end),
                stages: session.stages,
            })
        })
        .collect();
    for (field, metric_type) in
        [("hr", scalar::HEART_RATE), ("rr", scalar::RESPIRATORY_RATE), ("rmssd", scalar::HRV_RMSSD)]
    {
        normalized.extend(sleep_samples(records, field, metric_type, is_in_window));
    }
    normalized
}

fn segment(record: &Value) -> Option<Segment> {
    let (start, end) = (sleep_instant(record, "startdate")?, sleep_instant(record, "enddate")?);
    let stage = sleep_stage(record)?;
    (start < end).then_some(Segment { start, end, stage })
}

fn segment_sessions(segments: &[Segment]) -> Vec<Session> {
    segments
        .chunk_by(|previous, next| next.start - previous.end <= SESSION_GAP)
        .filter_map(|segments| {
            Some(Session {
                start: segments.first()?.start,
                end: segments.last()?.end,
                stages: segments
                    .iter()
                    .map(|segment| stage(segment.stage, segment.start, segment.end))
                    .collect(),
            })
        })
        .collect()
}

/// Reads records that only say when a state began. A state lasts until the next record of its session.
fn state_sessions(records: &[Value]) -> Vec<Session> {
    let mut states: Vec<(Timestamp, Option<&'static str>)> = records
        .iter()
        .filter_map(|record| {
            let at = sleep_instant(record, "timestamp").or_else(|| sleep_instant(record, "startdate"))?;
            Some((at, sleep_stage(record)))
        })
        .collect();
    states.sort_by_key(|(at, _)| *at);
    states
        .chunk_by(|(previous, _), (next, _)| *next - *previous <= SESSION_GAP)
        .filter_map(|states| {
            let stages: Vec<_> = states
                .windows(2)
                .filter(|pair| pair[0].0 < pair[1].0)
                .filter_map(|pair| Some(stage(pair[0].1?, pair[0].0, pair[1].0)))
                .collect();
            let (start, end) = (states.first()?.0, states.last()?.0);
            (!stages.is_empty()).then_some(Session { start, end, stages })
        })
        .collect()
}

fn stage(stage: &str, start: Timestamp, end: Timestamp) -> wire::SleepStage {
    wire::SleepStage { stage: stage.to_owned(), start_at: format_instant(start), end_at: format_instant(end) }
}

/// Each series is an object that maps epoch seconds to values.
fn sleep_samples(
    records: &[Value],
    field: &str,
    metric_type: &str,
    is_in_window: impl Fn(Timestamp) -> bool,
) -> Vec<Record> {
    let range = ScalarMetric::find(metric_type).map(|metric| metric.range);
    let mut seen = HashSet::new();
    records
        .iter()
        .filter_map(|record| record.get(field)?.as_object())
        .flatten()
        .filter_map(|(second, value)| {
            let at = DateTime::from_timestamp(second.parse().ok()?, 0)?;
            let value = number(value).filter(|value| range.is_some_and(|range| range.contains(*value)))?;
            (is_in_window(at) && seen.insert(at)).then(|| {
                Record::Scalar(wire::ScalarSample {
                    provider_record_id: Some(format!("withings:sleep:{field}:{}", at.timestamp())),
                    measured_at: format_instant(at),
                    metric_type: metric_type.to_owned(),
                    value,
                    unit: None,
                    context: Some("sleep".to_owned()),
                    segment: None,
                })
            })
        })
        .collect()
}

fn sleep_instant(record: &Value, key: &str) -> Option<Timestamp> {
    instant(record, key).or_else(|| instant(record.object("data")?, key))
}

fn instant(record: &Value, key: &str) -> Option<Timestamp> {
    match record.long(key) {
        Some(second) => DateTime::from_timestamp(second, 0),
        None => parse_instant(&record.text(key)?),
    }
}

fn sleep_stage(record: &Value) -> Option<&'static str> {
    let state = [Some(record), record.object("data"), record.object("value")]
        .into_iter()
        .flatten()
        .find_map(|holder| holder.int("state").or_else(|| holder.int("value")))?;
    Some(match state {
        0 => "awake",
        1 => "light",
        2 => "deep",
        3 => "rem",
        _ => "unknown",
    })
}

fn non_negative_double(record: &Value, key: &str) -> Option<f64> {
    record.double(key).filter(|value| *value >= 0.0)
}

fn non_negative_int(record: &Value, key: &str) -> Option<i32> {
    record.int(key).filter(|value| *value >= 0)
}

fn heart_rate(record: &Value, key: &str) -> Option<i32> {
    record.int(key).filter(|bpm| HEART_RATE_BPM.contains(bpm))
}

#[cfg(test)]
mod tests;
