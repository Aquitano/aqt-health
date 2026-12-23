use aqt_core::metrics::{PROVIDER_RANKS, SCALAR_METRICS};
use sqlx::PgPool;

use crate::begin_repeatable;
use crate::projections::refresh_all_canonical;

/// Copies the metric registry and provider ranks into the tables that the canonical views read. A changed
/// rank or family changes which samples are canonical, so their flags are recomputed.
pub async fn sync(pool: &PgPool) -> Result<(), sqlx::Error> {
    let metric_types: Vec<&str> = SCALAR_METRICS.iter().map(|metric| metric.metric_type).collect();
    let families: Vec<&str> = SCALAR_METRICS.iter().map(|metric| metric.family.into_str()).collect();
    let units: Vec<&str> = SCALAR_METRICS.iter().map(|metric| metric.unit).collect();
    // Runs on every start, which would otherwise wait for the disk although nothing changed.
    let mut tx = begin_repeatable(pool).await?;
    // A metric that is new has no samples yet, so only a changed family matters.
    let family_changed = sqlx::query_scalar!(
        r#"SELECT EXISTS (
               SELECT 1 FROM UNNEST($1::text[], $2::text[]) AS metric(metric_type, family)
               JOIN metric_catalog stored USING (metric_type) WHERE stored.family <> metric.family
           ) AS "changed!""#,
        &metric_types as _,
        &families as _
    )
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query!(
        "INSERT INTO metric_catalog AS stored (metric_type, family, unit)
         SELECT * FROM UNNEST($1::text[], $2::text[], $3::text[])
         ON CONFLICT (metric_type) DO UPDATE SET family = EXCLUDED.family, unit = EXCLUDED.unit
         WHERE (stored.family, stored.unit) IS DISTINCT FROM (EXCLUDED.family, EXCLUDED.unit)",
        &metric_types as _,
        &families as _,
        &units as _
    )
    .execute(&mut *tx)
    .await?;

    let (mut families, mut providers, mut ranks) = (Vec::new(), Vec::new(), Vec::new());
    for (family, ranked) in PROVIDER_RANKS {
        for (rank, provider) in (0i32..).zip(ranked) {
            families.push(family.into_str());
            providers.push(*provider);
            ranks.push(rank);
        }
    }
    let ranks_changed = sqlx::query!(
        "INSERT INTO provider_ranks AS stored (family, provider_code, rank)
         SELECT * FROM UNNEST($1::text[], $2::text[], $3::int[])
         ON CONFLICT (family, provider_code) DO UPDATE SET rank = EXCLUDED.rank WHERE stored.rank <> EXCLUDED.rank",
        &families as _,
        &providers as _,
        &ranks
    )
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0;

    if family_changed || ranks_changed {
        refresh_all_canonical(&mut tx).await?;
    }
    tx.commit().await
}
