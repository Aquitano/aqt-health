use serde_json::{Value, json};
use wiremock::{MockServer, ResponseTemplate};

use super::*;
use crate::ErrorKind;
use crate::testing::{answer_in_order, at, client, form, json, requests, settings, window};

const DAY: (&str, &str) = ("2026-04-01T00:00:00Z", "2026-04-02T00:00:00Z");

async fn start(answers: impl IntoIterator<Item = ResponseTemplate>) -> (MockServer, Withings) {
    let server = MockServer::start().await;
    answer_in_order(&server, answers).await;
    let withings = Withings::new(client(), settings(&server));
    (server, withings)
}

fn answer(body: Value) -> ResponseTemplate {
    let mut answer = json!({ "status": 0 });
    answer["body"] = body;
    json(answer)
}

#[tokio::test(start_paused = true)]
async fn measures_are_read_page_by_page_up_to_the_last_second_of_the_window() {
    let page =
        |id: i32| json!([{ "grpid": id, "date": 1_775_001_600, "measures": [{ "type": 1, "value": 80 }] }]);
    let (server, withings) = start([
        answer(json!({ "measuregrps": page(1), "more": 1, "offset": 25 })),
        answer(json!({ "measuregrps": page(2), "more": 0 })),
        answer(json!({ "measuregrps": [] })),
    ])
    .await;
    let fetched = withings.fetch("token", &window(&withings, MEASURES, DAY.0, DAY.1)).await.unwrap();
    assert_eq!((fetched.pages.len(), fetched.source_records.len(), fetched.records.len()), (2, 2, 2));
    withings.fetch("token", &window(&withings, MEASURES, DAY.0, "2026-04-02T00:00:00.500Z")).await.unwrap();

    let requests = requests(&server).await;
    assert_eq!(requests[0].url.path(), "/v2/measure");
    assert_eq!(requests[0].headers["authorization"], "Bearer token");
    let forms: Vec<_> = requests.iter().map(form).collect();
    assert_eq!((&*forms[0]["action"], &*forms[0]["category"]), ("getmeas", "1"));
    assert_eq!(forms[0]["meastypes"], "1,5,6,8,9,10,11,76,77,88,91,155,168,169,170,173,174,175,226");
    assert_eq!((&*forms[0]["startdate"], &*forms[0]["enddate"]), ("1775001600", "1775087999"));
    assert_eq!((forms[0].get("offset"), &*forms[1]["offset"]), (None, "25"));
    assert_eq!(forms[2]["enddate"], "1775088000");
}

#[tokio::test(start_paused = true)]
async fn daily_data_is_read_by_date() {
    let (server, withings) = start([answer(json!({})), answer(json!({}))]).await;
    for (data_type, path, action, field) in [
        (ACTIVITY, "/v2/measure", "getactivity", "totalcalories"),
        (SLEEP_SUMMARY, "/v2/sleep", "getsummary", "rmssd_start_avg"),
    ] {
        let window = window(&withings, data_type, "2026-04-01T12:00:00Z", "2026-04-03T00:00:00Z");
        withings.fetch("token", &window).await.unwrap();
        let request = requests(&server).await.pop().unwrap();
        let form = form(&request);
        assert_eq!((request.url.path(), &*form["action"]), (path, action));
        assert_eq!((&*form["startdateymd"], &*form["enddateymd"]), ("2026-04-01", "2026-04-02"));
        assert!(form["data_fields"].split(',').any(|requested| requested == field));
    }
}

#[tokio::test(start_paused = true)]
async fn sleep_is_read_in_days_from_the_day_before_and_a_repeated_segment_is_kept_once() {
    let crossing = json!({ "startdate": 1_775_000_400, "enddate": 1_775_002_800, "state": 2 });
    let first = json!({ "startdate": 1_774_998_000, "enddate": 1_775_000_400, "state": 1 });
    let last = json!({ "startdate": 1_775_002_800, "enddate": 1_775_006_400, "state": 3 });
    let days = [json!({ "series": [first, crossing] }), json!({ "series": [crossing, last] })];
    let (server, withings) = start(days.map(answer)).await;
    let fetched = withings.fetch("token", &window(&withings, SLEEP, DAY.0, DAY.1)).await.unwrap();
    assert_eq!(fetched.source_records.len(), 3);
    assert_eq!(fetched.records.len(), 1);
    assert_eq!(fetched.records[0].provider_record_id(), Some("withings:sleep:1774998000:1775006400"));
    let ranges = [("1774915200", "1775001599"), ("1775001600", "1775087999")];
    for (request, (start, end)) in requests(&server).await.iter().zip(ranges) {
        let form = form(request);
        assert_eq!((&*form["startdate"], &*form["enddate"]), (start, end));
    }
}

#[tokio::test(start_paused = true)]
async fn failed_requests_keep_the_status_and_the_endpoint() {
    let stuck = || answer(json!({ "measuregrps": [], "more": true, "offset": 25 }));
    let status = |status: i32| json(json!({ "status": status, "error": "refused token-1" }));
    let http_401 = ResponseTemplate::new(401);
    let (failed, malformed) = ("withings_data_request_failed", "withings_malformed_response");
    let table = [
        (vec![http_401], ErrorKind::Unauthorized, failed, Some(("httpStatus", "401"))),
        (vec![status(401)], ErrorKind::Unauthorized, failed, Some(("providerStatus", "401"))),
        (vec![status(293)], ErrorKind::Retryable, failed, Some(("providerStatus", "293"))),
        (vec![stuck(), stuck()], ErrorKind::Retryable, "withings_pagination_loop", None),
        (vec![json(json!({ "status": 0 }))], ErrorKind::Retryable, malformed, None),
    ];
    for (answers, kind, code, status) in table {
        let (server, withings) = start(answers).await;
        let error = withings.fetch("token-1", &window(&withings, MEASURES, DAY.0, DAY.1)).await.unwrap_err();
        assert_eq!((error.kind, error.code), (kind, code));
        assert!(!format!("{error:?}").contains("token-1"));
        let endpoint = format!("{}/v2/measure", server.uri());
        let mut context = vec![("providerAction", "getmeas".to_owned()), ("providerEndpoint", endpoint)];
        context.extend(status.map(|(name, status)| (name, status.to_owned())));
        assert_eq!(error.context, context);
    }
}

#[tokio::test(start_paused = true)]
async fn tokens_are_exchanged_and_refreshed() {
    let granted = json!({
        "userid": 363,
        "access_token": "access",
        "refresh_token": "refresh",
        "expires_in": 10_800,
        "scope": "user.info",
    });
    let refreshed = json!({ "access_token": "access-2", "expires_in": 60 });
    let (server, withings) = start([answer(granted), answer(refreshed)]).await;
    let now = at("2026-04-20T10:00:00Z");
    let connection = withings.exchange_code("code", now).await.unwrap();
    assert_eq!((&*connection.provider_user_id, &*connection.provider_instance_id), ("363", "withings-363"));
    assert_eq!((&*connection.access_token, &*connection.refresh_token), ("access", "refresh"));
    assert_eq!((connection.expires_at, &*connection.scope), (at("2026-04-20T13:00:00Z"), "user.info"));
    let tokens = withings.refresh("refresh", now).await.unwrap();
    assert_eq!((&*tokens.access_token, tokens.refresh_token), ("access-2", None));
    assert_eq!(tokens.expires_at, at("2026-04-20T10:01:00Z"));

    let requests = requests(&server).await;
    let (exchange, refresh) = (form(&requests[0]), form(&requests[1]));
    assert_eq!((&*exchange["action"], &*exchange["grant_type"]), ("requesttoken", "authorization_code"));
    assert_eq!((&*exchange["code"], &*exchange["redirect_uri"]), ("code", "http://localhost:8080/callback"));
    assert_eq!((&*refresh["grant_type"], &*refresh["refresh_token"]), ("refresh_token", "refresh"));
    assert_eq!((&*refresh["client_id"], &*refresh["client_secret"]), ("client-id", "client-secret"));
    assert_eq!(
        withings.authorization_url("a b"),
        "https://provider.test/authorize?response_type=code&client_id=client-id\
         &scope=user.info%2Cuser.metrics%2Cuser.activity\
         &redirect_uri=http%3A%2F%2Flocalhost%3A8080%2Fcallback&state=a+b",
    );
}

#[tokio::test(start_paused = true)]
async fn an_unusable_token_response_is_named_without_quoting_it() {
    let failed = "withings_token_request_failed";
    let cut_off =
        ResponseTemplate::new(200).set_body_string(r#"{"status": 0, "body": {"access_token": "leaked"#);
    let with = |given: &str| answer(json!({ given: "leaked", "access_token": "leaked" }));
    let table = [
        (json(json!({ "status": 401 })), ErrorKind::InvalidRefreshToken, failed),
        (json(json!({ "status": 293 })), ErrorKind::Retryable, failed),
        (ResponseTemplate::new(401), ErrorKind::Retryable, failed),
        (cut_off, ErrorKind::Retryable, failed),
        (answer(json!({ "refresh_token": "leaked" })), ErrorKind::Retryable, "withings_missing_access_token"),
        (with("userid"), ErrorKind::Retryable, "withings_missing_refresh_token"),
        (with("refresh_token"), ErrorKind::Retryable, "withings_missing_userid"),
    ];
    for (answer, kind, code) in table {
        let (_server, withings) = start([answer]).await;
        let error = withings.exchange_code("code", at("2026-04-20T10:00:00Z")).await.err().unwrap();
        assert_eq!((error.kind, error.code), (kind, code));
        assert!(!format!("{error:?}").contains("leaked"));
    }
}
