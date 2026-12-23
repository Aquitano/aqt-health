use serde_json::json;

use super::*;
use crate::testing::at;

fn to_json(records: &[Record]) -> Value {
    serde_json::to_value(records).unwrap()
}

/// The ID and value of each sample of one weighing.
fn weighing(measures: &Value) -> Vec<(String, f64)> {
    let group = json!({ "grpid": 123, "date": 1_775_001_600, "measures": measures });
    let samples = measure_group(&group).into_iter().map(|record| match record {
        Record::Scalar(sample) => (sample.provider_record_id.unwrap(), sample.value),
        other => panic!("{other:?} is not a sample"),
    });
    samples.collect()
}

#[test]
fn a_weighing_becomes_one_sample_per_metric_and_a_repeated_measure_replaces_the_first() {
    let measures = json!([
        { "type": 1, "value": 79_000, "unit": -3 },
        { "type": 6, "value": 214, "unit": -1 },
        { "type": 1, "value": 80_136, "unit": -3 },
        { "type": 77, "value": 40_068, "unit": -3 },
        { "type": 135, "value": 98, "unit": 0 },
        { "type": 170, "value": 9 },
        { "type": 175, "value": 32, "unit": -1, "zone": "left_arm" },
        { "type": 175, "value": 34, "unit": -1, "zone": "left_arm" },
        { "type": 175, "value": 36, "unit": -1, "zone": "right_arm" },
        { "type": 175, "value": 36, "unit": -1, "zone": "tail" },
        { "type": 8, "value": 0, "unit": 0 },
    ]);
    let expected = [
        ("weight", 80.136),
        ("body_fat", 21.4),
        ("visceral_fat", 9.0),
        ("segmental_muscle_mass:left_arm", 3.4),
        ("segmental_muscle_mass:right_arm", 3.6),
        ("water", 50.0),
    ];
    assert_eq!(
        weighing(&measures),
        expected.map(|(id, value)| (format!("withings:measure:123:{id}"), value))
    );
}

#[test]
fn a_pulse_belongs_to_the_blood_pressure_measured_with_it() {
    let measures = |types: &[(i32, i32)]| {
        let measures: Vec<_> =
            types.iter().map(|(kind, value)| json!({ "type": kind, "value": value })).collect();
        let group = json!({ "grpid": 456, "created": 1_775_001_600, "measures": measures });
        to_json(&super::measures(&[group]))
    };
    let blood_pressure = json!([{
        "type": "blood_pressure",
        "providerRecordId": "withings:measure:456:bp",
        "measuredAt": "2026-04-01T00:00:00Z",
        "systolicMmhg": 120,
        "diastolicMmhg": 80,
        "heartRateBpm": 62,
    }]);
    assert_eq!(measures(&[(11, 62), (9, 80), (10, 120)]), blood_pressure);
    assert_eq!(measures(&[(9, 80), (10, 120), (11, 62)]), blood_pressure);
    let pulse = json!([{
        "type": "scalar",
        "providerRecordId": "withings:measure:456:heart_rate",
        "measuredAt": "2026-04-01T00:00:00Z",
        "metricType": "heart_rate",
        "value": 62.0,
        "context": "general",
    }]);
    assert_eq!(measures(&[(10, 120), (11, 62)]), pulse);
    assert_eq!(measures(&[(10, 120)]), json!([]));
}

#[test]
fn a_day_becomes_a_step_interval_and_a_summary() {
    let days = [
        json!({
            "date": "2026-04-01",
            "steps": 1234,
            "distance": 800.5,
            "calories": 310,
            "elevation": -1,
            "active": 60,
            "hr_average": 74,
            "hr_max": 300,
        }),
        json!({ "date": "2026-04-02", "steps": 0 }),
        json!({ "date": "yesterday", "steps": 10 }),
    ];
    assert_eq!(
        to_json(&activity(&days)),
        json!([
            {
                "type": "step_interval",
                "providerRecordId": "withings:activity:2026-04-01",
                "startAt": "2026-04-01T00:00:00Z",
                "endAt": "2026-04-02T00:00:00Z",
                "steps": 1234,
            },
            {
                "type": "activity_summary",
                "providerRecordId": "withings:activity:2026-04-01:summary",
                "date": "2026-04-01",
                "distanceMeters": 800.5,
                "activeEnergyKcal": 310.0,
                "activeMinutes": 60,
                "averageHeartRateBpm": 74,
            },
        ]),
    );
}

#[test]
fn a_sleep_summary_reads_the_older_names_of_a_field_too() {
    let night = |data: Value| json!({ "startdate": 1_775_001_600, "enddate": 1_775_023_200, "data": data });
    let older_names = json!({
        "total_sleep_time": 18_000,
        "asleepduration": 1,
        "durationtosleep": 600,
        "sleep_efficiency": 83.3,
        "sleep_score": 188,
        "waso": -1,
        "rr_average": 14,
        "hr_min": 48,
    });
    let nights = [night(older_names), night(json!({ "sleep_score": 101 }))];
    assert_eq!(
        to_json(&sleep_summary(&nights)),
        json!([{
            "type": "sleep_summary",
            "providerRecordId": "withings:sleep-summary:1775001600:1775023200:summary",
            "startAt": "2026-04-01T00:00:00Z",
            "endAt": "2026-04-01T06:00:00Z",
            "totalSleepSeconds": 18_000,
            "sleepEfficiencyPercent": 83.3,
            "sleepLatencySeconds": 600,
            "hrMinBpm": 48,
            "rrAverage": 14.0,
        }]),
    );
}

#[test]
fn a_night_across_midnight_belongs_to_the_window_it_ends_in() {
    let night = [
        json!({ "startdate": 1_775_088_000, "enddate": 1_775_106_000, "state": 2,
                "hr": { "1775088000": 56, "1775088060": 10 } }),
        json!({ "startdate": 1_775_077_200, "enddate": 1_775_088_000, "state": 1,
                "hr": { "1775077200": 58, "1775088000": 57 } }),
    ];
    let first_day = sleep(&night, at("2026-04-01T00:00:00Z"), at("2026-04-02T00:00:00Z"));
    assert_eq!(first_day.len(), 1);
    assert_eq!(first_day[0].provider_record_id(), Some("withings:sleep:hr:1775077200"));

    let second_day = sleep(&night, at("2026-04-02T00:00:00Z"), at("2026-04-03T00:00:00Z"));
    assert_eq!(
        to_json(&second_day),
        json!([
            {
                "type": "sleep_session",
                "providerRecordId": "withings:sleep:1775077200:1775106000",
                "startAt": "2026-04-01T21:00:00Z",
                "endAt": "2026-04-02T05:00:00Z",
                "stages": [
                    { "stage": "light", "startAt": "2026-04-01T21:00:00Z", "endAt": "2026-04-02T00:00:00Z" },
                    { "stage": "deep", "startAt": "2026-04-02T00:00:00Z", "endAt": "2026-04-02T05:00:00Z" },
                ],
            },
            {
                "type": "scalar",
                "providerRecordId": "withings:sleep:hr:1775088000",
                "measuredAt": "2026-04-02T00:00:00Z",
                "metricType": "heart_rate",
                "value": 56.0,
                "context": "sleep",
            },
        ]),
    );
}

#[test]
fn states_without_an_end_last_until_the_next_one_and_a_long_gap_splits_the_night() {
    let states = [
        json!({ "timestamp": "2026-04-01T00:00:00Z", "value": { "state": 1 } }),
        json!({ "timestamp": 1_775_005_200, "value": 2 }),
        json!({ "startdate": "2026-04-01T05:00:00Z", "data": { "state": 3 } }),
        json!({ "timestamp": "2026-04-01T06:00:00Z", "state": 7 }),
        json!({ "timestamp": "2026-04-01T06:30:00Z" }),
    ];
    let sessions = sleep(&states, at("2026-04-01T00:00:00Z"), at("2026-04-02T00:00:00Z"));
    let stages: Vec<_> =
        sessions.iter().map(|session| to_json(std::slice::from_ref(session))[0]["stages"].clone()).collect();
    assert_eq!(
        stages,
        [
            json!([{ "stage": "light", "startAt": "2026-04-01T00:00:00Z", "endAt": "2026-04-01T01:00:00Z" }]),
            json!([
                { "stage": "rem", "startAt": "2026-04-01T05:00:00Z", "endAt": "2026-04-01T06:00:00Z" },
                { "stage": "unknown", "startAt": "2026-04-01T06:00:00Z", "endAt": "2026-04-01T06:30:00Z" },
            ]),
        ],
    );
}
