use aqt_core::metrics::{daily, scalar};
use serde_json::Value;

use crate::json::Fields;
use crate::{DataType, Windowing};

/// How one of Google's data types is fetched and translated.
pub struct GoogleType {
    pub code: &'static str,
    cache_key: &'static str,
    pub scope: &'static str,
    pub endpoint: Endpoint,
    pub max_page_size: u32,
    pub records: Records,
}

#[derive(Clone, Copy)]
pub enum Endpoint {
    DataPoints {
        method: Method,
        time: TimeFilter,
    },
    /// One total per civil day for each of several metrics.
    DailyRollUp,
    /// The GPS track of every workout that has one.
    Tracks,
    /// A single document about the account. A missing one is an error unless it is `optional`.
    Account {
        optional: bool,
    },
    PairedDevices,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Reconcile,
    List,
    BetaReconcile,
    BetaList,
}

/// The time field that decides whether a data point belongs to a window.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TimeFilter {
    IntervalStart,
    /// Google accepts no upper bound, so later points are dropped here.
    OpenIntervalStart,
    IntervalEnd,
    Sample,
    CivilDate,
    CivilStart,
    /// Google only filters by local start date. A UTC window can touch a day more on either side, so the
    /// query is wider and the exact start is checked here.
    SessionStart,
}

pub enum Records {
    Steps,
    Sleep,
    Workouts,
    Tracks,
    Activity,
    Daily(&'static [DailyValue]),
    Scalars(Scalars),
    /// The data point as it is.
    DataPoints,
    /// The account document as it is, dated with the time of the fetch.
    Account,
}

pub struct DailyValue {
    pub metric: &'static str,
    pub key: &'static str,
}

pub struct Scalars {
    pub metric: &'static str,
    pub value: fn(&Value) -> Option<f64>,
    pub context: fn(&Value) -> Option<&'static str>,
    /// Also keep the whole data point, for details such as the meal of a glucose reading.
    pub with_data_point: bool,
}

macro_rules! scope {
    ($name:literal) => {
        concat!("https://www.googleapis.com/auth/googlehealth.", $name, ".readonly")
    };
}

const FITNESS: &str = scope!("activity_and_fitness");
const MEASUREMENTS: &str = scope!("health_metrics_and_measurements");
const NUTRITION: &str = scope!("nutrition");
const SLEEP: &str = scope!("sleep");
const ECG: &str = scope!("ecg");
const IRREGULAR_RHYTHM: &str = scope!("irn");
const MINDFULNESS: &str = scope!("mindfulness");
const LOCATION: &str = scope!("location");
const PROFILE: &str = scope!("profile");
const SETTINGS: &str = scope!("settings");

const MAX_PAGE_SIZE: u32 = 10_000;
const MAX_SESSION_PAGE_SIZE: u32 = 25;
const MAX_DEVICE_PAGE_SIZE: u32 = 100;

use TimeFilter::{
    CivilDate, CivilStart, IntervalEnd, IntervalStart, OpenIntervalStart, Sample, SessionStart,
};

pub static TYPES: [GoogleType; 49] = [
    GoogleType::new("steps", FITNESS, reconciled(IntervalStart), Records::Steps),
    GoogleType::new("sleep", SLEEP, reconciled(IntervalEnd), Records::Sleep).paged_by(MAX_SESSION_PAGE_SIZE),
    GoogleType::new(
        "heart-rate",
        MEASUREMENTS,
        reconciled(Sample),
        Records::Scalars(Scalars {
            metric: scalar::HEART_RATE,
            value: |body| Some(body.long("beatsPerMinute")? as f64),
            context: |body| Some(heart_rate_context(body)),
            with_data_point: false,
        }),
    ),
    GoogleType::new(
        "weight",
        MEASUREMENTS,
        reconciled(Sample),
        Records::Scalars(Scalars {
            metric: scalar::WEIGHT,
            value: |body| Some(body.double("weightGrams")? / 1000.0),
            context: |_| None,
            with_data_point: false,
        }),
    ),
    GoogleType::new(
        "body-fat",
        MEASUREMENTS,
        reconciled(Sample),
        Records::Scalars(Scalars {
            metric: scalar::BODY_FAT,
            value: |body| body.double("percentage").filter(|percent| *percent > 0.0),
            context: |_| None,
            with_data_point: false,
        }),
    ),
    GoogleType::new(
        "heart-rate-variability",
        MEASUREMENTS,
        reconciled(Sample),
        Records::Scalars(Scalars {
            metric: scalar::HRV_RMSSD,
            value: |body| body.double("rootMeanSquareOfSuccessiveDifferencesMilliseconds"),
            context: |_| Some("unknown"),
            with_data_point: false,
        }),
    ),
    GoogleType::new(
        "respiratory-rate-sleep-summary",
        MEASUREMENTS,
        reconciled(Sample),
        Records::Scalars(Scalars {
            metric: scalar::RESPIRATORY_RATE,
            value: |body| body.object("fullSleepStats")?.double("breathsPerMinute"),
            context: |_| Some("sleep"),
            with_data_point: false,
        }),
    ),
    GoogleType::new(
        "daily-resting-heart-rate",
        MEASUREMENTS,
        reconciled(CivilDate),
        Records::Daily(&[DailyValue { metric: daily::RESTING_HEART_RATE, key: "beatsPerMinute" }]),
    ),
    GoogleType::new(
        "daily-heart-rate-variability",
        MEASUREMENTS,
        reconciled(CivilDate),
        Records::Daily(&[
            DailyValue { metric: daily::NIGHTLY_HRV_RMSSD, key: "averageHeartRateVariabilityMilliseconds" },
            DailyValue {
                metric: daily::DEEP_SLEEP_HRV_RMSSD,
                key: "deepSleepRootMeanSquareOfSuccessiveDifferencesMilliseconds",
            },
            DailyValue { metric: daily::NON_REM_HEART_RATE, key: "nonRemHeartRateBeatsPerMinute" },
        ]),
    ),
    GoogleType::new(
        "daily-oxygen-saturation",
        MEASUREMENTS,
        reconciled(CivilDate),
        Records::Daily(&[
            DailyValue { metric: daily::OXYGEN_SATURATION, key: "averagePercentage" },
            DailyValue { metric: daily::OXYGEN_SATURATION_LOWER_BOUND, key: "lowerBoundPercentage" },
        ]),
    ),
    GoogleType::new(
        "daily-respiratory-rate",
        MEASUREMENTS,
        reconciled(CivilDate),
        Records::Daily(&[DailyValue { metric: daily::NIGHTLY_RESPIRATORY_RATE, key: "breathsPerMinute" }]),
    ),
    GoogleType::new(
        "daily-sleep-temperature-derivations",
        MEASUREMENTS,
        reconciled(CivilDate),
        Records::Daily(&[
            DailyValue { metric: daily::NIGHTLY_SKIN_TEMPERATURE, key: "nightlyTemperatureCelsius" },
            DailyValue { metric: daily::SKIN_TEMPERATURE_BASELINE, key: "baselineTemperatureCelsius" },
        ]),
    ),
    GoogleType::new("activity", FITNESS, Endpoint::DailyRollUp, Records::Activity).cached_as("activity:v2"),
    GoogleType::new("exercise", FITNESS, reconciled(SessionStart), Records::Workouts)
        .paged_by(MAX_SESSION_PAGE_SIZE)
        .cached_as("exercise:v2"),
    measurement("height", MEASUREMENTS, scalar::HEIGHT, |body| {
        Some(body.double("heightMillimeters")? / 10.0)
    }),
    measurement("blood-glucose", MEASUREMENTS, scalar::BLOOD_GLUCOSE, |body| {
        body.double("bloodGlucoseMilligramsPerDeciliter")
    }),
    measurement("core-body-temperature", MEASUREMENTS, scalar::CORE_BODY_TEMPERATURE, |body| {
        body.double("temperatureCelsius")
    }),
    measurement("oxygen-saturation", MEASUREMENTS, scalar::OXYGEN_SATURATION, |body| {
        body.double("percentage")
    }),
    measurement("vo2-max", FITNESS, scalar::VO2_MAX, |body| body.double("vo2Max")),
    measurement("run-vo2-max", FITNESS, scalar::RUN_VO2_MAX, |body| body.double("runVo2Max")),
    GoogleType::new(
        "daily-vo2-max",
        FITNESS,
        reconciled(CivilDate),
        Records::Daily(&[DailyValue { metric: daily::VO2_MAX, key: "vo2Max" }]),
    ),
    data_points("daily-heart-rate-zones", MEASUREMENTS, reconciled(CivilDate)),
    data_points("active-energy-burned", FITNESS, reconciled(IntervalStart)),
    data_points("basal-energy-burned", FITNESS, reconciled(IntervalStart)),
    data_points("active-minutes", FITNESS, reconciled(IntervalStart)),
    data_points("active-zone-minutes", FITNESS, reconciled(IntervalStart)),
    data_points("activity-level", FITNESS, reconciled(IntervalStart)),
    data_points("altitude", FITNESS, reconciled(IntervalStart)),
    data_points("distance", FITNESS, reconciled(IntervalStart)),
    data_points("floors", FITNESS, reconciled(IntervalStart)),
    data_points("sedentary-period", FITNESS, reconciled(IntervalStart)),
    data_points("swim-lengths-data", FITNESS, reconciled(IntervalStart)),
    data_points("time-in-heart-rate-zone", FITNESS, reconciled(IntervalStart)),
    data_points("nutrition-log", NUTRITION, reconciled(SessionStart)).cached_as("nutrition-log:v2"),
    data_points("hydration-log", NUTRITION, reconciled(SessionStart)).cached_as("hydration-log:v2"),
    data_points("electrocardiogram", ECG, by(Method::List, OpenIntervalStart))
        .paged_by(MAX_SESSION_PAGE_SIZE),
    data_points("irregular-rhythm-notification", IRREGULAR_RHYTHM, by(Method::List, CivilStart)),
    data_points("heart-rate-notification", MEASUREMENTS, by(Method::BetaList, IntervalStart)),
    data_points("skin-temperature-sensors", MEASUREMENTS, by(Method::BetaList, Sample)),
    data_points("mindfulness-session", MINDFULNESS, by(Method::BetaReconcile, IntervalStart)),
    data_points("speed", FITNESS, by(Method::BetaReconcile, Sample)),
    data_points("step-cadence", FITNESS, by(Method::BetaReconcile, Sample)),
    data_points("stride-length", FITNESS, by(Method::BetaReconcile, Sample)),
    data_points("running-vertical-oscillation", FITNESS, by(Method::BetaReconcile, Sample)),
    GoogleType::new("exercise-tcx", LOCATION, Endpoint::Tracks, Records::Tracks)
        .paged_by(MAX_SESSION_PAGE_SIZE)
        .cached_as("exercise-tcx:v2"),
    GoogleType::new("profile", PROFILE, Endpoint::Account { optional: false }, Records::Account),
    GoogleType::new("settings", SETTINGS, Endpoint::Account { optional: false }, Records::Account),
    GoogleType::new("paired-devices", SETTINGS, Endpoint::PairedDevices, Records::Account)
        .paged_by(MAX_DEVICE_PAGE_SIZE),
    GoogleType::new("irn-profile", IRREGULAR_RHYTHM, Endpoint::Account { optional: true }, Records::Account),
];

pub static DATA_TYPES: [DataType; TYPES.len()] = {
    let mut data_types = [const { TYPES[0].data_type() }; TYPES.len()];
    let mut index = 0;
    while index < TYPES.len() {
        data_types[index] = TYPES[index].data_type();
        index += 1;
    }
    data_types
};

const fn reconciled(time: TimeFilter) -> Endpoint {
    Endpoint::DataPoints { method: Method::Reconcile, time }
}

const fn by(method: Method, time: TimeFilter) -> Endpoint {
    Endpoint::DataPoints { method, time }
}

const fn data_points(code: &'static str, scope: &'static str, endpoint: Endpoint) -> GoogleType {
    GoogleType::new(code, scope, endpoint, Records::DataPoints)
}

const fn measurement(
    code: &'static str,
    scope: &'static str,
    metric: &'static str,
    value: fn(&Value) -> Option<f64>,
) -> GoogleType {
    let records = Records::Scalars(Scalars { metric, value, context: |_| None, with_data_point: true });
    GoogleType::new(code, scope, reconciled(Sample), records)
}

fn heart_rate_context(body: &Value) -> &'static str {
    match body.object("metadata").and_then(|metadata| metadata.text("motionContext")).as_deref() {
        Some("ACTIVE") => "active",
        Some("SEDENTARY") => "resting",
        _ => "unknown",
    }
}

impl GoogleType {
    const fn new(code: &'static str, scope: &'static str, endpoint: Endpoint, records: Records) -> Self {
        Self { code, cache_key: code, scope, endpoint, max_page_size: MAX_PAGE_SIZE, records }
    }

    const fn paged_by(self, max_page_size: u32) -> Self {
        Self { max_page_size, ..self }
    }

    const fn cached_as(self, cache_key: &'static str) -> Self {
        Self { cache_key, ..self }
    }

    const fn data_type(&self) -> DataType {
        let windowing = match self.endpoint {
            Endpoint::DataPoints { time: SessionStart, .. } | Endpoint::Tracks => Windowing::ClippedUtcDays,
            Endpoint::DataPoints { time: OpenIntervalStart, .. }
            | Endpoint::Account { .. }
            | Endpoint::PairedDevices => Windowing::FullRange,
            Endpoint::DataPoints { .. } | Endpoint::DailyRollUp => Windowing::UtcDays,
        };
        let always_refresh = matches!(self.records, Records::Account);
        DataType { code: self.code, cache_key: self.cache_key, windowing, always_refresh }
    }

    pub fn of(data_type: &DataType) -> &'static Self {
        TYPES
            .iter()
            .find(|google| google.code == data_type.code)
            .expect("a window holds one of the provider's own data types")
    }

    pub fn is_daily(&self) -> bool {
        matches!(self.endpoint, Endpoint::DataPoints { time: CivilDate, .. })
    }

    fn is_granted(&self, scopes: &[&str]) -> bool {
        let also_needed = match self.endpoint {
            Endpoint::DailyRollUp => MEASUREMENTS,
            Endpoint::Tracks => FITNESS,
            _ => self.scope,
        };
        scopes.contains(&self.scope) && scopes.contains(&also_needed)
    }
}

/// The name of the field that holds the measurement, such as `heartRate` for `heart-rate`.
pub fn field_name(code: &str) -> String {
    let mut words = code.split('-');
    let mut field = words.next().unwrap_or_default().to_owned();
    for word in words {
        let (initial, rest) = word.split_at(1);
        field.push_str(&initial.to_ascii_uppercase());
        field.push_str(rest);
    }
    field
}

/// Every scope the data types need, in the form Google expects.
pub fn all_scopes() -> String {
    let mut scopes: Vec<&str> = Vec::new();
    for google in &TYPES {
        if !scopes.contains(&google.scope) {
            scopes.push(google.scope);
        }
    }
    scopes.join(" ")
}

pub fn granted(scope: &str) -> Vec<&'static DataType> {
    let scopes: Vec<&str> = scope.split(' ').collect();
    TYPES
        .iter()
        .zip(&DATA_TYPES)
        .filter(|(google, _)| google.is_granted(&scopes))
        .map(|(_, info)| info)
        .collect()
}
