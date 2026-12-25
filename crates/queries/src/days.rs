//! Days as a whole: their values, the night before and the workouts.

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, NaiveDate, Utc};
use futures::try_join;
use serde::Serialize;
use sqlx::PgPool;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::Days;
use crate::sleep::{self, SleepSession};
use crate::sources::Source;
use crate::values::{self, DayValue, Filter};
use crate::workouts::{self, Notes, WorkoutReport};

/// The main numbers of a day.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Day {
    pub date: NaiveDate,
    /// Values by the code of their metric. `/metrics` has the units.
    #[schema(example = json!({"steps": 8412.0, "resting_heart_rate": 54.0}))]
    pub metrics: BTreeMap<&'static str, f64>,
    /// The main sleep that ended on this day.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sleep: Option<DaySleep>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub workouts: Vec<DayWorkout>,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DaySleep {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub asleep_seconds: Option<i64>,
    pub score: Option<i32>,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DayWorkout {
    pub id: Uuid,
    pub title: String,
    pub activity: Option<String>,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
}

/// Everything of one day.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DayDetail {
    pub date: NaiveDate,
    pub metrics: Vec<DayMetric>,
    pub sleep: Vec<SleepSession>,
    pub workouts: Vec<WorkoutReport>,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DayMetric {
    #[schema(value_type = String)]
    pub metric: &'static str,
    #[schema(value_type = String)]
    pub unit: &'static str,
    pub segment: Option<String>,
    pub value: f64,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub source: Source,
}

impl From<DayValue> for DayMetric {
    fn from(value: DayValue) -> Self {
        Self {
            metric: value.metric.code,
            unit: value.metric.unit,
            segment: value.segment,
            value: value.value,
            min: value.range.map(|(min, _)| min),
            max: value.range.map(|(_, max)| max),
            source: value.source,
        }
    }
}

/// Every day of the range, oldest first. Days without data are there too.
pub async fn list(pool: &PgPool, days: &Days) -> Result<Vec<Day>, sqlx::Error> {
    let (from, to) = days.bounds();
    let (values, nights, workouts) = try_join!(
        values::by_day(pool, days, Filter::default()),
        sleep::sessions(pool, days),
        workouts::between(pool, from, to, Notes::Hidden)
    )?;
    let mut metrics: HashMap<NaiveDate, BTreeMap<&'static str, f64>> = HashMap::new();
    for value in values.into_iter().filter(|value| value.segment.is_none()) {
        metrics.entry(value.date).or_default().insert(value.metric.code, value.value);
    }
    let mut sleep: HashMap<NaiveDate, DaySleep> = nights
        .into_iter()
        .filter(|night| night.is_main)
        .map(|night| {
            let SleepSession { date, start, end, summary, .. } = night;
            (date, DaySleep { start, end, asleep_seconds: summary.asleep_seconds, score: summary.score })
        })
        .collect();
    let mut trained: HashMap<NaiveDate, Vec<DayWorkout>> = HashMap::new();
    for WorkoutReport { id, start, end, workout, .. } in workouts.into_iter().rev() {
        let workout = DayWorkout { id, title: workout.title, activity: workout.activity, start, end };
        trained.entry(days.zone.date_of(start)).or_default().push(workout);
    }
    let all = days.first.iter_days().take_while(|date| *date <= days.last).map(|date| Day {
        date,
        metrics: metrics.remove(&date).unwrap_or_default(),
        sleep: sleep.remove(&date),
        workouts: trained.remove(&date).unwrap_or_default(),
    });
    Ok(all.collect())
}

pub async fn find(pool: &PgPool, day: &Days, notes: Notes) -> Result<DayDetail, sqlx::Error> {
    let (from, to) = day.bounds();
    let (values, sleep, workouts) = try_join!(
        values::by_day(pool, day, Filter::default()),
        sleep::sessions(pool, day),
        workouts::between(pool, from, to, notes)
    )?;
    Ok(DayDetail {
        date: day.first,
        metrics: values.into_iter().map(DayMetric::from).collect(),
        sleep,
        workouts,
    })
}
