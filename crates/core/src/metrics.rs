//! Every metric the system can store. Adding one is one entry here: validation, counting, the read
//! catalog and the `metric_catalog` rows all follow from it.

use std::collections::HashMap;
use std::sync::LazyLock;

use serde::Serialize;
use strum::{EnumString, IntoStaticStr};
use utoipa::ToSchema;

use crate::provider::{GOOGLE_HEALTH, HEALTH_CONNECT, WITHINGS};
use crate::stored_as_text;

/// Metrics that share one provider ranking.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, ToSchema, EnumString, IntoStaticStr,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case", const_into_str)]
pub enum MetricFamily {
    Steps,
    Activity,
    Sleep,
    SleepSummary,
    BodyMeasurement,
    HeartRate,
    RespiratoryRate,
    Hrv,
    Cardiovascular,
    DailyMetric,
}

stored_as_text!(MetricFamily);

/// Which provider wins where several measured the same thing. The first one wins. Startup copies this
/// into `provider_ranks`, which the canonical views read.
pub const PROVIDER_RANKS: &[(MetricFamily, [&str; 3])] = &[
    (MetricFamily::Steps, DEVICE_FIRST),
    (MetricFamily::Activity, DEVICE_FIRST),
    (MetricFamily::Sleep, WITHINGS_FIRST),
    (MetricFamily::SleepSummary, WITHINGS_FIRST),
    (MetricFamily::BodyMeasurement, WITHINGS_FIRST),
    (MetricFamily::HeartRate, DEVICE_FIRST),
    (MetricFamily::RespiratoryRate, WITHINGS_FIRST),
    (MetricFamily::Hrv, WITHINGS_FIRST),
    (MetricFamily::Cardiovascular, WITHINGS_FIRST),
    (MetricFamily::DailyMetric, [GOOGLE_HEALTH, WITHINGS, HEALTH_CONNECT]),
];

const DEVICE_FIRST: [&str; 3] = [GOOGLE_HEALTH, HEALTH_CONNECT, WITHINGS];
const WITHINGS_FIRST: [&str; 3] = [WITHINGS, GOOGLE_HEALTH, HEALTH_CONNECT];

/// Rank of a provider without an entry in [`PROVIDER_RANKS`]. It loses to every ranked one.
pub const UNRANKED: i32 = 10_000;

pub fn provider_rank(family: MetricFamily, provider: &str) -> i32 {
    PROVIDER_RANKS
        .iter()
        .find(|(ranked, _)| *ranked == family)
        .and_then(|(_, providers)| providers.iter().position(|ranked| *ranked == provider))
        .map_or(UNRANKED, |rank| rank as i32)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ValueRange {
    min: f64,
    min_inclusive: bool,
    max: f64,
}

impl ValueRange {
    const fn between(min: f64, max: f64) -> Self {
        Self { min, min_inclusive: true, max }
    }

    const fn at_least(min: f64) -> Self {
        Self::between(min, f64::INFINITY)
    }

    const fn above(min: f64) -> Self {
        Self { min, min_inclusive: false, max: f64::INFINITY }
    }

    const fn up_to(self, max: f64) -> Self {
        Self { max, ..self }
    }

    pub fn contains(&self, value: f64) -> bool {
        (value > self.min || (self.min_inclusive && value == self.min)) && value <= self.max
    }
}

/// A point-in-time metric stored in `scalar_samples`.
#[derive(Debug, PartialEq)]
pub struct ScalarMetric {
    pub metric_type: &'static str,
    pub family: MetricFamily,
    pub unit: &'static str,
    pub range: ValueRange,
    /// The contexts a sample may carry. `None` means the metric has no context at all.
    pub contexts: Option<&'static [&'static str]>,
    pub supports_segment: bool,
}

/// The context stored when a sample of a metric with contexts names none.
pub const UNKNOWN_CONTEXT: &str = "unknown";

pub const BODY_SEGMENTS: &[&str] = &["left_arm", "right_arm", "left_leg", "right_leg", "trunk"];

const HEART_RATE_CONTEXTS: &[&str] =
    &["resting", "active", "workout", "sleep", "general", UNKNOWN_CONTEXT, "standing"];
const REST_CONTEXTS: &[&str] = &["sleep", "resting", "general", UNKNOWN_CONTEXT];

pub mod scalar {
    pub const HEART_RATE: &str = "heart_rate";
    pub const RESPIRATORY_RATE: &str = "respiratory_rate";
    pub const HRV_RMSSD: &str = "hrv_rmssd";
    pub const HEIGHT: &str = "height";
    pub const BLOOD_GLUCOSE: &str = "blood_glucose";
    pub const CORE_BODY_TEMPERATURE: &str = "core_body_temperature";
    pub const OXYGEN_SATURATION: &str = "oxygen_saturation";
    pub const WEIGHT: &str = "weight";
    pub const BODY_FAT: &str = "body_fat";
    pub const MUSCLE: &str = "muscle";
    pub const WATER: &str = "water";
    pub const VISCERAL_FAT: &str = "visceral_fat";
    pub const FAT_MASS: &str = "fat_mass";
    pub const FAT_FREE_MASS: &str = "fat_free_mass";
    pub const BONE_MASS: &str = "bone_mass";
    pub const INTRACELLULAR_WATER: &str = "intracellular_water";
    pub const EXTRACELLULAR_WATER: &str = "extracellular_water";
    pub const BASAL_METABOLIC_RATE: &str = "basal_metabolic_rate";
    pub const SEGMENTAL_FAT_MASS: &str = "segmental_fat_mass";
    pub const SEGMENTAL_MUSCLE_MASS: &str = "segmental_muscle_mass";
    pub const SEGMENTAL_FAT_FREE_MASS: &str = "segmental_fat_free_mass";
    pub const PULSE_WAVE_VELOCITY: &str = "pulse_wave_velocity";
    pub const VASCULAR_AGE: &str = "vascular_age";
    pub const STANDING_HEART_RATE: &str = "standing_heart_rate";
    pub const VO2_MAX: &str = "vo2_max";
    pub const RUN_VO2_MAX: &str = "run_vo2_max";
}

const POSITIVE: ValueRange = ValueRange::above(0.0);
const NON_NEGATIVE: ValueRange = ValueRange::at_least(0.0);
const PERCENT: ValueRange = ValueRange::between(0.0, 100.0);
const PULSE: ValueRange = ValueRange::between(25.0, 250.0);
const BREATHS: ValueRange = ValueRange::between(5.0, 80.0);
const HRV_MS: ValueRange = ValueRange::above(0.0).up_to(500.0);

pub static SCALAR_METRICS: &[ScalarMetric] = &[
    with_contexts(HEART_RATE_CONTEXTS, scalar::HEART_RATE, MetricFamily::HeartRate, "bpm", PULSE),
    with_contexts(
        REST_CONTEXTS,
        scalar::RESPIRATORY_RATE,
        MetricFamily::RespiratoryRate,
        "breaths_per_minute",
        BREATHS,
    ),
    with_contexts(REST_CONTEXTS, scalar::HRV_RMSSD, MetricFamily::Hrv, "ms", HRV_MS),
    body(scalar::HEIGHT, "cm", POSITIVE),
    body(scalar::BLOOD_GLUCOSE, "mg/dL", NON_NEGATIVE),
    body(scalar::CORE_BODY_TEMPERATURE, "celsius", NON_NEGATIVE),
    body(scalar::OXYGEN_SATURATION, "percent", PERCENT),
    body(scalar::WEIGHT, "kg", POSITIVE),
    body(scalar::BODY_FAT, "percent", PERCENT),
    body(scalar::MUSCLE, "kg", POSITIVE),
    body(scalar::WATER, "percent", PERCENT),
    body(scalar::VISCERAL_FAT, "rating", POSITIVE),
    body(scalar::FAT_MASS, "kg", POSITIVE),
    body(scalar::FAT_FREE_MASS, "kg", POSITIVE),
    body(scalar::BONE_MASS, "kg", POSITIVE),
    body(scalar::INTRACELLULAR_WATER, "kg", NON_NEGATIVE),
    body(scalar::EXTRACELLULAR_WATER, "kg", NON_NEGATIVE),
    body(scalar::BASAL_METABOLIC_RATE, "kcal", POSITIVE),
    segmental(scalar::SEGMENTAL_FAT_MASS),
    segmental(scalar::SEGMENTAL_MUSCLE_MASS),
    segmental(scalar::SEGMENTAL_FAT_FREE_MASS),
    cardiovascular(scalar::PULSE_WAVE_VELOCITY, "m/s"),
    cardiovascular(scalar::VASCULAR_AGE, "years"),
    cardiovascular(scalar::STANDING_HEART_RATE, "bpm"),
    cardiovascular(scalar::VO2_MAX, "mL/kg/min"),
    cardiovascular(scalar::RUN_VO2_MAX, "mL/kg/min"),
];

const fn plain(
    metric_type: &'static str,
    family: MetricFamily,
    unit: &'static str,
    range: ValueRange,
) -> ScalarMetric {
    ScalarMetric { metric_type, family, unit, range, contexts: None, supports_segment: false }
}

const fn with_contexts(
    contexts: &'static [&'static str],
    metric_type: &'static str,
    family: MetricFamily,
    unit: &'static str,
    range: ValueRange,
) -> ScalarMetric {
    ScalarMetric { contexts: Some(contexts), ..plain(metric_type, family, unit, range) }
}

const fn body(metric_type: &'static str, unit: &'static str, range: ValueRange) -> ScalarMetric {
    plain(metric_type, MetricFamily::BodyMeasurement, unit, range)
}

const fn segmental(metric_type: &'static str) -> ScalarMetric {
    ScalarMetric { supports_segment: true, ..body(metric_type, "kg", POSITIVE) }
}

const fn cardiovascular(metric_type: &'static str, unit: &'static str) -> ScalarMetric {
    plain(metric_type, MetricFamily::Cardiovascular, unit, POSITIVE)
}

impl ScalarMetric {
    pub fn find(metric_type: &str) -> Option<&'static Self> {
        static BY_TYPE: LazyLock<HashMap<&str, &ScalarMetric>> =
            LazyLock::new(|| SCALAR_METRICS.iter().map(|metric| (metric.metric_type, metric)).collect());
        BY_TYPE.get(metric_type).copied()
    }
}

/// A metric with one value per day, stored in `daily_metric_values`. The provider picks the date;
/// overnight metrics carry the date of the morning the night ended, matching `/sleep/nights`.
#[derive(Debug, PartialEq)]
pub struct DailyMetric {
    pub metric_type: &'static str,
    pub unit: &'static str,
    pub range: ValueRange,
}

pub mod daily {
    pub const VO2_MAX: &str = "daily_vo2_max";
    pub const RESTING_HEART_RATE: &str = "resting_heart_rate";
    pub const NON_REM_HEART_RATE: &str = "non_rem_heart_rate";
    pub const NIGHTLY_HRV_RMSSD: &str = "nightly_hrv_rmssd";
    pub const DEEP_SLEEP_HRV_RMSSD: &str = "deep_sleep_hrv_rmssd";
    pub const OXYGEN_SATURATION: &str = "oxygen_saturation";
    pub const OXYGEN_SATURATION_LOWER_BOUND: &str = "oxygen_saturation_lower_bound";
    pub const NIGHTLY_RESPIRATORY_RATE: &str = "nightly_respiratory_rate";
    pub const NIGHTLY_SKIN_TEMPERATURE: &str = "nightly_skin_temperature";
    pub const SKIN_TEMPERATURE_BASELINE: &str = "skin_temperature_baseline";
}

const BLOOD_OXYGEN: ValueRange = ValueRange::between(50.0, 100.0);
const SKIN_CELSIUS: ValueRange = ValueRange::between(25.0, 45.0);

pub static DAILY_METRICS: &[DailyMetric] = &[
    DailyMetric { metric_type: daily::VO2_MAX, unit: "mL/kg/min", range: NON_NEGATIVE },
    DailyMetric { metric_type: daily::RESTING_HEART_RATE, unit: "bpm", range: PULSE },
    DailyMetric { metric_type: daily::NON_REM_HEART_RATE, unit: "bpm", range: PULSE },
    DailyMetric { metric_type: daily::NIGHTLY_HRV_RMSSD, unit: "ms", range: HRV_MS },
    DailyMetric { metric_type: daily::DEEP_SLEEP_HRV_RMSSD, unit: "ms", range: HRV_MS },
    DailyMetric { metric_type: daily::OXYGEN_SATURATION, unit: "percent", range: BLOOD_OXYGEN },
    DailyMetric { metric_type: daily::OXYGEN_SATURATION_LOWER_BOUND, unit: "percent", range: BLOOD_OXYGEN },
    DailyMetric { metric_type: daily::NIGHTLY_RESPIRATORY_RATE, unit: "breaths_per_minute", range: BREATHS },
    DailyMetric { metric_type: daily::NIGHTLY_SKIN_TEMPERATURE, unit: "celsius", range: SKIN_CELSIUS },
    DailyMetric { metric_type: daily::SKIN_TEMPERATURE_BASELINE, unit: "celsius", range: SKIN_CELSIUS },
];

impl DailyMetric {
    pub fn find(metric_type: &str) -> Option<&'static Self> {
        DAILY_METRICS.iter().find(|metric| metric.metric_type == metric_type)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metric_types_are_unique() {
        for metric in SCALAR_METRICS {
            assert_eq!(ScalarMetric::find(metric.metric_type), Some(metric));
        }
    }

    #[test]
    fn ranges_respect_open_and_closed_bounds() {
        let weight = ScalarMetric::find(scalar::WEIGHT).expect("weight");
        assert!(!weight.range.contains(0.0));
        assert!(weight.range.contains(0.1));
        let fat = ScalarMetric::find(scalar::BODY_FAT).expect("body fat");
        assert!(fat.range.contains(0.0) && fat.range.contains(100.0) && !fat.range.contains(100.1));
        assert!(!fat.range.contains(f64::NAN));
    }

    #[test]
    fn unranked_providers_lose() {
        assert_eq!(provider_rank(MetricFamily::Steps, GOOGLE_HEALTH), 0);
        assert_eq!(provider_rank(MetricFamily::Sleep, HEALTH_CONNECT), 2);
        assert_eq!(provider_rank(MetricFamily::Steps, "unknown"), UNRANKED);
    }
}
