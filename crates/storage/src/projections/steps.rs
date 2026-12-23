use std::collections::{BTreeMap, HashMap, HashSet};

use aqt_core::record::StepInterval;
use aqt_core::time::Timestamp;
use sqlx::PgConnection;

use super::Row;

/// What is known about a step sample from Google Health.
#[derive(Debug, Clone, Copy)]
pub(super) struct GoogleStep {
    /// The record whose arrival gives the sample its place in the order of changes.
    pub priority: i32,
    /// Accepted samples stay even where they overlap others. New ones only fill free time.
    pub accepted: bool,
}

/// Inserts samples and returns the ingestion record ids of the new ones.
pub(super) async fn insert(
    db: &mut PgConnection,
    source_instance_id: i32,
    rows: &[Row<'_, StepInterval>],
    now: Timestamp,
) -> Result<HashSet<i32>, sqlx::Error> {
    if rows.is_empty() {
        return Ok(HashSet::new());
    }
    let ingestion_record_ids: Vec<i32> = rows.iter().map(|row| row.ingestion_record_id).collect();
    let provider_record_ids: Vec<_> = rows.iter().map(|row| row.provider_record_id).collect();
    let start_at: Vec<_> = rows.iter().map(|row| row.data.start_at).collect();
    let end_at: Vec<_> = rows.iter().map(|row| row.data.end_at).collect();
    let steps: Vec<i32> = rows.iter().map(|row| row.data.steps).collect();
    let inserted = sqlx::query_scalar!(
        r#"INSERT INTO step_samples (
               source_instance_id, ingestion_record_id, provider_record_id, start_at, end_at, steps, created_at
           )
           SELECT $1, r.*, $7 FROM UNNEST($2::int[], $3::text[], $4::timestamptz[], $5::timestamptz[], $6::int[]) r
           ON CONFLICT DO NOTHING
           RETURNING ingestion_record_id AS "id!""#,
        source_instance_id,
        &ingestion_record_ids,
        &provider_record_ids as _,
        &start_at,
        &end_at,
        &steps,
        now
    )
    .fetch_all(db)
    .await?;
    Ok(inserted.into_iter().collect())
}

/// Google Health repeats the same walk under new IDs, so a sample that is not accepted yet is dropped when
/// it overlaps a stored one or an earlier one of this batch.
pub(super) async fn insert_google(
    db: &mut PgConnection,
    source_instance_id: i32,
    rows: &[Row<'_, StepInterval>],
    known: &mut HashMap<i32, GoogleStep>,
    now: Timestamp,
) -> Result<HashSet<i32>, sqlx::Error> {
    let is_accepted = |id| known.get(&id).is_some_and(|step| step.accepted);
    let undecided: Vec<_> = rows.iter().filter(|row| !is_accepted(row.ingestion_record_id)).collect();
    let taken = overlapping_stored(db, source_instance_id, &undecided).await?;

    let mut coverage = Coverage::default();
    let mut free = Vec::with_capacity(rows.len());
    for row in rows {
        let StepInterval { start_at, end_at, .. } = *row.data;
        let id = row.ingestion_record_id;
        if is_accepted(id) || (!taken.contains(&id) && !coverage.overlaps(start_at, end_at)) {
            coverage.add(start_at, end_at);
            free.push(Row { ..*row });
        }
    }
    let inserted = insert(db, source_instance_id, &free, now).await?;
    for id in &inserted {
        if let Some(step) = known.get_mut(id) {
            step.accepted = true;
        }
    }
    Ok(inserted)
}

async fn overlapping_stored(
    db: &mut PgConnection,
    source_instance_id: i32,
    rows: &[&Row<'_, StepInterval>],
) -> Result<HashSet<i32>, sqlx::Error> {
    if rows.is_empty() {
        return Ok(HashSet::new());
    }
    let ids: Vec<i32> = rows.iter().map(|row| row.ingestion_record_id).collect();
    let start_at: Vec<_> = rows.iter().map(|row| row.data.start_at).collect();
    let end_at: Vec<_> = rows.iter().map(|row| row.data.end_at).collect();
    let taken = sqlx::query_scalar!(
        r#"SELECT candidate.id AS "id!"
           FROM UNNEST($2::int[], $3::timestamptz[], $4::timestamptz[]) AS candidate(id, start_at, end_at)
           WHERE EXISTS (
               SELECT 1 FROM step_samples stored
               WHERE stored.source_instance_id = $1
                 AND stored.time_range && tstzrange(candidate.start_at, candidate.end_at, '[)')
           )"#,
        source_instance_id,
        &ids,
        &start_at,
        &end_at
    )
    .fetch_all(db)
    .await?;
    Ok(taken.into_iter().collect())
}

/// Remembers each decision on the record, so a replay reaches the same one.
pub(super) async fn record_decisions(
    db: &mut PgConnection,
    steps: &HashMap<i32, GoogleStep>,
) -> Result<(), sqlx::Error> {
    if steps.is_empty() {
        return Ok(());
    }
    let ids: Vec<i32> = steps.keys().copied().collect();
    let accepted: Vec<bool> = steps.values().map(|step| step.accepted).collect();
    let priorities: Vec<i32> = steps.values().map(|step| step.priority).collect();
    sqlx::query!(
        "UPDATE ingestion_records record
         SET google_step_projection_accepted = decision.accepted,
             google_step_allocation_priority_record_id = decision.priority
         FROM UNNEST($1::int[], $2::boolean[], $3::int[]) AS decision(id, accepted, priority)
         WHERE record.id = decision.id AND record.google_step_projection_accepted IS NULL",
        &ids,
        &accepted,
        &priorities
    )
    .execute(db)
    .await?;
    Ok(())
}

/// The union of time intervals, kept as disjoint pieces by start time.
#[derive(Default)]
struct Coverage(BTreeMap<Timestamp, Timestamp>);

impl Coverage {
    fn overlaps(&self, start: Timestamp, end: Timestamp) -> bool {
        // The pieces are disjoint, so the last one starting before `end` also ends last.
        self.0.range(..end).next_back().is_some_and(|(_, piece_end)| *piece_end > start)
    }

    fn add(&mut self, mut start: Timestamp, mut end: Timestamp) {
        while let Some((&piece_start, &piece_end)) = self.0.range(..=end).next_back()
            && piece_end >= start
        {
            self.0.remove(&piece_start);
            start = start.min(piece_start);
            end = end.max(piece_end);
        }
        self.0.insert(start, end);
    }
}

#[cfg(test)]
mod tests {
    use aqt_core::time::parse_instant;

    use super::*;

    #[test]
    fn coverage_merges_overlapping_pieces() {
        let at = |minute: u32| parse_instant(&format!("2026-01-01T00:{minute:02}:00Z")).expect("instant");
        let mut coverage = Coverage::default();
        coverage.add(at(0), at(5));
        coverage.add(at(10), at(20));
        coverage.add(at(12), at(14));
        assert!(!coverage.overlaps(at(5), at(10)));
        assert!(coverage.overlaps(at(15), at(16)));
        assert!(coverage.overlaps(at(4), at(6)));
        coverage.add(at(4), at(11));
        assert_eq!(coverage.0.len(), 1);
        assert!(coverage.overlaps(at(5), at(10)));
        assert!(!coverage.overlaps(at(20), at(30)));
    }
}
