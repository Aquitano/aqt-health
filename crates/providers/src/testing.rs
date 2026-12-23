//! Helpers of the provider tests. Those that talk to a server run with a paused clock, which skips the waits
//! between requests.

use std::collections::HashMap;

use aqt_core::facts::{Normalized, Request};
use aqt_core::time::{parse_date, parse_instant};
use reqwest::Client;
use serde_json::Value;
use serde_json::value::to_raw_value;
use url::form_urlencoded;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::{Answer, OAuthSettings, Page};

/// A client without timeouts, because a paused clock would let them expire at once.
pub fn client() -> Client {
    Client::new()
}

pub async fn server() -> MockServer {
    MockServer::start().await
}

pub fn settings(server: &MockServer) -> OAuthSettings {
    OAuthSettings {
        client_id: "client-id".to_owned(),
        client_secret: "client-secret".to_owned(),
        redirect_uri: "http://localhost:8080/callback".to_owned(),
        token_url: format!("{}/token", server.uri()),
        authorization_url: "https://provider.test/authorize".to_owned(),
    }
}

/// Answers the requests in the given order.
pub async fn answer_in_order(server: &MockServer, answers: impl IntoIterator<Item = ResponseTemplate>) {
    for answer in answers {
        Mock::given(any()).respond_with(answer).up_to_n_times(1).mount(server).await;
    }
}

pub fn json(body: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

pub async fn requests(server: &MockServer) -> Vec<wiremock::Request> {
    server.received_requests().await.unwrap()
}

pub fn query(request: &wiremock::Request) -> HashMap<String, String> {
    request.url.query_pairs().into_owned().collect()
}

pub fn form(request: &wiremock::Request) -> HashMap<String, String> {
    form_urlencoded::parse(&request.body).into_owned().collect()
}

pub fn days(first: &str, last: &str) -> Request {
    Request::Days(parse_date(first).unwrap(), parse_date(last).unwrap())
}

pub fn answer(request: Request, pages: impl IntoIterator<Item = Value>) -> Answer {
    let page = |body| Page { call: String::new(), body: to_raw_value(&body).unwrap() };
    let received_at = parse_instant("2026-04-02T12:00:00Z").unwrap();
    Answer { request, received_at, pages: pages.into_iter().map(page).collect() }
}

/// Every fact as the JSON that clients would send for it.
pub fn facts_json(normalized: &Normalized) -> Value {
    let facts: Vec<_> = normalized.updates.iter().flat_map(|update| &update.facts).collect();
    serde_json::to_value(facts).unwrap()
}
