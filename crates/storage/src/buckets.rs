//! Keeps `buckets` equal to what counts of the samples and intervals.

use std::collections::BTreeSet;

use aqt_core::facts::LONGEST_INTERVAL;
use aqt_core::metrics::{Aggregate, Metric};
use aqt_core::resolve::{
    self, BUCKET, Buckets, Interval, Sample, bucket_intervals, bucket_samples, bucket_start,
    intervals_that_count, place, sample_reach, samples_that_count,
};
use aqt_core::time::Timestamp;
use chrono::TimeDelta;
use sqlx::{PgConnection, PgPool};

use crate::facts::Touched;
use crate::{begin_write, series};

/// A half-open range of time.
#[derive(Debug, Clone, Copy)]
struct Range {
    from: Timestamp,
    to: Timestamp,
}

impl Range {
    fn widened(self, by: TimeDelta) -> Self {
        Self { from: self.from - by, to: self.to + by }
    }

    fn to_buckets(self) -> Self {
        let last = bucket_start(self.to);
        Self { from: bucket_start(self.from), to: if last < self.to { last + BUCKET } else { last } }
    }

    fn contains(self, at: Timestamp) -> bool {
        self.from <= at && at < self.to
    }
}

/// Derives the buckets again that the touched facts can affect.
pub async fn refresh(db: &mut PgConnection, touched: &[Touched]) -> Result<(), sqlx::Error> {
    for Touched { metric, segment, from, to } in touched {
        // The last instant is included.
        let range = Range { from: *from, to: *to + TimeDelta::microseconds(1) };
        let series = series_of(db, metric, *segment).await?;
        let (range, buckets) = match metric.aggregate {
            Aggregate::Mean => from_samples(db, metric, &series, range).await?,
            Aggregate::Sum => from_intervals(db, metric, &series, range).await?,
        };
        replace(db, &series.ids, range, buckets).await?;
    }
    Ok(())
}

/// Derives every bucket again if the rules or the ranks of the catalog changed since the last time.
pub async fn refresh_outdated(pool: &PgPool) -> Result<bool, sqlx::Error> {
    const NAME: &str = "resolve";
    let mut tx = begin_write(pool).await?;
    let ranks_changed = series::refresh_ranks(&mut tx).await?;
    let version = sqlx::query_scalar!("SELECT version FROM derived_versions WHERE name = $1", NAME)
        .fetch_optional(&mut *tx)
        .await?;
    if version == Some(resolve::VERSION) && !ranks_changed {
        return Ok(false);
    }
    // Until the end the version is unknown, so an interruption starts over.
    sqlx::query!("DELETE FROM derived_versions WHERE name = $1", NAME).execute(&mut *tx).await?;
    tx.commit().await?;
    rebuild_all(pool).await?;
    sqlx::query!("INSERT INTO derived_versions (name, version) VALUES ($1, $2)", NAME, resolve::VERSION)
        .execute(pool)
        .await?;
    Ok(true)
}

/// Takes one transaction per metric and month.
async fn rebuild_all(pool: &PgPool) -> Result<(), sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT metric, segment, min(first) AS "first!", max(last) AS "last!" FROM series
           CROSS JOIN LATERAL (
               SELECT min(at) AS first, max(at) AS last FROM samples WHERE series_id = series.id
               UNION ALL SELECT min(start_at), max(end_at) FROM intervals WHERE series_id = series.id
               UNION ALL SELECT min(at), max(at) FROM buckets WHERE series_id = series.id
           ) AS extent
           GROUP BY metric, segment HAVING min(first) IS NOT NULL"#
    )
    .fetch_all(pool)
    .await?;
    for row in rows {
        let Some(metric) = Metric::find(&row.metric) else { continue };
        let segment =
            metric.segments.iter().copied().find(|segment| Some(*segment) == row.segment.as_deref());
        let mut from = row.first;
        while from <= row.last {
            let to = from + TimeDelta::days(30);
            let mut tx = begin_write(pool).await?;
            refresh(&mut tx, &[Touched { metric, segment, from, to }]).await?;
            tx.commit().await?;
            from = to;
        }
    }
    Ok(())
}

/// Every series of one metric with its place. All contexts compete, because two sources can name the situation
/// of one moment differently.
struct Series {
    ids: Vec<i32>,
    ranks: Vec<i32>,
}

async fn series_of(
    db: &mut PgConnection,
    metric: &Metric,
    segment: Option<&str>,
) -> Result<Series, sqlx::Error> {
    let rows = sqlx::query!(
        "SELECT series.id, series.rank, streams.source_id
         FROM series JOIN streams ON streams.id = series.stream_id
         WHERE metric = $1 AND segment IS NOT DISTINCT FROM $2",
        metric.code,
        segment
    )
    .fetch_all(db)
    .await?;
    let (ids, ranks) = rows.into_iter().map(|row| (row.id, place(row.rank, row.source_id))).unzip();
    Ok(Series { ids, ranks })
}

async fn from_samples(
    db: &mut PgConnection,
    metric: &Metric,
    series: &Series,
    touched: Range,
) -> Result<(Range, Buckets), sqlx::Error> {
    let reach = sample_reach(metric);
    let affected = touched.widened(reach).to_buckets();
    let known = affected.widened(reach);
    let samples = sqlx::query_as!(
        Sample,
        r#"SELECT samples.series_id AS series, ranked.rank AS "rank!", samples.at, samples.value
           FROM UNNEST($1::int[], $2::int[]) AS ranked(id, rank)
           JOIN samples ON samples.series_id = ranked.id
           WHERE samples.at >= $3 AND samples.at < $4 ORDER BY samples.at"#,
        &series.ids,
        &series.ranks,
        known.from,
        known.to
    )
    .fetch_all(db)
    .await?;
    Ok((affected, bucket_samples(&samples_that_count(metric, &samples))))
}

async fn from_intervals(
    db: &mut PgConnection,
    metric: &Metric,
    series: &Series,
    touched: Range,
) -> Result<(Range, Buckets), sqlx::Error> {
    // Whether an interval counts depends on those that overlap it. So the change reaches as far as the
    // intervals it overlaps, and judging those takes the ones that overlap them.
    let affected = extent(db, series, touched).await?.to_buckets();
    let known = extent(db, series, affected).await?;
    let intervals = overlapping(db, series, known).await?;
    Ok((affected, bucket_intervals(metric, &intervals_that_count(metric, intervals))))
}

/// The range together with every interval that overlaps it.
async fn extent(db: &mut PgConnection, series: &Series, range: Range) -> Result<Range, sqlx::Error> {
    let row = sqlx::query!(
        "SELECT min(start_at) AS first, max(end_at) AS last FROM intervals
         WHERE series_id = ANY($1) AND start_at >= $2 AND start_at < $4 AND end_at > $3",
        &series.ids,
        range.from - LONGEST_INTERVAL,
        range.from,
        range.to
    )
    .fetch_one(db)
    .await?;
    Ok(Range {
        from: row.first.map_or(range.from, |first| first.min(range.from)),
        to: row.last.map_or(range.to, |last| last.max(range.to)),
    })
}

async fn overlapping(
    db: &mut PgConnection,
    series: &Series,
    range: Range,
) -> Result<Vec<Interval>, sqlx::Error> {
    sqlx::query_as!(
        Interval,
        r#"SELECT intervals.series_id AS series, ranked.rank AS "rank!", intervals.start_at AS start,
                  intervals.end_at AS "end", intervals.value
           FROM UNNEST($1::int[], $2::int[]) AS ranked(id, rank)
           JOIN intervals ON intervals.series_id = ranked.id
           WHERE intervals.start_at >= $3 AND intervals.start_at < $5 AND intervals.end_at > $4"#,
        &series.ids,
        &series.ranks,
        range.from - LONGEST_INTERVAL,
        range.from,
        range.to
    )
    .fetch_all(db)
    .await
}

/// Writes the buckets of a range that differ from the stored ones.
async fn replace(
    db: &mut PgConnection,
    series: &[i32],
    range: Range,
    mut wanted: Buckets,
) -> Result<(), sqlx::Error> {
    wanted.retain(|(_, at), _| range.contains(*at));
    let stored = sqlx::query!(
        "SELECT * FROM buckets WHERE series_id = ANY($1) AND at >= $2 AND at < $3",
        series,
        range.from,
        range.to
    )
    .fetch_all(&mut *db)
    .await?;
    let mut gone = BTreeSet::new();
    for row in stored {
        let position = (row.series_id, row.at);
        match wanted.get(&position) {
            Some(b) if (b.count, b.sum, b.min, b.max) == (row.count, row.sum, row.min, row.max) => {
                wanted.remove(&position);
            }
            Some(_) => {}
            None => {
                gone.insert(position);
            }
        }
    }
    if !gone.is_empty() {
        let (series, at): (Vec<i32>, Vec<Timestamp>) = gone.into_iter().unzip();
        sqlx::query!(
            "DELETE FROM buckets USING UNNEST($1::int[], $2::timestamptz[]) AS old(series_id, at)
             WHERE buckets.series_id = old.series_id AND buckets.at = old.at",
            &series,
            &at
        )
        .execute(&mut *db)
        .await?;
    }
    if !wanted.is_empty() {
        let (series, at): (Vec<i32>, Vec<Timestamp>) = wanted.keys().copied().unzip();
        sqlx::query!(
            "INSERT INTO buckets (series_id, at, count, sum, min, max)
             SELECT * FROM UNNEST($1::int[], $2::timestamptz[], $3::int[], $4::float8[], $5::float8[], $6::float8[])
             ON CONFLICT (series_id, at) DO UPDATE
             SET count = EXCLUDED.count, sum = EXCLUDED.sum, min = EXCLUDED.min, max = EXCLUDED.max",
            &series,
            &at,
            &wanted.values().map(|bucket| bucket.count).collect::<Vec<_>>(),
            &wanted.values().map(|bucket| bucket.sum).collect::<Vec<_>>(),
            &wanted.values().map(|bucket| bucket.min).collect::<Vec<_>>(),
            &wanted.values().map(|bucket| bucket.max).collect::<Vec<_>>()
        )
        .execute(db)
        .await?;
    }
    Ok(())
}
