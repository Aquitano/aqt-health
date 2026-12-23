use std::borrow::Cow;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Display;

use aqt_core::ingestion::SnapshotGroup;
use aqt_core::metrics::{DailyMetric, ScalarMetric};
use aqt_core::number::{round_half_up, round_to_scalar_precision};
use aqt_core::record::HEART_RATE_BPM;
use aqt_core::record::wire::{self, Record};
use aqt_core::time::{Timestamp, format_instant, parse_instant};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::client::read_civil_date;
use super::data_type::{DailyValue, GoogleType, Records, Scalars, field_name};
use crate::Fetched;
use crate::json::Fields;

/// Translates the data points of one window. `now` dates account documents, which have no time of their own.
pub fn normalize(google: &GoogleType, points: Vec<Value>, now: Timestamp) -> Fetched {
    let code = google.code;
    let field = field_name(code);
    let records = match &google.records {
        Records::Scalars(scalars) => return read_scalars(code, &field, scalars, points),
        Records::Workouts | Records::Tracks => return read_workouts(google, &field, points),
        Records::Daily(values) => {
            points.iter().flat_map(|point| read_daily(code, &field, values, point)).collect()
        }
        Records::Activity => {
            points.iter().flat_map(|day| [read_activity(day), read_zone_energy(day)]).flatten().collect()
        }
        Records::Account => points
            .iter()
            .map(|document| data_point(format!("account:{code}"), code, format_instant(now), None, document))
            .collect(),
        Records::Steps => separate_shared_times(code, points.iter().filter_map(read_steps).collect()),
        Records::Sleep => separate_shared_times(code, read_nights(&points)),
        Records::DataPoints => {
            let records = points.iter().filter_map(|point| read_data_point(code, &field, point)).collect();
            // A day has one value, so a second one replaces the first instead of getting an ID of its own.
            if google.is_daily() { records } else { separate_shared_times(code, records) }
        }
    };
    Fetched { records, source_records: points, ..Fetched::default() }
}

/// The ID Google gives a data point. Many data types have none.
fn point_name(point: &Value) -> Option<String> {
    ["dataPointName", "name"]
        .into_iter()
        .filter_map(|key| point.text(key))
        .find(|name| !name.trim().is_empty())
        .map(Cow::into_owned)
}

/// Leaves out the payload, so a field Google adds later cannot turn the same reading into a new record.
fn record_id(code: &str, point: &Value, start: &str, end: Option<&str>) -> String {
    point_name(point).unwrap_or_else(|| format!("{code}:{start}:{}", end.unwrap_or("none")))
}

fn data_point(id: String, code: &str, start_at: String, end_at: Option<String>, data: &Value) -> Record {
    Record::DataPoint(wire::DataPoint {
        provider_record_id: id,
        data_type: code.to_owned(),
        start_at,
        end_at,
        data: data.as_object().cloned().unwrap_or_default(),
    })
}

fn separate_shared_times(code: &str, mut records: Vec<Record>) -> Vec<Record> {
    separate_shared_ids(code, &mut records, |_, content| content_key(content));
    records
}

/// Gives different records that share a time-based ID separate ones. Equal records keep sharing theirs.
///
/// The first record in the order of its JSON keeps the plain ID, so a reading stored before a second one
/// arrived at its instant is updated rather than duplicated. That order does not depend on the order of
/// arrival, so reading the window again gives the same IDs.
fn separate_shared_ids(code: &str, records: &mut [Record], suffix: fn(usize, &str) -> String) {
    let mut by_id: HashMap<&str, Vec<usize>> = HashMap::with_capacity(records.len());
    for (index, record) in records.iter().enumerate() {
        let time_based = record
            .provider_record_id()
            .filter(|id| id.strip_prefix(code).is_some_and(|rest| rest.starts_with(':')));
        if let Some(id) = time_based {
            by_id.entry(id).or_default().push(index);
        }
    }
    let mut renamed = Vec::new();
    for (id, sharing) in by_id.into_iter().filter(|(_, sharing)| sharing.len() > 1) {
        let mut by_content: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for index in sharing {
            let content = serde_json::to_string(&records[index]).expect("a wire record always serializes");
            by_content.entry(content).or_default().push(index);
        }
        for (position, (content, copies)) in by_content.into_iter().enumerate().skip(1) {
            let id = format!("{id}:{}", suffix(position, &content));
            renamed.extend(copies.into_iter().map(|index| (index, id.clone())));
        }
    }
    for (index, id) in renamed {
        *id_mut(&mut records[index]) = id;
    }
}

fn content_key(content: &str) -> String {
    const KEY_BYTES: usize = 8;
    hex::encode(&Sha256::digest(content)[..KEY_BYTES])
}

fn id_mut(record: &mut Record) -> &mut String {
    let id = match record {
        Record::DataPoint(record) => return &mut record.provider_record_id,
        Record::Workout(record) => return &mut record.provider_record_id,
        Record::StepInterval(record) => &mut record.provider_record_id,
        Record::SleepSession(record) => &mut record.provider_record_id,
        Record::SleepSummary(record) => &mut record.provider_record_id,
        Record::Scalar(record) => &mut record.provider_record_id,
        _ => unreachable!("Google sends no other record with a time-based ID"),
    };
    id.get_or_insert_default()
}

struct Reading<'a> {
    at: Cow<'a, str>,
    name: Option<String>,
    value: f64,
    point: &'a Value,
}

/// Readings without a name are identified by their time, so all of one instant form a snapshot group that a
/// later fetch replaces as a whole.
fn read_scalars(code: &str, field: &str, scalars: &Scalars, points: Vec<Value>) -> Fetched {
    let metric = ScalarMetric::find(scalars.metric).expect("the table names registered metrics");
    let time_id = |at: &str| format!("{code}:{at}:none");
    let mut readings = Vec::with_capacity(points.len());
    let mut incomplete = HashSet::new();
    for point in &points {
        let Some(body) = point.object(field) else { continue };
        let Some(at) = body.object("sampleTime").and_then(|time| time.text("physicalTime")) else { continue };
        let name = point_name(point);
        match (scalars.value)(body).filter(|value| metric.range.contains(*value)) {
            Some(value) => readings.push(Reading { at, name, value, point }),
            None if name.is_none() => {
                incomplete.insert(at);
            }
            None => {}
        }
    }
    // A missing value can shift every time-based ID of its instant onto a different reading.
    readings.retain(|reading| reading.name.is_some() || !incomplete.contains(&reading.at));

    let mut samples: Vec<Record> = readings
        .iter()
        .map(|reading| {
            Record::Scalar(wire::ScalarSample {
                provider_record_id: Some(reading.name.clone().unwrap_or_else(|| time_id(&reading.at))),
                measured_at: reading.at.to_string(),
                metric_type: scalars.metric.to_owned(),
                value: reading.value,
                unit: None,
                context: reading.point.object(field).and_then(scalars.context).map(str::to_owned),
                segment: None,
            })
        })
        .collect();
    separate_shared_ids(code, &mut samples, |_, content| content_key(content));

    let mut details = Vec::new();
    if scalars.with_data_point {
        details.extend(readings.iter().zip(&samples).map(|(reading, sample)| {
            let id = format!("{}:detail", sample.provider_record_id().unwrap_or_default());
            data_point(id, code, reading.at.to_string(), None, reading.point)
        }));
        // Equal values can have different meals. Positions survive an edit of such a detail, hashes do not.
        separate_shared_ids(code, &mut details, |position, _| position.to_string());
    }

    let mut fetched = Fetched { has_deferred_records: !incomplete.is_empty(), ..Fetched::default() };
    let mut details = details.into_iter();
    for (reading, sample) in readings.iter().zip(samples) {
        for record in [Some(sample), details.next()].into_iter().flatten() {
            if let (None, Some(id)) = (&reading.name, record.provider_record_id()) {
                let group = SnapshotGroup { key: time_id(&reading.at), complete: true };
                fetched.groups.insert(id.to_owned(), group);
            }
            fetched.records.push(record);
        }
    }
    Fetched { source_records: points, ..fetched }
}

/// Keeps the newest version of each workout or track.
fn read_workouts(google: &GoogleType, field: &str, points: Vec<Value>) -> Fetched {
    let records = if matches!(google.records, Records::Tracks) {
        points.iter().filter_map(|point| read_data_point(google.code, field, point)).collect()
    } else {
        points.iter().filter_map(|point| read_workout(google.code, point)).collect()
    };
    let mut newest: Vec<Record> = Vec::new();
    let mut positions = HashMap::new();
    let mut changed_at = HashMap::new();
    for record in separate_shared_times(google.code, records) {
        let id = record.provider_record_id().unwrap_or_default().to_owned();
        let updated = update_time(&record, field);
        if changed_at.get(&id).is_some_and(|known| updated.is_none_or(|updated| updated < *known)) {
            continue;
        }
        if let Some(updated) = updated {
            changed_at.insert(id.clone(), updated);
        }
        match positions.entry(id) {
            Entry::Occupied(position) => newest[*position.get()] = record,
            Entry::Vacant(position) => {
                position.insert(newest.len());
                newest.push(record);
            }
        }
    }
    Fetched { source_records: points, records: newest, changed_at, ..Fetched::default() }
}

fn update_time(record: &Record, field: &str) -> Option<Timestamp> {
    let updated = match record {
        Record::Workout(workout) => workout.details.as_ref()?.get("updateTime"),
        Record::DataPoint(track) => track.data.get(field)?.get("updateTime"),
        _ => None,
    };
    parse_instant(updated?.as_str()?)
}

fn read_workout(code: &str, point: &Value) -> Option<Record> {
    let exercise = point.object("exercise")?;
    let interval = exercise.object("interval")?;
    let (start_at, end_at) = (interval.text("startTime")?, interval.text("endTime")?);
    let activity_type = exercise.text("exerciseType").map(Cow::into_owned);
    let title = exercise.text("displayName").filter(|title| !title.trim().is_empty()).map(Cow::into_owned);
    Some(Record::Workout(wire::Workout {
        provider_record_id: record_id(code, point, &start_at, Some(&end_at)),
        start_at: start_at.into_owned(),
        end_at: end_at.into_owned(),
        title: title.or_else(|| activity_type.clone()).unwrap_or_else(|| "Workout".to_owned()),
        activity_type,
        notes: exercise.text("notes").map(Cow::into_owned),
        routine_id: None,
        exercises: Vec::new(),
        details: exercise.as_object().cloned(),
    }))
}

fn read_data_point(code: &str, field: &str, point: &Value) -> Option<Record> {
    let body = point.object(field)?;
    let interval = body.object("interval");
    let start_at = interval
        .and_then(|interval| interval.text("startTime"))
        .or_else(|| body.object("sampleTime")?.text("physicalTime"))
        .map(Cow::into_owned)
        .or_else(|| Some(day_start(read_civil_date(body.object("date")?)?)))?;
    let end_at = interval.and_then(|interval| interval.text("endTime")).map(Cow::into_owned);
    Some(data_point(record_id(code, point, &start_at, end_at.as_deref()), code, start_at, end_at, point))
}

fn day_start(date: impl Display) -> String {
    format!("{date}T00:00:00Z")
}

fn read_steps(point: &Value) -> Option<Record> {
    let steps = point.object("steps")?;
    let interval = steps.object("interval")?;
    let (start_at, end_at) = (interval.text("startTime")?, interval.text("endTime")?);
    let count = steps.int("count").filter(|count| *count > 0)?;
    Some(Record::StepInterval(wire::StepInterval {
        provider_record_id: Some(record_id("steps", point, &start_at, Some(&end_at))),
        start_at: start_at.into_owned(),
        end_at: end_at.into_owned(),
        steps: count,
    }))
}

fn read_nights(points: &[Value]) -> Vec<Record> {
    let is =
        |sleep: &Value, key| sleep.object("metadata").and_then(|metadata| metadata.flag(key)) == Some(true);
    let sleeps = || points.iter().filter_map(|point| Some((point, point.object("sleep")?)));
    // Naps have no summary. A window without a marked main sleep summarizes whatever is not a nap.
    let has_main_sleep = sleeps().any(|(_, sleep)| is(sleep, "mainSleep"));
    let mut records = Vec::new();
    for (point, sleep) in sleeps() {
        let Some(session) = read_session(point, sleep) else { continue };
        let is_night = if has_main_sleep { is(sleep, "mainSleep") } else { !is(sleep, "nap") };
        let summary = is_night.then(|| read_night_summary(&session, sleep)).flatten();
        records.push(Record::SleepSession(session));
        records.extend(summary);
    }
    records
}

fn read_session(point: &Value, sleep: &Value) -> Option<wire::SleepSession> {
    let interval = sleep.object("interval")?;
    let (start_at, end_at) = (interval.text("startTime")?, interval.text("endTime")?);
    let stages = sleep.items("stages").iter().filter_map(|stage| {
        let kind = match &*stage.text("type")? {
            "AWAKE" => "awake",
            "RESTLESS" => "restless",
            "ASLEEP" => "asleep",
            "LIGHT" => "light",
            "DEEP" => "deep",
            "REM" => "rem",
            _ => return None,
        };
        Some(wire::SleepStage {
            stage: kind.to_owned(),
            start_at: stage.text("startTime")?.into_owned(),
            end_at: stage.text("endTime")?.into_owned(),
        })
    });
    Some(wire::SleepSession {
        provider_record_id: Some(record_id("sleep", point, &start_at, Some(&end_at))),
        stages: stages.collect(),
        start_at: start_at.into_owned(),
        end_at: end_at.into_owned(),
    })
}

fn read_night_summary(session: &wire::SleepSession, sleep: &Value) -> Option<Record> {
    let summary = sleep.object("summary")?;
    let of_stage = |stage: &str, key: &str| {
        let stages = summary.items("stagesSummary").iter();
        stages.rev().find(|summary| summary.text("type").as_deref() == Some(stage))?.non_negative(key)
    };
    let seconds = |minutes: i64| minutes.saturating_mul(60);
    let count = |count: i64| i32::try_from(count).ok();
    let asleep = summary.non_negative("minutesAsleep");
    let in_bed = summary.non_negative("minutesInSleepPeriod");
    let efficiency = asleep.zip(in_bed.filter(|minutes| *minutes > 0));
    let night = wire::SleepSummary {
        provider_record_id: session.provider_record_id.as_ref().map(|id| format!("{id}:summary")),
        start_at: session.start_at.clone(),
        end_at: session.end_at.clone(),
        time_in_bed_seconds: in_bed.map(seconds),
        total_sleep_seconds: asleep.map(seconds),
        light_sleep_seconds: of_stage("LIGHT", "minutes").map(seconds),
        deep_sleep_seconds: of_stage("DEEP", "minutes").map(seconds),
        rem_sleep_seconds: of_stage("REM", "minutes").map(seconds),
        sleep_efficiency_percent: efficiency
            .map(|(asleep, in_bed)| asleep as f64 * 100.0 / in_bed as f64)
            .filter(|percent| *percent <= 100.0),
        sleep_latency_seconds: summary.non_negative("minutesToFallAsleep").map(seconds),
        wakeup_latency_seconds: summary.non_negative("minutesAfterWakeUp").map(seconds),
        wakeup_duration_seconds: summary.non_negative("minutesAwake").map(seconds),
        wakeup_count: of_stage("AWAKE", "count").and_then(count),
        rem_episodes_count: of_stage("REM", "count").and_then(count),
        ..wire::SleepSummary::default()
    };
    night.has_any_metric().then(|| Record::SleepSummary(Box::new(night)))
}

fn read_daily(code: &str, field: &str, values: &[DailyValue], point: &Value) -> Vec<Record> {
    let Some(body) = point.object(field) else { return Vec::new() };
    let Some(date) = body.object("date").and_then(read_civil_date) else { return Vec::new() };
    let records = values.iter().filter_map(|DailyValue { metric, key }| {
        let range = DailyMetric::find(metric).expect("the table names registered metrics").range;
        let value = round_to_scalar_precision(body.double(key)?);
        range.contains(value).then(|| {
            Record::DailyMetric(wire::DailyMetric {
                provider_record_id: Some(format!("{code}:{date}:{metric}")),
                date: date.to_string(),
                metric_type: (*metric).to_owned(),
                value,
            })
        })
    });
    records.collect()
}

/// Google leaves a total out for a day nothing was worn, so it stays absent instead of becoming zero.
fn read_activity(day: &Value) -> Option<Record> {
    let date = day.text("date")?;
    let meters = |field: &str, key: &str| {
        let millimeters = day.object(field)?.non_negative(key)?;
        Some(round_to_scalar_precision(millimeters as f64 / 1000.0))
    };
    let kcal = |field: &str| {
        let energy = day.object(field)?.double("kcalSum").filter(|kcal| *kcal >= 0.0)?;
        Some(round_to_scalar_precision(energy))
    };
    let bpm = |key: &str| {
        let bpm = round_half_up(day.object("heartRate")?.double(key)?);
        i32::try_from(bpm).ok().filter(|bpm| HEART_RATE_BPM.contains(bpm))
    };
    let minutes = active_minutes(day);
    let summary = wire::ActivitySummary {
        provider_record_id: Some(format!("activity:{date}")),
        distance_meters: meters("distance", "millimetersSum"),
        active_energy_kcal: kcal("activeEnergyBurned"),
        total_energy_kcal: kcal("totalCalories"),
        elevation_meters: meters("altitude", "gainMillimetersSum"),
        soft_minutes: minutes.map(|[light, _, _]| light),
        moderate_minutes: minutes.map(|[_, moderate, _]| moderate),
        intense_minutes: minutes.map(|[_, _, vigorous]| vigorous),
        active_minutes: minutes.map(|[_, moderate, vigorous]| moderate.saturating_add(vigorous)),
        average_heart_rate_bpm: bpm("beatsPerMinuteAvg"),
        min_heart_rate_bpm: bpm("beatsPerMinuteMin"),
        max_heart_rate_bpm: bpm("beatsPerMinuteMax"),
        date: date.into_owned(),
    };
    summary.has_any_metric().then(|| Record::ActivitySummary(Box::new(summary)))
}

/// Minutes of light, moderate and vigorous activity. A worn day lists only the levels that had minutes, so
/// a missing level is zero.
fn active_minutes(day: &Value) -> Option<[i32; 3]> {
    let levels: HashMap<_, _> = day
        .object("activeMinutes")?
        .items("activeMinutesRollupByActivityLevel")
        .iter()
        .filter_map(|level| {
            let minutes = level.int("activeMinutesSum").filter(|minutes| *minutes >= 0)?;
            Some((level.text("activityLevel")?, minutes))
        })
        .collect();
    let minutes = |level: &str| levels.get(level).copied().unwrap_or_default();
    (!levels.is_empty()).then(|| [minutes("LIGHT"), minutes("MODERATE"), minutes("VIGOROUS")])
}

fn read_zone_energy(day: &Value) -> Option<Record> {
    const CODE: &str = "calories-in-heart-rate-zone";
    let date = day.text("date")?;
    let zones = day
        .object("caloriesInHeartRateZone")
        .filter(|zones| zones.as_object().is_some_and(|z| !z.is_empty()))?;
    Some(data_point(format!("{CODE}:{date}"), CODE, day_start(&date), None, zones))
}

#[cfg(test)]
mod tests;
