use aqt_core::time::parse_instant;
use serde_json::json;

use super::*;
use crate::testing::{
    answer, answer_in_order, client, days as request_days, facts_json, form, json as respond, requests,
    server, settings,
};

fn normalize(stream: &str, field: &str, records: &Value) -> Value {
    let answer =
        answer(request_days("2026-04-01", "2026-04-01"), [json!({"status": 0, "body": { field: records }})]);
    let reading = withings("").normalize(stream, &answer).unwrap();
    facts_json(&reading)
}

fn withings(url: &str) -> Withings {
    let empty = String::new;
    let settings = OAuthSettings {
        client_id: empty(),
        client_secret: empty(),
        redirect_uri: empty(),
        token_url: empty(),
        authorization_url: empty(),
    };
    Withings::new(client(), url, settings)
}

/// Metric or metric and segment, with the value.
fn values(facts: &Value) -> Vec<(String, f64)> {
    let name = |fact: &Value| match fact["segment"].as_str() {
        Some(segment) => format!("{}/{segment}", fact["metric"].as_str().unwrap()),
        None => fact["metric"].as_str().unwrap().to_owned(),
    };
    facts.as_array().unwrap().iter().map(|fact| (name(fact), fact["value"].as_f64().unwrap())).collect()
}

fn named(values: &[(&str, f64)]) -> Vec<(String, f64)> {
    values.iter().map(|(name, value)| ((*name).to_owned(), *value)).collect()
}

#[test]
fn a_weighing_becomes_one_sample_per_metric() {
    let group = json!([{"grpid": 123, "date": 1_775_001_600, "measures": [
        {"type": 1, "value": 80_136, "unit": -3},
        {"type": 77, "value": 40_068, "unit": -3},
        {"type": 4, "value": 181, "unit": -2},
        {"type": 175, "value": 32, "unit": -1, "position": 3},
        {"type": 175, "value": 36, "unit": -1, "position": 2},
        {"type": 8, "value": 0, "unit": 0},
    ]}]);
    assert_eq!(
        values(&normalize(MEASURES, "measuregrps", &group)),
        named(&[
            ("weight", 80.136),
            ("height", 181.0),
            ("segmental_muscle_mass/left_arm", 3.2),
            ("segmental_muscle_mass/right_arm", 3.6),
            ("body_water", 50.0),
        ])
    );
}

#[test]
fn a_day_of_activity_becomes_daily_values_in_minutes() {
    let days = json!([
        {"date": "2026-04-01", "steps": 1234, "distance": 800.5, "soft": 5400, "intense": 90, "elevation": 0},
        {"date": "2026-04-02", "steps": 10},
    ]);
    assert_eq!(
        values(&normalize(ACTIVITY, "activities", &days)),
        named(&[("steps", 1234.0), ("distance", 800.5), ("light_minutes", 90.0), ("vigorous_minutes", 1.5)])
    );
}

#[test]
fn a_night_across_midnight_belongs_to_the_day_it_ends_on() {
    let hour = |at: &str| parse_instant(&format!("2026-{at}:00Z")).unwrap().timestamp();
    let (light, deep) = (hour("03-31T21:00"), hour("04-01T00:00"));
    let segments = json!([
        {"startdate": deep, "enddate": hour("04-01T05:00"), "state": 2, "hr": {deep.to_string(): 56}},
        {"startdate": light, "enddate": deep, "state": 1, "hr": {light.to_string(): 58}},
        // It came with both days.
        {"startdate": light, "enddate": deep, "state": 1},
        // The next night, cut off by the end of what was fetched.
        {"startdate": hour("04-01T22:00"), "enddate": hour("04-02T01:00"), "state": 1},
    ]);
    assert_eq!(
        normalize(SLEEP, "series", &segments),
        json!([
            {"type": "sleep", "start": "2026-03-31T21:00:00Z", "end": "2026-04-01T05:00:00Z", "data": {"stages": [
                {"stage": "light", "start": "2026-03-31T21:00:00Z", "end": "2026-04-01T00:00:00Z"},
                {"stage": "deep", "start": "2026-04-01T00:00:00Z", "end": "2026-04-01T05:00:00Z"},
            ]}},
            {"type": "sample", "metric": "heart_rate", "context": "sleep", "at": "2026-04-01T00:00:00Z", "value": 56.0},
        ])
    );
}

#[test]
fn a_summary_leaves_out_what_the_device_did_not_measure() {
    let night = json!([{"id": 9, "startdate": 1_775_001_600, "enddate": 1_775_023_200, "data": {
        "total_sleep_time": 18_000, "sleep_efficiency": 0.83, "sleep_score": 188, "waso": -1, "hr_min": 48,
        "rr_average": 0,
    }}]);
    assert_eq!(
        normalize(SLEEP_SUMMARY, "series", &night)[0]["data"],
        json!({"summary": {"asleepSeconds": 18_000, "efficiencyPercent": 83.0, "minHeartRateBpm": 48}})
    );
}

#[test]
fn an_unreadable_night_of_a_day_around_does_not_hold_up_the_requested_one() {
    // The first one ends on April 2 and has no start.
    let nights = json!([
        {"id": 8, "enddate": 1_775_109_600, "data": {"total_sleep_time": 18_000}},
        {"id": 9, "startdate": 1_775_001_600, "enddate": 1_775_023_200, "data": {"total_sleep_time": 18_000}},
    ]);
    let facts = normalize(SLEEP_SUMMARY, "series", &nights);
    assert_eq!(facts.as_array().map(Vec::len), Some(1));
}

#[tokio::test(start_paused = true)]
async fn asks_for_sleep_day_by_day_and_for_the_days_around() {
    let server = server().await;
    answer_in_order(&server, (0..3).map(|_| respond(json!({"status": 0, "body": {"series": []}})))).await;
    let request = request_days("2026-04-01", "2026-04-01");
    withings(&server.uri()).fetch(SLEEP, &request, "token").await.unwrap();
    let sent: Vec<_> = requests(&server).await.iter().map(form).collect();
    let starts: Vec<_> = sent.iter().map(|form| form["startdate"].as_str()).collect();
    assert_eq!(starts, ["1774915200", "1775001600", "1775088000"]);
    assert_eq!(sent[0]["enddate"], "1775001599");
}

#[tokio::test(start_paused = true)]
async fn the_status_in_the_body_tells_a_limit_from_a_refused_token() {
    let server = server().await;
    let status = |status: i64| respond(json!({"status": status, "error": "about token"}));
    answer_in_order(&server, [status(601), status(401)]).await;
    let request = request_days("2026-04-01", "2026-04-01");
    let error = withings(&server.uri()).fetch(MEASURES, &request, "token").await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unauthorized);
    assert_eq!(error.message, "Withings v2/measure: HTTP 200, status 401: about [token]");
    assert_eq!(requests(&server).await.len(), 2);
}

#[tokio::test]
async fn a_dead_refresh_token_is_told_from_other_errors_by_its_text() {
    let server = server().await;
    let failure = |status: i64, error: &str| respond(json!({"status": status, "body": {}, "error": error}));
    let dead = failure(503, "Invalid Params: invalid refresh_token");
    answer_in_order(&server, [dead, failure(503, "Invalid Params: client_id")]).await;
    let withings = Withings::new(client(), "", settings(&server));
    let Access::OAuth(oauth) = withings.access() else { panic!("Withings uses OAuth") };
    let now = parse_instant("2026-04-01T00:00:00Z").unwrap();
    assert_eq!(oauth.refresh("dead", now).await.err().unwrap().kind, ErrorKind::CredentialsRefused);
    assert_eq!(oauth.refresh("fine", now).await.err().unwrap().kind, ErrorKind::Rejected);
    assert_eq!(form(&requests(&server).await[0])["action"], "requesttoken");
}

#[tokio::test]
async fn a_connection_belongs_to_the_user_of_the_answer() {
    let server = server().await;
    let body = json!({"userid": 4711, "access_token": "a", "refresh_token": "r", "expires_in": 10_800});
    answer_in_order(&server, [respond(json!({"status": 0, "body": body}))]).await;
    let withings = Withings::new(client(), "", settings(&server));
    let Access::OAuth(oauth) = withings.access() else { panic!("Withings uses OAuth") };
    let now = parse_instant("2026-04-01T00:00:00Z").unwrap();
    let (account, granted) = oauth.exchange("code", now).await.unwrap();
    assert_eq!(account, "4711");
    assert_eq!(granted.scope.as_deref(), Some("user.info,user.metrics,user.activity"));
}
