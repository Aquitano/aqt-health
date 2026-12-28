use aqt_core::time::parse_instant;
use serde_json::json;
use wiremock::ResponseTemplate;

use super::*;
use crate::testing::{
    answer, answer_in_order, client, days as request_days, facts_json, form, json as respond, query,
    requests, server, settings,
};

fn normalize(stream: &str, points: &Value) -> Normalized {
    normalize_result(stream, points).unwrap()
}

fn normalize_result(stream: &str, points: &Value) -> Result<Normalized, ProviderError> {
    let settings = OAuthSettings {
        client_id: String::new(),
        client_secret: String::new(),
        redirect_uri: String::new(),
        token_url: String::new(),
        authorization_url: String::new(),
    };
    let google = Google::new(client(), "", settings);
    let field = if stream.ends_with(types::DAILY) { "rollupDataPoints" } else { "dataPoints" };
    let answer = answer(request_days("2026-04-01", "2026-04-01"), [json!({ field: points })]);
    google.normalize(stream, &answer)
}

fn interval(start: &str, end: &str) -> Value {
    json!({"startTime": format!("2026-04-01T{start}Z"), "endTime": format!("2026-04-01T{end}Z")})
}

#[test]
fn every_type_names_metrics_of_the_catalog_and_reads_only_what_it_documents() {
    let time = interval("10:00:00", "10:10:00");
    for google in TYPES.iter().filter(|google| google.fetching != crate::Fetching::Snapshot) {
        // A point without any value touches every metric the table names.
        let point = json!({google.field(): {"interval": time}, "civilStartTime": {}});
        normalize_or_refusal(google.code, &json!([point]));
    }
}

fn normalize_or_refusal(stream: &str, points: &Value) {
    let google = GoogleType::find(stream).unwrap();
    let field = if stream.ends_with(types::DAILY) { "rollupDataPoints" } else { "dataPoints" };
    let answer = answer(request_days("2026-04-01", "2026-04-01"), [json!({ field: points })]);
    if let Err(error) = read::read(google, &answer) {
        assert_eq!(error.kind, ErrorKind::InvalidAnswer, "{stream}: {error}");
    }
}

#[test]
fn the_time_of_a_point_decides_what_kind_of_fact_it_is() {
    let steps = json!([
        {"steps": {"interval": interval("10:00:00", "10:10:00"), "count": "812"}},
        // Google leaves out a count of zero.
        {"steps": {"interval": interval("10:10:00", "10:20:00")}},
    ]);
    assert_eq!(
        facts_json(&normalize("steps", &steps)),
        json!([{"type": "interval", "metric": "steps", "start": "2026-04-01T10:00:00Z",
                "end": "2026-04-01T10:10:00Z", "value": 812.0}])
    );
    let pulse = json!([{"heartRate": {
        "sampleTime": {"physicalTime": "2026-04-01T10:00:00.5Z"}, "beatsPerMinute": "61",
        "metadata": {"motionContext": "SEDENTARY"},
    }}]);
    assert_eq!(
        facts_json(&normalize("heart-rate", &pulse)),
        json!([{"type": "sample", "metric": "heart_rate", "context": "resting",
                "at": "2026-04-01T10:00:00.500Z", "value": 61.0}])
    );
    let total = json!([{
        "civilStartTime": {"date": {"year": 2026, "month": 4, "day": 1}},
        "distance": {"millimetersSum": "5120500"},
    }]);
    assert_eq!(
        facts_json(&normalize("distance:daily", &total)),
        json!([{"type": "daily", "metric": "distance", "date": "2026-04-01", "value": 5120.5}])
    );
}

#[test]
fn a_reading_without_its_value_is_reported() {
    let time = json!({"physicalTime": "2026-04-01T07:00:00Z"});
    let error = normalize_result(
        "weight",
        &json!([
            {"dataPointName": "users/me/dataTypes/weight/dataPoints/1", "weight": {"sampleTime": time}},
            {"weight": {"sampleTime": time, "weightGrams": 80136.0}},
        ]),
    )
    .expect_err("a partial day must not replace its previous facts");
    assert_eq!(error.message, "Google Health weight: cannot read 1 of its items: the point has no value");
}

#[test]
fn an_amount_that_is_no_number_is_not_taken_for_zero() {
    let steps = json!([
        {"steps": {"interval": interval("07:00:00", "07:05:00"), "count": "many"}},
        {"steps": {"interval": interval("08:00:00", "08:05:00"), "count": "80"}},
        {"steps": {"interval": interval("09:00:00", "09:05:00")}},
    ]);
    let error = normalize_result("steps", &steps).unwrap_err();
    assert_eq!(error.message, "Google Health steps: cannot read 1 of its items: count is not a number");
}

#[test]
fn an_unreadable_point_of_another_day_does_not_hold_up_the_requested_one() {
    let ecg = |interval: Value| json!({"electrocardiogram": {"interval": interval}});
    let points =
        json!([ecg(interval("07:00:00", "07:01:00")), ecg(json!({"startTime": "2026-04-02T07:00:00Z"}))]);
    assert_eq!(facts_json(&normalize("electrocardiogram", &points)).as_array().map(Vec::len), Some(1));
    let requested = json!([ecg(json!({"startTime": "2026-04-01T07:00:00Z"}))]);
    assert!(normalize_result("electrocardiogram", &requested).is_err());
}

#[test]
fn a_day_with_activity_has_zero_minutes_at_the_levels_google_leaves_out() {
    let minutes = json!([{
        "civilStartTime": {"date": {"year": 2026, "month": 4, "day": 1}},
        "activeMinutes": {"activeMinutesRollupByActivityLevel": [{"activityLevel": "LIGHT", "activeMinutesSum": "212"}]},
    }]);
    let facts = facts_json(&normalize("active-minutes:daily", &minutes));
    let values: Vec<_> =
        facts.as_array().unwrap().iter().map(|fact| (&fact["metric"], &fact["value"])).collect();
    assert_eq!(
        values,
        [
            (&json!("light_minutes"), &json!(212.0)),
            (&json!("moderate_minutes"), &json!(0.0)),
            (&json!("vigorous_minutes"), &json!(0.0)),
        ]
    );
}

#[test]
fn a_night_keeps_its_stages_inside_of_it_and_googles_summary() {
    let night = json!([{
        "dataPointName": "users/me/dataTypes/sleep/dataPoints/1066",
        "sleep": {
            "interval": {"startTime": "2026-03-31T22:00:00Z", "endTime": "2026-04-01T06:00:00Z"},
            "stages": [
                {"type": "LIGHT", "startTime": "2026-03-31T21:59:30Z", "endTime": "2026-03-31T23:00:00Z"},
                {"type": "DEEP", "startTime": "2026-03-31T23:00:00Z", "endTime": "2026-04-01T06:00:00Z"},
                {"type": "AWAKE", "startTime": "2026-04-01T06:00:00Z", "endTime": "2026-04-01T06:01:00Z"},
            ],
            "summary": {"minutesInSleepPeriod": "480", "minutesAsleep": "450",
                        "stagesSummary": [{"type": "DEEP", "minutes": "420", "count": "3"}]},
        },
    }]);
    assert_eq!(
        facts_json(&normalize("sleep", &night)),
        json!([{"type": "sleep", "start": "2026-03-31T22:00:00Z", "end": "2026-04-01T06:00:00Z", "data": {
            "stages": [
                {"stage": "light", "start": "2026-03-31T22:00:00Z", "end": "2026-03-31T23:00:00Z"},
                {"stage": "deep", "start": "2026-03-31T23:00:00Z", "end": "2026-04-01T06:00:00Z"},
            ],
            "summary": {"inBedSeconds": 28_800, "asleepSeconds": 27_000, "deepSeconds": 25_200,
                        "efficiencyPercent": 93.75},
        }}])
    );
}

#[test]
fn the_newest_version_of_a_workout_counts() {
    let run = |title: &str, updated: &str| {
        json!({"dataPointName": "users/me/dataTypes/exercise/dataPoints/7", "exercise": {
            "interval": interval("17:00:00", "18:00:00"), "exerciseType": "RUNNING", "displayName": title,
            "updateTime": updated,
            "metricsSummary": {"caloriesKcal": 612.0, "distanceMillimeters": 10_250_000.0, "steps": "9800"},
        }})
    };
    let runs = json!([run("Evening run", "2026-04-01T20:00:00Z"), run("Run", "2026-04-01T18:05:00Z")]);
    let facts = facts_json(&normalize("exercise", &runs));
    assert_eq!(facts.as_array().map(Vec::len), Some(1));
    assert_eq!(facts[0]["data"]["title"], "Evening run");
    assert_eq!(facts[0]["data"]["activity"], "running");
    assert_eq!(facts[0]["data"]["distanceMeters"], 10_250.0);
    assert_eq!(facts[0]["data"]["details"]["metricsSummary"]["steps"], "9800");
}

#[tokio::test(start_paused = true)]
async fn follows_the_pages_of_a_type() {
    let server = server().await;
    answer_in_order(&server, [respond(json!({"nextPageToken": "p2"})), respond(json!({"dataPoints": []}))])
        .await;
    let google = Google::new(client(), &server.uri(), settings(&server));
    let request = request_days("2026-04-01", "2026-04-07");
    let pages = google.fetch("steps", &request, "token").await.unwrap();
    assert_eq!(pages.len(), 2);
    let sent = requests(&server).await;
    assert_eq!(sent[0].url.path(), "/v4/users/me/dataTypes/steps/dataPoints:reconcile");
    assert_eq!(sent[0].headers["authorization"], "Bearer token");
    assert_eq!(
        query(&sent[0])["filter"],
        r#"steps.interval.start_time >= "2026-04-01T00:00:00Z" AND steps.interval.start_time < "2026-04-08T00:00:00Z""#
    );
    assert_eq!(query(&sent[1])["pageToken"], "p2");
}

#[test]
fn a_filter_by_local_time_reaches_a_day_further_on_both_sides() {
    let day = NaiveDate::from_ymd_opt(2026, 4, 1).unwrap();
    assert_eq!(
        filter("nutrition-log", Time::LocalStart, day, day),
        r#"nutrition_log.interval.civil_start_time >= "2026-03-31" AND nutrition_log.interval.civil_start_time < "2026-04-03""#
    );
}

#[tokio::test(start_paused = true)]
async fn fetches_the_track_of_workouts_with_gps() {
    let server = server().await;
    let workout = |id: u32, day: &str, gps: bool| {
        json!({"dataPointName": format!("users/me/dataTypes/exercise/dataPoints/{id}"), "exercise": {
            "interval": {"startTime": format!("{day}T17:00:00Z"), "endTime": format!("{day}T18:00:00Z")},
            "exerciseMetadata": {"hasGps": gps},
        }})
    };
    let workouts =
        [workout(1, "2026-04-01", true), workout(2, "2026-04-01", false), workout(3, "2026-03-31", true)];
    let tcx = ResponseTemplate::new(200).set_body_string("<TrainingCenterDatabase/>");
    answer_in_order(&server, [respond(json!({"dataPoints": workouts})), tcx]).await;
    let google = Google::new(client(), &server.uri(), settings(&server));
    let request = request_days("2026-04-01", "2026-04-01");
    let pages = google.fetch("exercise-tcx", &request, "token").await.unwrap();
    let received_at = parse_instant("2026-04-02T00:00:00Z").unwrap();
    let normalized = google.normalize("exercise-tcx", &Answer { request, received_at, pages }).unwrap();
    assert_eq!(
        facts_json(&normalized),
        json!([{"type": "document", "kind": "track", "start": "2026-04-01T17:00:00Z",
                "end": "2026-04-01T18:00:00Z", "data": {"tcx": "<TrainingCenterDatabase/>"}}])
    );
}

#[tokio::test(start_paused = true)]
async fn reports_what_google_says_about_a_refused_request() {
    let server = server().await;
    let refusal =
        ResponseTemplate::new(400).set_body_json(json!({"error": {"message": "Invalid filter for token"}}));
    answer_in_order(&server, [refusal]).await;
    let google = Google::new(client(), &server.uri(), settings(&server));
    let error = google.fetch("steps", &request_days("2026-04-01", "2026-04-01"), "token").await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Rejected);
    assert_eq!(
        error.message,
        "Google Health v4/users/me/dataTypes/steps/dataPoints:reconcile: HTTP 400, Invalid filter for [token]"
    );
}

#[tokio::test]
async fn a_refresh_keeps_the_token_that_google_does_not_replace() {
    let server = server().await;
    let invalid = ResponseTemplate::new(400).set_body_json(json!({"error": "invalid_grant"}));
    answer_in_order(&server, [respond(json!({"access_token": "new", "expires_in": 3599})), invalid]).await;
    let google = Google::new(client(), &server.uri(), settings(&server));
    let Access::OAuth(oauth) = google.access() else { panic!("Google uses OAuth") };
    let now = parse_instant("2026-04-01T00:00:00Z").unwrap();

    let granted = oauth.refresh("old", now).await.unwrap();
    assert_eq!((&*granted.tokens.access, &*granted.tokens.refresh), ("new", "old"));
    assert_eq!(granted.expires_at, now + TimeDelta::seconds(3599));
    assert_eq!(form(&requests(&server).await[0])["grant_type"], "refresh_token");

    let error = oauth.refresh("dead", now).await.err().unwrap();
    assert_eq!(error.kind, ErrorKind::CredentialsRefused);
}

#[test]
fn a_scope_grants_the_streams_it_covers() {
    let google = Google::new(client(), "", {
        let empty = String::new;
        OAuthSettings {
            client_id: empty(),
            client_secret: empty(),
            redirect_uri: empty(),
            token_url: empty(),
            authorization_url: empty(),
        }
    });
    let location = "https://www.googleapis.com/auth/googlehealth.location.readonly";
    assert_eq!(google.granted(location), Vec::<&str>::new());
    assert!(google.granted(&format!("{location} {}", types::FITNESS)).contains(&"exercise-tcx"));
    assert_eq!(google.granted(&types::all_scopes()).len(), TYPES.len());
}
