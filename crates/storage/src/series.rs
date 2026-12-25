//! The metrics each stream has.

use aqt_core::facts::Quantity;
use aqt_core::metrics::Metric;
use sqlx::PgConnection;

/// Finds the series of a stream for each quantity, and creates those that are missing.
pub(crate) async fn resolve(
    db: &mut PgConnection,
    stream_id: i16,
    quantities: &[Quantity],
) -> Result<Vec<i32>, sqlx::Error> {
    let provider = sqlx::query_scalar!(
        "SELECT provider FROM sources JOIN streams ON streams.source_id = sources.id WHERE streams.id = $1",
        stream_id
    )
    .fetch_one(&mut *db)
    .await?;
    let mut known = known(&mut *db, stream_id).await?;
    let mut ids = Vec::with_capacity(quantities.len());
    for quantity in quantities {
        let Quantity { metric, context, segment } = *quantity;
        if let Some((_, id)) = known.iter().find(|(known, _)| known == quantity) {
            ids.push(*id);
            continue;
        }
        let id = sqlx::query_scalar!(
            "INSERT INTO series (stream_id, metric, context, segment, rank) VALUES ($1, $2, $3, $4, $5) RETURNING id",
            stream_id,
            metric.code,
            context,
            segment,
            metric.rank(context, &provider)
        )
        .fetch_one(&mut *db)
        .await?;
        known.push((*quantity, id));
        ids.push(id);
    }
    Ok(ids)
}

/// The series of a stream whose metric the catalog still has.
pub(crate) async fn known(
    db: &mut PgConnection,
    stream_id: i16,
) -> Result<Vec<(Quantity, i32)>, sqlx::Error> {
    let rows =
        sqlx::query!("SELECT id, metric, context, segment FROM series WHERE stream_id = $1", stream_id)
            .fetch_all(db)
            .await?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let quantity = Quantity::new(&row.metric, row.context.as_deref(), row.segment.as_deref()).ok()?;
            Some((quantity, row.id))
        })
        .collect())
}

/// Copies the ranks of the catalog. Returns whether any was different, and then every bucket is outdated.
pub async fn refresh_ranks(db: &mut PgConnection) -> Result<bool, sqlx::Error> {
    let stored = sqlx::query!(
        "SELECT series.id, series.metric, series.context, series.rank, sources.provider
         FROM series JOIN streams ON streams.id = series.stream_id JOIN sources ON sources.id = streams.source_id"
    )
    .fetch_all(&mut *db)
    .await?;
    let changed: Vec<(i32, i16)> = stored
        .iter()
        .filter_map(|row| {
            let rank = Metric::find(&row.metric)?.rank(row.context.as_deref(), &row.provider);
            (rank != row.rank).then_some((row.id, rank))
        })
        .collect();
    let (ids, ranks): (Vec<i32>, Vec<i16>) = changed.into_iter().unzip();
    sqlx::query!(
        "UPDATE series SET rank = new.rank FROM UNNEST($1::int[], $2::smallint[]) AS new(id, rank)
         WHERE series.id = new.id",
        &ids,
        &ranks
    )
    .execute(db)
    .await?;
    Ok(!ids.is_empty())
}
