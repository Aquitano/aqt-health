//! The metrics there are, and their values as the sources sent them.

use std::collections::HashMap;

use aqt_core::metrics::{Aggregate, METRICS, Metric};
use chrono::{DateTime, Utc};
use futures::try_join;
use serde::Serialize;
use sqlx::PgPool;
use utoipa::ToSchema;

use crate::Days;
use crate::sources::{self, Source};

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MetricInfo {
    #[schema(value_type = String, example = "heart_rate")]
    pub code: &'static str,
    #[schema(value_type = String)]
    pub unit: &'static str,
    pub aggregate: Aggregate,
    /// The situations its values are measured in.
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    #[schema(value_type = Vec<String>)]
    pub contexts: &'static [&'static str],
    /// The body parts it has values for.
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    #[schema(value_type = Vec<String>)]
    pub segments: &'static [&'static str],
    /// What is stored of it, best source first. Empty when there is nothing.
    pub stored: Vec<Stored>,
}

/// The values of a metric from one source.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Stored {
    pub source: Source,
    pub stream: String,
    pub first_at: DateTime<Utc>,
    pub last_at: DateTime<Utc>,
}

/// The whole catalog, with what is stored of each metric.
pub async fn catalog(pool: &PgPool) -> Result<Vec<MetricInfo>, sqlx::Error> {
    let series = sqlx::query!(
        r#"SELECT series.metric, streams.source_id, streams.code AS stream, min(extent.first) AS "first!",
                  max(extent.last) AS "last!"
           FROM series JOIN streams ON streams.id = series.stream_id
           CROSS JOIN LATERAL (
               SELECT min(at) AS first, max(at) AS last FROM samples WHERE series_id = series.id
               UNION ALL SELECT min(start_at), max(start_at) FROM intervals WHERE series_id = series.id
               UNION ALL SELECT min(date)::timestamp AT TIME ZONE 'UTC', max(date)::timestamp AT TIME ZONE 'UTC'
                         FROM daily WHERE series_id = series.id
           ) AS extent
           GROUP BY series.metric, series.rank, streams.source_id, streams.code HAVING min(extent.first) IS NOT NULL
           ORDER BY series.rank, streams.source_id, streams.code"#
    )
    .fetch_all(pool);
    let (series, sources) = try_join!(series, sources::by_id(pool))?;
    let mut stored: HashMap<String, Vec<Stored>> = HashMap::new();
    for row in series {
        if let Some(source) = sources.get(&row.source_id) {
            let (source, stream) = (source.clone(), row.stream);
            let found = Stored { source, stream, first_at: row.first, last_at: row.last };
            stored.entry(row.metric).or_default().push(found);
        }
    }
    let metrics = METRICS.iter().map(|metric| MetricInfo {
        code: metric.code,
        unit: metric.unit,
        aggregate: metric.aggregate,
        contexts: metric.contexts,
        segments: metric.segments,
        stored: stored.remove(metric.code).unwrap_or_default(),
    });
    Ok(metrics.collect())
}

/// A value as its source sent it.
#[serde_with::skip_serializing_none]
#[derive(Debug, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RawValue {
    pub at: DateTime<Utc>,
    /// Where an amount ends.
    pub end: Option<DateTime<Utc>>,
    pub value: f64,
    pub context: Option<String>,
    pub segment: Option<String>,
    pub source: Source,
}

/// The values of every source, oldest first and including those that do not count because a better source
/// measured the same. A daily value starts at midnight UTC of its date.
pub async fn raw(
    pool: &PgPool,
    metric: &Metric,
    context: Option<&str>,
    source_id: Option<i16>,
    days: &Days,
    (limit, offset): (i64, i64),
) -> Result<Vec<RawValue>, sqlx::Error> {
    let (from, to) = days.bounds();
    let rows = sqlx::query!(
        r#"SELECT found.at AS "at!", found.end_at AS "end_at?", found.value AS "value!", series.context,
                  series.segment, streams.source_id
           FROM series JOIN streams ON streams.id = series.stream_id
           CROSS JOIN LATERAL (
               SELECT at, NULL::timestamptz AS end_at, value FROM samples
               WHERE series_id = series.id AND at >= $4 AND at < $5
               UNION ALL
               SELECT start_at, end_at, value FROM intervals
               WHERE series_id = series.id AND start_at >= $4 AND start_at < $5
               UNION ALL
               SELECT date::timestamp AT TIME ZONE 'UTC', (date + 1)::timestamp AT TIME ZONE 'UTC', value FROM daily
               WHERE series_id = series.id AND date >= $6 AND date <= $7
           ) AS found
           WHERE series.metric = $1 AND ($2::text IS NULL OR series.context = $2)
             AND ($3::smallint IS NULL OR streams.source_id = $3)
           ORDER BY found.at, series.id, found.end_at, found.value LIMIT $8 OFFSET $9"#,
        metric.code,
        context,
        source_id,
        from,
        to,
        days.first,
        days.last,
        limit,
        offset
    )
    .fetch_all(pool);
    let (rows, sources) = try_join!(rows, sources::by_id(pool))?;
    let values = rows.into_iter().filter_map(|row| {
        Some(RawValue {
            at: row.at,
            end: row.end_at,
            value: row.value,
            context: row.context,
            segment: row.segment,
            source: sources.get(&row.source_id)?.clone(),
        })
    });
    Ok(values.collect())
}
