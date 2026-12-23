//! Everything measured on one local day.

use std::collections::{BTreeMap, HashMap};
use std::iter;

use aqt_core::metrics::scalar;
use aqt_core::number::{round_half_up, round_to_scalar_precision};
use aqt_core::record::SleepStageKind;
use aqt_core::steps::ALGORITHM_VERSION;
use aqt_core::time::{Timestamp, Zone};
use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use futures::try_join;
use serde::Serialize;
use sqlx::PgPool;
use strum::{EnumString, IntoStaticStr, VariantArray};
use utoipa::ToSchema;

use crate::criteria::{ListCriteria, LocalDateCriteria, SummaryCriteria};
use crate::day_workouts::{self, DayWorkoutSummary};
use crate::page::Paging;
use crate::scalars::{self, SamplesCriteria, ScalarSample};
use crate::sleep::{self, SleepSession};
use crate::source::{Source, SourceFilter, only_source};
use crate::workouts::{self, ExerciseFilter, Workout, WorkoutsCriteria};

const BUCKET: TimeDelta = TimeDelta::minutes(15);

/// A part of the day a client can ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema, EnumString, IntoStaticStr, VariantArray)]
#[serde(rename_all = "camelCase")]
#[strum(serialize_all = "camelCase", const_into_str)]
#[schema(as = HealthDayModuleName)]
pub enum HealthDayModule {
    Steps,
    HeartRate,
    Weight,
    Sleep,
    Workouts,
}

#[derive(Debug, Clone)]
pub struct HealthDayCriteria {
    pub date: NaiveDate,
    pub zone: Zone,
    /// Each module once.
    pub modules: Vec<HealthDayModule>,
    pub source: SourceFilter,
    pub include_source: bool,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = HealthDayResponse)]
pub struct HealthDay {
    pub date: NaiveDate,
    pub timezone: String,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub modules: Vec<HealthDayModule>,
    pub steps: Option<DaySteps>,
    pub heart_rate: Option<DayHeartRate>,
    pub weight: Option<DayWeight>,
    pub sleep: Option<DaySleep>,
    pub workouts: Option<Vec<Workout>>,
    pub workout_summary: Option<DayWorkoutSummary>,
}

/// A quarter of an hour. The value is the sum of steps or the average heart rate.
#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = HealthDayBucketResponse)]
pub struct DayBucket {
    pub start_at: DateTime<Utc>,
    pub end_at: DateTime<Utc>,
    pub value: Option<f64>,
    pub count: i64,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = HealthDayStepsResponse)]
pub struct DaySteps {
    pub steps: i64,
    pub sample_count: i64,
    pub buckets: Vec<DayBucket>,
    pub source: Option<Source>,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = HealthDayHeartRateResponse)]
pub struct DayHeartRate {
    pub unit: &'static str,
    pub count: i64,
    pub min_value: Option<f64>,
    pub max_value: Option<f64>,
    pub avg_value: Option<f64>,
    pub latest: Option<ScalarSample>,
    pub buckets: Vec<DayBucket>,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = HealthDayWeightResponse)]
pub struct DayWeight {
    pub latest: Option<ScalarSample>,
    /// The newest sample before the day.
    pub previous: Option<ScalarSample>,
    pub delta: Option<f64>,
    pub points: Vec<ScalarSample>,
}

/// The sessions that ended on the day, including the time before midnight.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = HealthDaySleepResponse)]
pub struct DaySleep {
    pub total_duration_seconds: i64,
    pub sessions: Vec<SleepSession>,
    pub stage_totals: Vec<StageTotal>,
    pub timeline: Vec<StageSegment>,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = HealthDaySleepStageTotalResponse)]
pub struct StageTotal {
    pub stage: SleepStageKind,
    pub duration_seconds: i64,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = HealthDaySleepStageSegmentResponse)]
pub struct StageSegment {
    pub stage: SleepStageKind,
    pub start_at: DateTime<Utc>,
    pub end_at: DateTime<Utc>,
}

struct Day {
    from: Timestamp,
    to: Timestamp,
    range: SummaryCriteria,
}

pub async fn health_day(pool: &PgPool, criteria: &HealthDayCriteria) -> Result<HealthDay, sqlx::Error> {
    let HealthDayCriteria { date, zone, modules, source, include_source } = criteria;
    let (from, to) = zone.day(*date);
    let range = SummaryCriteria {
        from: Some(from),
        to: Some(to),
        source: source.clone(),
        include_source: *include_source,
    };
    let day = Day { from, to, range };
    let wanted = |module| modules.contains(&module);
    let (steps, heart_rate, weight, sleep, workouts) = try_join!(
        read_if(wanted(HealthDayModule::Steps), steps(pool, &day)),
        read_if(wanted(HealthDayModule::HeartRate), heart_rate(pool, &day)),
        read_if(wanted(HealthDayModule::Weight), weight(pool, &day)),
        read_if(wanted(HealthDayModule::Sleep), sleep(pool, criteria)),
        read_if(wanted(HealthDayModule::Workouts), workouts(pool, &day))
    )?;
    let (workouts, workout_summary) = workouts.unzip();
    Ok(HealthDay {
        date: *date,
        timezone: zone.id().to_owned(),
        from,
        to,
        modules: modules.clone(),
        steps,
        heart_rate,
        weight,
        sleep,
        workouts,
        workout_summary,
    })
}

async fn read_if<T>(
    wanted: bool,
    read: impl Future<Output = Result<T, sqlx::Error>>,
) -> Result<Option<T>, sqlx::Error> {
    if wanted { read.await.map(Some) } else { Ok(None) }
}

impl Day {
    /// `values` holds the value and the sample count of the buckets that have any.
    fn buckets(&self, values: &HashMap<Timestamp, (f64, i64)>) -> Vec<DayBucket> {
        iter::successors(Some(self.from), |start| Some(*start + BUCKET))
            .take_while(|start| *start < self.to)
            .map(|start_at| {
                let (value, count) = values.get(&start_at).copied().unzip();
                let end_at = (start_at + BUCKET).min(self.to);
                DayBucket { start_at, end_at, value, count: count.unwrap_or(0) }
            })
            .collect()
    }

    fn list(&self, include_source: bool) -> ListCriteria<Timestamp> {
        let SummaryCriteria { from, to, source, .. } = &self.range;
        ListCriteria { from: *from, to: *to, source: source.clone(), include_source, paging: Paging::ALL }
    }
}

async fn steps(pool: &PgPool, day: &Day) -> Result<DaySteps, sqlx::Error> {
    let source = &day.range.source;
    let buckets = sqlx::query!(
        r#"SELECT part.bucket_start_at, sum(part.value) AS "steps!", count(*) AS "count!"
           FROM canonical_step_day_bucket_contributions part
           JOIN source_instances instance ON instance.id = part.source_instance_id
           JOIN sources source ON source.id = instance.source_id
           WHERE part.algorithm_version = $1 AND part.bucket_start_at >= $2 AND part.bucket_start_at < $3
             AND ($4::text IS NULL OR source.code = $4)
             AND ($5::text IS NULL OR instance.provider_instance_id = $5)
           GROUP BY part.bucket_start_at"#,
        ALGORITHM_VERSION,
        day.from,
        day.to,
        source.provider(),
        source.account()
    )
    .fetch_all(pool);
    // Samples are stored for each UTC date they touch. The day before is read as well because a sample
    // may have been preferred only on its first date.
    let sources = sqlx::query!(
        r#"SELECT ROW(source.code, instance.provider_instance_id) AS "source!: Source",
                  count(DISTINCT sample.step_sample_id) AS "samples!"
           FROM canonical_step_samples sample
           JOIN source_instances instance ON instance.id = sample.source_instance_id
           JOIN sources source ON source.id = instance.source_id
           WHERE sample.algorithm_version = $1 AND sample.end_at > $2 AND sample.start_at < $3
             AND sample.date BETWEEN ($2 AT TIME ZONE 'UTC')::date - 1 AND ($3 AT TIME ZONE 'UTC')::date
             AND ($4::text IS NULL OR source.code = $4)
             AND ($5::text IS NULL OR instance.provider_instance_id = $5)
           GROUP BY instance.id, source.id"#,
        ALGORITHM_VERSION,
        day.from,
        day.to,
        source.provider(),
        source.account()
    )
    .fetch_all(pool);
    let (buckets, sources) = try_join!(buckets, sources)?;
    let values = buckets.into_iter().map(|row| (row.bucket_start_at, (row.steps, row.count))).collect();
    let buckets = day.buckets(&values);
    Ok(DaySteps {
        steps: round_half_up(buckets.iter().filter_map(|bucket| bucket.value).sum()),
        sample_count: sources.iter().map(|row| row.samples).sum(),
        buckets,
        source: only_source(sources.into_iter().map(|row| row.source)).filter(|_| day.range.include_source),
    })
}

async fn heart_rate(pool: &PgPool, day: &Day) -> Result<DayHeartRate, sqlx::Error> {
    let metric = scalars::registered(scalar::HEART_RATE);
    let quarters = sqlx::query!(
        r#"SELECT date_bin('15 minutes', sample.measured_at, $2) AS "start_at!", count(*) AS "count!",
                  min(sample.value) AS "min!", max(sample.value) AS "max!", sum(sample.value) AS "sum!"
           FROM scalar_samples sample
           JOIN source_instances instance ON instance.id = sample.source_instance_id
           JOIN sources source ON source.id = instance.source_id
           WHERE sample.metric_type = $1 AND sample.canonical
             AND sample.measured_at >= $2 AND sample.measured_at < $3
             AND ($4::text IS NULL OR source.code = $4)
             AND ($5::text IS NULL OR instance.provider_instance_id = $5)
           GROUP BY 1"#,
        metric.metric_type,
        day.from,
        day.to,
        day.range.source.provider(),
        day.range.source.account()
    )
    .fetch_all(pool);
    let (quarters, latest) = try_join!(quarters, scalars::latest(pool, metric, &day.range))?;
    let count: i64 = quarters.iter().map(|quarter| quarter.count).sum();
    let sum: f64 = quarters.iter().map(|quarter| quarter.sum).sum();
    let values = quarters
        .iter()
        .map(|quarter| (quarter.start_at, (quarter.sum / quarter.count as f64, quarter.count)))
        .collect();
    Ok(DayHeartRate {
        unit: metric.unit,
        count,
        min_value: quarters.iter().map(|quarter| quarter.min).reduce(f64::min),
        max_value: quarters.iter().map(|quarter| quarter.max).reduce(f64::max),
        avg_value: (count > 0).then(|| scalars::round_average(sum / count as f64)),
        latest,
        buckets: day.buckets(&values),
    })
}

async fn weight(pool: &PgPool, day: &Day) -> Result<DayWeight, sqlx::Error> {
    let metric = scalars::registered(scalar::WEIGHT);
    let points =
        SamplesCriteria { metrics: vec![metric], raw: false, list: day.list(day.range.include_source) };
    let before = SummaryCriteria { from: None, to: Some(day.from), ..day.range.clone() };
    let (points, previous) =
        try_join!(scalars::samples(pool, &points), scalars::latest(pool, metric, &before))?;
    let points = points.items;
    let latest = points.last().cloned();
    let delta =
        latest.as_ref().zip(previous.as_ref()).map(|(latest, previous)| latest.value - previous.value);
    Ok(DayWeight { latest, previous, delta: delta.map(round_to_scalar_precision), points })
}

async fn sleep(pool: &PgPool, criteria: &HealthDayCriteria) -> Result<DaySleep, sqlx::Error> {
    let nights = LocalDateCriteria {
        zone: criteria.zone.clone(),
        list: ListCriteria {
            from: Some(criteria.date),
            to: Some(criteria.date),
            source: criteria.source.clone(),
            include_source: criteria.include_source,
            paging: Paging::ALL,
        },
    };
    let nights = sleep::nights(pool, &nights).await?;
    let sessions: Vec<SleepSession> = nights.items.into_iter().map(|night| night.session).collect();

    let mut timeline: Vec<_> = sessions.iter().flat_map(|session| &session.stages).collect();
    timeline.sort_by_key(|stage| stage.start_at);
    let mut totals = BTreeMap::new();
    for stage in &timeline {
        let total = StageTotal { stage: stage.stage, duration_seconds: 0 };
        totals.entry(stage.stage.into_str()).or_insert(total).duration_seconds += stage.duration_seconds;
    }
    let staged: i64 = totals.values().map(|total| total.duration_seconds).sum();
    let unstaged: i64 = sessions
        .iter()
        .filter(|session| session.stages.is_empty())
        .map(|session| (session.end_at - session.start_at).num_seconds())
        .sum();
    let timeline = timeline
        .into_iter()
        .map(|stage| StageSegment { stage: stage.stage, start_at: stage.start_at, end_at: stage.end_at })
        .collect();
    Ok(DaySleep {
        total_duration_seconds: staged + unstaged,
        stage_totals: totals.into_values().collect(),
        timeline,
        sessions,
    })
}

async fn workouts(pool: &PgPool, day: &Day) -> Result<(Vec<Workout>, DayWorkoutSummary), sqlx::Error> {
    // Copies are told apart by their source, so it is read even when the response leaves it out.
    let criteria = WorkoutsCriteria { exercise: ExerciseFilter::default(), list: day.list(true) };
    let page = workouts::list(pool, &criteria).await?;
    Ok(day_workouts::merge_copies(page.items, day.range.include_source))
}
