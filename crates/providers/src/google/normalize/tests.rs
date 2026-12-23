use std::collections::BTreeSet;

use serde_json::json;

use super::super::data_type::TYPES;
use super::*;
use crate::testing::at;

fn fetched(code: &str, points: Vec<Value>) -> Fetched {
    let google = TYPES.iter().find(|google| google.code == code).unwrap();
    normalize(google, points, at("2026-04-02T10:00:00Z"))
}

fn records(code: &str, points: Vec<Value>) -> Value {
    serde_json::to_value(fetched(code, points).records).unwrap()
}

fn ids(fetched: &Fetched) -> Vec<&str> {
    fetched.records.iter().filter_map(Record::provider_record_id).collect()
}

#[test]
fn measurements_become_samples_in_the_stored_unit() {
    let active = json!({ "beatsPerMinute": "91", "metadata": { "motionContext": "ACTIVE" } });
    let hrv = json!({ "rootMeanSquareOfSuccessiveDifferencesMilliseconds": 42.7 });
    let breaths =
        json!({ "deepSleepStats": { "breathsPerMinute": 13 }, "fullSleepStats": { "breathsPerMinute": 14 } });
    let table = [
        ("heart-rate", active, "heart_rate", 91.0, Some("active")),
        ("weight", json!({ "weightGrams": 82_400.0 }), "weight", 82.4, None),
        ("height", json!({ "heightMillimeters": "1801" }), "height", 180.1, None),
        ("heart-rate-variability", hrv, "hrv_rmssd", 42.7, Some("unknown")),
        ("respiratory-rate-sleep-summary", breaths, "respiratory_rate", 14.0, Some("sleep")),
    ];
    for (code, mut body, metric, value, context) in table {
        body["sampleTime"] = json!({ "physicalTime": "2026-04-01T07:00:00Z" });
        let fetched = fetched(code, vec![json!({ "dataPointName": "reading", field_name(code): body })]);
        let expected = Record::Scalar(wire::ScalarSample {
            provider_record_id: Some("reading".to_owned()),
            measured_at: "2026-04-01T07:00:00Z".to_owned(),
            metric_type: metric.to_owned(),
            value,
            unit: None,
            context: context.map(str::to_owned),
            segment: None,
        });
        assert_eq!(fetched.records[0], expected);
        assert!(fetched.groups.is_empty());
    }
}

fn heart_rate(bpm: &str) -> Value {
    let time = json!({ "physicalTime": "2026-04-01T08:30:00Z" });
    json!({ "heartRate": { "sampleTime": time, "beatsPerMinute": bpm } })
}

#[test]
fn different_readings_of_one_instant_get_separate_ids_and_equal_ones_share_theirs() {
    let first = fetched("heart-rate", ["61", "62", "61"].map(heart_rate).into());
    let time_id = "heart-rate:2026-04-01T08:30:00Z:none";
    let first_ids = ids(&first);
    assert_eq!((first_ids[0], first_ids[2]), (time_id, time_id));
    assert_eq!(first_ids[1], format!("{time_id}:5830e48f585ed553"));
    assert!(
        first_ids
            .iter()
            .all(|id| first.groups[*id] == SnapshotGroup { key: time_id.to_owned(), complete: true })
    );

    let reordered = fetched("heart-rate", ["62", "61", "61"].map(heart_rate).into());
    assert_eq!(ids(&reordered), [first_ids[1], time_id, time_id]);
}

fn glucose(value: f64, meal: Option<&str>) -> Value {
    let mut reading = json!({
        "sampleTime": { "physicalTime": "2026-04-01T08:30:00Z" },
        "bloodGlucoseMilligramsPerDeciliter": value,
    });
    if let Some(meal) = meal {
        reading["mealType"] = meal.into();
    }
    json!({ "bloodGlucose": reading })
}

#[test]
fn glucose_details_keep_their_ids_when_a_meal_changes() {
    let sorted = |fetched: &Fetched| ids(fetched).into_iter().map(str::to_owned).collect::<BTreeSet<_>>();
    let original = fetched("blood-glucose", vec![glucose(95.0, Some("BREAKFAST")), glucose(90.0, None)]);
    let corrected = fetched("blood-glucose", vec![glucose(90.0, None), glucose(95.0, None)]);
    assert_eq!(sorted(&original), sorted(&corrected));
    for pair in ids(&corrected).chunks(2) {
        assert_eq!(format!("{}:detail", pair[0]), pair[1]);
    }

    let two_meals =
        fetched("blood-glucose", vec![glucose(95.0, Some("BREAKFAST")), glucose(95.0, Some("LUNCH"))]);
    let one_meal = fetched("blood-glucose", vec![glucose(95.0, Some("LUNCH")), glucose(95.0, None)]);
    assert_eq!(sorted(&two_meals).len(), 3);
    assert_eq!(sorted(&two_meals), sorted(&one_meal));
}

#[test]
fn an_unnamed_reading_without_a_value_defers_its_instant_but_not_the_named_ones() {
    let mut named = glucose(100.0, None);
    named["dataPointName"] = "named".into();
    let mut later = glucose(80.0, None);
    later["bloodGlucose"]["sampleTime"]["physicalTime"] = "2026-04-01T09:00:00Z".into();
    let fetched = fetched("blood-glucose", vec![glucose(95.0, None), glucose(-1.0, None), named, later]);

    assert!(fetched.has_deferred_records);
    let later_id = "blood-glucose:2026-04-01T09:00:00Z:none";
    assert_eq!(ids(&fetched), ["named", "named:detail", later_id, &format!("{later_id}:detail")]);
    assert_eq!(fetched.groups.len(), 2);
}

#[test]
fn a_night_has_a_summary_and_a_nap_has_none() {
    let stage =
        |kind: &str, start: &str, end: &str| json!({ "type": kind, "startTime": start, "endTime": end });
    let point = |is_nap: bool| {
        json!({
            "dataPointName": "night",
            "sleep": {
                "interval": { "startTime": "2026-03-31T22:30:00Z", "endTime": "2026-04-01T06:30:00Z" },
                "stages": [
                    stage("OUT_OF_BED", "2026-03-31T22:30:00Z", "2026-03-31T22:42:00Z"),
                    stage("LIGHT", "2026-03-31T22:42:00Z", "2026-04-01T06:30:00Z"),
                ],
                "metadata": { "mainSleep": !is_nap, "nap": is_nap },
                "summary": {
                    "minutesInSleepPeriod": "480",
                    "minutesAsleep": "440",
                    "stagesSummary": [
                        { "type": "AWAKE", "minutes": "40", "count": "14" },
                        { "type": "DEEP", "minutes": "90", "count": "4" },
                    ],
                },
            },
        })
    };
    let session = json!({
        "type": "sleep_session",
        "providerRecordId": "night",
        "startAt": "2026-03-31T22:30:00Z",
        "endAt": "2026-04-01T06:30:00Z",
        "stages": [{ "stage": "light", "startAt": "2026-03-31T22:42:00Z", "endAt": "2026-04-01T06:30:00Z" }],
    });
    let summary = json!({
        "type": "sleep_summary",
        "providerRecordId": "night:summary",
        "startAt": "2026-03-31T22:30:00Z",
        "endAt": "2026-04-01T06:30:00Z",
        "timeInBedSeconds": 28_800,
        "totalSleepSeconds": 26_400,
        "deepSleepSeconds": 5_400,
        "sleepEfficiencyPercent": 440.0 * 100.0 / 480.0,
        "wakeupCount": 14,
    });
    assert_eq!(records("sleep", vec![point(false)]), json!([session, summary]));
    assert_eq!(records("sleep", vec![point(true)]), json!([session]));
}

#[test]
fn daily_values_keep_googles_date_and_implausible_ones_are_dropped() {
    let point = json!({
        "dailyOxygenSaturation": {
            "date": { "year": 2026, "month": 4, "day": 1 },
            "averagePercentage": 96.4,
            "lowerBoundPercentage": 12.0,
        },
    });
    assert_eq!(
        records("daily-oxygen-saturation", vec![point]),
        json!([{
            "type": "daily_metric",
            "providerRecordId": "daily-oxygen-saturation:2026-04-01:oxygen_saturation",
            "date": "2026-04-01",
            "metricType": "oxygen_saturation",
            "value": 96.4,
        }]),
    );
}

#[test]
fn a_second_value_of_a_day_shares_the_id_of_the_first() {
    let zones = |max: &str| {
        let zone = json!({ "heartRateZoneType": "PEAK", "maxBeatsPerMinute": max });
        let date = json!({ "year": 2026, "month": 4, "day": 1 });
        json!({ "dailyHeartRateZones": { "date": date, "heartRateZones": [zone] } })
    };
    let fetched = fetched("daily-heart-rate-zones", vec![zones("180"), zones("181")]);
    assert_eq!(ids(&fetched), ["daily-heart-rate-zones:2026-04-01T00:00:00Z:none"; 2]);
}

#[test]
fn the_newest_version_of_a_workout_wins() {
    let version = |title: &str, updated: &str| {
        let interval = json!({ "startTime": "2026-04-01T08:00:00Z", "endTime": "2026-04-01T09:00:00Z" });
        let exercise = json!({ "interval": interval, "displayName": title, "updateTime": updated });
        json!({ "dataPointName": "run", "exercise": exercise })
    };
    let newest = version("Evening run", "2026-04-02T08:00:00.123456Z");
    let fetched = fetched("exercise", vec![newest.clone(), version("Run", "2026-04-01T10:00:00Z")]);

    let [Record::Workout(workout)] = &fetched.records[..] else { panic!("{:?}", fetched.records) };
    assert_eq!((&*workout.provider_record_id, &*workout.title), ("run", "Evening run"));
    assert_eq!(workout.details.as_ref(), newest["exercise"].as_object());
    assert_eq!(fetched.changed_at["run"], at("2026-04-02T08:00:00.123456Z"));
    assert_eq!(fetched.source_records.len(), 2);
}
