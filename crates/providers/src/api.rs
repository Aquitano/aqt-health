//! Talking to a provider's HTTP API: pacing, retries, paging and what its answers mean. A provider only names
//! its endpoints and parameters.

use std::collections::HashSet;
use std::error::Error;
use std::time::Duration;

use reqwest::header::RETRY_AFTER;
use reqwest::redirect::Policy;
use reqwest::{Client, RequestBuilder, Response, StatusCode};
use serde::Serialize;
use serde_json::value::{RawValue, to_raw_value};
use tokio::sync::Mutex;
use tokio::time::Instant;

use crate::{ErrorKind, Page, ProviderError};

const ATTEMPTS: u32 = 6;
const FIRST_WAIT: Duration = Duration::from_secs(1);
/// Rate limits count per minute, so the waits have to add up to more than one.
const FIRST_WAIT_WHEN_LIMITED: Duration = Duration::from_secs(10);
/// A provider that asks for a longer pause gets it from the schedule.
const LONGEST_WAIT: Duration = Duration::from_secs(300);
const MAX_PAGES: usize = 10_000;

/// How the API of a provider differs from others.
pub struct Service {
    /// The name in error messages.
    pub name: &'static str,
    /// The shortest time between two requests.
    pub interval: Duration,
    /// Decides from the status and the body whether a request succeeded.
    pub check: fn(StatusCode, &str) -> Result<(), Refusal>,
}

/// Why an answer is a failure.
pub struct Refusal {
    pub kind: ErrorKind,
    /// The provider's own words.
    pub detail: Option<String>,
}

pub struct Api {
    http: Client,
    base_url: String,
    service: &'static Service,
    next_request_at: Mutex<Instant>,
}

/// The client every provider shares. It follows no redirects, because those would carry a key or a secret to
/// another host.
pub fn http_client() -> Result<Client, reqwest::Error> {
    Client::builder()
        .user_agent("aqt-health")
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(60))
        .timeout(Duration::from_secs(120))
        .redirect(Policy::none())
        .build()
}

/// Judges an answer by its HTTP status alone.
pub fn check_http_status(status: StatusCode) -> Result<(), Refusal> {
    let kind = match status {
        _ if status.is_success() => return Ok(()),
        StatusCode::UNAUTHORIZED => ErrorKind::Unauthorized,
        StatusCode::TOO_MANY_REQUESTS => ErrorKind::RateLimited,
        StatusCode::NOT_FOUND => ErrorKind::NotFound,
        StatusCode::REQUEST_TIMEOUT => ErrorKind::Unavailable,
        _ if status.is_server_error() => ErrorKind::Unavailable,
        _ => ErrorKind::Rejected,
    };
    Err(Refusal { kind, detail: None })
}

impl Api {
    pub fn new(http: Client, base_url: &str, service: &'static Service) -> Self {
        let base_url = base_url.trim_end_matches('/').to_owned();
        Self { http, base_url, service, next_request_at: Mutex::new(Instant::now()) }
    }

    pub fn get(&self, path: &str) -> Call<'_> {
        self.call(self.http.get(self.url(path)), path)
    }

    pub fn post(&self, path: &str) -> Call<'_> {
        self.call(self.http.post(self.url(path)), path)
    }

    fn url(&self, path: &str) -> String {
        format!("{}/{path}", self.base_url)
    }

    fn call(&self, request: RequestBuilder, name: &str) -> Call<'_> {
        Call { api: self, request, name: name.to_owned(), token: None }
    }

    /// Fetches page after page. `call` makes the request for a cursor, and `next` finds the following one in a
    /// page.
    pub async fn read_pages<'a>(
        &'a self,
        call: impl Fn(Option<&str>) -> Call<'a> + Send + Sync,
        next: fn(&str) -> serde_json::Result<Option<String>>,
    ) -> Result<Vec<Page>, ProviderError> {
        let mut pages = Vec::new();
        let mut cursors: HashSet<String> = HashSet::new();
        let mut cursor: Option<String> = None;
        while pages.len() < MAX_PAGES {
            let page = call(cursor.as_deref()).page().await?;
            let invalid = |problem: &str| {
                let message = format!("{} {}: {problem}", self.service.name, page.call);
                ProviderError::invalid_answer(message)
            };
            // The error is dropped because it can quote the body.
            let next = next(page.body.get()).map_err(|_| invalid("the page has an unknown form"))?;
            if let Some(next) = &next
                && !cursors.insert(next.clone())
            {
                return Err(invalid("a page cursor came twice"));
            }
            pages.push(page);
            if next.is_none() {
                return Ok(pages);
            }
            cursor = next;
        }
        Err(ProviderError::invalid_answer(format!("{}: more than {MAX_PAGES} pages", self.service.name)))
    }

    /// Waits until the last request is long enough ago, and until a pause the provider asked for is over.
    async fn wait_for_turn(&self) {
        let mut next = self.next_request_at.lock().await;
        tokio::time::sleep_until(*next).await;
        *next = Instant::now() + self.service.interval;
    }

    async fn pause(&self, duration: Duration) {
        let mut next = self.next_request_at.lock().await;
        *next = (*next).max(Instant::now() + duration);
    }
}

/// One request, sent again while its failure looks temporary. Use it for reads only.
pub struct Call<'a> {
    api: &'a Api,
    request: RequestBuilder,
    name: String,
    token: Option<String>,
}

struct Failure {
    error: ProviderError,
    retry_after: Option<Duration>,
}

impl Call<'_> {
    pub fn bearer(self, token: &str) -> Self {
        Self { request: self.request.bearer_auth(token), token: Some(token.to_owned()), ..self }
    }

    pub fn header(self, name: &'static str, value: &str) -> Self {
        Self { request: self.request.header(name, value), ..self }
    }

    pub fn query(self, parameters: &[(&str, &str)]) -> Self {
        Self { request: self.request.query(parameters), ..self }
    }

    pub fn form(self, parameters: &[(&str, &str)]) -> Self {
        Self { request: self.request.form(parameters), ..self }
    }

    pub fn json(self, body: &impl Serialize) -> Self {
        Self { request: self.request.json(body), ..self }
    }

    /// The JSON of an answer.
    pub async fn page(self) -> Result<Page, ProviderError> {
        let (service, call) = (self.api.service.name, self.name.clone());
        let body = RawValue::from_string(self.text().await?).map_err(|_| {
            ProviderError::invalid_answer(format!("{service} {call}: the answer is not JSON"))
        })?;
        Ok(Page { call, body })
    }

    /// An answer in another format, kept as a JSON string.
    pub async fn text_page(self) -> Result<Page, ProviderError> {
        let call = self.name.clone();
        let body = to_raw_value(&self.text().await?).expect("a string always serializes");
        Ok(Page { call, body })
    }

    async fn text(self) -> Result<String, ProviderError> {
        let mut attempt = 0;
        loop {
            attempt += 1;
            self.api.wait_for_turn().await;
            let Failure { error, retry_after } = match self.attempt().await {
                Ok(body) => return Ok(body),
                Err(failure) => failure,
            };
            let first_wait = match error.kind {
                ErrorKind::RateLimited => FIRST_WAIT_WHEN_LIMITED,
                ErrorKind::Unavailable | ErrorKind::Unreachable => FIRST_WAIT,
                _ => return Err(error),
            };
            let wait = (first_wait * (1 << (attempt - 1))).max(retry_after.unwrap_or_default());
            if attempt == ATTEMPTS || wait > LONGEST_WAIT {
                return Err(error);
            }
            tracing::info!(%error, ?wait, "provider_request_retried");
            self.api.pause(wait).await;
        }
    }

    async fn attempt(&self) -> Result<String, Failure> {
        let fail = |kind, problem: &str| ProviderError {
            kind,
            message: format!("{} {}: {problem}", self.api.service.name, self.name),
        };
        let unreachable =
            |error| Failure { error: fail(ErrorKind::Unreachable, &describe(error)), retry_after: None };
        let request = self.request.try_clone().expect("no request here has a streaming body");
        let response = request.send().await.map_err(unreachable)?;
        let (status, retry_after) = (response.status(), retry_after(&response));
        let body = response.text().await.map_err(unreachable)?;
        match (self.api.service.check)(status, &body) {
            Ok(()) => Ok(body),
            Err(Refusal { kind, detail }) => {
                let detail = detail.map(|detail| format!(", {}", self.redact(&detail))).unwrap_or_default();
                let error = fail(kind, &format!("HTTP {}{detail}", status.as_u16()));
                Err(Failure { error, retry_after })
            }
        }
    }

    fn redact(&self, detail: &str) -> String {
        const MAX_CHARS: usize = 300;
        let detail = match &self.token {
            Some(token) => detail.replace(token, "[token]"),
            None => detail.to_owned(),
        };
        detail.chars().take(MAX_CHARS).collect()
    }
}

fn retry_after(response: &Response) -> Option<Duration> {
    let seconds = response.headers().get(RETRY_AFTER)?.to_str().ok()?.parse().ok()?;
    Some(Duration::from_secs(seconds))
}

/// Describes a transport error with its causes and without the URL, which can hold a secret.
pub(crate) fn describe(error: reqwest::Error) -> String {
    let error = error.without_url();
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        text = format!("{text}: {error}");
        cause = error.source();
    }
    text
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;
    use serde_json::json;
    use wiremock::ResponseTemplate;

    use super::*;
    use crate::testing::{answer_in_order, json as answer, query, requests, server};

    static SERVICE: Service = Service {
        name: "Test",
        interval: Duration::from_millis(500),
        check: |status, _| check_http_status(status),
    };

    #[derive(Deserialize)]
    struct Next {
        next: Option<String>,
    }

    fn next(page: &str) -> serde_json::Result<Option<String>> {
        serde_json::from_str::<Next>(page).map(|page| page.next)
    }

    #[tokio::test(start_paused = true)]
    async fn follows_pages_at_the_pace_of_the_service() {
        let server = server().await;
        answer_in_order(&server, [answer(json!({"next": "b"})), answer(json!({"n": 2}))]).await;
        let api = Api::new(Client::new(), &server.uri(), &SERVICE);
        let started = Instant::now();
        let pages = api
            .read_pages(|cursor| api.get("things").query(&[("cursor", cursor.unwrap_or("a"))]), next)
            .await
            .unwrap();
        assert_eq!(pages.len(), 2);
        assert!(started.elapsed() >= SERVICE.interval);
        let cursors: Vec<_> =
            requests(&server).await.iter().map(|sent| query(sent)["cursor"].clone()).collect();
        assert_eq!(cursors, ["a", "b"]);
    }

    #[tokio::test(start_paused = true)]
    async fn refuses_a_cursor_that_comes_twice() {
        let server = server().await;
        answer_in_order(&server, [answer(json!({"next": "b"})), answer(json!({"next": "b"}))]).await;
        let api = Api::new(Client::new(), &server.uri(), &SERVICE);
        let error = api.read_pages(|_| api.get("things"), next).await.unwrap_err();
        assert_eq!(error, ProviderError::invalid_answer("Test things: a page cursor came twice"));
    }

    #[tokio::test(start_paused = true)]
    async fn waits_as_long_as_a_limited_provider_asks() {
        let server = server().await;
        let limited = ResponseTemplate::new(429).insert_header("Retry-After", "90");
        answer_in_order(&server, [limited, ResponseTemplate::new(503), answer(json!({}))]).await;
        let api = Api::new(Client::new(), &server.uri(), &SERVICE);
        let started = Instant::now();
        api.get("things").page().await.unwrap();
        assert!(started.elapsed() >= Duration::from_secs(92));
    }

    #[tokio::test(start_paused = true)]
    async fn does_not_repeat_a_request_that_was_refused() {
        let server = server().await;
        answer_in_order(&server, [ResponseTemplate::new(403), answer(json!({}))]).await;
        let api = Api::new(Client::new(), &server.uri(), &SERVICE);
        let error = api.get("things").page().await.unwrap_err();
        assert_eq!(error, ProviderError::new(ErrorKind::Rejected, "Test things: HTTP 403"));
    }
}
