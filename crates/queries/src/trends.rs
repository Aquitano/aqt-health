//! Totals of the last days next to those of the same number of days before.

use std::collections::{BTreeMap, BTreeSet};

use aqt_core::metrics::scalar;
use aqt_core::number::round_half_up;
use aqt_core::provider::HEALTH_CONNECT;
use aqt_core::steps::ALGORITHM_VERSION;
use aqt_core::time::{Timestamp, Zone};
use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use futures::try_join;
use serde::Serialize;
use sqlx::PgPool;
use utoipa::ToSchema;

use crate::criteria::SummaryCriteria;
use crate::scalars::{self, ScalarSample};
use crate::source::{Source, SourceFilter};

#[derive(Debug, Clone)]
pub struct TrendCriteria {
    pub period_days: u32,
    /// The last date of the current period.
    pub to_date: NaiveDate,
    /// A period that includes today is still running.
    pub today: NaiveDate,
    pub zone: Zone,
}

/// A metric is absent when neither period has data.
#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = DashboardTrendsResponse)]
pub struct Trends {
    pub period_days: u32,
    pub to_date: NaiveDate,
    pub timezone: String,
    pub steps: Option<StepsTrend>,
    pub heart_rate: Option<HeartRateTrend>,
    pub sleep: Option<SleepTrend>,
    pub weight: Option<WeightTrend>,
}

/// How much of a period has data.
#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TrendCoverage {
    pub observed_days: usize,
    pub observation_count: i64,
    pub period_ended: bool,
    pub latest_date: Option<NaiveDate>,
    pub latest_at: Option<DateTime<Utc>>,
    pub sources: Vec<Source>,
}

/// `percentChange` is present when both periods have data for every day and the current one has ended.
#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StepsTrend {
    pub current_steps: Option<i64>,
    pub previous_steps: Option<i64>,
    pub percent_change: Option<f64>,
    pub avg_daily_steps: Option<i64>,
    pub current_coverage: TrendCoverage,
    pub previous_coverage: TrendCoverage,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HeartRateTrend {
    pub current_avg_bpm: Option<f64>,
    pub previous_avg_bpm: Option<f64>,
    pub percent_change: Option<f64>,
    pub current_coverage: TrendCoverage,
    pub previous_coverage: TrendCoverage,
}

/// Averages are for each day with sleep.
#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SleepTrend {
    pub current_avg_seconds: Option<i64>,
    pub previous_avg_seconds: Option<i64>,
    pub percent_change: Option<f64>,
    pub current_coverage: TrendCoverage,
    pub previous_coverage: TrendCoverage,
}

/// The newest weight until the end of the period and the one before it.
#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WeightTrend {
    pub latest: ScalarSample,
    pub previous: Option<ScalarSample>,
    pub delta: Option<f64>,
    pub percent_change: Option<f64>,
}

pub async fn trends(pool: &PgPool, criteria: &TrendCriteria) -> Result<Trends, sqlx::Error> {
    let TrendCriteria { period_days, to_date, today, zone } = criteria;
    let current_from = *to_date - TimeDelta::days(i64::from(*period_days) - 1);
    let previous_from = current_from - TimeDelta::days(i64::from(*period_days));
    let days = LocalDays::new(previous_from, *to_date, zone);
    let (steps, heart_rate, sleep, weight) = try_join!(
        steps(pool, &days),
        heart_rate(pool, &days),
        sleep(pool, &days, zone),
        weight(pool, &days)
    )?;

    let periods = |rows: Vec<DayTotal>| {
        let (current, previous): (Vec<_>, Vec<_>) =
            rows.into_iter().partition(|row| row.date >= current_from);
        (!current.is_empty() || !previous.is_empty()).then(|| Periods {
            current: Period::new(current, to_date < today),
            previous: Period::new(previous, current_from <= *today),
            days: *period_days as usize,
        })
    };
    Ok(Trends {
        period_days: *period_days,
        to_date: *to_date,
        timezone: zone.id().to_owned(),
        steps: periods(steps).map(StepsTrend::from),
        heart_rate: periods(heart_rate).map(HeartRateTrend::from),
        sleep: periods(sleep).map(SleepTrend::from),
        weight,
    })
}

/// Consecutive local dates and the instants they span.
struct LocalDays {
    dates: Vec<NaiveDate>,
    starts: Vec<Timestamp>,
    ends: Vec<Timestamp>,
    start: Timestamp,
    end: Timestamp,
}

impl LocalDays {
    fn new(from: NaiveDate, to: NaiveDate, zone: &Zone) -> Self {
        let dates: Vec<NaiveDate> = from.iter_days().take_while(|date| *date <= to).collect();
        let starts: Vec<Timestamp> = dates.iter().map(|date| zone.day_start(*date)).collect();
        let (start, end) = (zone.day_start(from), zone.day(to).1);
        let ends = starts.iter().skip(1).copied().chain([end]).collect();
        Self { dates, starts, ends, start, end }
    }
}

/// What one source measured on one local date.
struct DayTotal {
    date: NaiveDate,
    source_instance_id: i32,
    source: Source,
    latest_at: Timestamp,
    total: f64,
    count: i64,
}

async fn steps(pool: &PgPool, days: &LocalDays) -> Result<Vec<DayTotal>, sqlx::Error> {
    // Health Connect backups record a day without steps as a data point with count 0.
    sqlx::query_as!(
        DayTotal,
        r#"WITH day AS (
               SELECT *
               FROM UNNEST($1::date[], $2::timestamptz[], $3::timestamptz[]) AS day(date, start_at, end_at)
           ), counted AS MATERIALIZED (
               SELECT day.date, part.source_instance_id, max(part.bucket_end_at) AS latest_at,
                      sum(part.value) AS total, count(*) AS count
               FROM day
               JOIN canonical_step_day_bucket_contributions part
                 ON part.bucket_start_at >= day.start_at AND part.bucket_start_at < day.end_at
               WHERE part.algorithm_version = $4
               GROUP BY day.date, part.source_instance_id
           ), without_steps AS (
               SELECT day.date, point.*
               FROM day
               CROSS JOIN LATERAL (
                   SELECT source_instance_id, max(start_at) AS latest_at, 0::float8 AS total,
                          count(*) AS count
                   FROM record_details
                   WHERE data_type = 'steps' AND start_at >= day.start_at AND start_at < day.end_at
                     AND source_instance_id = ANY (ARRAY(
                         SELECT instance.id FROM source_instances instance
                         JOIN sources source ON source.id = instance.source_id WHERE source.code = $5
                     ))
                     AND (SELECT normalized_record_json #>> '{data,count}' FROM ingestion_records
                          WHERE id = ingestion_record_id) = '0'
                   GROUP BY source_instance_id
               ) point
               WHERE day.date NOT IN (SELECT date FROM counted)
           )
           SELECT total.date AS "date!", total.source_instance_id AS "source_instance_id!",
                  ROW(source.code, instance.provider_instance_id) AS "source!: Source",
                  total.latest_at AS "latest_at!", total.total AS "total!", total.count AS "count!"
           FROM (SELECT * FROM counted UNION ALL SELECT * FROM without_steps) total
           JOIN source_instances instance ON instance.id = total.source_instance_id
           JOIN sources source ON source.id = instance.source_id"#,
        &days.dates,
        &days.starts,
        &days.ends,
        ALGORITHM_VERSION,
        HEALTH_CONNECT
    )
    .fetch_all(pool)
    .await
}

async fn heart_rate(pool: &PgPool, days: &LocalDays) -> Result<Vec<DayTotal>, sqlx::Error> {
    sqlx::query_as!(
        DayTotal,
        r#"SELECT day.date AS "date!", total.source_instance_id,
                  ROW(source.code, instance.provider_instance_id) AS "source!: Source",
                  total.latest_at AS "latest_at!", total.total AS "total!", total.count AS "count!"
           FROM UNNEST($1::date[], $2::timestamptz[], $3::timestamptz[]) AS day(date, start_at, end_at)
           CROSS JOIN LATERAL (
               SELECT source_instance_id, max(measured_at) AS latest_at, sum(value) AS total, count(*)
               FROM scalar_samples
               WHERE metric_type = $4 AND canonical
                 AND measured_at >= day.start_at AND measured_at < day.end_at
               GROUP BY source_instance_id
           ) total
           JOIN source_instances instance ON instance.id = total.source_instance_id
           JOIN sources source ON source.id = instance.source_id"#,
        &days.dates,
        &days.starts,
        &days.ends,
        scalar::HEART_RATE
    )
    .fetch_all(pool)
    .await
}

async fn sleep(pool: &PgPool, days: &LocalDays, zone: &Zone) -> Result<Vec<DayTotal>, sqlx::Error> {
    let zone_name = zone.sql_name();
    sqlx::query_as!(
        DayTotal,
        r#"SELECT (canonical.end_at AT TIME ZONE $3)::date AS "date!", instance.id AS source_instance_id,
                  ROW(source.code, instance.provider_instance_id) AS "source!: Source",
                  max(canonical.end_at) AS "latest_at!", sum(session.duration_seconds)::float8 AS "total!",
                  count(*) AS "count!"
           FROM canonical_sleep_sessions canonical
           JOIN sleep_sessions session ON session.id = canonical.sleep_session_id
           JOIN source_instances instance ON instance.id = canonical.source_instance_id
           JOIN sources source ON source.id = instance.source_id
           WHERE canonical.end_at >= $1 AND canonical.end_at < $2
           GROUP BY 1, instance.id, source.id"#,
        days.start,
        days.end,
        zone_name.as_ref()
    )
    .fetch_all(pool)
    .await
}

async fn weight(pool: &PgPool, days: &LocalDays) -> Result<Option<WeightTrend>, sqlx::Error> {
    let metric = scalars::registered(scalar::WEIGHT);
    let newest_before = |to| SummaryCriteria {
        from: None,
        to: Some(to),
        source: SourceFilter::default(),
        include_source: true,
    };
    let Some(latest) = scalars::latest(pool, metric, &newest_before(days.end)).await? else {
        return Ok(None);
    };
    let previous = scalars::latest(pool, metric, &newest_before(latest.measured_at)).await?;
    let baseline = previous.as_ref().map(|previous| previous.value);
    Ok(Some(WeightTrend {
        delta: baseline.map(|baseline| round_to_one_decimal(latest.value - baseline)),
        percent_change: percent_change(Some(latest.value), baseline),
        latest,
        previous,
    }))
}

struct Period {
    /// Absent when the period has no data.
    total: Option<f64>,
    coverage: TrendCoverage,
}

impl Period {
    fn new(days: Vec<DayTotal>, ended: bool) -> Self {
        let dates: BTreeSet<NaiveDate> = days.iter().map(|day| day.date).collect();
        let coverage = TrendCoverage {
            observed_days: dates.len(),
            observation_count: days.iter().map(|day| day.count).sum(),
            period_ended: ended,
            latest_date: dates.last().copied(),
            latest_at: days.iter().map(|day| day.latest_at).max(),
            sources: Vec::new(),
        };
        let total = (!days.is_empty()).then(|| days.iter().map(|day| day.total).sum());
        let sources: BTreeMap<i32, Source> =
            days.into_iter().map(|day| (day.source_instance_id, day.source)).collect();
        Self { total, coverage: TrendCoverage { sources: sources.into_values().collect(), ..coverage } }
    }
}

struct Periods {
    current: Period,
    previous: Period,
    days: usize,
}

impl Periods {
    fn percent_change(&self, current: Option<f64>, previous: Option<f64>) -> Option<f64> {
        let (now, before) = (&self.current.coverage, &self.previous.coverage);
        let comparable =
            now.period_ended && now.observed_days == self.days && before.observed_days == self.days;
        percent_change(current, previous).filter(|_| comparable)
    }
}

impl From<Periods> for StepsTrend {
    fn from(periods: Periods) -> Self {
        let [current_steps, previous_steps] =
            [&periods.current, &periods.previous].map(|period| period.total.map(round_half_up));
        Self {
            current_steps,
            previous_steps,
            percent_change: periods.percent_change(
                current_steps.map(|steps| steps as f64),
                previous_steps.map(|steps| steps as f64),
            ),
            avg_daily_steps: current_steps.map(|steps| steps / periods.current.coverage.observed_days as i64),
            current_coverage: periods.current.coverage,
            previous_coverage: periods.previous.coverage,
        }
    }
}

impl From<Periods> for HeartRateTrend {
    fn from(periods: Periods) -> Self {
        let [current, previous] = [&periods.current, &periods.previous]
            .map(|period| period.total.map(|total| total / period.coverage.observation_count as f64));
        Self {
            current_avg_bpm: current.map(round_to_one_decimal),
            previous_avg_bpm: previous.map(round_to_one_decimal),
            percent_change: periods.percent_change(current, previous),
            current_coverage: periods.current.coverage,
            previous_coverage: periods.previous.coverage,
        }
    }
}

impl From<Periods> for SleepTrend {
    fn from(periods: Periods) -> Self {
        let [current_avg_seconds, previous_avg_seconds] =
            [&periods.current, &periods.previous].map(|period| {
                period.total.map(|total| round_half_up(total / period.coverage.observed_days as f64))
            });
        Self {
            current_avg_seconds,
            previous_avg_seconds,
            percent_change: periods.percent_change(
                current_avg_seconds.map(|seconds| seconds as f64),
                previous_avg_seconds.map(|seconds| seconds as f64),
            ),
            current_coverage: periods.current.coverage,
            previous_coverage: periods.previous.coverage,
        }
    }
}

fn percent_change(current: Option<f64>, previous: Option<f64>) -> Option<f64> {
    let previous = previous.filter(|value| *value != 0.0)?;
    Some(round_to_one_decimal((current? - previous) / previous * 100.0))
}

fn round_to_one_decimal(value: f64) -> f64 {
    round_half_up(value * 10.0) as f64 / 10.0
}
