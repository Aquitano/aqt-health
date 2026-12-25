//! The catalog of metrics. A new one is one entry here: validation, storage, reads and the API follow from it.

use std::collections::HashMap;
use std::sync::LazyLock;

use serde::Serialize;
use strum::IntoStaticStr;
use utoipa::ToSchema;

use crate::provider::{GOOGLE_HEALTH, HEALTH_CONNECT, HEVY, WITHINGS};

#[derive(Debug, PartialEq)]
pub struct Metric {
    pub code: &'static str,
    pub unit: &'static str,
    pub aggregate: Aggregate,
    pub range: ValueRange,
    /// The situations a value can be measured in. Empty for a metric without any.
    pub contexts: &'static [&'static str],
    /// The body parts a value can belong to. Empty for a metric of the whole body.
    pub segments: &'static [&'static str],
    /// Best first. Providers that are not listed share the last place.
    providers: &'static [&'static str],
    /// Phones repeat a body measurement hours off when they take local time for UTC.
    pub repeats_in_other_zones: bool,
    /// Whether amounts of one source at the same time are different things that add up, such as the foods of a
    /// meal. Otherwise they are the same thing counted twice.
    pub adds_up_at_once: bool,
}

/// How the values of a longer time combine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema, IntoStaticStr)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum Aggregate {
    Sum,
    Mean,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ValueRange {
    pub min: f64,
    pub max: f64,
}

impl ValueRange {
    pub fn contains(self, value: f64) -> bool {
        (self.min..=self.max).contains(&value)
    }
}

pub const BODY_SEGMENTS: &[&str] = &["left_arm", "right_arm", "left_leg", "right_leg", "trunk"];
/// The context of a value whose source names none, for a metric that has contexts.
pub const UNKNOWN: &str = "unknown";
pub const ASLEEP: &str = "sleep";

const HEART_RATE_CONTEXTS: &[&str] =
    &["resting", "active", "workout", ASLEEP, "general", "standing", UNKNOWN];
const REST_CONTEXTS: &[&str] = &[ASLEEP, "resting", "general", UNKNOWN];
const HEART_RATE_ZONES: &[&str] = &["fat_burn", "cardio", "peak", UNKNOWN];

const DEVICE_FIRST: &[&str] = &[GOOGLE_HEALTH, HEALTH_CONNECT, WITHINGS];
const WITHINGS_FIRST: &[&str] = &[WITHINGS, GOOGLE_HEALTH, HEALTH_CONNECT];

pub const STEPS: &str = "steps";
pub const DISTANCE: &str = "distance";
pub const FLOORS: &str = "floors";
pub const ELEVATION_GAIN: &str = "elevation_gain";
pub const ACTIVE_ENERGY: &str = "active_energy";
pub const BASAL_ENERGY: &str = "basal_energy";
pub const TOTAL_ENERGY: &str = "total_energy";
pub const LIGHT_MINUTES: &str = "light_minutes";
pub const MODERATE_MINUTES: &str = "moderate_minutes";
pub const VIGOROUS_MINUTES: &str = "vigorous_minutes";
pub const ACTIVE_ZONE_MINUTES: &str = "active_zone_minutes";
pub const ENERGY_INTAKE: &str = "energy_intake";
pub const WATER_INTAKE: &str = "water_intake";
pub const HEART_RATE: &str = "heart_rate";
pub const RESTING_HEART_RATE: &str = "resting_heart_rate";
pub const NON_REM_HEART_RATE: &str = "non_rem_heart_rate";
pub const STANDING_HEART_RATE: &str = "standing_heart_rate";
pub const HRV: &str = "hrv_rmssd";
pub const NIGHTLY_HRV: &str = "nightly_hrv_rmssd";
pub const DEEP_SLEEP_HRV: &str = "deep_sleep_hrv_rmssd";
pub const RESPIRATORY_RATE: &str = "respiratory_rate";
pub const NIGHTLY_RESPIRATORY_RATE: &str = "nightly_respiratory_rate";
pub const OXYGEN_SATURATION: &str = "oxygen_saturation";
pub const OXYGEN_SATURATION_LOWER_BOUND: &str = "oxygen_saturation_lower_bound";
pub const NIGHTLY_SKIN_TEMPERATURE: &str = "nightly_skin_temperature";
pub const SKIN_TEMPERATURE_BASELINE: &str = "skin_temperature_baseline";
pub const CORE_BODY_TEMPERATURE: &str = "core_body_temperature";
pub const BLOOD_PRESSURE_SYSTOLIC: &str = "blood_pressure_systolic";
pub const BLOOD_PRESSURE_DIASTOLIC: &str = "blood_pressure_diastolic";
pub const PULSE_WAVE_VELOCITY: &str = "pulse_wave_velocity";
pub const VASCULAR_AGE: &str = "vascular_age";
pub const BLOOD_GLUCOSE: &str = "blood_glucose";
pub const VO2_MAX: &str = "vo2_max";
pub const RUN_VO2_MAX: &str = "run_vo2_max";
pub const SPEED: &str = "speed";
pub const STEP_CADENCE: &str = "step_cadence";
pub const STRIDE_LENGTH: &str = "stride_length";
pub const VERTICAL_OSCILLATION: &str = "vertical_oscillation";
pub const WEIGHT: &str = "weight";
pub const HEIGHT: &str = "height";
pub const BODY_FAT: &str = "body_fat";
pub const FAT_MASS: &str = "fat_mass";
pub const FAT_FREE_MASS: &str = "fat_free_mass";
pub const MUSCLE_MASS: &str = "muscle_mass";
pub const BONE_MASS: &str = "bone_mass";
pub const BODY_WATER: &str = "body_water";
pub const INTRACELLULAR_WATER: &str = "intracellular_water";
pub const EXTRACELLULAR_WATER: &str = "extracellular_water";
pub const VISCERAL_FAT: &str = "visceral_fat";
pub const BASAL_METABOLIC_RATE: &str = "basal_metabolic_rate";
pub const SEGMENTAL_FAT_MASS: &str = "segmental_fat_mass";
pub const SEGMENTAL_FAT_FREE_MASS: &str = "segmental_fat_free_mass";
pub const SEGMENTAL_MUSCLE_MASS: &str = "segmental_muscle_mass";

/// A value of zero means that the device did not measure, so ranges start just above it.
const POSITIVE: f64 = f64::MIN_POSITIVE;
const ANY: f64 = f64::MAX;

pub static METRICS: &[Metric] = &[
    amount(STEPS, "count"),
    amount(DISTANCE, "m"),
    amount(FLOORS, "count"),
    amount(ELEVATION_GAIN, "m"),
    amount(ACTIVE_ENERGY, "kcal"),
    amount(BASAL_ENERGY, "kcal"),
    amount(TOTAL_ENERGY, "kcal"),
    amount(LIGHT_MINUTES, "min"),
    amount(MODERATE_MINUTES, "min"),
    amount(VIGOROUS_MINUTES, "min"),
    amount(ACTIVE_ZONE_MINUTES, "min").measured_while(HEART_RATE_ZONES).adding_up_at_once(),
    amount(ENERGY_INTAKE, "kcal").adding_up_at_once(),
    amount(WATER_INTAKE, "mL").adding_up_at_once(),
    value(HEART_RATE, "bpm", 25.0, 250.0).measured_while(HEART_RATE_CONTEXTS),
    value(RESTING_HEART_RATE, "bpm", 25.0, 250.0),
    value(NON_REM_HEART_RATE, "bpm", 25.0, 250.0),
    value(STANDING_HEART_RATE, "bpm", 25.0, 250.0).best_from(WITHINGS_FIRST),
    value(HRV, "ms", POSITIVE, 500.0).measured_while(REST_CONTEXTS).best_from(WITHINGS_FIRST),
    value(NIGHTLY_HRV, "ms", POSITIVE, 500.0),
    value(DEEP_SLEEP_HRV, "ms", POSITIVE, 500.0),
    value(RESPIRATORY_RATE, "breaths/min", 5.0, 80.0).measured_while(REST_CONTEXTS).best_from(WITHINGS_FIRST),
    value(NIGHTLY_RESPIRATORY_RATE, "breaths/min", 5.0, 80.0),
    value(OXYGEN_SATURATION, "%", 50.0, 100.0),
    value(OXYGEN_SATURATION_LOWER_BOUND, "%", 50.0, 100.0),
    value(NIGHTLY_SKIN_TEMPERATURE, "celsius", 25.0, 45.0),
    value(SKIN_TEMPERATURE_BASELINE, "celsius", 25.0, 45.0),
    value(CORE_BODY_TEMPERATURE, "celsius", 25.0, 45.0),
    value(BLOOD_PRESSURE_SYSTOLIC, "mmHg", 60.0, 300.0).best_from(WITHINGS_FIRST),
    value(BLOOD_PRESSURE_DIASTOLIC, "mmHg", 30.0, 200.0).best_from(WITHINGS_FIRST),
    value(PULSE_WAVE_VELOCITY, "m/s", POSITIVE, ANY).best_from(WITHINGS_FIRST),
    value(VASCULAR_AGE, "years", POSITIVE, ANY).best_from(WITHINGS_FIRST),
    value(BLOOD_GLUCOSE, "mg/dL", POSITIVE, ANY),
    value(VO2_MAX, "mL/kg/min", POSITIVE, ANY),
    value(RUN_VO2_MAX, "mL/kg/min", POSITIVE, ANY),
    value(SPEED, "m/s", 0.0, ANY),
    value(STEP_CADENCE, "steps/min", 0.0, ANY),
    value(STRIDE_LENGTH, "m", POSITIVE, ANY),
    value(VERTICAL_OSCILLATION, "mm", POSITIVE, ANY),
    body(WEIGHT, "kg"),
    body(HEIGHT, "cm"),
    body(BODY_FAT, "%").up_to(100.0),
    body(FAT_MASS, "kg"),
    body(FAT_FREE_MASS, "kg"),
    body(MUSCLE_MASS, "kg"),
    body(BONE_MASS, "kg"),
    body(BODY_WATER, "%").up_to(100.0),
    body(INTRACELLULAR_WATER, "kg"),
    body(EXTRACELLULAR_WATER, "kg"),
    body(VISCERAL_FAT, "rating"),
    body(BASAL_METABOLIC_RATE, "kcal"),
    body(SEGMENTAL_FAT_MASS, "kg").for_each(BODY_SEGMENTS),
    body(SEGMENTAL_FAT_FREE_MASS, "kg").for_each(BODY_SEGMENTS),
    body(SEGMENTAL_MUSCLE_MASS, "kg").for_each(BODY_SEGMENTS),
];

/// Something that adds up, such as steps.
const fn amount(code: &'static str, unit: &'static str) -> Metric {
    Metric { aggregate: Aggregate::Sum, ..value(code, unit, 0.0, ANY) }
}

/// Something that is measured, such as a heart rate.
const fn value(code: &'static str, unit: &'static str, min: f64, max: f64) -> Metric {
    Metric {
        code,
        unit,
        aggregate: Aggregate::Mean,
        range: ValueRange { min, max },
        contexts: &[],
        segments: &[],
        providers: DEVICE_FIRST,
        repeats_in_other_zones: false,
        adds_up_at_once: false,
    }
}

const fn body(code: &'static str, unit: &'static str) -> Metric {
    Metric { repeats_in_other_zones: true, ..value(code, unit, POSITIVE, ANY).best_from(WITHINGS_FIRST) }
}

impl Metric {
    const fn measured_while(self, contexts: &'static [&'static str]) -> Self {
        Self { contexts, ..self }
    }

    const fn for_each(self, segments: &'static [&'static str]) -> Self {
        Self { segments, ..self }
    }

    const fn best_from(self, providers: &'static [&'static str]) -> Self {
        Self { providers, ..self }
    }

    const fn adding_up_at_once(self) -> Self {
        Self { adds_up_at_once: true, ..self }
    }

    const fn up_to(self, max: f64) -> Self {
        Self { range: ValueRange { max, ..self.range }, ..self }
    }

    pub fn find(code: &str) -> Option<&'static Self> {
        static BY_CODE: LazyLock<HashMap<&str, &Metric>> =
            LazyLock::new(|| METRICS.iter().map(|metric| (metric.code, metric)).collect());
        BY_CODE.get(code).copied()
    }

    /// The metric of a code that the caller knows to be in the catalog.
    pub fn named(code: &'static str) -> &'static Self {
        Self::find(code).unwrap_or_else(|| panic!("{code} is not in the catalog"))
    }

    /// Whether amounts are whole numbers, so that splitting one must not create fractions.
    pub fn is_count(&self) -> bool {
        self.unit == "count"
    }

    /// The place of a provider for this metric. Lower wins.
    pub fn rank(&self, context: Option<&str>, provider: &str) -> i16 {
        // A sensor under the mattress follows the whole night, a watch is sometimes off the wrist. It has to win
        // over what the watch says of the same moment in another context, so those start one place lower.
        if context == Some(ASLEEP) || self.providers == WITHINGS_FIRST {
            rank_in(WITHINGS_FIRST, provider)
        } else {
            rank_in(self.providers, provider) + 1
        }
    }
}

/// The place of a provider for nights. Lower wins.
pub fn sleep_rank(provider: &str) -> i16 {
    rank_in(WITHINGS_FIRST, provider)
}

/// The place of a provider for workouts. Lower wins.
pub fn workout_rank(provider: &str) -> i16 {
    // A log of sets has weights, and what a phone knows of it does not.
    rank_in(&[HEVY, GOOGLE_HEALTH, HEALTH_CONNECT, WITHINGS], provider)
}

fn rank_in(providers: &[&str], provider: &str) -> i16 {
    providers.iter().position(|known| *known == provider).unwrap_or(providers.len()) as i16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_code_is_unique() {
        for metric in METRICS {
            assert!(std::ptr::eq(Metric::named(metric.code), metric), "{} is listed twice", metric.code);
        }
    }

    #[test]
    fn providers_rank_by_metric_and_unknown_ones_come_last() {
        let ranks = |code, context: Option<&str>| {
            [GOOGLE_HEALTH, HEALTH_CONNECT, WITHINGS, "other"]
                .map(|provider| Metric::named(code).rank(context, provider))
        };
        assert_eq!(ranks(STEPS, None), [1, 2, 3, 4]);
        assert_eq!(ranks(WEIGHT, None), [1, 2, 0, 3]);
        assert_eq!(ranks(HEART_RATE, Some("active")), [1, 2, 3, 4]);
        assert_eq!(ranks(HEART_RATE, Some(ASLEEP)), [1, 2, 0, 3]);
    }
}
