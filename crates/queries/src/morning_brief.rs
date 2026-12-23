//! Last night's sleep and recovery next to the seven days before.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};
use std::ops::Bound;

use aqt_core::metrics::{DailyMetric, MetricFamily, daily, provider_rank};
use aqt_core::number::{round_half_up, round_to_scalar_precision};
use aqt_core::record::SleepStageKind;
use aqt_core::time::{Timestamp, Zone};
use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use futures::try_join;
use indexmap::IndexMap;
use serde::Serialize;
use sqlx::PgPool;
use utoipa::ToSchema;

use crate::sleep::SleepStage;
use crate::source::{Source, SourceFilter};

const BASELINE_DAYS: i64 = 7;
const RECOVERY_METRICS: [&str; 2] = [daily::RESTING_HEART_RATE, daily::NIGHTLY_HRV_RMSSD];

#[derive(Debug, Clone)]
pub struct MorningBriefCriteria {
    pub date: NaiveDate,
    pub zone: Zone,
    pub source: SourceFilter,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = MorningBriefResponse)]
pub struct MorningBrief {
    pub date: NaiveDate,
    pub timezone: String,
    pub baseline_days: i64,
    pub sleep: BriefSleep,
    pub daily_metrics: Vec<BriefDailyMetric>,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BriefSleep {
    /// The longest session that ended on the date.
    pub main_session: Option<BriefSession>,
    pub other_sessions: Vec<BriefSession>,
    pub latest_wake_date: Option<NaiveDate>,
    /// Earlier nights of the same source, measured in the same way.
    pub comparable_nights: usize,
    pub previous_avg_sleep_seconds: Option<i64>,
    pub delta_seconds: Option<i64>,
}

/// Where the sleep time of a session comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SleepBasis {
    Summary,
    Stages,
    /// Only the start and the end are known.
    Interval,
    /// The provider reports more sleep than time in bed, so its numbers are left out.
    Inconsistent,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BriefSession {
    pub start_at: DateTime<Utc>,
    pub end_at: DateTime<Utc>,
    pub interval_seconds: i64,
    pub time_in_bed_seconds: Option<i64>,
    pub total_sleep_seconds: Option<i64>,
    pub basis: SleepBasis,
    pub overnight_hrv_rmssd_ms: Option<f64>,
    pub source: Source,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BriefDailyMetric {
    pub metric_type: String,
    pub value: f64,
    pub unit: &'static str,
    pub comparable_days: usize,
    pub previous_avg_value: Option<f64>,
    pub source: Source,
}

pub async fn morning_brief(
    pool: &PgPool,
    criteria: &MorningBriefCriteria,
) -> Result<MorningBrief, sqlx::Error> {
    let MorningBriefCriteria { date, zone, source } = criteria;
    let baseline_start = *date - TimeDelta::days(BASELINE_DAYS);
    // Copies of one session can end on opposite sides of local midnight.
    let from = zone.day_start(baseline_start - TimeDelta::days(1));
    let to = zone.day_start(*date + TimeDelta::days(2));
    let recordings = sqlx::query!(
        r#"SELECT session.start_at, session.end_at,
                  ROW(source.code, instance.provider_instance_id) AS "source!: Source",
                  ARRAY(
                      SELECT ROW(stage.stage, stage.start_at, stage.end_at, stage.duration_seconds)
                      FROM sleep_stages stage WHERE stage.sleep_session_id = session.id
                      ORDER BY stage.start_at, stage.stage
                  ) AS "stages!: Vec<SleepStage>"
           FROM sleep_sessions session
           JOIN source_instances instance ON instance.id = session.source_instance_id
           JOIN sources source ON source.id = instance.source_id
           WHERE session.end_at >= $1 AND session.end_at < $2
             AND ($3::text IS NULL OR source.code = $3)
             AND ($4::text IS NULL OR instance.provider_instance_id = $4)
           ORDER BY session.id"#,
        from,
        to,
        source.provider(),
        source.account()
    )
    .fetch_all(pool);
    let summaries = sqlx::query!(
        r#"SELECT summary.start_at, summary.end_at, summary.time_in_bed_seconds, summary.total_sleep_seconds,
                  summary.overnight_hrv_rmssd,
                  ROW(source.code, instance.provider_instance_id) AS "source!: Source"
           FROM sleep_summaries summary
           JOIN source_instances instance ON instance.id = summary.source_instance_id
           JOIN sources source ON source.id = instance.source_id
           WHERE summary.end_at >= $1 AND summary.end_at < $2
             AND ($3::text IS NULL OR source.code = $3)
             AND ($4::text IS NULL OR instance.provider_instance_id = $4)
           ORDER BY summary.id"#,
        from,
        to,
        source.provider(),
        source.account()
    )
    .fetch_all(pool);
    let (recordings, summaries, daily_metrics) =
        try_join!(recordings, summaries, daily_values(pool, baseline_start, criteria))?;

    let mut unclaimed: IndexMap<Span, Option<Summary>> = summaries
        .into_iter()
        .map(|row| {
            let summary = Summary {
                time_in_bed_seconds: row.time_in_bed_seconds,
                total_sleep_seconds: row.total_sleep_seconds,
                overnight_hrv_rmssd_ms: row.overnight_hrv_rmssd,
            };
            (Span { start_at: row.start_at, end_at: row.end_at, source: row.source }, Some(summary))
        })
        .collect();
    let mut sessions = Vec::with_capacity(recordings.len());
    for row in recordings {
        let span = Span { start_at: row.start_at, end_at: row.end_at, source: row.source };
        let summary = unclaimed.get_mut(&span).and_then(Option::take);
        sessions.push(Session { staged_sleep: staged_sleep(&span, &row.stages), span, summary });
    }
    sessions.extend(
        unclaimed.into_iter().filter(|(_, summary)| summary.is_some()).map(|(span, summary)| Session {
            span,
            summary,
            staged_sleep: None,
        }),
    );
    Ok(MorningBrief {
        date: *date,
        timezone: zone.id().to_owned(),
        baseline_days: BASELINE_DAYS,
        sleep: brief_sleep(&sessions, baseline_start, *date, zone),
        daily_metrics: brief_daily_metrics(daily_metrics, *date),
    })
}

struct DailyRow {
    date: NaiveDate,
    metric_type: String,
    value: f64,
    source: Source,
}

/// The newest value of each source for each date.
async fn daily_values(
    pool: &PgPool,
    from: NaiveDate,
    criteria: &MorningBriefCriteria,
) -> Result<Vec<DailyRow>, sqlx::Error> {
    sqlx::query_as!(
        DailyRow,
        r#"SELECT daily.date, daily.metric_type, daily.value,
                  ROW(source.code, instance.provider_instance_id) AS "source!: Source"
           FROM daily_metric_values daily
           JOIN source_instances instance ON instance.id = daily.source_instance_id
           JOIN sources source ON source.id = instance.source_id
           WHERE daily.metric_type = ANY ($1) AND daily.date BETWEEN $2 AND $3
             AND ($4::text IS NULL OR source.code = $4)
             AND ($5::text IS NULL OR instance.provider_instance_id = $5)
             AND NOT EXISTS (
                 SELECT FROM daily_metric_values newer
                 WHERE newer.metric_type = daily.metric_type AND newer.date = daily.date
                   AND newer.source_instance_id = daily.source_instance_id AND newer.id > daily.id
             )
           ORDER BY daily.id DESC"#,
        RECOVERY_METRICS.as_slice() as _,
        from,
        criteria.date,
        criteria.source.provider(),
        criteria.source.account()
    )
    .fetch_all(pool)
    .await
}

/// Compares the best source's value of the date with that source's earlier values.
fn brief_daily_metrics(rows: Vec<DailyRow>, date: NaiveDate) -> Vec<BriefDailyMetric> {
    let (mut today, earlier): (Vec<_>, Vec<_>) = rows.into_iter().partition(|row| row.date == date);
    let mut history: HashMap<(&str, &Source), Vec<f64>> = HashMap::new();
    for row in &earlier {
        history.entry((&row.metric_type, &row.source)).or_default().push(row.value);
    }
    today.sort_by_key(|row| provider_rank(MetricFamily::DailyMetric, &row.source.provider));
    let mut selected: Vec<BriefDailyMetric> = Vec::with_capacity(RECOVERY_METRICS.len());
    for row in today {
        if selected.iter().any(|metric| metric.metric_type == row.metric_type) {
            continue;
        }
        let Some(metric) = DailyMetric::find(&row.metric_type) else { continue };
        let values = history.get(&(row.metric_type.as_str(), &row.source)).map_or(&[][..], Vec::as_slice);
        selected.push(BriefDailyMetric {
            unit: metric.unit,
            comparable_days: values.len(),
            previous_avg_value: mean(values.iter().copied()).map(round_to_scalar_precision),
            metric_type: row.metric_type,
            value: row.value,
            source: row.source,
        });
    }
    selected
}

fn brief_sleep(sessions: &[Session], from: NaiveDate, date: NaiveDate, zone: &Zone) -> BriefSleep {
    let nights = |sessions: Vec<Session>| {
        let mut nights: BTreeMap<NaiveDate, Vec<Session>> = BTreeMap::new();
        for session in distinct_sessions(sessions) {
            let wake_date = zone.date_of(session.span.end_at);
            if (from..=date).contains(&wake_date) {
                nights.entry(wake_date).or_default().push(session);
            }
        }
        nights
    };
    let all_nights = nights(sessions.to_vec());
    let today = all_nights.get(&date).map_or(&[][..], Vec::as_slice);
    let main = today.first();
    // Another source can displace a night of the main source, so its own history is resolved alone.
    let comparable: Vec<i64> = main
        .filter(|main| main.asleep().is_some())
        .map(|main| {
            let same_source = sessions.iter().filter(|session| session.span.source == main.span.source);
            nights(same_source.cloned().collect())
                .range(..date)
                .filter_map(|(_, night)| night.first())
                .filter(|night| night.basis() == main.basis())
                .filter_map(Session::asleep)
                .collect()
        })
        .unwrap_or_default();
    let average = mean(comparable.iter().map(|seconds| *seconds as f64)).map(round_half_up);
    BriefSleep {
        main_session: main.map(Session::brief),
        other_sessions: today.iter().skip(1).map(Session::brief).collect(),
        latest_wake_date: all_nights.last_key_value().map(|(wake_date, _)| *wake_date),
        comparable_nights: comparable.len(),
        previous_avg_sleep_seconds: average,
        delta_seconds: main.and_then(Session::asleep).zip(average).map(|(asleep, average)| asleep - average),
    }
}

fn mean(values: impl ExactSizeIterator<Item = f64>) -> Option<f64> {
    let count = values.len();
    (count > 0).then(|| values.sum::<f64>() / count as f64)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Span {
    start_at: Timestamp,
    end_at: Timestamp,
    source: Source,
}

#[derive(Debug, Clone, Copy)]
struct Summary {
    time_in_bed_seconds: Option<i64>,
    total_sleep_seconds: Option<i64>,
    overnight_hrv_rmssd_ms: Option<f64>,
}

#[derive(Debug, Clone)]
struct Session {
    span: Span,
    summary: Option<Summary>,
    staged_sleep: Option<i64>,
}

/// Time asleep when the stages cover the whole session and each one says whether it was sleep.
fn staged_sleep(span: &Span, stages: &[SleepStage]) -> Option<i64> {
    let mut covered_until = span.start_at;
    let mut seconds = 0;
    for stage in stages {
        if stage.start_at != covered_until {
            return None;
        }
        match stage.stage {
            SleepStageKind::Asleep | SleepStageKind::Light | SleepStageKind::Deep | SleepStageKind::Rem => {
                seconds += stage.duration_seconds;
            }
            SleepStageKind::Awake => {}
            SleepStageKind::Restless | SleepStageKind::Unknown => return None,
        }
        covered_until = stage.end_at;
    }
    (covered_until == span.end_at).then_some(seconds)
}

impl Session {
    fn duration(&self) -> i64 {
        (self.span.end_at - self.span.start_at).num_seconds()
    }

    fn time_in_bed(&self) -> Option<i64> {
        self.summary?.time_in_bed_seconds
    }

    fn summarized_sleep(&self) -> Option<i64> {
        self.summary?.total_sleep_seconds
    }

    fn measured_sleep(&self) -> Option<i64> {
        self.summarized_sleep().or(self.staged_sleep)
    }

    fn is_inconsistent(&self) -> bool {
        let limit = self.time_in_bed().unwrap_or(self.duration());
        limit > self.duration() || self.measured_sleep().is_some_and(|seconds| seconds > limit)
    }

    fn asleep(&self) -> Option<i64> {
        self.measured_sleep().filter(|_| !self.is_inconsistent())
    }

    fn basis(&self) -> SleepBasis {
        if self.is_inconsistent() {
            SleepBasis::Inconsistent
        } else if self.summarized_sleep().is_some() {
            SleepBasis::Summary
        } else if self.staged_sleep.is_some() {
            SleepBasis::Stages
        } else {
            SleepBasis::Interval
        }
    }

    /// Sorts the session that tells the most about a night first.
    fn preference(&self) -> impl Ord + use<> {
        (
            Reverse(self.duration()),
            Reverse(self.basis() == SleepBasis::Summary),
            Reverse(self.asleep().is_some()),
        )
    }

    /// Fills gaps in the summary from a session of the same source that covers most of this one.
    fn complete_from(&mut self, other: &Self) {
        let Some(found) = other.summary else { return };
        if self.span.source != other.span.source || self.is_inconsistent() || other.is_inconsistent() {
            return;
        }
        let start = self.span.start_at.max(other.span.start_at);
        let end = self.span.end_at.min(other.span.end_at);
        if (end - start).num_seconds() * 2 <= self.duration() {
            return;
        }
        let limit = self.time_in_bed().unwrap_or(self.duration());
        let total_sleep_seconds =
            self.summarized_sleep().or(found.total_sleep_seconds.filter(|seconds| *seconds <= limit));
        let least = total_sleep_seconds.or(self.measured_sleep()).unwrap_or(0);
        self.summary = Some(Summary {
            total_sleep_seconds,
            time_in_bed_seconds: self
                .time_in_bed()
                .or(found.time_in_bed_seconds.filter(|seconds| *seconds >= least)),
            overnight_hrv_rmssd_ms: self
                .summary
                .and_then(|summary| summary.overnight_hrv_rmssd_ms)
                .or(found.overnight_hrv_rmssd_ms),
        });
    }

    fn brief(&self) -> BriefSession {
        BriefSession {
            start_at: self.span.start_at,
            end_at: self.span.end_at,
            interval_seconds: self.duration(),
            time_in_bed_seconds: self.time_in_bed().filter(|_| !self.is_inconsistent()),
            total_sleep_seconds: self.asleep(),
            basis: self.basis(),
            overnight_hrv_rmssd_ms: self.summary.and_then(|summary| summary.overnight_hrv_rmssd_ms),
            source: self.span.source.clone(),
        }
    }
}

/// Resolves overlapping sessions, best first. Only a session that is kept can displace a shorter one,
/// even across local midnight.
fn distinct_sessions(mut sessions: Vec<Session>) -> Vec<Session> {
    sessions.sort_by_cached_key(Session::preference);
    let mut kept: BTreeMap<Timestamp, Session> = BTreeMap::new();
    for session in sessions {
        let Span { start_at, end_at, .. } = session.span;
        let previous = kept.range(..=start_at).next_back().filter(|(_, other)| other.span.end_at > start_at);
        let next = kept
            .range((Bound::Excluded(start_at), Bound::Unbounded))
            .next()
            .filter(|(_, other)| other.span.start_at < end_at);
        let overlapping = [previous, next].map(|entry| entry.map(|(start, _)| *start));
        if overlapping == [None, None] {
            kept.insert(start_at, session);
            continue;
        }
        for start in overlapping.into_iter().flatten() {
            if let Some(other) = kept.get_mut(&start) {
                other.complete_from(&session);
            }
        }
    }
    let mut kept: Vec<Session> = kept.into_values().collect();
    kept.sort_by_cached_key(Session::preference);
    kept
}
