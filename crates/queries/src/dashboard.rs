use aqt_core::metrics::scalar;
use aqt_core::number::round_half_up;
use aqt_core::steps::ALGORITHM_VERSION;
use aqt_core::time::Zone;
use chrono::NaiveDate;
use futures::try_join;
use serde::Serialize;
use sqlx::PgPool;
use utoipa::ToSchema;

use crate::criteria::{ListCriteria, LocalDateCriteria, SummaryCriteria};
use crate::page::Paging;
use crate::scalars::{self, ScalarSample};
use crate::sleep::{self, SleepSession};
use crate::source::{Source, SourceFilter, only_source};

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = DashboardSummaryResponse)]
pub struct Dashboard {
    pub from_date: NaiveDate,
    pub to_date: NaiveDate,
    pub steps: StepTotal,
    pub latest_weight: Option<ScalarSample>,
    pub latest_heart_rate: Option<ScalarSample>,
    /// The session that ended on the last date.
    pub last_sleep_session: Option<SleepSession>,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = DashboardStepsSummaryResponse)]
pub struct StepTotal {
    pub steps: i64,
    pub sample_count: i64,
    /// Present when one source counted all steps.
    pub source: Option<Source>,
}

/// The inclusive local dates of `zone` to summarize.
#[derive(Debug, Clone)]
pub struct DashboardCriteria {
    pub from_date: NaiveDate,
    pub to_date: NaiveDate,
    pub zone: Zone,
    pub source: SourceFilter,
    pub include_source: bool,
}

pub async fn dashboard(pool: &PgPool, criteria: &DashboardCriteria) -> Result<Dashboard, sqlx::Error> {
    let DashboardCriteria { from_date, to_date, zone, source, include_source } = criteria;
    let range = SummaryCriteria {
        from: Some(zone.day_start(*from_date)),
        to: Some(zone.day(*to_date).1),
        source: source.clone(),
        include_source: *include_source,
    };
    let last_night = LocalDateCriteria {
        zone: zone.clone(),
        list: ListCriteria {
            from: Some(*to_date),
            to: Some(*to_date),
            source: source.clone(),
            include_source: *include_source,
            paging: Paging::Latest,
        },
    };
    let (steps, latest_weight, latest_heart_rate, nights) = try_join!(
        step_total(pool, &range),
        scalars::latest(pool, scalars::registered(scalar::WEIGHT), &range),
        scalars::latest(pool, scalars::registered(scalar::HEART_RATE), &range),
        sleep::nights(pool, &last_night)
    )?;
    Ok(Dashboard {
        from_date: *from_date,
        to_date: *to_date,
        steps,
        latest_weight,
        latest_heart_rate,
        last_sleep_session: nights.items.into_iter().next().map(|night| night.session),
    })
}

async fn step_total(pool: &PgPool, criteria: &SummaryCriteria) -> Result<StepTotal, sqlx::Error> {
    let sources = sqlx::query!(
        r#"SELECT ROW(source.code, instance.provider_instance_id) AS "source!: Source",
                  total.steps AS "steps!", total.sample_count AS "sample_count!"
           FROM (
               SELECT source_instance_id, sum(value) AS steps, count(DISTINCT step_sample_id) AS sample_count
               FROM canonical_step_day_bucket_contributions
               WHERE algorithm_version = $1
                 AND bucket_start_at >= COALESCE($2::timestamptz, '-infinity')
                 AND bucket_start_at < COALESCE($3::timestamptz, 'infinity')
               GROUP BY source_instance_id
           ) total
           JOIN source_instances instance ON instance.id = total.source_instance_id
           JOIN sources source ON source.id = instance.source_id
           WHERE ($4::text IS NULL OR source.code = $4)
             AND ($5::text IS NULL OR instance.provider_instance_id = $5)
           ORDER BY instance.id"#,
        ALGORITHM_VERSION,
        criteria.from,
        criteria.to,
        criteria.source.provider(),
        criteria.source.account()
    )
    .fetch_all(pool)
    .await?;
    Ok(StepTotal {
        steps: round_half_up(sources.iter().map(|row| row.steps).sum()),
        sample_count: sources.iter().map(|row| row.sample_count).sum(),
        source: only_source(sources.into_iter().map(|row| row.source)).filter(|_| criteria.include_source),
    })
}
