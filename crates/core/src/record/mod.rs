//! Health records after validation, and the rules that turn wire records into them.

mod mapping;
pub mod wire;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use strum::{EnumString, IntoStaticStr, VariantArray};
use utoipa::ToSchema;

pub use self::mapping::{HEART_RATE_BPM, map_record};
use crate::metrics::ScalarMetric;
use crate::stored_as_text;
use crate::time::{Timestamp, utc_day, utc_day_start};

/// The largest weight of one workout set, in either direction. Assisted sets have negative weight.
pub const MAX_WORKOUT_WEIGHT_KG: f64 = 1_000_000.0;

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    ToSchema,
    EnumString,
    IntoStaticStr,
    VariantArray,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case", const_into_str)]
pub enum RecordType {
    StepInterval,
    SleepSession,
    ActivitySummary,
    SleepSummary,
    BloodPressure,
    Scalar,
    DailyMetric,
    Workout,
    DataPoint,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema, EnumString, IntoStaticStr,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case", const_into_str)]
pub enum SleepStageKind {
    Awake,
    Restless,
    Asleep,
    Light,
    Deep,
    Rem,
    Unknown,
}

stored_as_text!(RecordType, SleepStageKind);

/// A validated health record.
#[derive(Debug, Clone, PartialEq)]
pub struct HealthRecord {
    /// The provider's own ID. Corrections and deletions find the earlier version by it.
    pub provider_record_id: Option<String>,
    pub data: RecordData,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RecordData {
    StepInterval(StepInterval),
    SleepSession(SleepSession),
    SleepSummary(SleepSummary),
    ActivitySummary(ActivitySummary),
    DailyMetric(DailyValue),
    BloodPressure(BloodPressure),
    Scalar(ScalarSample),
    Workout(Detail),
    DataPoint(Detail),
    Deletion(Deletion),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StepInterval {
    pub start_at: Timestamp,
    pub end_at: Timestamp,
    pub steps: i32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SleepSession {
    pub start_at: Timestamp,
    pub end_at: Timestamp,
    pub stages: Vec<SleepStage>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SleepStage {
    pub stage: SleepStageKind,
    pub start_at: Timestamp,
    pub end_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SleepSummary {
    pub start_at: Timestamp,
    pub end_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ActivitySummary {
    pub date: NaiveDate,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DailyValue {
    pub date: NaiveDate,
    pub metric_type: &'static str,
    pub value: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BloodPressure {
    pub measured_at: Timestamp,
    pub systolic_mmhg: i32,
    pub diastolic_mmhg: i32,
    pub heart_rate_bpm: Option<i32>,
}

/// One point-in-time measurement destined for `scalar_samples`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScalarSample {
    pub measured_at: Timestamp,
    pub metric: &'static ScalarMetric,
    pub value: f64,
    pub context: Option<&'static str>,
    pub segment: Option<&'static str>,
}

/// Search fields of a workout or data point. Its complete contents stay in the event log.
#[derive(Debug, Clone, PartialEq)]
pub struct Detail {
    pub start_at: Timestamp,
    pub end_at: Option<Timestamp>,
    pub data_type: String,
    /// Samples found inside the record, such as the heart rate series of a Health Connect data point.
    pub series: Vec<SeriesSample>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SeriesSample {
    pub provider_record_id: String,
    pub sample: ScalarSample,
}

/// Has the type and ID of the record it deletes, so replay cannot restore an older version.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Deletion {
    pub record_type: RecordType,
    pub deleted_at: Timestamp,
}

impl HealthRecord {
    pub fn record_type(&self) -> RecordType {
        match &self.data {
            RecordData::StepInterval(_) => RecordType::StepInterval,
            RecordData::SleepSession(_) => RecordType::SleepSession,
            RecordData::SleepSummary(_) => RecordType::SleepSummary,
            RecordData::ActivitySummary(_) => RecordType::ActivitySummary,
            RecordData::DailyMetric(_) => RecordType::DailyMetric,
            RecordData::BloodPressure(_) => RecordType::BloodPressure,
            RecordData::Scalar(_) => RecordType::Scalar,
            RecordData::Workout(_) => RecordType::Workout,
            RecordData::DataPoint(_) => RecordType::DataPoint,
            RecordData::Deletion(deletion) => deletion.record_type,
        }
    }

    /// Date-only records start at midnight UTC, so date-ranged replay finds them.
    pub fn start_at(&self) -> Timestamp {
        match &self.data {
            RecordData::StepInterval(record) => record.start_at,
            RecordData::SleepSession(record) => record.start_at,
            RecordData::SleepSummary(record) => record.start_at,
            RecordData::ActivitySummary(record) => utc_day_start(record.date),
            RecordData::DailyMetric(record) => utc_day_start(record.date),
            RecordData::BloodPressure(record) => record.measured_at,
            RecordData::Scalar(record) => record.measured_at,
            RecordData::Workout(record) | RecordData::DataPoint(record) => record.start_at,
            RecordData::Deletion(record) => record.deleted_at,
        }
    }

    pub fn end_at(&self) -> Option<Timestamp> {
        match &self.data {
            RecordData::StepInterval(record) => Some(record.end_at),
            RecordData::SleepSession(record) => Some(record.end_at),
            RecordData::SleepSummary(record) => Some(record.end_at),
            RecordData::ActivitySummary(record) => Some(utc_day(record.date).1),
            RecordData::DailyMetric(record) => Some(utc_day(record.date).1),
            RecordData::Workout(record) | RecordData::DataPoint(record) => record.end_at,
            RecordData::BloodPressure(_) | RecordData::Scalar(_) | RecordData::Deletion(_) => None,
        }
    }
}
