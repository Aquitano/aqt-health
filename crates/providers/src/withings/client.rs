use std::borrow::Cow;
use std::collections::HashSet;

use aqt_core::time::Timestamp;
use chrono::TimeDelta;
use serde_json::value::RawValue;
use serde_json::{Map, Value};

use super::Withings;
use crate::json::Fields;
use crate::{ErrorKind, ProviderError, Tokens, http};

const MAX_PAGES: usize = 500;
const DEFAULT_TOKEN_LIFETIME_SECONDS: i64 = 10_800;
const TOKEN_ACTION: &str = "requesttoken";

/// The measure types that become records. Withings would send others that nothing reads.
const MEASURE_TYPES: &str = "1,5,6,8,9,10,11,76,77,88,91,155,168,169,170,173,174,175,226";
const ACTIVITY_FIELDS: &str =
    "steps,distance,elevation,soft,moderate,intense,active,calories,totalcalories,hr_average,hr_min,hr_max";
const SLEEP_FIELDS: &str = "hr,rr,rmssd";
const SLEEP_SUMMARY_FIELDS: &str = "total_timeinbed,total_sleep_time,asleepduration,lightsleepduration,\
    remsleepduration,deepsleepduration,sleep_efficiency,sleep_latency,durationtosleep,wakeup_latency,\
    durationtowakeup,wakeupduration,wakeupcount,waso,nb_rem_episodes,out_of_bed_count,apnea_hypopnea_index,\
    hr_average,hr_min,hr_max,rr_average,rr_min,rr_max,breathing_quality_assessment,snoring,\
    snoringepisodecount,sleep_score,mvt_score_avg,rmssd_start_avg,chest_movement_rate_wellness_average";

/// The sleep endpoint silently returns only the first day of a longer range.
const MAX_SLEEP_RANGE: TimeDelta = TimeDelta::hours(24);

/// A night that starts before midnight UTC would arrive cut in half without the day before the window. The
/// session is stored by the window that holds its end.
const SLEEP_LOOKBEHIND: TimeDelta = TimeDelta::days(1);

#[derive(Default)]
pub struct Answer {
    pub pages: Vec<Box<RawValue>>,
    pub records: Vec<Value>,
}

struct Endpoint<'a> {
    path: &'a str,
    action: &'a str,
    records_field: &'a str,
}

impl Withings {
    /// Also returns the ID of the user who granted access.
    pub(super) async fn request_tokens(
        &self,
        grant: &[(&str, &str)],
        now: Timestamp,
    ) -> Result<(Tokens, Option<String>), ProviderError> {
        let failed = |message: String| self.token_error("withings_token_request_failed", message);
        let client = [
            ("action", TOKEN_ACTION),
            ("client_id", &self.settings.client_id),
            ("client_secret", &self.settings.client_secret),
        ];
        let form: Vec<_> = client.iter().chain(grant).collect();
        let response =
            self.http.post(&self.settings.token_url).form(&form).send().await.map_err(|error| {
                failed(format!("Withings OAuth token request failed: {}", http::describe(error)))
            })?;
        let http_status = response.status();
        if !http_status.is_success() {
            let error = failed(format!("Withings OAuth token request failed with {}", http_status.as_u16()));
            return Err(with_status(
                error,
                "httpStatus",
                Some(http_status.as_u16().into()),
                ErrorKind::Retryable,
            ));
        }
        let body = response.text().await.map_err(|error| {
            failed(format!("Withings OAuth token response was cut off: {}", http::describe(error)))
        })?;
        // The parse error is dropped because it can quote the tokens.
        let answer = serde_json::from_str::<Value>(&body)
            .ok()
            .filter(Value::is_object)
            .ok_or_else(|| failed("Withings OAuth token response was not a JSON object".to_owned()))?;
        let status = answer.int("status");
        if status != Some(0) {
            let error =
                failed(format!("Withings OAuth token request failed with status {}", status_text(status)));
            return Err(with_status(error, "providerStatus", status, ErrorKind::InvalidRefreshToken));
        }
        let tokens = answer
            .object("body")
            .ok_or_else(|| failed("Withings OAuth token response did not include body".to_owned()))?;
        let text = |key| tokens.text(key).map(Cow::into_owned);
        let lifetime_seconds = tokens.long("expires_in").unwrap_or(DEFAULT_TOKEN_LIFETIME_SECONDS);
        let granted = Tokens {
            access_token: text("access_token").ok_or_else(|| {
                self.token_error(
                    "withings_missing_access_token",
                    "Withings OAuth token response did not include access_token",
                )
            })?,
            refresh_token: text("refresh_token"),
            token_type: text("token_type").unwrap_or_else(|| "Bearer".to_owned()),
            expires_at: http::expires_at(now, lifetime_seconds),
            scope: text("scope"),
        };
        Ok((granted, text("userid")))
    }

    pub(super) fn token_error(&self, code: &'static str, message: impl Into<String>) -> ProviderError {
        request_error(code, message, TOKEN_ACTION, &self.settings.token_url)
    }

    pub(super) async fn fetch_measures(
        &self,
        access_token: &str,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<Answer, ProviderError> {
        let endpoint = Endpoint { path: "v2/measure", action: "getmeas", records_field: "measuregrps" };
        let (start, end) = inclusive_seconds(from, to);
        let parameters =
            [("meastypes", MEASURE_TYPES), ("category", "1"), ("startdate", &start), ("enddate", &end)];
        self.read_pages(access_token, &endpoint, &parameters).await
    }

    pub(super) async fn fetch_activity(
        &self,
        access_token: &str,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<Answer, ProviderError> {
        let endpoint = Endpoint { path: "v2/measure", action: "getactivity", records_field: "activities" };
        let (start, end) = inclusive_dates(from, to);
        let parameters = [("startdateymd", &*start), ("enddateymd", &end), ("data_fields", ACTIVITY_FIELDS)];
        self.read_pages(access_token, &endpoint, &parameters).await
    }

    pub(super) async fn fetch_sleep_summary(
        &self,
        access_token: &str,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<Answer, ProviderError> {
        let endpoint = Endpoint { path: "v2/sleep", action: "getsummary", records_field: "series" };
        let (start, end) = inclusive_dates(from, to);
        let parameters =
            [("startdateymd", &*start), ("enddateymd", &end), ("data_fields", SLEEP_SUMMARY_FIELDS)];
        self.read_pages(access_token, &endpoint, &parameters).await
    }

    /// Fetches the window and the day before it. A segment that crosses the edge of two requests comes back
    /// twice and is kept once.
    pub(super) async fn fetch_sleep(
        &self,
        access_token: &str,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<Answer, ProviderError> {
        let endpoint = Endpoint { path: "v2/sleep", action: "get", records_field: "series" };
        let mut answer = Answer::default();
        let mut start = from - SLEEP_LOOKBEHIND;
        while start < to {
            let end = to.min(start + MAX_SLEEP_RANGE);
            let (start_second, end_second) = inclusive_seconds(start, end);
            let parameters =
                [("startdate", &*start_second), ("enddate", &end_second), ("data_fields", SLEEP_FIELDS)];
            let part = self.read_pages(access_token, &endpoint, &parameters).await?;
            answer.pages.extend(part.pages);
            answer.records.extend(part.records);
            start = end;
        }
        let mut seen = HashSet::new();
        let is_first: Vec<bool> = answer.records.iter().map(|record| seen.insert(record)).collect();
        let mut is_first = is_first.into_iter();
        answer.records.retain(|_| is_first.next().unwrap_or_default());
        Ok(answer)
    }

    async fn read_pages(
        &self,
        access_token: &str,
        endpoint: &Endpoint<'_>,
        parameters: &[(&str, &str)],
    ) -> Result<Answer, ProviderError> {
        let action = endpoint.action;
        let url = format!("{}/{}", self.settings.api_base_url.trim_end_matches('/'), endpoint.path);
        let failed = |code, message: String| request_error(code, message, action, &url);
        let mut answer = Answer::default();
        let mut seen = HashSet::new();
        let mut offset: Option<String> = None;
        while answer.pages.len() < MAX_PAGES {
            let mut form = vec![("action", action)];
            form.extend_from_slice(parameters);
            form.extend(offset.as_deref().map(|offset| ("offset", offset)));
            let request = self.http.post(&url).bearer_auth(access_token).form(&form);
            let transport_failed = |error| {
                let message = format!("Withings {action} request failed: {}", http::describe(error));
                failed("withings_sync_failed", message)
            };
            let response = request.send().await.map_err(transport_failed)?;
            let http_status = response.status();
            if !http_status.is_success() {
                let message = format!("Withings {action} request failed with {}", http_status.as_u16());
                let error = failed("withings_data_request_failed", message);
                let status = Some(http_status.as_u16().into());
                return Err(with_status(error, "httpStatus", status, ErrorKind::Unauthorized));
            }
            let body = response.text().await.map_err(transport_failed)?;
            let (page, mut payload) = http::json_object(body).ok_or_else(|| {
                failed("withings_sync_failed", format!("Withings {action} response was not a JSON object"))
            })?;
            let status = payload.int("status");
            if status != Some(0) {
                let detail = error_detail(&payload)
                    .map(|detail| format!(": {}", detail.replace(access_token, "[token]")))
                    .unwrap_or_default();
                let message =
                    format!("Withings {action} request failed with status {}{detail}", status_text(status));
                let error = failed("withings_data_request_failed", message);
                return Err(with_status(error, "providerStatus", status, ErrorKind::Unauthorized));
            }
            answer.pages.push(page);
            let Some(body) = payload.get_mut("body").filter(|body| body.is_object()) else {
                let message = format!("Withings {action} response did not include body");
                return Err(failed("withings_malformed_response", message));
            };
            if let Some(field) = body.get_mut(endpoint.records_field) {
                answer.records.extend(records(field.take()));
            }
            if !(body.flag("more") == Some(true) || body.int("more") == Some(1)) {
                return Ok(answer);
            }
            let next = body.text("offset").filter(|offset| !offset.trim().is_empty()).ok_or_else(|| {
                let message = format!("Withings {action} response did not include next offset");
                failed("withings_malformed_response", message)
            })?;
            if !seen.insert(next.clone().into_owned()) {
                let message = format!("Withings {action} returned a repeated offset");
                return Err(failed("withings_pagination_loop", message));
            }
            offset = Some(next.into_owned());
        }
        let message = format!("Withings {action} pagination exceeded {MAX_PAGES} pages");
        Err(failed("withings_page_limit_exceeded", message))
    }
}

fn request_error(code: &'static str, message: impl Into<String>, action: &str, url: &str) -> ProviderError {
    let mut error = ProviderError::new(ErrorKind::Retryable, code, message);
    error.context = vec![("providerAction", action.to_owned()), ("providerEndpoint", url.to_owned())];
    error
}

/// Adds the status an answer was refused with. 401 makes it an error of the kind `unauthorized`.
fn with_status(
    mut error: ProviderError,
    name: &'static str,
    status: Option<i32>,
    unauthorized: ErrorKind,
) -> ProviderError {
    error.context.extend(status.map(|status| (name, status.to_string())));
    if status == Some(401) {
        error.kind = unauthorized;
    }
    error
}

fn status_text(status: Option<i32>) -> String {
    status.map_or_else(|| "missing".to_owned(), |status| status.to_string())
}

fn error_detail(payload: &Value) -> Option<String> {
    let body = payload.object("body");
    let detail = payload.text("error").or_else(|| body?.text("error")).or_else(|| body?.text("message"))?;
    Some(detail.into_owned())
}

/// The records of a response. The sleep endpoint can also send an object keyed by time.
fn records(field: Value) -> Vec<Value> {
    match field {
        Value::Array(items) => items.into_iter().filter(Value::is_object).collect(),
        Value::Object(by_time) => by_time
            .into_iter()
            .map(|(time, value)| {
                let mut record = Map::from_iter([("timestamp".to_owned(), Value::String(time))]);
                match value {
                    Value::Object(fields) => record.extend(fields),
                    value => {
                        record.insert("value".to_owned(), value);
                    }
                }
                Value::Object(record)
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Withings includes the second a range ends with, and a window does not. Subtracting before cutting off the
/// fraction keeps the last second of a window that ends within one.
fn inclusive_seconds(from: Timestamp, to: Timestamp) -> (String, String) {
    let last = (to - TimeDelta::nanoseconds(1)).timestamp();
    (from.timestamp().to_string(), last.max(from.timestamp()).to_string())
}

fn inclusive_dates(from: Timestamp, to: Timestamp) -> (String, String) {
    let last = (to - TimeDelta::nanoseconds(1)).date_naive();
    (from.date_naive().to_string(), last.to_string())
}
