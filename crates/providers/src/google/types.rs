//! What the Google Health API has, and how each type is fetched and read. A new type is one entry.

use aqt_core::metrics as metric;

use crate::Fetching;

pub struct GoogleType {
    pub code: &'static str,
    pub scope: &'static str,
    pub endpoint: Endpoint,
    pub page_size: u32,
    pub fetching: Fetching,
    pub facts: Facts,
}

#[derive(Clone, Copy)]
pub enum Endpoint {
    /// Points that Google merged from every device and app.
    Reconciled(Time),
    /// Points as they were recorded, for types that Google does not merge.
    Listed(Time),
    BetaReconciled(Time),
    BetaListed(Time),
    /// One total per date.
    DailyRollUp,
    /// The GPS track of every workout that has one.
    Tracks,
    /// A single document about the account. A missing one is an error unless it is `optional`.
    Account {
        optional: bool,
    },
    PairedDevices,
}

/// The time field that a request filters by.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Time {
    Start,
    /// Google accepts no upper bound here, and later points are dropped when reading.
    OpenStart,
    End,
    Sample,
    Date,
    /// Google only filters by the local date. A UTC day can touch one more on either side, so the request is
    /// wider and points of other days are dropped when reading.
    LocalStart,
}

/// What a point says.
pub enum Facts {
    /// The time in the point decides whether these are samples, intervals or daily values.
    Metrics(&'static [Reads]),
    /// Also keeps the point, because it says more than its value.
    MetricsAndDocument(&'static [Reads]),
    /// Minutes by level of activity.
    ActiveMinutes,
    Sleep,
    Workout,
    Track,
    /// The point as it is.
    Document,
    Account,
}

/// A metric and the number of a point that holds it.
pub struct Reads {
    pub metric: &'static str,
    /// Names separated by dots.
    pub field: &'static str,
    /// How many of Google's units make one of the metric's.
    pub divisor: f64,
    pub context: Context,
}

pub enum Context {
    None,
    Always(&'static str),
    /// Whether the body was moving.
    Motion,
    Zone,
}

const fn reads(metric: &'static str, field: &'static str) -> Reads {
    Reads { metric, field, divisor: 1.0, context: Context::None }
}

impl Reads {
    const fn per(self, divisor: f64) -> Self {
        Self { divisor, ..self }
    }

    const fn while_(self, context: Context) -> Self {
        Self { context, ..self }
    }
}

macro_rules! scope {
    ($name:literal) => {
        concat!("https://www.googleapis.com/auth/googlehealth.", $name, ".readonly")
    };
}

pub const FITNESS: &str = scope!("activity_and_fitness");
const MEASUREMENTS: &str = scope!("health_metrics_and_measurements");
const NUTRITION: &str = scope!("nutrition");
const SLEEP: &str = scope!("sleep");
const ECG: &str = scope!("ecg");
const IRREGULAR_RHYTHM: &str = scope!("irn");
const MINDFULNESS: &str = scope!("mindfulness");
const LOCATION: &str = scope!("location");
const PROFILE: &str = scope!("profile");
const SETTINGS: &str = scope!("settings");

const PAGE_SIZE: u32 = 10_000;
const SESSION_PAGE_SIZE: u32 = 25;
const DEVICE_PAGE_SIZE: u32 = 100;

/// The suffix of the streams that read daily totals.
pub const DAILY: &str = ":daily";

/// Types with a point every few minutes. A request for a week stays below two pages.
const FREQUENT: Fetching = Fetching::Days(7);
/// Types with at most a few points a day.
const RARE: Fetching = Fetching::Days(31);
/// Types whose requests have no end, so more than one would fetch the same again.
const EVERYTHING: Fetching = Fetching::Days(u16::MAX);
/// The longest range Google totals for each of the types here.
const TOTALS: Fetching = Fetching::Days(14);

use Endpoint::{BetaListed, BetaReconciled, DailyRollUp, Listed, Reconciled};
use Facts::{ActiveMinutes, Document, Metrics, MetricsAndDocument};
use Time::{Date, End, LocalStart, OpenStart, Sample, Start};

pub static TYPES: &[GoogleType] = &[
    of("steps", FITNESS, Reconciled(Start), FREQUENT, Metrics(&[reads(metric::STEPS, "count")])),
    of(
        "distance",
        FITNESS,
        Reconciled(Start),
        FREQUENT,
        Metrics(&[reads(metric::DISTANCE, "millimeters").per(1000.0)]),
    ),
    of("floors", FITNESS, Reconciled(Start), FREQUENT, Metrics(&[reads(metric::FLOORS, "count")])),
    of(
        "altitude",
        FITNESS,
        Reconciled(Start),
        FREQUENT,
        Metrics(&[reads(metric::ELEVATION_GAIN, "gainMillimeters").per(1000.0)]),
    ),
    of(
        "active-energy-burned",
        FITNESS,
        Reconciled(Start),
        FREQUENT,
        Metrics(&[reads(metric::ACTIVE_ENERGY, "kcal")]),
    ),
    of(
        "basal-energy-burned",
        FITNESS,
        Reconciled(Start),
        FREQUENT,
        Metrics(&[reads(metric::BASAL_ENERGY, "kcal")]),
    ),
    of("active-minutes", FITNESS, Reconciled(Start), FREQUENT, ActiveMinutes),
    of(
        "active-zone-minutes",
        FITNESS,
        Reconciled(Start),
        FREQUENT,
        Metrics(&[reads(metric::ACTIVE_ZONE_MINUTES, "activeZoneMinutes").while_(Context::Zone)]),
    ),
    of("activity-level", FITNESS, Reconciled(Start), FREQUENT, Document),
    of("sedentary-period", FITNESS, Reconciled(Start), FREQUENT, Document),
    of("time-in-heart-rate-zone", FITNESS, Reconciled(Start), FREQUENT, Document),
    of("swim-lengths-data", FITNESS, Reconciled(Start), FREQUENT, Document),
    of(
        "speed",
        FITNESS,
        BetaReconciled(Sample),
        FREQUENT,
        Metrics(&[reads(metric::SPEED, "millimetersPerSecond").per(1000.0)]),
    ),
    of(
        "step-cadence",
        FITNESS,
        BetaReconciled(Sample),
        FREQUENT,
        Metrics(&[reads(metric::STEP_CADENCE, "stepsPerMinute")]),
    ),
    of(
        "stride-length",
        FITNESS,
        BetaReconciled(Sample),
        FREQUENT,
        Metrics(&[reads(metric::STRIDE_LENGTH, "millimeters").per(1000.0)]),
    ),
    of(
        "running-vertical-oscillation",
        FITNESS,
        BetaReconciled(Sample),
        FREQUENT,
        Metrics(&[reads(metric::VERTICAL_OSCILLATION, "millimeters")]),
    ),
    of("vo2-max", FITNESS, Reconciled(Sample), RARE, Metrics(&[reads(metric::VO2_MAX, "vo2Max")])),
    of("run-vo2-max", FITNESS, Reconciled(Sample), RARE, Metrics(&[reads(metric::RUN_VO2_MAX, "runVo2Max")])),
    of("daily-vo2-max", FITNESS, Reconciled(Date), RARE, Metrics(&[reads(metric::VO2_MAX, "vo2Max")])),
    of(
        "distance:daily",
        FITNESS,
        DailyRollUp,
        TOTALS,
        Metrics(&[reads(metric::DISTANCE, "millimetersSum").per(1000.0)]),
    ),
    of(
        "altitude:daily",
        FITNESS,
        DailyRollUp,
        TOTALS,
        Metrics(&[reads(metric::ELEVATION_GAIN, "gainMillimetersSum").per(1000.0)]),
    ),
    of(
        "active-energy-burned:daily",
        FITNESS,
        DailyRollUp,
        TOTALS,
        Metrics(&[reads(metric::ACTIVE_ENERGY, "kcalSum")]),
    ),
    of(
        "total-calories:daily",
        FITNESS,
        DailyRollUp,
        TOTALS,
        Metrics(&[reads(metric::TOTAL_ENERGY, "kcalSum")]),
    ),
    of("active-minutes:daily", FITNESS, DailyRollUp, TOTALS, ActiveMinutes),
    of("calories-in-heart-rate-zone:daily", FITNESS, DailyRollUp, TOTALS, Document),
    of("exercise", FITNESS, Reconciled(LocalStart), RARE, Facts::Workout).paged_by(SESSION_PAGE_SIZE),
    of("exercise-tcx", LOCATION, Endpoint::Tracks, RARE, Facts::Track).paged_by(SESSION_PAGE_SIZE),
    of("sleep", SLEEP, Reconciled(End), RARE, Facts::Sleep).paged_by(SESSION_PAGE_SIZE),
    of(
        "heart-rate",
        MEASUREMENTS,
        Reconciled(Sample),
        // One every few seconds.
        Fetching::Days(1),
        Metrics(&[reads(metric::HEART_RATE, "beatsPerMinute").while_(Context::Motion)]),
    ),
    of(
        "heart-rate-variability",
        MEASUREMENTS,
        Reconciled(Sample),
        FREQUENT,
        Metrics(&[reads(metric::HRV, "rootMeanSquareOfSuccessiveDifferencesMilliseconds")]),
    ),
    of(
        "respiratory-rate-sleep-summary",
        MEASUREMENTS,
        Reconciled(Sample),
        RARE,
        Metrics(&[reads(metric::RESPIRATORY_RATE, "fullSleepStats.breathsPerMinute")
            .while_(Context::Always(metric::ASLEEP))]),
    ),
    of(
        "oxygen-saturation",
        MEASUREMENTS,
        Reconciled(Sample),
        FREQUENT,
        Metrics(&[reads(metric::OXYGEN_SATURATION, "percentage")]),
    ),
    of(
        "daily-resting-heart-rate",
        MEASUREMENTS,
        Reconciled(Date),
        RARE,
        Metrics(&[reads(metric::RESTING_HEART_RATE, "beatsPerMinute")]),
    ),
    of(
        "daily-heart-rate-variability",
        MEASUREMENTS,
        Reconciled(Date),
        RARE,
        Metrics(&[
            reads(metric::NIGHTLY_HRV, "averageHeartRateVariabilityMilliseconds"),
            reads(metric::DEEP_SLEEP_HRV, "deepSleepRootMeanSquareOfSuccessiveDifferencesMilliseconds"),
            reads(metric::NON_REM_HEART_RATE, "nonRemHeartRateBeatsPerMinute"),
        ]),
    ),
    of(
        "daily-oxygen-saturation",
        MEASUREMENTS,
        Reconciled(Date),
        RARE,
        Metrics(&[
            reads(metric::OXYGEN_SATURATION, "averagePercentage"),
            reads(metric::OXYGEN_SATURATION_LOWER_BOUND, "lowerBoundPercentage"),
        ]),
    ),
    of(
        "daily-respiratory-rate",
        MEASUREMENTS,
        Reconciled(Date),
        RARE,
        Metrics(&[reads(metric::NIGHTLY_RESPIRATORY_RATE, "breathsPerMinute")]),
    ),
    of(
        "daily-sleep-temperature-derivations",
        MEASUREMENTS,
        Reconciled(Date),
        RARE,
        Metrics(&[
            reads(metric::NIGHTLY_SKIN_TEMPERATURE, "nightlyTemperatureCelsius"),
            reads(metric::SKIN_TEMPERATURE_BASELINE, "baselineTemperatureCelsius"),
        ]),
    ),
    of("daily-heart-rate-zones", MEASUREMENTS, Reconciled(Date), RARE, Document),
    of(
        "weight",
        MEASUREMENTS,
        Reconciled(Sample),
        RARE,
        Metrics(&[reads(metric::WEIGHT, "weightGrams").per(1000.0)]),
    ),
    of("body-fat", MEASUREMENTS, Reconciled(Sample), RARE, Metrics(&[reads(metric::BODY_FAT, "percentage")])),
    of(
        "height",
        MEASUREMENTS,
        Reconciled(Sample),
        RARE,
        Metrics(&[reads(metric::HEIGHT, "heightMillimeters").per(10.0)]),
    ),
    of(
        "blood-glucose",
        MEASUREMENTS,
        Reconciled(Sample),
        RARE,
        MetricsAndDocument(&[reads(metric::BLOOD_GLUCOSE, "bloodGlucoseMilligramsPerDeciliter")]),
    ),
    of(
        "core-body-temperature",
        MEASUREMENTS,
        Reconciled(Sample),
        RARE,
        Metrics(&[reads(metric::CORE_BODY_TEMPERATURE, "temperatureCelsius")]),
    ),
    of("skin-temperature-sensors", MEASUREMENTS, BetaListed(Sample), FREQUENT, Document),
    of("heart-rate-notification", MEASUREMENTS, BetaListed(Start), RARE, Document),
    of("irregular-rhythm-notification", IRREGULAR_RHYTHM, Listed(LocalStart), RARE, Document),
    of("electrocardiogram", ECG, Listed(OpenStart), EVERYTHING, Document).paged_by(SESSION_PAGE_SIZE),
    of("mindfulness-session", MINDFULNESS, BetaReconciled(Start), RARE, Document),
    of(
        "nutrition-log",
        NUTRITION,
        Reconciled(LocalStart),
        RARE,
        MetricsAndDocument(&[reads(metric::ENERGY_INTAKE, "energy.kcal")]),
    ),
    of(
        "hydration-log",
        NUTRITION,
        Reconciled(LocalStart),
        RARE,
        Metrics(&[reads(metric::WATER_INTAKE, "amountConsumed.milliliters")]),
    ),
    of("profile", PROFILE, Endpoint::Account { optional: false }, Fetching::Snapshot, Facts::Account),
    of("settings", SETTINGS, Endpoint::Account { optional: false }, Fetching::Snapshot, Facts::Account),
    of("paired-devices", SETTINGS, Endpoint::PairedDevices, Fetching::Snapshot, Facts::Account)
        .paged_by(DEVICE_PAGE_SIZE),
    of(
        "irn-profile",
        IRREGULAR_RHYTHM,
        Endpoint::Account { optional: true },
        Fetching::Snapshot,
        Facts::Account,
    ),
];

const fn of(
    code: &'static str,
    scope: &'static str,
    endpoint: Endpoint,
    fetching: Fetching,
    facts: Facts,
) -> GoogleType {
    GoogleType { code, scope, endpoint, page_size: PAGE_SIZE, fetching, facts }
}

impl GoogleType {
    const fn paged_by(self, page_size: u32) -> Self {
        Self { page_size, ..self }
    }

    pub fn find(code: &str) -> Option<&'static Self> {
        TYPES.iter().find(|google| google.code == code)
    }

    /// Google's name of the type.
    pub fn data_type(&self) -> &'static str {
        self.code.strip_suffix(DAILY).unwrap_or(self.code)
    }

    /// The field of a point that holds the measurement, such as `heartRate` for `heart-rate`.
    pub fn field(&self) -> String {
        let mut words = self.data_type().split('-');
        let mut field = words.next().unwrap_or_default().to_owned();
        for word in words {
            let (initial, rest) = word.split_at(1);
            field.push_str(&initial.to_ascii_uppercase());
            field.push_str(rest);
        }
        field
    }

    pub fn is_granted(&self, scopes: &[&str]) -> bool {
        // Finding the workouts that have a track takes a scope of its own.
        let also = if matches!(self.endpoint, Endpoint::Tracks) { FITNESS } else { self.scope };
        scopes.contains(&self.scope) && scopes.contains(&also)
    }
}

/// Every scope the types need, in the form Google expects.
pub fn all_scopes() -> String {
    let mut scopes: Vec<&str> = Vec::new();
    for google in TYPES {
        if !scopes.contains(&google.scope) {
            scopes.push(google.scope);
        }
    }
    scopes.join(" ")
}
