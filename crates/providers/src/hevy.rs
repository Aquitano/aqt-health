use std::borrow::Cow;

use aqt_core::provider::HEVY;
use aqt_core::record::wire::{Deletion, Record, Workout, WorkoutExercise, WorkoutSet};
use aqt_core::time::{Timestamp, format_instant, parse_instant};
use aqt_core::validation::ValidationIssue;
use async_trait::async_trait;
use chrono::{SubsecRound, TimeDelta};
use reqwest::{Client, StatusCode};
use serde_json::Value;

use crate::json::Fields;
use crate::{
    DataType, ErrorKind, Fetched, Provider, ProviderError, ProviderInfo, REQUEST_INTERVAL, Window, Windowing,
    http,
};

const MAX_PAGE_SIZE: u32 = 10;
const MAX_PAGES: i32 = 10_000;

static INFO: ProviderInfo = ProviderInfo {
    code: HEVY,
    display_name: "Hevy",
    vendor: "Hevy",
    setup_advice: "Set AQT_HEALTH_HEVY_API_KEY on the server",
    default_instance_id: "hevy-me",
    data_types: &[DataType {
        code: "workouts",
        cache_key: "workouts",
        windowing: Windowing::FullRange,
        always_refresh: true,
    }],
    max_sync_range_days: 31,
    supports_page_size: true,
    reports_empty_data_types: false,
    syncs_whole_history_first: true,
};

/// Reads the feed of changed and deleted workouts of the one account the server has an API key for.
pub struct Hevy {
    http: Client,
    api_key: String,
    api_base_url: String,
}

impl Hevy {
    pub fn new(http: Client, api_key: String, api_base_url: String) -> Self {
        Self { http, api_key, api_base_url }
    }

    async fn read_page(&self, since: &str, page: i32, page_size: u32) -> Result<String, ProviderError> {
        let url = http::with_query(
            &format!("{}/v1/workouts/events", self.api_base_url),
            &[("since", since), ("page", &page.to_string()), ("pageSize", &page_size.to_string())],
        );
        let failed = |error| {
            let message = format!("Hevy request failed: {}", http::describe(error));
            ProviderError::new(ErrorKind::Retryable, "hevy_sync_failed", message)
        };
        let request = self.http.get(url).header("api-key", &self.api_key);
        let response = http::send(request, is_temporary).await.map_err(failed)?;
        if !response.status().is_success() {
            return Err(refused(response.status()));
        }
        response.text().await.map_err(failed)
    }
}

#[async_trait]
impl Provider for Hevy {
    fn info(&self) -> &'static ProviderInfo {
        &INFO
    }

    fn missing_settings(&self) -> Vec<ValidationIssue> {
        if self.api_key.trim().is_empty() {
            vec![ValidationIssue::required("hevy.apiKey")]
        } else {
            Vec::new()
        }
    }

    async fn fetch(&self, _access_token: &str, window: &Window) -> Result<Fetched, ProviderError> {
        // Hevy leaves out what changed at `since` itself, so the request starts a second early.
        let since = (window.from - TimeDelta::seconds(1)).trunc_subsecs(0).max(Timestamp::UNIX_EPOCH);
        let since = format_instant(since);
        let page_size = window.page_size.unwrap_or(MAX_PAGE_SIZE).min(MAX_PAGE_SIZE);
        let mut fetched = Fetched::default();
        let mut page = 1;
        loop {
            let body = self.read_page(&since, page, page_size).await?;
            let (raw, mut payload) = http::json_object(body).ok_or_else(invalid_page)?;
            let page_count = int(&payload, "page_count")?
                .filter(|count| (0..=MAX_PAGES).contains(count))
                .ok_or_else(invalid_page)?;
            let Some(Value::Array(events)) = payload.get_mut("events").map(Value::take) else {
                return Err(invalid_page());
            };
            if int(&payload, "page")? != Some(page) || (page < page_count && events.is_empty()) {
                return Err(invalid_page());
            }
            fetched.pages.push(raw);
            for event in events {
                read_event(event, window, &mut fetched)?;
            }
            if page >= page_count {
                return Ok(fetched);
            }
            page += 1;
            tokio::time::sleep(REQUEST_INTERVAL).await;
        }
    }
}

fn is_temporary(status: StatusCode) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error()
}

fn refused(status: StatusCode) -> ProviderError {
    let (code, advice) = match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => (
            "hevy_key_rejected",
            Some(
                "Hevy rejected the API key. Check AQT_HEALTH_HEVY_API_KEY on the server and the \
                 account's Pro access.",
            ),
        ),
        StatusCode::TOO_MANY_REQUESTS => {
            ("hevy_rate_limited", Some("Hevy rate limited the sync. Retry later."))
        }
        _ => ("hevy_upstream_failed", None),
    };
    let kind = if is_temporary(status) { ErrorKind::Retryable } else { ErrorKind::Permanent };
    let message = format!("Hevy returned HTTP {}", status.as_u16());
    ProviderError { advice, ..ProviderError::new(kind, code, message) }
}

fn invalid_page() -> ProviderError {
    let message = "Hevy returned an invalid workout page";
    ProviderError::new(ErrorKind::Retryable, "hevy_invalid_response", message)
        .with_advice("Hevy returned an invalid workout page. The sync did not advance.")
}

fn read_event(event: Value, window: &Window, fetched: &mut Fetched) -> Result<(), ProviderError> {
    let is_deletion = match event.text("type").as_deref() {
        Some("updated") => false,
        Some("deleted") => true,
        _ => return Err(invalid_page()),
    };
    let (record, changed_at) = if is_deletion {
        (&event, instant(&event, "deleted_at")?)
    } else {
        let workout = event.object("workout").ok_or_else(invalid_page)?;
        (workout, instant(workout, "updated_at")?)
    };
    if changed_at < window.from || window.to <= changed_at {
        return Ok(());
    }
    let id = required(record, "id")?;
    // The newest change of a workout comes first, also across pages.
    if fetched.changed_at.contains_key(&id) {
        return Ok(());
    }
    fetched.records.push(if is_deletion {
        let deleted_at = format_instant(changed_at);
        Record::WorkoutDeletion(Deletion { provider_record_id: id.clone(), deleted_at })
    } else {
        Record::Workout(read_workout(id.clone(), record)?)
    });
    fetched.changed_at.insert(id, changed_at);
    fetched.source_records.push(event);
    Ok(())
}

fn read_workout(id: String, workout: &Value) -> Result<Workout, ProviderError> {
    Ok(Workout {
        provider_record_id: id,
        start_at: format_instant(instant(workout, "start_time")?),
        end_at: format_instant(instant(workout, "end_time")?),
        title: optional_text(workout, "title")
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| "Workout".to_owned()),
        activity_type: None,
        notes: optional_text(workout, "description"),
        routine_id: optional_text(workout, "routine_id"),
        exercises: in_order(workout, "exercises")?
            .into_iter()
            .map(read_exercise)
            .collect::<Result<_, _>>()?,
        details: None,
    })
}

fn read_exercise(exercise: &Value) -> Result<WorkoutExercise, ProviderError> {
    Ok(WorkoutExercise {
        title: required(exercise, "title")?,
        exercise_template_id: optional_text(exercise, "exercise_template_id"),
        superset_id: int(exercise, "superset_id")?.or(int(exercise, "supersets_id")?),
        notes: optional_text(exercise, "notes"),
        sets: in_order(exercise, "sets")?.into_iter().map(read_set).collect::<Result<_, _>>()?,
    })
}

fn read_set(set: &Value) -> Result<WorkoutSet, ProviderError> {
    Ok(WorkoutSet {
        kind: required(set, "type")?,
        weight_kg: number(set, "weight_kg")?,
        reps: int(set, "reps")?,
        distance_meters: number(set, "distance_meters")?,
        duration_seconds: number(set, "duration_seconds")?,
        rpe: number(set, "rpe")?,
        custom_metric: number(set, "custom_metric")?,
    })
}

/// The items of a list by their `index`. Those without one come first.
fn in_order<'a>(record: &'a Value, key: &str) -> Result<Vec<&'a Value>, ProviderError> {
    let items = record.get(key).and_then(Value::as_array).ok_or_else(invalid_page)?;
    let mut indexed = items
        .iter()
        .map(|item| Ok((int(item, "index")?, item)))
        .collect::<Result<Vec<_>, ProviderError>>()?;
    indexed.sort_by_key(|(index, _)| *index);
    Ok(indexed.into_iter().map(|(_, item)| item).collect())
}

fn required(record: &Value, key: &str) -> Result<String, ProviderError> {
    optional_text(record, key).filter(|text| !text.trim().is_empty()).ok_or_else(invalid_page)
}

fn optional_text(record: &Value, key: &str) -> Option<String> {
    record.text(key).map(Cow::into_owned)
}

fn instant(record: &Value, key: &str) -> Result<Timestamp, ProviderError> {
    parse_instant(&required(record, key)?).ok_or_else(invalid_page)
}

fn int(record: &Value, key: &str) -> Result<Option<i32>, ProviderError> {
    readable(record, key, record.int(key))
}

fn number(record: &Value, key: &str) -> Result<Option<f64>, ProviderError> {
    readable(record, key, record.double(key))
}

/// A sync that skipped an odd value would delete it from a stored workout, so the page is refused.
fn readable<T>(record: &Value, key: &str, value: Option<T>) -> Result<Option<T>, ProviderError> {
    let is_missing = record.get(key).is_none_or(Value::is_null);
    if value.is_some() || is_missing { Ok(value) } else { Err(invalid_page()) }
}

#[cfg(test)]
mod tests;
