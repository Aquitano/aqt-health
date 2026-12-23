use std::collections::{BTreeMap, HashSet};

use aqt_core::time::{Timestamp, format_instant, parse_instant};
use chrono::{Datelike, NaiveDate, TimeDelta};
use reqwest::{RequestBuilder, Response, StatusCode};
use serde_json::value::{RawValue, to_raw_value};
use serde_json::{Map, Value, json};

use super::Google;
use super::data_type::{Endpoint, GoogleType, Method, TimeFilter, field_name};
use crate::json::Fields;
use crate::{ErrorKind, ProviderError, REQUEST_INTERVAL, Window, http};

const MAX_PAGES: usize = 500;

/// Narrower source families drop real data, such as scale weights written through Health Connect.
const ALL_SOURCES: &str = "users/me/dataSourceFamilies/all-sources";

/// The daily totals that together make up the `activity` data type.
const ROLL_UPS: [&str; 7] = [
    "distance",
    "total-calories",
    "active-minutes",
    "heart-rate",
    "active-energy-burned",
    "altitude",
    "calories-in-heart-rate-zone",
];

#[derive(Default)]
pub struct Answer {
    pub pages: Vec<Box<RawValue>>,
    pub points: Vec<Value>,
}

impl Google {
    pub(super) async fn fetch_points(
        &self,
        access_token: &str,
        google: &GoogleType,
        window: &Window,
    ) -> Result<Answer, ProviderError> {
        let page_size =
            window.page_size.unwrap_or(google.max_page_size).min(google.max_page_size).to_string();
        match google.endpoint {
            Endpoint::DataPoints { method, time } => {
                self.read_data_points(access_token, google.code, method, time, window, &page_size).await
            }
            Endpoint::DailyRollUp => self.roll_up(access_token, google.code, window).await,
            Endpoint::Tracks => self.fetch_tracks(access_token, google, window, &page_size).await,
            Endpoint::Account { optional } => {
                let path = format!("v4/users/me/{}", field_name(google.code));
                let response = send(self.get(access_token, &path), google.code).await?;
                if optional && response.status() == StatusCode::NOT_FOUND {
                    return Ok(Answer::default());
                }
                let (page, document) = read_json(accept(response, google.code)?, google.code).await?;
                Ok(Answer { pages: vec![page], points: vec![document] })
            }
            Endpoint::PairedDevices => {
                let field = field_name(google.code);
                let path = format!("v4/users/me/{field}");
                let query = [("pageSize", &*page_size)];
                let answer = self.read_pages(access_token, google.code, &path, &query, &field).await?;
                Ok(Answer { pages: answer.pages, points: vec![json!({ field: answer.points })] })
            }
        }
    }

    async fn read_data_points(
        &self,
        access_token: &str,
        code: &'static str,
        method: Method,
        time: TimeFilter,
        window: &Window,
        page_size: &str,
    ) -> Result<Answer, ProviderError> {
        let (version, operation) = match method {
            Method::Reconcile => ("v4", "dataPoints:reconcile"),
            Method::List => ("v4", "dataPoints"),
            Method::BetaReconcile => ("v4beta", "dataPoints:reconcile"),
            Method::BetaList => ("v4beta", "dataPoints"),
        };
        let path = format!("{version}/users/me/dataTypes/{code}/{operation}");
        let filter = time_filter(time, code, window.from, window.to);
        let query = [("filter", &*filter), ("dataSourceFamily", ALL_SOURCES), ("pageSize", page_size)];
        let mut answer = self.read_pages(access_token, code, &path, &query, "dataPoints").await?;
        if method == Method::Reconcile {
            answer.points.iter_mut().for_each(|point| normalize_spelling(point, false));
        }
        keep_window(&mut answer.points, time, code, window)?;
        Ok(answer)
    }

    async fn read_pages(
        &self,
        access_token: &str,
        code: &str,
        path: &str,
        query: &[(&str, &str)],
        items_field: &str,
    ) -> Result<Answer, ProviderError> {
        let mut answer = Answer::default();
        let mut seen = HashSet::new();
        let mut page_token: Option<String> = None;
        while answer.pages.len() < MAX_PAGES {
            let mut request = self.get(access_token, path).query(query);
            if let Some(page_token) = &page_token {
                request = request.query(&[("pageToken", page_token)]);
            }
            let response = accept(send(request, code).await?, code)?;
            let (page, mut payload) = read_json(response, code).await?;
            answer.pages.push(page);
            match payload.get_mut(items_field).map(Value::take) {
                None => {}
                Some(Value::Array(items)) if items.iter().all(Value::is_object) => {
                    answer.points.extend(items);
                }
                Some(_) => return Err(invalid_response(code)),
            }
            let Some(next) = payload.text("nextPageToken").filter(|token| !token.trim().is_empty()) else {
                return Ok(answer);
            };
            if !seen.insert(next.clone().into_owned()) {
                let message = format!("Google Health {code} repeated a page token");
                return Err(ProviderError::new(
                    ErrorKind::Retryable,
                    "google_health_pagination_loop",
                    message,
                ));
            }
            page_token = Some(next.into_owned());
        }
        let message = format!("Google Health {code} exceeded {MAX_PAGES} pages");
        Err(ProviderError::new(ErrorKind::Retryable, "google_health_page_limit_exceeded", message))
    }

    async fn roll_up(
        &self,
        access_token: &str,
        code: &str,
        window: &Window,
    ) -> Result<Answer, ProviderError> {
        let (from, to) = civil_dates(window.from, window.to);
        let body = json!({
            "range": { "start": { "date": civil_date(from) }, "end": { "date": civil_date(to) } },
            "windowSizeDays": 1,
            "dataSourceFamily": ALL_SOURCES,
        });
        let mut pages = Vec::with_capacity(ROLL_UPS.len());
        let mut days: BTreeMap<NaiveDate, Map<String, Value>> = BTreeMap::new();
        for metric in ROLL_UPS {
            let path = format!("v4/users/me/dataTypes/{metric}/dataPoints:dailyRollUp");
            let request = self.http.post(self.url(&path)).bearer_auth(access_token).json(&body);
            let response = accept(send(request, code).await?, code)?;
            let (page, mut payload) = read_json(response, code).await?;
            pages.push(page);
            let Some(Value::Array(points)) = payload.get_mut("rollupDataPoints").map(Value::take) else {
                continue;
            };
            for mut point in points {
                normalize_spelling(&mut point, false);
                let date =
                    point.object("civilStartTime").and_then(|start| read_civil_date(start.object("date")?));
                let (Some(date), Value::Object(fields)) = (date, point) else { continue };
                let day = days
                    .entry(date)
                    .or_insert_with(|| Map::from_iter([("date".to_owned(), date.to_string().into())]));
                day.extend(
                    fields
                        .into_iter()
                        .filter(|(field, _)| field != "civilStartTime" && field != "civilEndTime"),
                );
            }
        }
        Ok(Answer { pages, points: days.into_values().map(Value::Object).collect() })
    }

    /// Fetches the workouts of a window, then the track of each one that was recorded with GPS.
    async fn fetch_tracks(
        &self,
        access_token: &str,
        google: &GoogleType,
        window: &Window,
        page_size: &str,
    ) -> Result<Answer, ProviderError> {
        const WORKOUT: &str = "exercise";
        let (method, time) = (Method::Reconcile, TimeFilter::SessionStart);
        let workouts =
            self.read_data_points(access_token, WORKOUT, method, time, window, page_size).await?.points;
        let invalid = || invalid_response(google.code);
        let mut answer = Answer::default();
        for workout in &workouts {
            let Some(exercise) = workout.object(WORKOUT) else { continue };
            if exercise.object("exerciseMetadata").and_then(|metadata| metadata.flag("hasGps")) != Some(true)
            {
                continue;
            }
            let name = workout.text("dataPointName").or_else(|| workout.text("name")).ok_or_else(invalid)?;
            let id: i64 = name.rsplit('/').next().and_then(|id| id.parse().ok()).ok_or_else(invalid)?;
            tokio::time::sleep(REQUEST_INTERVAL).await;
            let path = format!("v4/users/me/dataTypes/{WORKOUT}/dataPoints/{id}:exportExerciseTcx");
            let request = self.get(access_token, &path).query(&[("alt", "media")]);
            let tcx = read_text(accept(send(request, google.code).await?, google.code)?, google.code).await?;
            if !tcx.contains("TrainingCenterDatabase") {
                return Err(invalid());
            }
            let mut track = Map::new();
            track.insert("interval".to_owned(), exercise.object("interval").ok_or_else(invalid)?.clone());
            if let Some(updated) = exercise.get("updateTime") {
                track.insert("updateTime".to_owned(), updated.clone());
            }
            track.insert("tcx".to_owned(), tcx.into());
            let point = json!({ "dataPointName": name, field_name(google.code): track });
            answer.pages.push(to_raw_value(&point).expect("a JSON value always serializes"));
            answer.points.push(point);
        }
        Ok(answer)
    }

    fn get(&self, access_token: &str, path: &str) -> RequestBuilder {
        self.http.get(self.url(path)).bearer_auth(access_token)
    }

    fn url(&self, path: &str) -> String {
        format!("{}/{path}", self.settings.api_base_url.trim().trim_end_matches('/'))
    }
}

async fn send(request: RequestBuilder, code: &str) -> Result<Response, ProviderError> {
    http::send(request, |status| status == StatusCode::SERVICE_UNAVAILABLE).await.map_err(|error| {
        upstream_failed(format!("Google Health {code} request failed: {}", http::describe(error)))
    })
}

fn accept(response: Response, code: &str) -> Result<Response, ProviderError> {
    let status = response.status();
    if status == StatusCode::UNAUTHORIZED {
        let mut error = upstream_failed("Google Health access token is unauthorized".to_owned());
        error.kind = ErrorKind::Unauthorized;
        return Err(error);
    }
    if !status.is_success() {
        return Err(upstream_failed(format!("Google Health {code} returned HTTP {}", status.as_u16())));
    }
    Ok(response)
}

async fn read_text(response: Response, code: &str) -> Result<String, ProviderError> {
    response.text().await.map_err(|error| {
        upstream_failed(format!("Google Health {code} response was cut off: {}", http::describe(error)))
    })
}

async fn read_json(response: Response, code: &str) -> Result<(Box<RawValue>, Value), ProviderError> {
    http::json_object(read_text(response, code).await?).ok_or_else(|| invalid_response(code))
}

fn upstream_failed(message: String) -> ProviderError {
    ProviderError::new(ErrorKind::Retryable, "google_health_upstream_failed", message)
}

fn invalid_response(code: &str) -> ProviderError {
    let message = format!("Google Health returned an invalid {code} page");
    ProviderError::new(ErrorKind::Retryable, "google_health_invalid_response", message)
}

fn time_filter(time: TimeFilter, code: &str, from: Timestamp, to: Timestamp) -> String {
    let field = match time {
        TimeFilter::IntervalStart | TimeFilter::OpenIntervalStart => "interval.start_time",
        TimeFilter::IntervalEnd => "interval.end_time",
        TimeFilter::Sample => "sample_time.physical_time",
        TimeFilter::CivilDate => "date",
        TimeFilter::CivilStart | TimeFilter::SessionStart => "interval.civil_start_time",
    };
    let field = format!("{}.{field}", code.replace('-', "_"));
    let (start, end) = match time {
        TimeFilter::OpenIntervalStart => return format!(r#"{field} >= "{}""#, format_instant(from)),
        TimeFilter::IntervalStart | TimeFilter::IntervalEnd | TimeFilter::Sample => {
            (format_instant(from), format_instant(to))
        }
        TimeFilter::CivilDate | TimeFilter::CivilStart => {
            let (start, end) = civil_dates(from, to);
            (start.to_string(), end.to_string())
        }
        TimeFilter::SessionStart => {
            let (start, end) = civil_dates(from, to);
            ((start - TimeDelta::days(1)).to_string(), (end + TimeDelta::days(1)).to_string())
        }
    };
    format!(r#"{field} >= "{start}" AND {field} < "{end}""#)
}

/// Applies the bounds that the query could not express.
fn keep_window(
    points: &mut Vec<Value>,
    time: TimeFilter,
    code: &str,
    window: &Window,
) -> Result<(), ProviderError> {
    let field = field_name(code);
    let start = |point: &Value| parse_instant(&point.object(&field)?.object("interval")?.text("startTime")?);
    match time {
        TimeFilter::SessionStart => {
            points
                .retain(|point| start(point).is_some_and(|start| start >= window.from && start < window.to));
        }
        TimeFilter::OpenIntervalStart => {
            if points.iter().any(|point| start(point).is_none()) {
                return Err(invalid_response(code));
            }
            points.retain(|point| start(point).is_some_and(|start| start < window.to));
        }
        _ => {}
    }
    Ok(())
}

/// The UTC dates a window covers, end exclusive. A day that is still open counts as a whole.
fn civil_dates(from: Timestamp, to: Timestamp) -> (NaiveDate, NaiveDate) {
    let last = (to - TimeDelta::nanoseconds(1)).date_naive();
    (from.date_naive(), last + TimeDelta::days(1))
}

fn civil_date(date: NaiveDate) -> Value {
    json!({ "year": date.year(), "month": date.month(), "day": date.day() })
}

pub(super) fn read_civil_date(date: &Value) -> Option<NaiveDate> {
    let part = |key| date.long(key);
    NaiveDate::from_ymd_opt(
        part("year")?.try_into().ok()?,
        part("month")?.try_into().ok()?,
        part("day")?.try_into().ok()?,
    )
}

/// Gives equal data points equal JSON. IDs contain times and are hashed from that JSON, so it must not matter
/// whether Google writes 72 or 72.0, uses an offset, or sends a field that has its default value. Only the
/// parts of civil dates and times are integers in this API. It writes 64-bit integers as strings.
fn normalize_spelling(value: &mut Value, is_civil: bool) {
    match value {
        Value::Object(fields) => {
            fields.retain(|_, field| match field {
                Value::Bool(flag) => *flag,
                Value::String(text) => !text.is_empty() && !text.ends_with("_UNSPECIFIED"),
                Value::Array(items) => !items.is_empty(),
                Value::Number(number) => !is_civil || number.as_i64() != Some(0),
                Value::Null => false,
                Value::Object(_) => true,
            });
            for (key, field) in fields {
                match field {
                    Value::String(text) if key.ends_with("Time") => {
                        if let Some(instant) = parse_instant(text) {
                            *text = format_instant(instant);
                        }
                    }
                    field => normalize_spelling(field, is_civil || key == "date" || key == "time"),
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| normalize_spelling(item, false)),
        Value::Number(number) if !is_civil => {
            if let Some(double) = number.as_f64() {
                *value = double.into();
            }
        }
        _ => {}
    }
}
