//! A batch of records on its way into the event log.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::AddAssign;

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use utoipa::ToSchema;

use crate::provider::ProviderCode;
use crate::record::{HealthRecord, map_record, wire};
use crate::time::{Timestamp, parse_instant};
use crate::validation::{IssueCode, Issues, ValidationIssue};

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IngestionBatchRequest {
    pub provider: Option<String>,
    pub provider_instance_id: Option<String>,
    pub batch_external_id: Option<String>,
    #[schema(format = DateTime)]
    pub ingested_at: Option<String>,
    #[schema(value_type = Option<serde_json::Value>)]
    pub source_payload: Option<Box<RawValue>>,
    pub records: Option<Vec<wire::Record>>,
}

#[derive(Debug)]
pub struct IngestionBatch {
    pub provider: ProviderCode,
    pub provider_instance_id: String,
    pub batch_external_id: Option<String>,
    pub ingested_at: Timestamp,
    pub source_payload: Box<RawValue>,
    pub records: Vec<NewRecord>,
    pub rejected: Vec<RejectedRecord>,
}

/// A validated record and the JSON stored for it in the event log.
#[derive(Debug, Clone)]
pub struct NewRecord {
    pub record: HealthRecord,
    pub normalized_json: String,
}

/// A record left out of a batch because it failed validation.
#[serde_with::skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RejectedRecord {
    /// Position of the record in the request's records array.
    pub index: usize,
    pub provider_record_id: Option<String>,
    pub details: Vec<ValidationIssue>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidRecords {
    /// One invalid record fails the batch.
    Refuse,
    /// Invalid records are left out and reported. A client that cannot change its source data, such as
    /// a phone app reading Health Connect, uses this to move past a bad record.
    Skip,
}

impl IngestionBatchRequest {
    /// Validates the batch and every record in it. Issues with the batch itself always fail it.
    pub fn validate(self, invalid_records: InvalidRecords) -> Result<IngestionBatch, Vec<ValidationIssue>> {
        let mut issues = Issues::default();
        let provider = self.provider(&mut issues);
        let provider_instance_id =
            required_text(self.provider_instance_id.as_deref(), "providerInstanceId", &mut issues);
        let batch_external_id = self.batch_external_id(&mut issues);
        let ingested_at = self.ingested_at(&mut issues);
        if self.source_payload.is_none() {
            issues.push(ValidationIssue::required("sourcePayload"));
        }
        match &self.records {
            None => issues.push(ValidationIssue::required("records")),
            Some(records) if records.is_empty() => {
                issues.report("records", IssueCode::InvalidState, "must not be empty");
            }
            Some(_) => {}
        }

        let input = self.records.unwrap_or_default();
        let mut records = Vec::with_capacity(input.len());
        let mut rejected = Vec::new();
        for (index, record) in input.iter().enumerate() {
            match map_record(index, record) {
                Ok(mapped) => records.push(NewRecord::new(mapped, record)),
                Err(details) if invalid_records == InvalidRecords::Skip => {
                    let provider_record_id = record.provider_record_id().map(str::to_owned);
                    rejected.push(RejectedRecord { index, provider_record_id, details });
                }
                Err(record_issues) => issues.extend(record_issues),
            }
        }
        // A rejected record still claims its ID, so skipping it cannot hide a duplicate. Records that
        // failed the batch do not, because their issues are already reported.
        let ids = records.iter().filter_map(|new| new.record.provider_record_id.as_deref());
        report_duplicates(
            ids.chain(rejected.iter().filter_map(|r| r.provider_record_id.as_deref())),
            &mut issues,
        );

        match (provider, provider_instance_id, ingested_at, self.source_payload, issues.is_empty()) {
            (Some(provider), Some(provider_instance_id), Some(ingested_at), Some(source_payload), true) => {
                Ok(IngestionBatch {
                    provider,
                    provider_instance_id,
                    batch_external_id,
                    ingested_at,
                    source_payload,
                    records,
                    rejected,
                })
            }
            _ => Err(issues.into_vec()),
        }
    }

    fn provider(&self, issues: &mut Issues) -> Option<ProviderCode> {
        let provider = ProviderCode::new(&required_text(self.provider.as_deref(), "provider", issues)?);
        if !provider.is_well_formed() {
            let message = "must contain only lowercase letters, numbers, or underscores";
            issues.report("provider", IssueCode::InvalidFormat, message);
        }
        Some(provider)
    }

    fn batch_external_id(&self, issues: &mut Issues) -> Option<String> {
        let id = self.batch_external_id.as_deref()?.trim();
        if id.is_empty() {
            issues.report("batchExternalId", IssueCode::InvalidFormat, "must not be blank when present");
        }
        Some(id.to_owned())
    }

    fn ingested_at(&self, issues: &mut Issues) -> Option<Timestamp> {
        let Some(value) = self.ingested_at.as_deref() else {
            issues.push(ValidationIssue::required("ingestedAt"));
            return None;
        };
        let instant = parse_instant(value);
        if instant.is_none() {
            issues.report("ingestedAt", IssueCode::InvalidFormat, "must be an ISO-8601 instant");
        }
        instant
    }
}

impl IngestionBatch {
    pub fn records_received(&self) -> usize {
        self.records.len() + self.rejected.len()
    }
}

impl NewRecord {
    pub fn new(record: HealthRecord, source: &wire::Record) -> Self {
        let normalized_json = serde_json::to_string(source).expect("a wire record always serializes");
        Self { record, normalized_json }
    }

    /// Validates every record that a provider sent.
    pub fn validate_all(records: &[wire::Record]) -> Result<Vec<Self>, Vec<ValidationIssue>> {
        let mut issues = Issues::default();
        let mut valid = Vec::with_capacity(records.len());
        for (index, record) in records.iter().enumerate() {
            match map_record(index, record) {
                Ok(mapped) => valid.push(Self::new(mapped, record)),
                Err(record_issues) => issues.extend(record_issues),
            }
        }
        issues.finish(valid)
    }
}

fn required_text(value: Option<&str>, field: &'static str, issues: &mut Issues) -> Option<String> {
    let Some(value) = value else {
        issues.push(ValidationIssue::required(field));
        return None;
    };
    let value = value.trim();
    if value.is_empty() {
        issues.report(field, IssueCode::InvalidFormat, "must not be blank");
        return None;
    }
    Some(value.to_owned())
}

fn report_duplicates<'a>(ids: impl Iterator<Item = &'a str>, issues: &mut Issues) {
    let mut seen = HashSet::new();
    let mut reported = HashSet::new();
    for id in ids {
        if !seen.insert(id) && reported.insert(id) {
            let message = format!("providerRecordId '{id}' is duplicated in this batch");
            issues.report("records", IssueCode::InvalidState, message);
        }
    }
}

/// Identifies the content a batch was built from, so an unchanged window is not stored again.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub window_key: String,
    pub content_hash: String,
    /// The snapshot group of each record that belongs to one, by provider record ID.
    pub groups: HashMap<String, SnapshotGroup>,
    /// When the provider last changed each record, by provider record ID.
    pub changed_at: HashMap<String, Timestamp>,
}

/// Records fetched together. Only a complete group can retire IDs missing from a later fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotGroup {
    pub key: String,
    pub complete: bool,
}

/// Created rows by kind: a table name for structural records, the metric type for scalar samples.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(transparent)]
pub struct MetricCounts(BTreeMap<String, usize>);

/// Keys of [`MetricCounts`] for records that are not scalar samples.
pub mod metric_kind {
    pub const STEP_SAMPLES: &str = "step_samples";
    pub const SLEEP_SESSIONS: &str = "sleep_sessions";
    pub const SLEEP_STAGES: &str = "sleep_stages";
    pub const SLEEP_SUMMARIES: &str = "sleep_summaries";
    pub const ACTIVITY_SUMMARIES: &str = "activity_summaries";
    pub const BLOOD_PRESSURE_MEASUREMENTS: &str = "blood_pressure_measurements";
    pub const DAILY_METRIC_VALUES: &str = "daily_metric_values";
    pub const WORKOUTS: &str = "workouts";
    pub const DATA_POINTS: &str = "data_points";
}

impl MetricCounts {
    pub fn add(&mut self, kind: &str, count: usize) {
        match self.0.get_mut(kind) {
            Some(total) => *total += count,
            None => {
                self.0.insert(kind.to_owned(), count);
            }
        }
    }

    pub fn get(&self, kind: &str) -> usize {
        self.0.get(kind).copied().unwrap_or_default()
    }

    pub fn total(&self) -> usize {
        self.0.values().sum()
    }
}

impl AddAssign<&MetricCounts> for MetricCounts {
    fn add_assign(&mut self, other: &MetricCounts) {
        for (kind, count) in &other.0 {
            self.add(kind, *count);
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn request(records: &serde_json::Value) -> IngestionBatchRequest {
        let request = json!({
            "provider": "Google-Health", "providerInstanceId": " me ", "ingestedAt": "2026-01-01T00:00:00Z",
            "sourcePayload": {}, "records": records,
        });
        serde_json::from_str(&request.to_string()).expect("request")
    }

    fn steps(id: &str, steps: i32) -> serde_json::Value {
        json!({
            "type": "step_interval", "providerRecordId": id, "steps": steps,
            "startAt": "2026-01-01T00:00:00Z", "endAt": "2026-01-01T00:05:00Z",
        })
    }

    #[test]
    fn normalizes_the_batch_and_keeps_the_record_text() {
        let batch = request(&json!([steps("a", 5)])).validate(InvalidRecords::Refuse).expect("valid");
        assert_eq!(batch.provider.as_str(), "google_health");
        assert_eq!(batch.provider_instance_id, "me");
        assert_eq!(
            batch.records[0].normalized_json,
            r#"{"type":"step_interval","providerRecordId":"a","startAt":"2026-01-01T00:00:00Z","endAt":"2026-01-01T00:05:00Z","steps":5}"#
        );
    }

    #[test]
    fn skipping_reports_the_bad_record_and_still_finds_duplicates() {
        let batch =
            request(&json!([steps("a", 5), steps("b", 0)])).validate(InvalidRecords::Skip).expect("valid");
        assert_eq!((batch.records.len(), batch.rejected[0].index), (1, 1));
        assert_eq!(batch.rejected[0].details[0].provider_record_id.as_deref(), Some("b"));

        let issues = request(&json!([steps("a", 5), steps("a", 0), steps("a", 0)]))
            .validate(InvalidRecords::Skip)
            .expect_err("duplicate");
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].message, "providerRecordId 'a' is duplicated in this batch");
    }

    #[test]
    fn reports_missing_batch_fields_together() {
        let request: IngestionBatchRequest = serde_json::from_str("{}").expect("request");
        let fields: Vec<String> = request
            .validate(InvalidRecords::Refuse)
            .expect_err("invalid")
            .into_iter()
            .map(|issue| issue.field)
            .collect();
        assert_eq!(fields, ["provider", "providerInstanceId", "ingestedAt", "sourcePayload", "records"]);
    }
}
