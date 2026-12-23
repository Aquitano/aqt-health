use std::collections::HashSet;

use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;
use crate::Windowing;
use crate::testing::{
    answer_in_order, at, client, form, json, query, records_json, requests, settings, window,
};

const DAY: (&str, &str) = ("2026-04-01T00:00:00Z", "2026-04-02T00:00:00Z");

async fn start() -> (MockServer, Google) {
    let server = MockServer::start().await;
    let google = Google::new(client(), settings(&server));
    (server, google)
}

fn day(google: &Google, data_type: &str) -> Window {
    window(google, data_type, DAY.0, DAY.1)
}

#[tokio::test(start_paused = true)]
async fn each_data_type_is_read_from_its_endpoint_with_its_time_filter() {
    let day = Some(("2026-04-01", "2026-04-02"));
    let wider = Some(("2026-03-31", "2026-04-03"));
    let table = [
        ("steps", "v4", "dataPoints:reconcile", "interval.start_time", Some(DAY), "10000"),
        ("sleep", "v4", "dataPoints:reconcile", "interval.end_time", Some(DAY), "25"),
        ("body-fat", "v4", "dataPoints:reconcile", "sample_time.physical_time", Some(DAY), "10000"),
        ("daily-vo2-max", "v4", "dataPoints:reconcile", "date", day, "10000"),
        ("nutrition-log", "v4", "dataPoints:reconcile", "interval.civil_start_time", wider, "10000"),
        ("irregular-rhythm-notification", "v4", "dataPoints", "interval.civil_start_time", day, "10000"),
        ("electrocardiogram", "v4", "dataPoints", "interval.start_time", None, "25"),
        ("skin-temperature-sensors", "v4beta", "dataPoints", "sample_time.physical_time", Some(DAY), "10000"),
        ("speed", "v4beta", "dataPoints:reconcile", "sample_time.physical_time", Some(DAY), "10000"),
    ];
    let (server, google) = start().await;
    answer_in_order(&server, table.map(|_| json(json!({})))).await;
    for (code, version, operation, field, bounds, page_size) in table {
        google.fetch("token", &window(&google, code, DAY.0, DAY.1)).await.unwrap();
        let request = requests(&server).await.pop().unwrap();
        assert_eq!(request.url.path(), format!("/{version}/users/me/dataTypes/{code}/{operation}"));
        assert_eq!(request.headers["authorization"], "Bearer token");
        let field = format!("{}.{field}", code.replace('-', "_"));
        let filter = match bounds {
            Some((from, to)) => format!(r#"{field} >= "{from}" AND {field} < "{to}""#),
            None => format!(r#"{field} >= "{}""#, DAY.0),
        };
        let query = query(&request);
        assert_eq!((&*query["filter"], &*query["pageSize"]), (&*filter, page_size));
        assert_eq!(query["dataSourceFamily"], "users/me/dataSourceFamilies/all-sources");
    }
}

/// The IDs of these records are stored, so their spelling must never change.
#[tokio::test(start_paused = true)]
async fn equal_data_points_get_the_same_id_however_google_spells_them() {
    let spellings = [
        json!({
            "dataPointName": "",
            "basalEnergyBurned": {
                "interval": {
                    "startTime": "2026-04-01T10:00:00+02:00",
                    "endTime": "2026-04-01T09:00:00Z",
                    "civilStartTime": { "date": { "year": 2026 }, "time": { "hours": 10, "minutes": 0 } },
                },
                "kcal": 70,
                "level": "LEVEL_UNSPECIFIED",
                "isEstimate": false,
            },
        }),
        json!({
            "basalEnergyBurned": {
                "interval": {
                    "startTime": "2026-04-01T08:00:00Z",
                    "endTime": "2026-04-01T09:00:00Z",
                    "civilStartTime": { "date": { "year": 2026 }, "time": { "hours": 10 } },
                },
                "kcal": 70.0,
            },
        }),
    ];
    let mut other = spellings[1].clone();
    other["basalEnergyBurned"]["kcal"] = 65.into();
    let (server, google) = start().await;
    let page = json!({ "dataPoints": [spellings[0], spellings[1], other] });
    answer_in_order(&server, [json(page)]).await;

    let records = records_json(&google.fetch("token", &day(&google, "basal-energy-burned")).await.unwrap());
    let time_id = "basal-energy-burned:2026-04-01T08:00:00Z:2026-04-01T09:00:00Z";
    assert_eq!(records[0], records[1]);
    assert_eq!(records[0]["data"], spellings[1]);
    assert_eq!(records[0]["providerRecordId"], format!("{time_id}:738c2445b751434d"));
    assert_eq!(records[2]["providerRecordId"], time_id);
}

#[tokio::test(start_paused = true)]
async fn workouts_are_cut_to_the_exact_window_and_tracks_belong_to_those_with_gps() {
    let workout = |id: i32, start: &str, has_gps: bool| {
        json!({
            "dataPointName": format!("users/me/dataTypes/exercise/dataPoints/{id}"),
            "exercise": {
                "interval": { "startTime": start, "endTime": "2026-04-02T01:00:00Z" },
                "exerciseMetadata": { "hasGps": has_gps },
                "updateTime": "2026-04-03T02:10:00.123456Z",
            },
        })
    };
    let page = json!({
        "dataPoints": [
            workout(1, "2026-04-01T00:14:59Z", true),
            workout(2, "2026-04-01T00:15:00Z", true),
            workout(3, "2026-04-01T21:30:00Z", false),
            workout(4, "2026-04-01T23:59:30Z", true),
        ],
    });
    let (server, google) = start().await;
    let tcx = ResponseTemplate::new(200).set_body_string("<TrainingCenterDatabase/>");
    answer_in_order(&server, [json(page.clone()), json(page), tcx]).await;
    let (from, to) = ("2026-04-01T00:15:00Z", "2026-04-01T23:59:30Z");

    let workouts = google.fetch("token", &window(&google, "exercise", from, to)).await.unwrap();
    let names = [2, 3].map(|id| format!("users/me/dataTypes/exercise/dataPoints/{id}"));
    assert_eq!(
        workouts.records.iter().filter_map(|record| record.provider_record_id()).collect::<Vec<_>>(),
        names
    );
    assert_eq!(workouts.changed_at[&names[0]], at("2026-04-03T02:10:00.123456Z"));

    let tracks = google.fetch("token", &window(&google, "exercise-tcx", from, to)).await.unwrap();
    let track = &records_json(&tracks)[0];
    assert_eq!(
        (&track["providerRecordId"], &track["startAt"]),
        (&json!(names[0]), &json!("2026-04-01T00:15:00Z"))
    );
    assert_eq!(track["data"]["exerciseTcx"]["tcx"], "<TrainingCenterDatabase/>");
    assert_eq!(tracks.changed_at[&names[0]], at("2026-04-03T02:10:00.123456Z"));
    let requests = requests(&server).await;
    assert_eq!(query(&requests[0])["filter"], query(&requests[1])["filter"]);
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[2].url.path(), "/v4/users/me/dataTypes/exercise/dataPoints/2:exportExerciseTcx");
    assert_eq!(query(&requests[2])["alt"], "media");
}

#[tokio::test(start_paused = true)]
async fn list_and_account_endpoints_keep_the_data_as_it_came() {
    let ecg = |name: &str, start: &str| {
        let interval = json!({ "startTime": start });
        json!({ "name": name, "electrocardiogram": { "interval": interval, "samples": [1, 2] } })
    };
    let speed = |name: &str| {
        let time = json!({ "physicalTime": "2026-04-01T01:00:00Z" });
        json!({ "name": name, "speed": { "sampleTime": time } })
    };
    let (server, google) = start().await;
    let ecgs = [ecg("one", "2026-04-01T01:00:00Z"), ecg("two", "2026-04-02T00:00:00Z")];
    let answers = [
        json(json!({ "dataPoints": ecgs })),
        json(json!({ "dataPoints": [speed("a")], "nextPageToken": "next" })),
        json(json!({ "dataPoints": [speed("b")] })),
        json(json!({ "pairedDevices": [{ "name": "watch" }] })),
        ResponseTemplate::new(404),
    ];
    answer_in_order(&server, answers).await;

    let fetched = google.fetch("token", &day(&google, "electrocardiogram")).await.unwrap();
    assert_eq!(fetched.source_records, ecgs[..1]);
    assert_eq!(records_json(&fetched)[0]["data"], ecgs[0]);
    let fetched = google.fetch("token", &day(&google, "speed")).await.unwrap();
    assert_eq!((fetched.pages.len(), fetched.records.len()), (2, 2));
    assert_eq!(query(&requests(&server).await[2])["pageToken"], "next");
    let fetched = google.fetch("token", &day(&google, "paired-devices")).await.unwrap();
    let devices = &records_json(&fetched)[0];
    assert_eq!(devices["providerRecordId"], "account:paired-devices");
    assert_eq!(devices["data"], json!({ "pairedDevices": [{ "name": "watch" }] }));
    let fetched = google.fetch("token", &day(&google, "irn-profile")).await.unwrap();
    assert!(fetched.pages.is_empty() && fetched.records.is_empty());
}

#[tokio::test(start_paused = true)]
async fn daily_totals_become_one_summary_per_date_and_none_for_a_day_without_data() {
    let on = |day: i32, mut total: Value| {
        total["civilStartTime"] = json!({ "date": { "year": 2026, "month": 4, "day": day } });
        total
    };
    let levels = json!([
        { "activityLevel": "LIGHT", "activeMinutesSum": "171" },
        { "activityLevel": "VIGOROUS", "activeMinutesSum": "37" },
    ]);
    let minutes = json!({ "activeMinutes": { "activeMinutesRollupByActivityLevel": levels } });
    let answers = [
        ("distance", vec![on(1, json!({ "distance": { "millimetersSum": "4589200" } })), on(2, json!({}))]),
        ("total-calories", vec![on(1, json!({ "totalCalories": { "kcalSum": 2695.5 } }))]),
        ("active-minutes", vec![on(1, minutes), on(2, json!({ "activeMinutes": {} }))]),
        ("heart-rate", vec![on(1, json!({ "heartRate": { "beatsPerMinuteAvg": 78.6 } }))]),
        ("active-energy-burned", vec![on(1, json!({ "activeEnergyBurned": { "kcalSum": 410.5 } }))]),
        ("altitude", vec![on(1, json!({ "altitude": { "gainMillimetersSum": "4300" } }))]),
        ("calories-in-heart-rate-zone", vec![]),
    ];
    let (server, google) = start().await;
    for (metric, points) in answers {
        Mock::given(method("POST"))
            .and(path(format!("/v4/users/me/dataTypes/{metric}/dataPoints:dailyRollUp")))
            .respond_with(json(json!({ "rollupDataPoints": points })))
            .expect(1)
            .mount(&server)
            .await;
    }

    let fetched = google.fetch("token", &day(&google, "activity")).await.unwrap();
    assert_eq!(
        records_json(&fetched),
        json!([{
            "type": "activity_summary",
            "providerRecordId": "activity:2026-04-01",
            "date": "2026-04-01",
            "distanceMeters": 4589.2,
            "activeEnergyKcal": 410.5,
            "totalEnergyKcal": 2695.5,
            "elevationMeters": 4.3,
            "softMinutes": 171,
            "moderateMinutes": 0,
            "intenseMinutes": 37,
            "activeMinutes": 37,
            "averageHeartRateBpm": 79,
        }]),
    );
    assert_eq!(
        requests(&server).await[0].body_json::<Value>().unwrap(),
        json!({
            "range": {
                "start": { "date": { "year": 2026, "month": 4, "day": 1 } },
                "end": { "date": { "year": 2026, "month": 4, "day": 2 } },
            },
            "windowSizeDays": 1,
            "dataSourceFamily": "users/me/dataSourceFamilies/all-sources",
        }),
    );
}

#[tokio::test(start_paused = true)]
async fn failed_requests_say_whether_a_new_token_or_a_later_attempt_can_help() {
    let same_page = || json(json!({ "nextPageToken": "same" }));
    let table = [
        (vec![ResponseTemplate::new(401)], ErrorKind::Unauthorized, "google_health_upstream_failed"),
        (vec![ResponseTemplate::new(429)], ErrorKind::Retryable, "google_health_upstream_failed"),
        (vec![ResponseTemplate::new(503); 4], ErrorKind::Retryable, "google_health_upstream_failed"),
        (vec![json(json!(["secret"]))], ErrorKind::Retryable, "google_health_invalid_response"),
        (vec![same_page(), same_page()], ErrorKind::Retryable, "google_health_pagination_loop"),
    ];
    for (answers, kind, code) in table {
        let (server, google) = start().await;
        let expected_requests = answers.len();
        answer_in_order(&server, answers).await;
        let error = google.fetch("token", &day(&google, "steps")).await.unwrap_err();
        assert_eq!((error.kind, error.code), (kind, code));
        assert!(!error.message.contains("secret"));
        assert_eq!(requests(&server).await.len(), expected_requests);
    }

    let (server, google) = start().await;
    answer_in_order(&server, [ResponseTemplate::new(503), json(json!({}))]).await;
    assert!(google.fetch("token", &day(&google, "steps")).await.unwrap().records.is_empty());
}

#[test]
fn a_scope_grants_the_data_types_that_need_nothing_else() {
    let codes =
        |scope: &str| data_type::granted(scope).into_iter().map(|info| info.code).collect::<HashSet<_>>();
    let fitness = codes("https://www.googleapis.com/auth/googlehealth.activity_and_fitness.readonly");
    assert!(fitness.contains("exercise"));
    for needs_more in ["exercise-tcx", "activity", "nutrition-log"] {
        assert!(!fitness.contains(needs_more), "{needs_more}");
    }
    assert_eq!(codes(&data_type::all_scopes()).len(), INFO.data_types.len());
}

#[test]
fn data_types_say_how_windows_are_split_and_remembered() {
    let table = [
        ("steps", "steps", Windowing::UtcDays, false),
        ("activity", "activity:v2", Windowing::UtcDays, false),
        ("exercise", "exercise:v2", Windowing::ClippedUtcDays, false),
        ("exercise-tcx", "exercise-tcx:v2", Windowing::ClippedUtcDays, false),
        ("electrocardiogram", "electrocardiogram", Windowing::FullRange, false),
        ("profile", "profile", Windowing::FullRange, true),
    ];
    for (code, cache_key, windowing, always_refresh) in table {
        assert_eq!(INFO.data_type(code), Some(&DataType { code, cache_key, windowing, always_refresh }));
    }
}

#[tokio::test(start_paused = true)]
async fn tokens_are_exchanged_and_refreshed() {
    let (server, google) = start().await;
    let answers = [
        json(
            json!({ "access_token": "access", "refresh_token": "refresh", "expires_in": 3599, "scope": "a" }),
        ),
        json(json!({ "access_token": "access-2" })),
        json(json!({ "access_token": "access-3" })),
    ];
    answer_in_order(&server, answers).await;
    let now = at("2026-04-20T10:00:00Z");

    let connection = google.exchange_code("code", now).await.unwrap();
    assert_eq!(connection.provider_instance_id, "google-health-me");
    assert_eq!((&*connection.access_token, &*connection.refresh_token), ("access", "refresh"));
    assert_eq!((connection.expires_at, &*connection.scope), (at("2026-04-20T10:59:59Z"), "a"));
    let tokens = google.refresh("refresh", now).await.unwrap();
    assert_eq!((&*tokens.access_token, tokens.refresh_token, tokens.scope), ("access-2", None, None));
    assert_eq!((&*tokens.token_type, tokens.expires_at), ("Bearer", at("2026-04-20T11:00:00Z")));
    let error = google.exchange_code("code", now).await.err().unwrap();
    assert_eq!(error.code, "google_health_missing_refresh_token");

    let requests = requests(&server).await;
    let (exchange, refresh) = (form(&requests[0]), form(&requests[1]));
    assert_eq!((&*exchange["grant_type"], &*exchange["code"]), ("authorization_code", "code"));
    assert_eq!(exchange["redirect_uri"], "http://localhost:8080/callback");
    assert_eq!((&*refresh["grant_type"], &*refresh["refresh_token"]), ("refresh_token", "refresh"));
    assert_eq!((&*refresh["client_id"], &*refresh["client_secret"]), ("client-id", "client-secret"));
}

#[tokio::test(start_paused = true)]
async fn a_failed_refresh_asks_to_reconnect_only_when_google_refused_the_token() {
    let failed = "google_health_token_refresh_failed";
    let expired = ResponseTemplate::new(400).set_body_json(json!({ "error": "invalid_grant" }));
    let cut_off = ResponseTemplate::new(200).set_body_string(r#"{"access_token": "leaked"#);
    let table = [
        (expired, ErrorKind::InvalidRefreshToken, failed),
        // A wrong client secret says nothing about the token.
        (ResponseTemplate::new(401), ErrorKind::Retryable, failed),
        (ResponseTemplate::new(500), ErrorKind::Retryable, failed),
        (cut_off, ErrorKind::Retryable, "google_health_token_exchange_failed"),
    ];
    for (answer, kind, code) in table {
        let (server, google) = start().await;
        answer_in_order(&server, [answer]).await;
        let error = google.refresh("refresh", at("2026-04-20T10:00:00Z")).await.err().unwrap();
        assert_eq!((error.kind, error.code), (kind, code));
        assert!(!format!("{error:?}").contains("leaked"));
    }
}
