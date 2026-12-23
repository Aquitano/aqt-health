//! Providers send a record again when it changed. Its latest version in the event log replaces the
//! projected one, no matter in which order a replay writes them.

use std::collections::{BTreeSet, HashMap, HashSet};

use aqt_core::provider::GOOGLE_HEALTH;
use aqt_core::record::{RecordData, RecordType, SeriesSample};
use aqt_core::steps::affected_dates;
use aqt_core::time::Timestamp;
use chrono::NaiveDate;
use sqlx::{AssertSqlSafe, FromRow, PgConnection};

use super::steps::GoogleStep;
use super::{Projectable, Row, ScalarTouch, Source, scalars};
use crate::identity::{same_record, scalar_context, version};

#[derive(Default)]
pub(super) struct Corrections<'a> {
    /// Records with a provider ID that still have to be projected.
    pub eligible: HashSet<i32>,
    /// Days that lost a step sample.
    pub step_dates: BTreeSet<NaiveDate>,
    pub touched: Vec<ScalarTouch>,
    pub google_steps: HashMap<i32, GoogleStep>,
    kept_series: Vec<(i32, &'a [SeriesSample])>,
}

impl Corrections<'_> {
    /// Samples of series whose projected parent stays. Inserting them again adds only missing ones.
    pub fn missing_series(&self) -> Vec<Row<'_, aqt_core::record::ScalarSample>> {
        self.kept_series
            .iter()
            .flat_map(|(ingestion_record_id, series)| {
                series.iter().map(|reading| Row {
                    ingestion_record_id: *ingestion_record_id,
                    provider_record_id: Some(reading.provider_record_id.as_str()),
                    data: &reading.sample,
                })
            })
            .collect()
    }
}

/// Removes projected versions that `records` replace, and decides which records are current.
pub(super) async fn apply<'a>(
    db: &mut PgConnection,
    source: Source<'_>,
    records: &'a [Projectable],
) -> Result<Corrections<'a>, sqlx::Error> {
    let identified: Vec<&Projectable> =
        records.iter().filter(|record| record.record.provider_record_id.is_some()).collect();
    let mut corrections = Corrections::default();
    if identified.is_empty() {
        return Ok(corrections);
    }
    let grouped = corrections.select_current(db, source, &identified).await?;
    corrections.retire_missing_readings(db, source.instance_id, &grouped).await?;

    let mut by_type: HashMap<RecordType, Vec<i32>> = HashMap::new();
    let mut series: HashMap<i32, &'a [SeriesSample]> = HashMap::new();
    for Projectable { ingestion_record_id, record } in identified {
        if !corrections.eligible.contains(ingestion_record_id) {
            continue;
        }
        by_type.entry(record.record_type()).or_default().push(*ingestion_record_id);
        if let RecordData::DataPoint(detail) = &record.data
            && !detail.series.is_empty()
        {
            series.insert(*ingestion_record_id, &detail.series);
        }
    }
    for (record_type, ids) in by_type {
        corrections.replace_projected(db, source, record_type, &ids, &series).await?;
    }
    Ok(corrections)
}

#[derive(FromRow)]
struct IncomingVersion {
    id: i32,
    grouped: bool,
    superseded: bool,
    step_accepted: Option<bool>,
    previous_step_accepted: Option<bool>,
    step_priority: i32,
}

#[derive(FromRow)]
struct ProjectedVersion {
    /// Primary key of the projection row.
    id: i64,
    incoming_id: i32,
    /// The record the row was built from.
    owner: Option<i32>,
    keep: bool,
    start_at: Timestamp,
    end_at: Option<Timestamp>,
}

impl<'a> Corrections<'a> {
    /// Marks records without a newer version in the log as eligible. Returns the ones in a snapshot group.
    async fn select_current(
        &mut self,
        db: &mut PgConnection,
        source: Source<'_>,
        identified: &[&Projectable],
    ) -> Result<Vec<i32>, sqlx::Error> {
        let is_google = source.provider.as_str() == GOOGLE_HEALTH;
        let is_step: HashMap<i32, bool> = identified
            .iter()
            .map(|record| {
                (record.ingestion_record_id, matches!(record.record.data, RecordData::StepInterval(_)))
            })
            .collect();
        let has_google_steps = is_google && is_step.values().any(|is_step| *is_step);
        // Google Health sends no order for steps, so the previous version tells whether the sample was
        // already accepted, and an unchanged one keeps its place in the order of changes.
        let previous_step = if has_google_steps {
            "LEFT JOIN LATERAL (
                SELECT older.google_step_projection_accepted AS accepted,
                       older.google_step_allocation_priority_record_id AS priority,
                       older.normalized_record_json = incoming.normalized_record_json AS unchanged
                FROM ingestion_records older
                JOIN ingestion_batches batch ON batch.id = older.batch_id
                WHERE older.provider_record_id = incoming.provider_record_id
                  AND older.record_type = 'step_interval'
                  AND older.id < incoming.id
                  AND batch.source_instance_id = $2
                  AND batch.status = 'processed'
                ORDER BY older.id DESC LIMIT 1
            ) previous_step ON TRUE"
        } else {
            "LEFT JOIN (SELECT NULL::boolean AS accepted, NULL::integer AS priority, FALSE AS unchanged) previous_step ON TRUE"
        };
        let sql = format!(
            "SELECT incoming.id,
                    incoming.snapshot_group IS NOT NULL AS grouped,
                    incoming.google_step_projection_accepted AS step_accepted,
                    previous_step.accepted AS previous_step_accepted,
                    COALESCE(incoming.google_step_allocation_priority_record_id,
                        CASE WHEN previous_step.accepted AND previous_step.unchanged THEN previous_step.priority END,
                        incoming.id) AS step_priority,
                    EXISTS (
                        SELECT 1 FROM ingestion_records newer
                        JOIN ingestion_batches batch ON batch.id = newer.batch_id
                        WHERE newer.provider_record_id = incoming.provider_record_id
                          AND newer.record_type = incoming.record_type
                          AND {newer} > {incoming}
                          AND batch.source_instance_id = $2
                          AND batch.status = 'processed'
                          AND {same_record}
                    ) AS superseded
             FROM ingestion_records incoming
             {previous_step}
             WHERE incoming.id = ANY($1)",
            newer = version("newer", source.provider),
            incoming = version("incoming", source.provider),
            same_record = same_record("newer", "incoming"),
        );
        let ids: Vec<i32> = identified.iter().map(|record| record.ingestion_record_id).collect();
        let versions: Vec<IncomingVersion> =
            sqlx::query_as(AssertSqlSafe(sql)).bind(ids).bind(source.instance_id).fetch_all(db).await?;

        let mut grouped = Vec::new();
        for version in versions {
            // A later partial refresh can supersede one value without replacing its whole group.
            if version.grouped {
                grouped.push(version.id);
            }
            let refused = is_google && is_step[&version.id] && version.step_accepted == Some(false);
            if version.superseded || refused {
                continue;
            }
            if is_google && is_step[&version.id] {
                let accepted =
                    version.step_accepted == Some(true) || version.previous_step_accepted == Some(true);
                self.google_steps
                    .insert(version.id, GoogleStep { priority: version.step_priority, accepted });
            }
            self.eligible.insert(version.id);
        }
        Ok(grouped)
    }

    /// Readings without a name can split or merge after a correction. Only the latest complete fetch of a
    /// group defines which IDs and contexts exist, so the projections of all others go.
    async fn retire_missing_readings(
        &mut self,
        db: &mut PgConnection,
        source_instance_id: i32,
        grouped: &[i32],
    ) -> Result<(), sqlx::Error> {
        if grouped.is_empty() {
            return Ok(());
        }
        let sql = format!(
            "WITH touched AS (
                SELECT DISTINCT snapshot_group, record_type FROM ingestion_records WHERE id = ANY($1)
             ), versions AS (
                SELECT r.id, r.batch_id, r.provider_record_id,
                       CASE WHEN r.record_type = 'scalar' THEN {context} END AS context,
                       max(r.id) FILTER (WHERE r.snapshot_group_complete) OVER (
                           PARTITION BY r.snapshot_group, r.record_type
                       ) AS latest_complete_id
                FROM touched JOIN ingestion_records r USING (snapshot_group, record_type)
                JOIN ingestion_batches b ON b.id = r.batch_id
                WHERE b.source_instance_id = $2 AND b.status IN ('processed', 'received')
             ), membership AS (
                SELECT v.id, bool_or(v.batch_id = latest.batch_id OR v.id > v.latest_complete_id) OVER (
                    PARTITION BY v.latest_complete_id, v.provider_record_id, v.context
                ) AS present
                FROM versions v
                JOIN ingestion_records latest ON latest.id = v.latest_complete_id
             )
             SELECT id FROM membership WHERE NOT present",
            context = scalar_context("r"),
        );
        let missing: Vec<i32> = sqlx::query_scalar(AssertSqlSafe(sql))
            .bind(grouped)
            .bind(source_instance_id)
            .fetch_all(&mut *db)
            .await?;
        if missing.is_empty() {
            return Ok(());
        }
        for id in &missing {
            self.eligible.remove(id);
            self.google_steps.remove(id);
        }
        sqlx::query!("DELETE FROM record_details WHERE ingestion_record_id = ANY($1)", &missing)
            .execute(&mut *db)
            .await?;
        self.touched.extend(scalars::delete_by_record(db, &missing).await?);
        Ok(())
    }

    /// Compares records of one type with their projected versions. Rows that are as new or have the same
    /// content stay; the others are deleted, so that the normal insert writes the replacement.
    async fn replace_projected(
        &mut self,
        db: &mut PgConnection,
        source: Source<'_>,
        record_type: RecordType,
        ids: &[i32],
        series: &HashMap<i32, &'a [SeriesSample]>,
    ) -> Result<(), sqlx::Error> {
        let projection = Projection::of(record_type);
        // `OFFSET 0` keeps the other conditions out of the lookup by provider ID. The planner would match them
        // to an index that fits worse while the table is new and has no statistics.
        let sql = format!(
            "SELECT projection.id::bigint AS id, incoming.id AS incoming_id, projection.ingestion_record_id AS owner,
                    COALESCE(
                        {previous} >= {incoming}
                        OR ({unchanged} AND previous.snapshot_group IS NOT DISTINCT FROM incoming.snapshot_group),
                        FALSE) AS keep,
                    {start_at} AS start_at, {end_at} AS end_at
             FROM ingestion_records incoming
             CROSS JOIN LATERAL (
                 SELECT * FROM {table} stored
                 WHERE stored.source_instance_id = $2 AND stored.provider_record_id = incoming.provider_record_id
                 OFFSET 0
             ) projection
             LEFT JOIN ingestion_records previous ON previous.id = projection.ingestion_record_id
             WHERE incoming.id = ANY($1) {identity}",
            previous = version("previous", source.provider),
            incoming = version("incoming", source.provider),
            unchanged = projection.unchanged,
            start_at = projection.start_at,
            end_at = projection.end_at,
            table = projection.table,
            identity = projection.identity,
        );
        let versions: Vec<ProjectedVersion> =
            sqlx::query_as(AssertSqlSafe(sql)).bind(ids).bind(source.instance_id).fetch_all(&mut *db).await?;

        let mut outdated = Vec::new();
        for version in versions {
            if let Some(step) = self.google_steps.get_mut(&version.incoming_id) {
                step.accepted = true;
            }
            if version.keep {
                self.eligible.remove(&version.incoming_id);
                let owner = version.owner.filter(|owner| *owner <= version.incoming_id);
                if let (Some(owner), Some(series)) = (owner, series.get(&version.incoming_id)) {
                    self.kept_series.push((owner, series));
                }
                continue;
            }
            outdated.push(version.id);
            if record_type == RecordType::StepInterval {
                self.step_dates.extend(affected_dates(version.start_at, version.end_at));
            }
        }
        if outdated.is_empty() {
            return Ok(());
        }
        match record_type {
            RecordType::Scalar => self.touched.extend(scalars::delete(db, &outdated).await?),
            RecordType::DataPoint => {
                self.touched.extend(scalars::delete_series(db, &outdated).await?);
                projection.delete(db, &outdated).await?;
            }
            _ => projection.delete(db, &outdated).await?,
        }
        Ok(())
    }
}

/// How records of one type map to their table.
struct Projection {
    table: &'static str,
    start_at: &'static str,
    end_at: &'static str,
    /// Extra join conditions for types whose provider ID alone does not name one row.
    identity: String,
    unchanged: &'static str,
}

impl Projection {
    fn of(record_type: RecordType) -> Self {
        const SAME_JSON: &str = "previous.normalized_record_json = incoming.normalized_record_json";
        // Older scalar records spell out the unit or the default context.
        const SAME_SCALAR: &str = "previous.normalized_record_json - 'unit' - 'context' - 'segment' = \
                                   incoming.normalized_record_json - 'unit' - 'context' - 'segment'";
        const METRIC: &str = "AND projection.metric_type = incoming.normalized_record_json->>'metricType'";
        const NO_END: &str = "NULL::timestamptz";
        let spanning = |table| Self {
            table,
            start_at: "projection.start_at",
            end_at: "projection.end_at",
            identity: String::new(),
            unchanged: SAME_JSON,
        };
        let dated = |table| Self {
            start_at: "projection.date::timestamp AT TIME ZONE 'UTC'",
            end_at: NO_END,
            ..spanning(table)
        };
        let measured = |table| Self { start_at: "projection.measured_at", end_at: NO_END, ..spanning(table) };
        match record_type {
            RecordType::StepInterval => spanning("step_samples"),
            RecordType::SleepSession => spanning("sleep_sessions"),
            RecordType::SleepSummary => spanning("sleep_summaries"),
            RecordType::ActivitySummary => dated("activity_summaries"),
            RecordType::DailyMetric => Self { identity: METRIC.to_owned(), ..dated("daily_metric_values") },
            RecordType::BloodPressure => measured("blood_pressure_measurements"),
            RecordType::Scalar => Self {
                identity: format!(
                    "{METRIC} AND COALESCE(projection.context, '') = {}
                     AND COALESCE(projection.segment, '') = COALESCE(incoming.normalized_record_json->>'segment', '')",
                    scalar_context("incoming")
                ),
                unchanged: SAME_SCALAR,
                ..measured("scalar_samples")
            },
            RecordType::Workout => Self {
                identity: "AND projection.record_type = 'workout'".to_owned(),
                ..spanning("record_details")
            },
            RecordType::DataPoint => Self {
                identity: "AND projection.record_type = 'data_point' \
                           AND projection.data_type = incoming.normalized_record_json->>'dataType'"
                    .to_owned(),
                ..spanning("record_details")
            },
        }
    }

    /// Sleep stages and canonical step rows go with their parent.
    async fn delete(&self, db: &mut PgConnection, ids: &[i64]) -> Result<(), sqlx::Error> {
        sqlx::query(AssertSqlSafe(format!("DELETE FROM {} WHERE id = ANY($1)", self.table)))
            .bind(ids)
            .execute(db)
            .await?;
        Ok(())
    }
}
