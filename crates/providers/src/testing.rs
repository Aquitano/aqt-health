//! Helpers of the client tests. They run with a paused clock, which skips the waits between requests.

use std::collections::HashMap;

use aqt_core::time::{Timestamp, parse_instant};
use reqwest::Client;
use serde_json::Value;
use url::form_urlencoded;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use crate::{Fetched, OAuthSettings, Provider, Window};

/// A client without timeouts, because a paused clock would let them expire at once.
pub fn client() -> Client {
    Client::new()
}

pub fn settings(server: &MockServer) -> OAuthSettings {
    OAuthSettings {
        client_id: "client-id".to_owned(),
        client_secret: "client-secret".to_owned(),
        redirect_uri: "http://localhost:8080/callback".to_owned(),
        token_encryption_key: "key".to_owned(),
        api_base_url: server.uri(),
        token_url: format!("{}/token", server.uri()),
        authorization_url: "https://provider.test/authorize".to_owned(),
    }
}

pub fn at(instant: &str) -> Timestamp {
    parse_instant(instant).unwrap()
}

pub fn window(provider: &impl Provider, data_type: &str, from: &str, to: &str) -> Window {
    let data_type = provider.info().data_type(data_type).unwrap();
    Window { data_type, from: at(from), to: at(to), page_size: None }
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

pub async fn requests(server: &MockServer) -> Vec<Request> {
    server.received_requests().await.unwrap()
}

pub fn query(request: &Request) -> HashMap<String, String> {
    request.url.query_pairs().into_owned().collect()
}

pub fn form(request: &Request) -> HashMap<String, String> {
    form_urlencoded::parse(&request.body).into_owned().collect()
}

/// The records as the JSON they are stored as.
pub fn records_json(fetched: &Fetched) -> Value {
    serde_json::to_value(&fetched.records).unwrap()
}
