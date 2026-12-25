//! Nights and naps. Where several sources recorded the same one, the best source counts.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use aqt_core::documents::{SLEEP, Sleep, SleepSummary, Stage, StageKind};
use aqt_core::metrics::sleep_rank;
use aqt_core::resolve::group_events;
use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use futures::try_join;
use serde::Serialize;
use sqlx::PgPool;
use sqlx::types::Json;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::Days;
use crate::sources::{self, Source};

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SleepSession {
    pub id: Uuid,
    /// The local day it ends on.
    pub date: NaiveDate,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    /// Whether it is the longest of its day.
    pub is_main: bool,
    /// What the provider computed. Times it does not give are sums of the stages.
    pub summary: SleepSummary,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub stages: Vec<Stage>,
    pub source: Source,
    /// Other sources that recorded it too.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub also_from: Vec<Source>,
}

struct Record {
    id: Uuid,
    source_id: i16,
    rank: i16,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    sleep: Sleep,
}

/// The sleep that ends on one of the days, oldest first.
pub async fn sessions(pool: &PgPool, days: &Days) -> Result<Vec<SleepSession>, sqlx::Error> {
    // Two records of one night can end on different sides of midnight.
    let margin = TimeDelta::days(1);
    let (from, to) = days.bounds();
    let rows = sqlx::query!(
        r#"SELECT documents.id, streams.source_id, sources.provider, start_at, end_at AS "end_at!",
                  data AS "data: Json<Sleep>"
           FROM documents JOIN streams ON streams.id = stream_id JOIN sources ON sources.id = streams.source_id
           WHERE kind = $1 AND start_at >= $2 AND start_at < $4 AND end_at >= $3 AND end_at < $4"#,
        SLEEP,
        from - margin * 3,
        from - margin,
        to + margin
    )
    .fetch_all(pool);
    let (rows, sources) = try_join!(rows, sources::by_id(pool))?;
    let records = rows.into_iter().map(|row| Record {
        id: row.id,
        source_id: row.source_id,
        rank: sleep_rank(&row.provider),
        start: row.start_at,
        end: row.end_at,
        sleep: row.data.0,
    });
    let nights = group_events(
        records.collect(),
        |record| (record.start, record.end),
        // Of one source, the record with the stages comes first and takes the summary of the other.
        |record| {
            let stages = &record.sleep.stages;
            (record.rank, record.source_id, !has_phases(stages), stages.is_empty())
        },
        |_, _| true,
    );
    let mut sessions: Vec<SleepSession> = nights
        .into_iter()
        .filter_map(|night| {
            let session = join(night, &sources, days)?;
            days.contains(session.date).then_some(session)
        })
        .collect();
    mark_main(&mut sessions);
    Ok(sessions)
}

fn join(night: Vec<Record>, sources: &sources::SourcesById, days: &Days) -> Option<SleepSession> {
    let mut records = night.into_iter();
    let Record { id, source_id, start, end, sleep: Sleep { mut stages, mut summary }, .. } =
        records.next()?;
    let mut also_from: Vec<Source> = Vec::new();
    for other in records {
        if other.source_id == source_id {
            if stages.is_empty() {
                stages = other.sleep.stages;
            }
            summary = summary.or(other.sleep.summary);
        } else if let Some(source) = sources.get(&other.source_id)
            && !also_from.contains(source)
        {
            also_from.push(source.clone());
        }
    }
    let summary = complete(summary.unwrap_or_default(), &stages, end - start);
    let (date, source) = (days.zone.date_of(end), sources.get(&source_id)?.clone());
    Some(SleepSession { id, date, start, end, is_main: false, summary, stages, source, also_from })
}

/// Whether a device told the kinds of sleep apart.
fn has_phases(stages: &[Stage]) -> bool {
    stages.iter().any(|stage| matches!(stage.stage, StageKind::Light | StageKind::Deep | StageKind::Rem))
}

/// Fills in the times that the provider does not give.
fn complete(mut summary: SleepSummary, stages: &[Stage], length: TimeDelta) -> SleepSummary {
    let total = |counts: fn(StageKind) -> bool| {
        let stages = stages.iter().filter(|stage| counts(stage.stage));
        stages.map(|stage| (stage.end - stage.start).num_seconds()).sum::<i64>()
    };
    if summary.asleep_seconds.is_some_and(|asleep| asleep > length.num_seconds()) {
        // More sleep than time is a mistake of the provider.
        summary.asleep_seconds = None;
    }
    summary.in_bed_seconds.get_or_insert(length.num_seconds());
    if stages.is_empty() {
        return summary;
    }
    summary.asleep_seconds.get_or_insert_with(|| total(StageKind::is_asleep));
    if has_phases(stages) {
        summary.light_seconds.get_or_insert_with(|| total(|stage| stage == StageKind::Light));
        summary.deep_seconds.get_or_insert_with(|| total(|stage| stage == StageKind::Deep));
        summary.rem_seconds.get_or_insert_with(|| total(|stage| stage == StageKind::Rem));
    }
    summary
        .awake_seconds
        .get_or_insert_with(|| total(|stage| matches!(stage, StageKind::Awake | StageKind::Restless)));
    summary
}

fn mark_main(sessions: &mut [SleepSession]) {
    let mut longest: BTreeMap<NaiveDate, usize> = BTreeMap::new();
    for (index, session) in sessions.iter().enumerate() {
        let length = |index: usize| (sessions[index].end - sessions[index].start, Reverse(index));
        longest
            .entry(session.date)
            .and_modify(|known| {
                if length(index) > length(*known) {
                    *known = index;
                }
            })
            .or_insert(index);
    }
    for index in longest.into_values() {
        sessions[index].is_main = true;
    }
}
