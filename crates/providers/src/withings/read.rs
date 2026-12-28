use std::ops::RangeInclusive;

use aqt_core::documents::{Content, Document, Sleep, SleepSummary, Stage, StageKind};
use aqt_core::facts::{Fact, Quantity, Reading};
use aqt_core::metrics as metric;
use aqt_core::time::{Timestamp, parse_date};
use chrono::{DateTime, NaiveDate, TimeDelta};
use serde_json::Value;

use crate::json::{Fields, number};

/// Two stretches of sleep further apart than this are separate sessions.
const SESSION_GAP: TimeDelta = TimeDelta::hours(2);

pub fn activity(days: &[&Value]) -> Reading {
    /// Metric, field and how many of its units make one of the metric's.
    const FIELDS: &[(&str, &str, f64)] = &[
        (metric::STEPS, "steps", 1.0),
        (metric::DISTANCE, "distance", 1.0),
        (metric::ELEVATION_GAIN, "elevation", 1.0),
        (metric::ACTIVE_ENERGY, "calories", 1.0),
        (metric::TOTAL_ENERGY, "totalcalories", 1.0),
        (metric::LIGHT_MINUTES, "soft", 60.0),
        (metric::MODERATE_MINUTES, "moderate", 60.0),
        (metric::VIGOROUS_MINUTES, "intense", 60.0),
    ];
    let mut reading = Reading::default();
    for day in days {
        let Some(date) = day.text("date").and_then(parse_date) else {
            reading.skip(None, "a day of activity has no date");
            continue;
        };
        for (metric, field, divisor) in FIELDS {
            // Withings writes zeros for a day the watch was not worn.
            if let Some(value) = day.double(field).filter(|value| *value != 0.0) {
                reading.add(day.text("date"), Fact::daily(Quantity::of(metric), date, value / divisor));
            }
        }
        if let Some(bpm) = day.double("hr_average").filter(|bpm| *bpm > 0.0) {
            reading.add(day.text("date"), Fact::daily(heart_rate("general"), date, bpm));
        }
    }
    reading
}

fn heart_rate(context: &str) -> Quantity {
    Quantity::new(metric::HEART_RATE, Some(context), None).expect("a context of heart rate")
}

pub fn measures(groups: &[&Value]) -> Reading {
    let mut reading = Reading::default();
    for group in groups {
        let key = group.long("grpid").map(|id| id.to_string());
        match group.long("date").and_then(|second| DateTime::from_timestamp(second, 0)) {
            Some(at) => read_group(group, key.as_deref(), at, &mut reading),
            None => reading.skip(key.as_deref(), "a measurement has no date"),
        }
    }
    reading
}

/// Reads one weighing or blood pressure reading.
fn read_group(group: &Value, key: Option<&str>, at: Timestamp, reading: &mut Reading) {
    let (mut weight_kg, mut water_kg) = (None, None);
    for measure in group.items("measures") {
        let (Some(kind), Some(value)) = (measure.int("type"), measure_value(measure)) else {
            reading.skip(key, "a measure has no type or value");
            continue;
        };
        let (metric, value) = match kind {
            1 => {
                weight_kg = Some(value);
                (metric::WEIGHT, value)
            }
            4 => (metric::HEIGHT, value * 100.0),
            5 => (metric::FAT_FREE_MASS, value),
            6 => (metric::BODY_FAT, value),
            8 => (metric::FAT_MASS, value),
            9 => (metric::BLOOD_PRESSURE_DIASTOLIC, value),
            10 => (metric::BLOOD_PRESSURE_SYSTOLIC, value),
            11 => (metric::HEART_RATE, value),
            12 | 71 => (metric::CORE_BODY_TEMPERATURE, value),
            54 => (metric::OXYGEN_SATURATION, value),
            76 => (metric::MUSCLE_MASS, value),
            77 => {
                water_kg = Some(value);
                continue;
            }
            88 => (metric::BONE_MASS, value),
            91 => (metric::PULSE_WAVE_VELOCITY, value),
            123 => (metric::VO2_MAX, value),
            155 => (metric::VASCULAR_AGE, value),
            168 => (metric::EXTRACELLULAR_WATER, value),
            169 => (metric::INTRACELLULAR_WATER, value),
            170 => (metric::VISCERAL_FAT, value),
            173 => (metric::SEGMENTAL_FAT_FREE_MASS, value),
            174 => (metric::SEGMENTAL_FAT_MASS, value),
            175 => (metric::SEGMENTAL_MUSCLE_MASS, value),
            226 => (metric::BASAL_METABOLIC_RATE, value),
            _ => continue,
        };
        let context = (metric == metric::HEART_RATE).then_some("general");
        let quantity = Quantity::new(metric, context, segment(kind, measure));
        reading.add(key, quantity.and_then(|quantity| Fact::sample(quantity, at, value)));
    }
    // Withings measures body water in kilograms. The metric is its share of the body weight.
    if let (Some(water), Some(weight)) = (water_kg, weight_kg) {
        let percent = water / weight * 100.0;
        reading.add(key, Fact::sample(Quantity::of(metric::BODY_WATER), at, percent));
    }
}

/// The body part of a segmental measure, which Withings gives by name or by position.
fn segment(kind: i32, measure: &Value) -> Option<&str> {
    if !(173..=175).contains(&kind) {
        return None;
    }
    measure.text("zone").or_else(|| {
        Some(match measure.int("position")? {
            2 => "right_arm",
            3 => "left_arm",
            10 => "left_leg",
            11 => "right_leg",
            12 => "trunk",
            _ => return None,
        })
    })
}

/// Withings sends 80.136 as the value 80136 and the power of ten -3. Scaling the decimal text gives the
/// nearest double, which a multiplication does not.
fn measure_value(measure: &Value) -> Option<f64> {
    let value = measure.double("value")?;
    let power = measure.int("unit").unwrap_or_default();
    format!("{value}e{power}").parse().ok()
}

pub fn sleep_summaries(nights: &[&Value], days: &RangeInclusive<NaiveDate>) -> Reading {
    let mut reading = Reading::default();
    for night in nights {
        let unreadable = reading.unreadable.len();
        read_night(night, &mut reading);
        // The request reaches a day further on both sides, and what is wrong there takes nothing from the others.
        if second(night, "enddate").is_some_and(|end| !days.contains(&end.date_naive())) {
            reading.unreadable.truncate(unreadable);
        }
    }
    reading
}

fn read_night(night: &Value, reading: &mut Reading) {
    let key = night.long("id").map(|id| id.to_string());
    let (Some(start), Some(end)) = (second(night, "startdate"), second(night, "enddate")) else {
        return reading.skip(key.as_deref(), "a night has no start or end");
    };
    let summary = read_summary(night.object("data").unwrap_or(night));
    if !summary.is_empty() {
        let sleep = Sleep { stages: Vec::new(), summary: Some(summary) };
        let content = Content::Sleep(Box::new(sleep));
        let document = Document { key: key.clone(), start, end: Some(end), content };
        reading.add(key.as_deref(), Fact::document(document));
    }
}

fn read_summary(data: &Value) -> SleepSummary {
    let seconds = |key: &str| data.long(key).filter(|seconds| *seconds >= 0);
    let count = |key: &str| data.int(key).filter(|count| *count >= 0);
    let score = |key: &str| data.int(key).filter(|score| (0..=100).contains(score));
    // A device that does not measure one of these sends zero.
    let measured = |key: &str| data.double(key).filter(|value| *value > 0.0);
    let bpm = |key: &str| data.int(key).filter(|bpm| *bpm > 0);
    SleepSummary {
        in_bed_seconds: seconds("total_timeinbed"),
        asleep_seconds: seconds("total_sleep_time").or_else(|| seconds("asleepduration")),
        light_seconds: seconds("lightsleepduration"),
        deep_seconds: seconds("deepsleepduration"),
        rem_seconds: seconds("remsleepduration"),
        awake_seconds: seconds("wakeupduration"),
        awake_after_onset_seconds: seconds("waso"),
        latency_seconds: seconds("sleep_latency").or_else(|| seconds("durationtosleep")),
        wakeup_latency_seconds: seconds("wakeup_latency").or_else(|| seconds("durationtowakeup")),
        awakenings: count("wakeupcount"),
        out_of_bed_count: count("out_of_bed_count"),
        rem_episodes: count("nb_rem_episodes"),
        // Withings sends a share, and the summary has a percentage.
        efficiency_percent: data
            .double("sleep_efficiency")
            .map(|share| if share <= 1.0 { share * 100.0 } else { share })
            .filter(|percent| (0.0..=100.0).contains(percent)),
        score: score("sleep_score"),
        hrv_rmssd_ms: measured("rmssd_start_avg"),
        average_heart_rate_bpm: bpm("hr_average"),
        min_heart_rate_bpm: bpm("hr_min"),
        max_heart_rate_bpm: bpm("hr_max"),
        average_respiratory_rate: measured("rr_average"),
        min_respiratory_rate: measured("rr_min"),
        max_respiratory_rate: measured("rr_max"),
        breathing_disturbances: score("breathing_quality_assessment"),
        apnea_hypopnea_index: data.double("apnea_hypopnea_index").filter(|index| *index >= 0.0),
        snoring_seconds: seconds("snoring"),
        snoring_episodes: count("snoringepisodecount"),
        movement_score: data.double("mvt_score_avg"),
    }
}

/// Reads the segments of the requested days and those around them. A session at the edge of what was fetched
/// can be cut off, and it lies on a day that was not requested.
pub fn sleep(records: &[&Value]) -> Reading {
    let mut reading = Reading::default();
    let mut stages = Vec::with_capacity(records.len());
    for record in records {
        match read_segment(record) {
            Some(stage) => stages.push(stage),
            None => reading.skip(None, "a stretch of sleep has no start, end or state"),
        }
    }
    stages.sort_by_key(|stage| (stage.start, stage.end));
    // A segment that crosses midnight comes with both days.
    stages.dedup();
    for session in stages.chunk_by(|previous, next| next.start - previous.end <= SESSION_GAP) {
        let start = session[0].start;
        let end = session.iter().map(|stage| stage.end).max();
        let sleep = Sleep { stages: session.to_vec(), summary: None };
        let content = Content::Sleep(Box::new(sleep));
        reading.add(None, Fact::document(Document { key: None, start, end, content }));
    }
    for record in records {
        for (field, metric) in
            [("hr", metric::HEART_RATE), ("rr", metric::RESPIRATORY_RATE), ("rmssd", metric::HRV)]
        {
            let quantity =
                Quantity::new(metric, Some(metric::ASLEEP), None).expect("a metric that is measured asleep");
            for (second, value) in record.get(field).and_then(Value::as_object).into_iter().flatten() {
                let at = second.parse().ok().and_then(|second| DateTime::from_timestamp(second, 0));
                match at.zip(number(value)) {
                    // The mat writes zero while it finds no pulse or breath.
                    Some((_, 0.0)) => {}
                    Some((at, value)) => reading.add(None, Fact::sample(quantity, at, value)),
                    None => reading.skip(None, format!("a value of {field} cannot be read")),
                }
            }
        }
    }
    reading
}

fn read_segment(record: &Value) -> Option<Stage> {
    let (start, end) = (second(record, "startdate")?, second(record, "enddate")?);
    (start < end).then_some(Stage { stage: stage(record)?, start, end })
}

fn second(record: &Value, key: &str) -> Option<Timestamp> {
    DateTime::from_timestamp(record.long(key)?, 0)
}

fn stage(record: &Value) -> Option<StageKind> {
    Some(match record.int("state")? {
        0 => StageKind::Awake,
        1 => StageKind::Light,
        2 => StageKind::Deep,
        3 => StageKind::Rem,
        _ => StageKind::Unknown,
    })
}
