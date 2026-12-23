use std::error::Error;
use std::time::Duration;

use aqt_core::time::Timestamp;
use chrono::TimeDelta;
use reqwest::header::RETRY_AFTER;
use reqwest::redirect::Policy;
use reqwest::{Client, RequestBuilder, Response, StatusCode};
use serde_json::Value;
use serde_json::value::RawValue;
use url::form_urlencoded::Serializer;

const MAX_RETRIES: u32 = 3;
const FIRST_RETRY_DELAY: Duration = Duration::from_secs(1);
/// A provider that asks for a longer pause gets its answer passed on instead.
const MAX_RETRY_DELAY: Duration = Duration::from_secs(60);

/// The client every provider shares. It follows no redirects, because those would carry an API key or a
/// client secret to another host.
pub fn http_client() -> Result<Client, reqwest::Error> {
    Client::builder()
        .user_agent("aqt-health")
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(60))
        .timeout(Duration::from_secs(120))
        .redirect(Policy::none())
        .build()
}

/// Sends a request, and up to three more times while the answer has a status that `is_temporary`.
pub async fn send(
    request: RequestBuilder,
    is_temporary: fn(StatusCode) -> bool,
) -> Result<Response, reqwest::Error> {
    let mut delay = FIRST_RETRY_DELAY;
    for _ in 0..MAX_RETRIES {
        let Some(attempt) = request.try_clone() else { break };
        let response = attempt.send().await?;
        let wait = delay.max(retry_after(&response).unwrap_or_default());
        if !is_temporary(response.status()) || wait > MAX_RETRY_DELAY {
            return Ok(response);
        }
        tracing::info!(status = response.status().as_u16(), ?wait, "provider_request_retried");
        tokio::time::sleep(wait).await;
        delay *= 2;
    }
    request.send().await
}

fn retry_after(response: &Response) -> Option<Duration> {
    let seconds = response.headers().get(RETRY_AFTER)?.to_str().ok()?.parse().ok()?;
    Some(Duration::from_secs(seconds))
}

/// Describes a transport error with its causes and without the URL.
pub fn describe(error: reqwest::Error) -> String {
    let error = error.without_url();
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        text = format!("{text}: {error}");
        cause = error.source();
    }
    text
}

/// A response body that holds a JSON object: as it came, and parsed. The parse error is dropped because it
/// can quote the body.
pub fn json_object(body: String) -> Option<(Box<RawValue>, Value)> {
    let raw = RawValue::from_string(body).ok()?;
    let value: Value = serde_json::from_str(raw.get()).ok()?;
    value.is_object().then_some((raw, value))
}

pub fn with_query(url: &str, parameters: &[(&str, &str)]) -> String {
    let separator = if url.contains('?') { '&' } else { '?' };
    let query = Serializer::new(String::new()).extend_pairs(parameters).finish();
    format!("{url}{separator}{query}")
}

pub fn expires_at(now: Timestamp, seconds: i64) -> Timestamp {
    TimeDelta::try_seconds(seconds).and_then(|lifetime| now.checked_add_signed(lifetime)).unwrap_or(now)
}
