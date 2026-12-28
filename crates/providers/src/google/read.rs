use std::ops::RangeInclusive;

use aqt_core::documents::{Content, Document, Sleep, SleepSummary, Stage, StageKind, Workout};
use aqt_core::facts::{Fact, Invalid, Normalized, Origin, Quantity, Reading, Update};
use aqt_core::metrics::{Aggregate, LIGHT_MINUTES, MODERATE_MINUTES, Metric, UNKNOWN, VIGOROUS_MINUTES};
use aqt_core::time::{Timestamp, utc_day_start};
use chrono::NaiveDate;
use serde_json::{Map, Value};

use super::types::{Context, Endpoint, Facts, GoogleType, Reads};
use crate::json::{Fields, number};
use crate::{Answer, Page, ProviderError, days};

pub const EXERCISE: &str = "exercise";

/// When a point was measured.
#[derive(Clone, Copy)]
enum When {
    At(Timestamp),
    Between(Timestamp, Timestamp),
    On(NaiveDate),
}

/// A point and the parts of it that every type has.
struct Point<'a> {
    /// Google's ID. Many types have none.
    key: Option<&'a str>,
    body: &'a Value,
    when: When,
}

pub fn read(google: &GoogleType, answer: &Answer) -> Result<Normalized, ProviderError> {
    if matches!(google.facts, Facts::Account) {
        return read_account(google, answer);
    }
    let (first, last) = days(&answer.request)?;
    let field = match google.facts {
        Facts::Track => EXERCISE.to_owned(),
        _ => google.field(),
    };
    let mut reading = Reading::default();
    let pages = parse(&answer.pages)?;
    let mut points: Vec<&Value> = Vec::new();
    for page in &pages {
        points.extend(points_of(page, google.endpoint)?);
    }
    if let Facts::Workout = google.facts {
        // Of two versions of a workout the later one is kept.
        points
            .sort_by_key(|point| point.object(EXERCISE).and_then(|exercise| exercise.instant("updateTime")));
    }
    for point in points {
        let unreadable = reading.unreadable.len();
        read_point(google, point, &field, &answer.pages, &mut reading);
        // Some filters reach further than the requested days, and what is wrong there takes nothing from them.
        if reading.unreadable.len() > unreadable
            && day(google, point, &field).is_some_and(|day| !(first..=last).contains(&day))
        {
            reading.unreadable.truncate(unreadable);
        }
    }
    Normalized::by_day(first..=last, reading)
        .map_err(|problem| ProviderError::invalid_answer(format!("Google Health {}: {problem}", google.code)))
}

/// The day the facts of a point belong to, like [`Fact::day`]. Known even when the rest cannot be read.
fn day(google: &GoogleType, point: &Value, field: &str) -> Option<NaiveDate> {
    let body = point.object(field)?;
    if let Some(interval) = body.object("interval") {
        let time = if matches!(google.facts, Facts::Sleep) { "endTime" } else { "startTime" };
        return Some(interval.instant(time)?.date_naive());
    }
    match when(point, body)? {
        When::On(date) => Some(date),
        When::At(at) | When::Between(at, _) => Some(at.date_naive()),
    }
}

fn read_point(google: &GoogleType, point: &Value, field: &str, pages: &[Page], reading: &mut Reading) {
    let key = key(point);
    let Some(body) = point.object(field) else {
        // A day without a total has nothing recorded.
        if !matches!(google.endpoint, Endpoint::DailyRollUp) {
            reading.skip(key, format!("the point has no {field}"));
        }
        return;
    };
    let Some(when) = when(point, body) else {
        return reading.skip(key, "the point has no time");
    };
    let point = Point { key, body, when };
    match &google.facts {
        Facts::Metrics(metrics) => read_metrics(&point, metrics, reading),
        Facts::MetricsAndDocument(metrics) => {
            read_metrics(&point, metrics, reading);
            reading.add(key, read_document(&point, google.data_type(), body));
        }
        Facts::ActiveMinutes => read_active_minutes(&point, reading),
        Facts::Sleep => reading.add(key, read_sleep(&point)),
        Facts::Workout => reading.add(key, read_workout(&point)),
        Facts::Track => read_track(&point, pages, reading),
        Facts::Document => reading.add(key, read_document(&point, google.data_type(), body)),
        Facts::Account => {}
    }
}

fn parse(pages: &[Page]) -> Result<Vec<Value>, ProviderError> {
    pages.iter().filter(|page| !page.body.get().starts_with('"')).map(Page::json).collect()
}

fn points_of(page: &Value, endpoint: Endpoint) -> Result<&[Value], ProviderError> {
    let field = if matches!(endpoint, Endpoint::DailyRollUp) { "rollupDataPoints" } else { "dataPoints" };
    match page.get(field) {
        // Google leaves an empty list out.
        None => Ok(&[]),
        Some(Value::Array(points)) => Ok(points),
        Some(_) => Err(ProviderError::invalid_answer(format!("Google Health: {field} is not a list"))),
    }
}

/// The last part of a name such as `users/me/dataTypes/sleep/dataPoints/1066`.
fn key(point: &Value) -> Option<&str> {
    let name = point.text("dataPointName").or_else(|| point.text("name"))?;
    name.rsplit('/').next()
}

fn when(point: &Value, body: &Value) -> Option<When> {
    if let Some(interval) = body.object("interval") {
        return Some(When::Between(interval.instant("startTime")?, interval.instant("endTime")?));
    }
    if let Some(time) = body.object("sampleTime") {
        return time.instant("physicalTime").map(When::At);
    }
    let date = body.object("date").or_else(|| point.object("civilStartTime")?.object("date"))?;
    let part = |key| date.long(key);
    let (year, month, day) = (part("year")?, part("month")?, part("day")?);
    NaiveDate::from_ymd_opt(year.try_into().ok()?, month.try_into().ok()?, day.try_into().ok()?).map(When::On)
}

fn fact(quantity: Quantity, when: When, value: f64) -> Result<Fact, Invalid> {
    match when {
        When::At(at) => Fact::sample(quantity, at, value),
        When::Between(start, end) => Fact::interval(quantity, start, end, value),
        When::On(date) => Fact::daily(quantity, date, value),
    }
}

fn read_metrics(point: &Point<'_>, metrics: &[Reads], reading: &mut Reading) {
    let mut has_value = false;
    for Reads { metric, field, divisor, context } in metrics {
        let quantity = Quantity::new(metric, read_context(context, point.body), None)
            .expect("the table names metrics and contexts of the catalog");
        let can_be_zero = matches!(point.when, When::At(_)) && quantity.metric.range.contains(0.0);
        let found = match field.split('.').try_fold(point.body, |value, name| value.get(name)) {
            Some(value) => {
                let Some(value) = number(value) else {
                    return reading.skip(point.key, format!("{field} is not a number"));
                };
                Some(value)
            }
            // Google leaves out a number that is zero. A speed can be, and a heart rate cannot.
            None => can_be_zero.then_some(0.0),
        };
        has_value |= found.is_some();
        match found.map(|value| value / divisor) {
            Some(value) if value != 0.0 || !is_amount(quantity, point.when) => {
                reading.add(point.key, fact(quantity, point.when, value));
            }
            // Nothing happened. As a fact it would hide what another source counted.
            Some(_) | None => {}
        }
    }
    // An amount without a number is zero, and a day without a total has nothing recorded.
    let can_be_missing = metrics.iter().all(|reads| Metric::named(reads.metric).aggregate == Aggregate::Sum);
    if !has_value && !can_be_missing {
        reading.skip(point.key, "the point has no value");
    }
}

fn is_amount(quantity: Quantity, when: When) -> bool {
    quantity.metric.aggregate == Aggregate::Sum && !matches!(when, When::On(_))
}

fn read_context(context: &Context, body: &Value) -> Option<&'static str> {
    match context {
        Context::None => None,
        Context::Always(context) => Some(context),
        Context::Motion => {
            Some(match body.object("metadata").and_then(|metadata| metadata.text("motionContext")) {
                Some("ACTIVE") => "active",
                Some("SEDENTARY") => "resting",
                _ => UNKNOWN,
            })
        }
        Context::Zone => Some(match body.text("heartRateZone") {
            Some("FAT_BURN") => "fat_burn",
            Some("CARDIO") => "cardio",
            Some("PEAK") => "peak",
            _ => UNKNOWN,
        }),
    }
}

/// Google lists only the levels that had minutes.
fn read_active_minutes(point: &Point<'_>, reading: &mut Reading) {
    let is_total = matches!(point.when, When::On(_));
    let (levels, minutes) = if is_total {
        ("activeMinutesRollupByActivityLevel", "activeMinutesSum")
    } else {
        ("activeMinutesByActivityLevel", "activeMinutes")
    };
    let levels = point.body.items(levels);
    for (name, metric) in
        [("LIGHT", LIGHT_MINUTES), ("MODERATE", MODERATE_MINUTES), ("VIGOROUS", VIGOROUS_MINUTES)]
    {
        let minutes: f64 = levels
            .iter()
            .filter(|level| level.text("activityLevel") == Some(name))
            .filter_map(|level| level.double(minutes))
            .sum();
        // On a day with a total, a level that is missing had no minutes.
        if minutes > 0.0 || (is_total && !levels.is_empty()) {
            reading.add(point.key, fact(Quantity::of(metric), point.when, minutes));
        }
    }
}

fn document(key: Option<&str>, when: When, content: Content) -> Result<Fact, Invalid> {
    let (start, end) = match when {
        When::At(at) => (at, None),
        When::Between(start, end) => (start, Some(end)),
        When::On(date) => (utc_day_start(date), None),
    };
    Fact::document(Document { key: key.map(str::to_owned), start, end, content })
}

fn read_document(point: &Point<'_>, kind: &str, body: &Value) -> Result<Fact, Invalid> {
    let data = body.as_object().cloned().unwrap_or_default();
    document(point.key, point.when, Content::Other { kind: kind.to_owned(), data })
}

fn read_sleep(point: &Point<'_>) -> Result<Fact, Invalid> {
    let When::Between(start, end) = point.when else { return Err("sleep needs a start and an end".into()) };
    let stages = point.body.items("stages").iter().filter_map(|stage| {
        let kind = match stage.text("type")? {
            "AWAKE" => StageKind::Awake,
            "RESTLESS" => StageKind::Restless,
            "ASLEEP" => StageKind::Asleep,
            "LIGHT" => StageKind::Light,
            "DEEP" => StageKind::Deep,
            "REM" => StageKind::Rem,
            _ => return None,
        };
        let (from, to) = (stage.instant("startTime")?.max(start), stage.instant("endTime")?.min(end));
        (from < to).then_some(Stage { stage: kind, start: from, end: to })
    });
    let mut sleep = Sleep { stages: stages.collect(), summary: read_summary(point.body) };
    if sleep.stages.is_empty() && sleep.summary.is_none() {
        // Some apps record only that someone slept.
        sleep.stages.push(Stage { stage: StageKind::Asleep, start, end });
    }
    document(point.key, point.when, Content::Sleep(Box::new(sleep)))
}

fn read_summary(sleep: &Value) -> Option<SleepSummary> {
    let summary = sleep.object("summary")?;
    let of_stage = |stage: &str, key: &str| {
        summary.items("stagesSummary").iter().find(|of| of.text("type") == Some(stage))?.long(key)
    };
    let seconds = |minutes: i64| minutes.saturating_mul(60);
    let count = |count: i64| i32::try_from(count).ok();
    let (asleep, in_bed) = (summary.long("minutesAsleep"), summary.long("minutesInSleepPeriod"));
    let read = SleepSummary {
        in_bed_seconds: in_bed.map(seconds),
        asleep_seconds: asleep.map(seconds),
        light_seconds: of_stage("LIGHT", "minutes").map(seconds),
        deep_seconds: of_stage("DEEP", "minutes").map(seconds),
        rem_seconds: of_stage("REM", "minutes").map(seconds),
        awake_seconds: summary.long("minutesAwake").map(seconds),
        latency_seconds: summary.long("minutesToFallAsleep").map(seconds),
        wakeup_latency_seconds: summary.long("minutesAfterWakeUp").map(seconds),
        awakenings: of_stage("AWAKE", "count").and_then(count),
        rem_episodes: of_stage("REM", "count").and_then(count),
        efficiency_percent: asleep
            .zip(in_bed.filter(|minutes| *minutes > 0))
            .map(|(asleep, in_bed)| asleep as f64 * 100.0 / in_bed as f64)
            .filter(|percent| *percent <= 100.0),
        ..SleepSummary::default()
    };
    (!read.is_empty()).then_some(read)
}

fn read_workout(point: &Point<'_>) -> Result<Fact, Invalid> {
    let exercise = point.body;
    let activity = exercise.text("exerciseType").map(str::to_lowercase);
    let summary = exercise.object("metricsSummary").unwrap_or(&Value::Null);
    let meters = |key| Some(summary.double(key)? / 1000.0);
    let mut details = exercise.as_object().cloned().unwrap_or_default();
    for stored_elsewhere in ["interval", "exerciseType", "displayName", "notes"] {
        details.shift_remove(stored_elsewhere);
    }
    let workout = Workout {
        title: exercise
            .text("displayName")
            .map(str::to_owned)
            .or_else(|| activity.clone())
            .unwrap_or_else(|| "Workout".to_owned()),
        activity,
        notes: exercise.text("notes").map(str::to_owned),
        exercises: Vec::new(),
        energy_kcal: summary.double("caloriesKcal"),
        distance_meters: meters("distanceMillimeters"),
        elevation_gain_meters: meters("elevationGainMillimeters"),
        steps: summary.long("steps"),
        average_heart_rate_bpm: summary.long("averageHeartRateBeatsPerMinute"),
        details: (!details.is_empty()).then_some(details),
    };
    document(point.key, point.when, Content::Workout(Box::new(workout)))
}

/// The IDs of the workouts that start on one of the days and were recorded with GPS.
pub fn workouts_with_track(
    pages: &[Page],
    days: RangeInclusive<NaiveDate>,
) -> Result<Vec<String>, ProviderError> {
    let mut ids = Vec::new();
    for page in parse(pages)? {
        for point in points_of(&page, Endpoint::Tracks)? {
            let Some(exercise) = point.object(EXERCISE) else { continue };
            let starts_inside = matches!(when(point, exercise),
                Some(When::Between(start, _)) if days.contains(&start.date_naive()));
            if starts_inside && has_track(exercise) {
                ids.extend(key(point).map(str::to_owned));
            }
        }
    }
    Ok(ids)
}

fn has_track(exercise: &Value) -> bool {
    exercise.object("exerciseMetadata").is_some_and(|metadata| metadata.flag("hasGps"))
}

pub fn track_path(id: &str) -> String {
    format!("v4/users/me/dataTypes/{EXERCISE}/dataPoints/{id}:exportExerciseTcx")
}

fn read_track(point: &Point<'_>, pages: &[Page], reading: &mut Reading) {
    let Some(id) = point.key.filter(|_| has_track(point.body)) else { return };
    let path = track_path(id);
    // The page is missing for a workout of another day, whose facts would be dropped anyway.
    let Some(page) = pages.iter().find(|page| page.call == path) else { return };
    let tcx = serde_json::from_str::<String>(page.body.get()).unwrap_or_default();
    if !tcx.contains("TrainingCenterDatabase") {
        return reading.skip(point.key, "the track is not in the TCX format");
    }
    let data = Map::from_iter([("tcx".to_owned(), tcx.into())]);
    let content = Content::Other { kind: "track".to_owned(), data };
    reading.add(point.key, document(point.key, point.when, content));
}

/// Reads a document about the account. Without any page the account has none.
fn read_account(google: &GoogleType, answer: &Answer) -> Result<Normalized, ProviderError> {
    let pages = parse(&answer.pages)?;
    let data = match google.endpoint {
        Endpoint::PairedDevices => {
            let field = google.field();
            let devices = pages.iter().flat_map(|page| page.items(&field)).cloned().collect();
            Some(Map::from_iter([(field, Value::Array(devices))]))
        }
        _ => pages.into_iter().next().and_then(|page| match page {
            Value::Object(fields) => Some(fields),
            _ => None,
        }),
    };
    let facts = data.map(|data| {
        let content = Content::Other { kind: google.code.to_owned(), data };
        document(Some(google.code), When::At(answer.received_at), content)
    });
    let facts = facts.into_iter().collect::<Result<_, Invalid>>();
    let facts = facts.map_err(|problem| ProviderError::invalid_answer(problem.to_string()))?;
    let update = Update { origin: Origin::Record(google.code.to_owned()), facts };
    Ok(Normalized { updates: vec![update], ..Normalized::default() })
}
