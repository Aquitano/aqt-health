//! Health records as clients send them. The same JSON is stored in the event log, so a field may be
//! added here but never renamed. Times stay text because an invalid one is reported as an issue of its
//! record instead of failing the whole request.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use serde_with::skip_serializing_none;
use utoipa::ToSchema;

use super::RecordType;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
#[schema(as = IngestionRecord)]
pub enum Record {
    Workout(Workout),
    WorkoutDeletion(Deletion),
    StepIntervalDeletion(Deletion),
    SleepSessionDeletion(Deletion),
    BloodPressureDeletion(Deletion),
    DataPointDeletion(DataPointDeletion),
    ScalarDeletion(ScalarDeletion),
    DataPoint(DataPoint),
    StepInterval(StepInterval),
    SleepSession(SleepSession),
    ActivitySummary(Box<ActivitySummary>),
    DailyMetric(DailyMetric),
    SleepSummary(Box<SleepSummary>),
    BloodPressure(BloodPressure),
    Scalar(ScalarSample),
}

impl Record {
    pub fn provider_record_id(&self) -> Option<&str> {
        match self {
            Self::Workout(record) => Some(&record.provider_record_id),
            Self::WorkoutDeletion(record)
            | Self::StepIntervalDeletion(record)
            | Self::SleepSessionDeletion(record)
            | Self::BloodPressureDeletion(record) => Some(&record.provider_record_id),
            Self::DataPointDeletion(record) => Some(&record.provider_record_id),
            Self::ScalarDeletion(record) => Some(&record.provider_record_id),
            Self::DataPoint(record) => Some(&record.provider_record_id),
            Self::StepInterval(record) => record.provider_record_id.as_deref(),
            Self::SleepSession(record) => record.provider_record_id.as_deref(),
            Self::ActivitySummary(record) => record.provider_record_id.as_deref(),
            Self::DailyMetric(record) => record.provider_record_id.as_deref(),
            Self::SleepSummary(record) => record.provider_record_id.as_deref(),
            Self::BloodPressure(record) => record.provider_record_id.as_deref(),
            Self::Scalar(record) => record.provider_record_id.as_deref(),
        }
    }

    /// The stored record type. A deletion carries the type of the record it deletes.
    pub fn record_type(&self) -> RecordType {
        match self {
            Self::Workout(_) | Self::WorkoutDeletion(_) => RecordType::Workout,
            Self::DataPoint(_) | Self::DataPointDeletion(_) => RecordType::DataPoint,
            Self::StepInterval(_) | Self::StepIntervalDeletion(_) => RecordType::StepInterval,
            Self::SleepSession(_) | Self::SleepSessionDeletion(_) => RecordType::SleepSession,
            Self::BloodPressure(_) | Self::BloodPressureDeletion(_) => RecordType::BloodPressure,
            Self::Scalar(_) | Self::ScalarDeletion(_) => RecordType::Scalar,
            Self::ActivitySummary(_) => RecordType::ActivitySummary,
            Self::DailyMetric(_) => RecordType::DailyMetric,
            Self::SleepSummary(_) => RecordType::SleepSummary,
        }
    }
}

#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Workout {
    pub provider_record_id: String,
    #[schema(format = DateTime)]
    pub start_at: String,
    #[schema(format = DateTime)]
    pub end_at: String,
    pub title: String,
    pub activity_type: Option<String>,
    pub notes: Option<String>,
    pub routine_id: Option<String>,
    #[serde(default)]
    pub exercises: Vec<WorkoutExercise>,
    pub details: Option<Map<String, Value>>,
}

#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkoutExercise {
    pub title: String,
    pub exercise_template_id: Option<String>,
    pub superset_id: Option<i32>,
    pub notes: Option<String>,
    #[serde(default)]
    pub sets: Vec<WorkoutSet>,
}

#[skip_serializing_none]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkoutSet {
    #[serde(rename = "type")]
    pub kind: String,
    #[schema(minimum = -1_000_000, maximum = 1_000_000)]
    pub weight_kg: Option<f64>,
    pub reps: Option<i32>,
    pub distance_meters: Option<f64>,
    pub duration_seconds: Option<f64>,
    pub rpe: Option<f64>,
    pub custom_metric: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schema(as = RecordDeletion)]
pub struct Deletion {
    pub provider_record_id: String,
    #[schema(format = DateTime)]
    pub deleted_at: String,
}

/// Data points are matched on their ID and `dataType`, so a deletion names both.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DataPointDeletion {
    pub provider_record_id: String,
    pub data_type: String,
    #[schema(format = DateTime)]
    pub deleted_at: String,
}

/// Scalars are matched on their ID, `metricType`, `context` and `segment`, so a deletion names them as
/// the sample did.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScalarDeletion {
    pub provider_record_id: String,
    pub metric_type: String,
    pub context: Option<String>,
    pub segment: Option<String>,
    #[schema(format = DateTime)]
    pub deleted_at: String,
}

#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DataPoint {
    pub provider_record_id: String,
    pub data_type: String,
    #[schema(format = DateTime)]
    pub start_at: String,
    #[schema(format = DateTime)]
    pub end_at: Option<String>,
    pub data: Map<String, Value>,
}

#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StepInterval {
    pub provider_record_id: Option<String>,
    #[schema(format = DateTime)]
    pub start_at: String,
    #[schema(format = DateTime)]
    pub end_at: String,
    pub steps: i32,
}

#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SleepSession {
    pub provider_record_id: Option<String>,
    #[schema(format = DateTime)]
    pub start_at: String,
    #[schema(format = DateTime)]
    pub end_at: String,
    #[serde(default)]
    pub stages: Vec<SleepStage>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SleepStage {
    pub stage: String,
    #[schema(format = DateTime)]
    pub start_at: String,
    #[schema(format = DateTime)]
    pub end_at: String,
}

#[skip_serializing_none]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActivitySummary {
    pub provider_record_id: Option<String>,
    #[schema(format = Date)]
    pub date: String,
    pub distance_meters: Option<f64>,
    pub active_energy_kcal: Option<f64>,
    pub total_energy_kcal: Option<f64>,
    pub elevation_meters: Option<f64>,
    pub soft_minutes: Option<i32>,
    pub moderate_minutes: Option<i32>,
    pub intense_minutes: Option<i32>,
    pub active_minutes: Option<i32>,
    pub average_heart_rate_bpm: Option<i32>,
    pub min_heart_rate_bpm: Option<i32>,
    pub max_heart_rate_bpm: Option<i32>,
}

impl ActivitySummary {
    pub fn has_any_metric(&self) -> bool {
        let identity = Self {
            provider_record_id: self.provider_record_id.clone(),
            date: self.date.clone(),
            ..Self::default()
        };
        *self != identity
    }
}

#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DailyMetric {
    pub provider_record_id: Option<String>,
    #[schema(format = Date)]
    pub date: String,
    pub metric_type: String,
    pub value: f64,
}

#[skip_serializing_none]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SleepSummary {
    pub provider_record_id: Option<String>,
    #[schema(format = DateTime)]
    pub start_at: String,
    #[schema(format = DateTime)]
    pub end_at: String,
    pub time_in_bed_seconds: Option<i64>,
    pub total_sleep_seconds: Option<i64>,
    pub light_sleep_seconds: Option<i64>,
    pub deep_sleep_seconds: Option<i64>,
    pub rem_sleep_seconds: Option<i64>,
    pub sleep_efficiency_percent: Option<f64>,
    pub sleep_latency_seconds: Option<i64>,
    pub wakeup_latency_seconds: Option<i64>,
    pub wakeup_duration_seconds: Option<i64>,
    pub wakeup_count: Option<i32>,
    pub waso_seconds: Option<i64>,
    pub sleep_score: Option<i32>,
    pub rem_episodes_count: Option<i32>,
    pub out_of_bed_count: Option<i32>,
    pub awake_duration_seconds: Option<i64>,
    pub overnight_hrv_rmssd: Option<f64>,
    pub respiratory_rhythm: Option<f64>,
    pub breathing_quality: Option<i32>,
    pub snoring_duration_seconds: Option<i64>,
    pub apnea_hypopnea_index: Option<f64>,
    pub movement_score: Option<f64>,
    pub snoring_episode_count: Option<i32>,
    pub hr_average_bpm: Option<i32>,
    pub hr_min_bpm: Option<i32>,
    pub hr_max_bpm: Option<i32>,
    pub rr_average: Option<f64>,
    pub rr_min: Option<f64>,
    pub rr_max: Option<f64>,
}

impl SleepSummary {
    pub fn has_any_metric(&self) -> bool {
        let identity = Self {
            provider_record_id: self.provider_record_id.clone(),
            start_at: self.start_at.clone(),
            end_at: self.end_at.clone(),
            ..Self::default()
        };
        *self != identity
    }
}

#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BloodPressure {
    pub provider_record_id: Option<String>,
    #[schema(format = DateTime)]
    pub measured_at: String,
    pub systolic_mmhg: i32,
    pub diastolic_mmhg: i32,
    pub heart_rate_bpm: Option<i32>,
}

/// Any point-in-time metric. `unit` may be omitted; when present it must be the metric's unit.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScalarSample {
    pub provider_record_id: Option<String>,
    #[schema(format = DateTime)]
    pub measured_at: String,
    pub metric_type: String,
    pub value: f64,
    pub unit: Option<String>,
    pub context: Option<String>,
    pub segment: Option<String>,
}
