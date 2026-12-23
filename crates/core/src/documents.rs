//! Records with structure. The same JSON is stored, returned by the API and accepted in pushes.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use serde_with::skip_serializing_none;
use strum::{EnumString, IntoStaticStr};
use utoipa::ToSchema;

use crate::time::Timestamp;

pub const WORKOUT: &str = "workout";
pub const SLEEP: &str = "sleep";

/// Something with structure that happened at a time.
#[derive(Debug, Clone, PartialEq)]
pub struct Document {
    /// The provider's own ID.
    pub key: Option<String>,
    pub start: Timestamp,
    pub end: Option<Timestamp>,
    pub content: Content,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Content {
    Workout(Box<Workout>),
    Sleep(Box<Sleep>),
    /// JSON of the provider that nothing here interprets, such as a meal or an ECG.
    Other {
        kind: String,
        data: Map<String, Value>,
    },
}

impl Content {
    pub fn kind(&self) -> &str {
        match self {
            Self::Workout(_) => WORKOUT,
            Self::Sleep(_) => SLEEP,
            Self::Other { kind, .. } => kind,
        }
    }

    pub fn to_json(&self) -> Value {
        match self {
            Self::Workout(workout) => serde_json::to_value(workout),
            Self::Sleep(sleep) => serde_json::to_value(sleep),
            Self::Other { data, .. } => return Value::Object(data.clone()),
        }
        .expect("a document always serializes")
    }
}

#[skip_serializing_none]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Workout {
    pub title: String,
    /// The provider's name for the kind of exercise, in lower case.
    pub activity: Option<String>,
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exercises: Vec<Exercise>,
    pub energy_kcal: Option<f64>,
    pub distance_meters: Option<f64>,
    pub elevation_gain_meters: Option<f64>,
    pub steps: Option<i64>,
    pub average_heart_rate_bpm: Option<i64>,
    /// Everything else the provider says about the workout.
    pub details: Option<Map<String, Value>>,
}

#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Exercise {
    pub title: String,
    pub template_id: Option<String>,
    pub superset_id: Option<i32>,
    pub notes: Option<String>,
    #[serde(default)]
    pub sets: Vec<Set>,
}

#[skip_serializing_none]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Set {
    /// Such as `normal`, `warmup`, `dropset` or `failure`.
    #[serde(rename = "type")]
    pub kind: String,
    /// Negative for the help of a machine or band.
    pub weight_kg: Option<f64>,
    pub reps: Option<i32>,
    pub distance_meters: Option<f64>,
    pub duration_seconds: Option<f64>,
    pub rpe: Option<f64>,
    pub custom_metric: Option<f64>,
}

/// A night or a nap. A provider can send the stages and the summary separately; reads join them.
#[skip_serializing_none]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Sleep {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stages: Vec<Stage>,
    pub summary: Option<SleepSummary>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Stage {
    pub stage: StageKind,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema, EnumString, IntoStaticStr,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum StageKind {
    Awake,
    Restless,
    /// Asleep, by a device that does not tell stages apart.
    Asleep,
    Light,
    Deep,
    Rem,
    Unknown,
}

impl StageKind {
    pub fn is_asleep(self) -> bool {
        matches!(self, Self::Asleep | Self::Light | Self::Deep | Self::Rem)
    }
}

/// What the provider computed for a night.
#[skip_serializing_none]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct SleepSummary {
    pub in_bed_seconds: Option<i64>,
    pub asleep_seconds: Option<i64>,
    pub light_seconds: Option<i64>,
    pub deep_seconds: Option<i64>,
    pub rem_seconds: Option<i64>,
    pub awake_seconds: Option<i64>,
    /// Awake after first falling asleep.
    pub awake_after_onset_seconds: Option<i64>,
    pub latency_seconds: Option<i64>,
    pub wakeup_latency_seconds: Option<i64>,
    pub awakenings: Option<i32>,
    pub out_of_bed_count: Option<i32>,
    pub rem_episodes: Option<i32>,
    pub efficiency_percent: Option<f64>,
    pub score: Option<i32>,
    pub hrv_rmssd_ms: Option<f64>,
    pub average_heart_rate_bpm: Option<i32>,
    pub min_heart_rate_bpm: Option<i32>,
    pub max_heart_rate_bpm: Option<i32>,
    pub average_respiratory_rate: Option<f64>,
    pub min_respiratory_rate: Option<f64>,
    pub max_respiratory_rate: Option<f64>,
    pub breathing_disturbances: Option<i32>,
    pub apnea_hypopnea_index: Option<f64>,
    pub snoring_seconds: Option<i64>,
    pub snoring_episodes: Option<i32>,
    pub movement_score: Option<f64>,
}

impl SleepSummary {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}
