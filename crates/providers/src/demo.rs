use std::f64::consts::TAU;

use aqt_core::documents::{Content, Document, Exercise, Set, Sleep, Stage, StageKind, Workout};
use aqt_core::facts::{Fact, Invalid, Normalized, Quantity, Reading, Request};
use aqt_core::metrics as metric;
use aqt_core::time::{Timestamp, utc_day_start};
use async_trait::async_trait;
use chrono::{Datelike, NaiveDate, TimeDelta};
use serde_json::value::to_raw_value;

use crate::{Access, Answer, Fetching, Page, Provider, ProviderError, Stream, days};

const CODE: &str = "demo";
const ACTIVITY: &str = "activity";
const SLEEP: &str = "sleep";
const WORKOUTS: &str = "workouts";

static STREAMS: &[Stream] = &[
    Stream { code: ACTIVITY, fetching: Fetching::Days(7) },
    Stream { code: SLEEP, fetching: Fetching::Days(31) },
    Stream { code: WORKOUTS, fetching: Fetching::Days(31) },
];

/// Invents a plausible life, so that the server can be tried without an account anywhere. The same day always
/// looks the same.
pub struct Demo;

#[async_trait]
impl Provider for Demo {
    fn code(&self) -> &'static str {
        CODE
    }

    fn name(&self) -> &'static str {
        "Demo"
    }

    fn streams(&self) -> &'static [Stream] {
        STREAMS
    }

    fn access(&self) -> Access<'_> {
        Access::Key { account: "me", is_configured: true }
    }

    async fn fetch(&self, _: &str, _: &Request, _: &str) -> Result<Vec<Page>, ProviderError> {
        // The time makes every answer a new one, so the current day grows.
        let now = chrono::Utc::now().to_rfc3339();
        Ok(vec![Page {
            call: CODE.to_owned(),
            body: to_raw_value(&now).expect("a string always serializes"),
        }])
    }

    fn normalize(&self, stream: &str, answer: &Answer) -> Result<Normalized, ProviderError> {
        let (first, last) = days(&answer.request)?;
        let mut reading = Reading::default();
        for day in first.iter_days().take_while(|day| *day <= last) {
            match stream {
                ACTIVITY => activity(day, answer.received_at, &mut reading),
                SLEEP => reading.add(None, sleep(day)),
                _ if day.ordinal().is_multiple_of(2) => reading.add(None, workout(day)),
                _ => {}
            }
        }
        Normalized::by_day(first..=last, reading).map_err(ProviderError::invalid_answer)
    }
}

/// A number between 0 and 1 that depends on the day and a salt only.
fn chance(day: NaiveDate, salt: i64) -> f64 {
    let seed = (i64::from(day.num_days_from_ce()) * 7919 + salt * 104_729) as f64;
    (seed.sin() * 43_758.545).rem_euclid(1.0)
}

fn activity(day: NaiveDate, now: Timestamp, reading: &mut Reading) {
    let start = utc_day_start(day);
    let resting = 52.0 + 4.0 * (f64::from(day.ordinal()) / 58.0).sin() + 2.0 * chance(day, 1);
    for quarter in 0..96_i64 {
        let at = start + TimeDelta::minutes(quarter * 15);
        if at > now {
            break;
        }
        let is_awake = (28..92).contains(&quarter);
        let effort = if is_awake { chance(day, 100 + quarter).powi(3) } else { 0.0 };
        let rhythm = 6.0 * (TAU * (quarter - 24) as f64 / 96.0).sin();
        let context = if effort > 0.3 { "active" } else { "resting" };
        let pulse = Quantity::new(metric::HEART_RATE, Some(context), None);
        let bpm = (resting + rhythm + 60.0 * effort).round();
        reading.add(None, pulse.and_then(|pulse| Fact::sample(pulse, at, bpm)));
        let steps = (1_300.0 * effort).round();
        if steps > 0.0 {
            let end = at + TimeDelta::minutes(15);
            reading.add(None, Fact::interval(Quantity::of(metric::STEPS), at, end, steps));
            reading.add(None, Fact::interval(Quantity::of(metric::DISTANCE), at, end, steps * 0.74));
        }
    }
    reading.add(None, Fact::daily(Quantity::of(metric::RESTING_HEART_RATE), day, resting.round()));
    reading.add(None, Fact::daily(Quantity::of(metric::NIGHTLY_HRV), day, 45.0 + 25.0 * chance(day, 2)));
    let weight = 78.0 - 2.0 * (f64::from(day.ordinal()) / 365.0) + 0.8 * chance(day, 3);
    let morning = start + TimeDelta::minutes(390);
    reading.add(None, Fact::sample(Quantity::of(metric::WEIGHT), morning, (weight * 10.0).round() / 10.0));
}

/// The night that ends on a day.
fn sleep(day: NaiveDate) -> Result<Fact, Invalid> {
    let start = utc_day_start(day) - TimeDelta::minutes(90 + (60.0 * chance(day, 4)) as i64);
    let mut stages = Vec::new();
    let mut at = start;
    for cycle in 0..5 {
        for (stage, minutes) in [
            (StageKind::Light, 45.0),
            (StageKind::Deep, 32.0 - 6.0 * f64::from(cycle)),
            (StageKind::Rem, 8.0 + 5.0 * f64::from(cycle)),
            (StageKind::Awake, 4.0),
        ] {
            let end = at
                + TimeDelta::minutes((minutes * (0.7 + 0.5 * chance(day, 10 + i64::from(cycle)))) as i64 + 1);
            stages.push(Stage { stage, start: at, end });
            at = end;
        }
    }
    let content = Content::Sleep(Box::new(Sleep { stages, summary: None }));
    Fact::document(Document { key: Some(day.to_string()), start, end: Some(at), content })
}

fn workout(day: NaiveDate) -> Result<Fact, Invalid> {
    let start = utc_day_start(day) + TimeDelta::hours(17);
    let progress = f64::from(day.num_days_from_ce() % 700) / 14.0;
    let sets = |weight: f64, reps: i32| {
        let set = |weight, reps| Set {
            kind: "normal".to_owned(),
            weight_kg: Some(weight),
            reps: Some(reps),
            ..Set::default()
        };
        vec![set(weight, reps), set(weight, reps), set(weight, reps - 1)]
    };
    let exercise = |title: &str, weight: f64, reps| Exercise {
        title: title.to_owned(),
        template_id: None,
        superset_id: None,
        notes: None,
        sets: sets((weight + progress).floor(), reps),
    };
    let (title, exercises) = if day.ordinal().is_multiple_of(4) {
        ("Upper body", vec![exercise("Bench Press", 60.0, 8), exercise("Barbell Row", 55.0, 10)])
    } else {
        ("Lower body", vec![exercise("Squat", 80.0, 6), exercise("Romanian Deadlift", 75.0, 8)])
    };
    let workout = Workout { title: title.to_owned(), exercises, ..Workout::default() };
    let content = Content::Workout(Box::new(workout));
    let end = start + TimeDelta::minutes(55);
    Fact::document(Document { key: Some(day.to_string()), start, end: Some(end), content })
}
