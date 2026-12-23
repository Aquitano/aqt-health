//! How last night and the day before compare with what is usual.

use aqt_core::metrics as metric;
use aqt_core::number::round_half_even;
use aqt_core::time::Zone;
use aqt_storage::sources::SourceStatus;
use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use futures::try_join;
use serde::Serialize;
use sqlx::PgPool;
use utoipa::ToSchema;

use crate::Days;
use crate::days::DayWorkout;
use crate::sleep::{self, SleepSession};
use crate::sources::{self, Source, SourceReport};
use crate::values::{self, DayValue, Filter};
use crate::workouts::{self, Notes, WorkoutReport};

/// How many days before are taken as usual.
const USUAL_DAYS: i64 = 28;
/// An older value says nothing about today.
const CURRENT_DAYS: i64 = 3;

const RECOVERY: &[&str] = &[
    metric::RESTING_HEART_RATE,
    metric::NIGHTLY_HRV,
    metric::NIGHTLY_RESPIRATORY_RATE,
    metric::OXYGEN_SATURATION,
    metric::NIGHTLY_SKIN_TEMPERATURE,
    metric::WEIGHT,
];
const ACTIVITY: &[&str] = &[
    metric::STEPS,
    metric::DISTANCE,
    metric::ACTIVE_ENERGY,
    metric::MODERATE_MINUTES,
    metric::VIGOROUS_MINUTES,
];

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Brief {
    pub date: NaiveDate,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sleep: Option<BriefSleep>,
    /// The newest values of the last three days.
    pub recovery: Vec<BriefMetric>,
    /// The day before.
    pub activity: Vec<BriefMetric>,
    /// The workouts of the day before.
    pub workouts: Vec<DayWorkout>,
    /// How fresh all of this is.
    pub sources: Vec<Freshness>,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BriefSleep {
    pub session: SleepSession,
    /// The mean of the main sleeps of the 28 days before.
    pub usual_asleep_seconds: Option<i64>,
    /// How many nights that is.
    pub usual_from: usize,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BriefMetric {
    #[schema(value_type = String)]
    pub metric: &'static str,
    #[schema(value_type = String)]
    pub unit: &'static str,
    pub date: NaiveDate,
    pub value: f64,
    /// The mean of the days before, up to 28 back.
    pub usual: Option<f64>,
    /// How many days that is.
    pub usual_from: usize,
    pub source: Source,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Freshness {
    pub source: Source,
    pub status: SourceStatus,
    pub last_success_at: Option<DateTime<Utc>>,
    /// Streams that failed the last time.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub failing: Vec<String>,
}

pub async fn brief(pool: &PgPool, date: NaiveDate, zone: &Zone) -> Result<Brief, sqlx::Error> {
    let today = Days { first: date, last: date, zone: zone.clone() };
    let yesterday = date - TimeDelta::days(1);
    let known = today.with_days_before(USUAL_DAYS + CURRENT_DAYS);
    let wanted: Vec<&str> = RECOVERY.iter().chain(ACTIVITY).copied().collect();
    let filter = Filter { metrics: Some(&wanted), context: None };
    let (from, to) = Days { first: yesterday, last: yesterday, zone: zone.clone() }.bounds();
    let (values, nights, workouts, sources) = try_join!(
        values::by_day(pool, &known, filter),
        sleep::sessions(pool, &known),
        workouts::between(pool, from, to, Notes::Hidden),
        sources::reports(pool)
    )?;
    let compare = |codes: &[&'static str], first: NaiveDate, last: NaiveDate| {
        codes.iter().filter_map(|code| compare(&values, code, first, last)).collect::<Vec<_>>()
    };
    Ok(Brief {
        date,
        sleep: compare_sleep(nights, date),
        recovery: compare(RECOVERY, date - TimeDelta::days(CURRENT_DAYS - 1), date),
        activity: compare(ACTIVITY, yesterday, yesterday),
        workouts: workouts
            .into_iter()
            .rev()
            .map(|WorkoutReport { id, start, end, workout, .. }| DayWorkout {
                id,
                title: workout.title,
                activity: workout.activity,
                start,
                end,
            })
            .collect(),
        sources: sources.into_iter().map(freshness).collect(),
    })
}

/// The newest value between two days next to the mean of the days before it.
fn compare(values: &[DayValue], code: &str, first: NaiveDate, last: NaiveDate) -> Option<BriefMetric> {
    let of_metric = || values.iter().filter(|value| value.metric.code == code);
    let current = of_metric()
        .filter(|value| first <= value.date && value.date <= last)
        .max_by_key(|value| value.date)?;
    let earliest = current.date - TimeDelta::days(USUAL_DAYS);
    let usual: Vec<f64> = of_metric()
        .filter(|value| earliest <= value.date && value.date < current.date)
        .map(|value| value.value)
        .collect();
    Some(BriefMetric {
        metric: current.metric.code,
        unit: current.metric.unit,
        date: current.date,
        value: current.value,
        usual: (!usual.is_empty())
            .then(|| round_half_even(usual.iter().sum::<f64>() / usual.len() as f64, 2)),
        usual_from: usual.len(),
        source: current.source.clone(),
    })
}

fn compare_sleep(nights: Vec<SleepSession>, date: NaiveDate) -> Option<BriefSleep> {
    let (mut today, before): (Vec<_>, Vec<_>) =
        nights.into_iter().filter(|night| night.is_main).partition(|night| night.date == date);
    let mut session = today.pop()?;
    session.stages.clear();
    let earliest = date - TimeDelta::days(USUAL_DAYS);
    let usual: Vec<i64> = before
        .iter()
        .filter(|night| night.date >= earliest && night.date < date)
        .filter_map(|night| night.summary.asleep_seconds)
        .collect();
    Some(BriefSleep {
        session,
        usual_asleep_seconds: (!usual.is_empty()).then(|| usual.iter().sum::<i64>() / usual.len() as i64),
        usual_from: usual.len(),
    })
}

fn freshness(report: SourceReport) -> Freshness {
    let failing = report.streams.into_iter().filter(|stream| stream.enabled && stream.failures > 0);
    Freshness {
        failing: failing.map(|stream| stream.code).collect(),
        source: report.source,
        status: report.status,
        last_success_at: report.last_success_at,
    }
}
