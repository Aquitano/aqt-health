use std::collections::HashSet;
use std::time::Duration;

use aqt_core::documents::{Content, Document, Exercise, Set, Workout};
use aqt_core::facts::{Fact, Invalid, Normalized, Origin, Request, Skipped, Update};
use aqt_core::provider::HEVY;
use aqt_core::time::{Timestamp, format_instant};
use async_trait::async_trait;
use chrono::{SubsecRound, TimeDelta};
use reqwest::{Client, StatusCode};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::api::{Api, Refusal, Service, check_http_status};
use crate::json::Fields;
use crate::{Access, Answer, ErrorKind, Fetching, Page, Provider, ProviderError, Stream};

const PAGE_SIZE: &str = "10";
const EVENTS: &str = "v1/workouts/events";

static STREAMS: &[Stream] = &[Stream { code: "workouts", fetching: Fetching::Changes }];

static SERVICE: Service = Service {
    name: "Hevy",
    interval: Duration::from_millis(500),
    check: |status, _| match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(Refusal {
            kind: ErrorKind::CredentialsRefused,
            detail: Some("check the API key and the account's Pro access".to_owned()),
        }),
        _ => check_http_status(status),
    },
};

/// The feed of changed and deleted workouts of the one account the server has an API key for.
pub struct Hevy {
    api: Api,
    api_key: String,
}

impl Hevy {
    pub fn new(http: Client, base_url: &str, api_key: String) -> Self {
        Self { api: Api::new(http, base_url, &SERVICE), api_key }
    }
}

#[async_trait]
impl Provider for Hevy {
    fn code(&self) -> &'static str {
        HEVY
    }

    fn name(&self) -> &'static str {
        SERVICE.name
    }

    fn streams(&self) -> &'static [Stream] {
        STREAMS
    }

    fn access(&self) -> Access<'_> {
        Access::Key { account: "me", is_configured: !self.api_key.is_empty() }
    }

    async fn fetch(
        &self,
        _stream: &str,
        request: &Request,
        _token: &str,
    ) -> Result<Vec<Page>, ProviderError> {
        let Request::Since(since) = request else {
            return Err(ProviderError::new(ErrorKind::Rejected, format!("cannot answer {request:?}")));
        };
        // Hevy leaves out what changed at `since` itself, so the request starts a second early.
        let since = (*since - TimeDelta::seconds(1)).trunc_subsecs(0).max(Timestamp::UNIX_EPOCH);
        let since = format_instant(since);
        let call = |page: Option<&str>| {
            let query = [("since", &*since), ("page", page.unwrap_or("1")), ("pageSize", PAGE_SIZE)];
            self.api.get(EVENTS).header("api-key", &self.api_key).query(&query)
        };
        self.api.read_pages(call, next_page).await
    }

    fn normalize(&self, _stream: &str, answer: &Answer) -> Result<Normalized, ProviderError> {
        let mut normalized = Normalized::default();
        let mut seen = HashSet::new();
        for page in &answer.pages {
            let page = page.json()?;
            // The newest change of a workout comes first, also across pages.
            for event in page.items("events") {
                let (id, facts) = read_event(event);
                if id.is_some_and(|id| !seen.insert(id.to_owned())) {
                    continue;
                }
                match (id, facts) {
                    (Some(id), Ok(facts)) => {
                        normalized.updates.push(Update { origin: Origin::Record(id.to_owned()), facts });
                    }
                    // What is stored of the workout stays.
                    (id, Err(reason)) => {
                        normalized.unread.extend(id.map(str::to_owned));
                        normalized.skipped.push(Skipped::new(id, reason.to_string()));
                    }
                    (None, Ok(_)) => normalized.skipped.push(Skipped::new(None, "an event names no workout")),
                }
            }
        }
        Ok(normalized)
    }
}

fn next_page(page: &str) -> serde_json::Result<Option<String>> {
    #[derive(Deserialize)]
    struct Page {
        page: u32,
        page_count: u32,
    }
    let Page { page, page_count } = serde_json::from_str(page)?;
    Ok((page < page_count).then(|| (page + 1).to_string()))
}

/// The workout an event is about, and what it is now. A deleted one has no facts.
fn read_event(event: &Value) -> (Option<&str>, Result<Vec<Fact>, Invalid>) {
    match event.text("type") {
        Some("deleted") => (event.text("id"), Ok(Vec::new())),
        Some("updated") => {
            let workout = &event["workout"];
            (workout.text("id"), read_workout(workout).map(|fact| vec![fact]))
        }
        _ => (None, Err("an event has an unknown type".into())),
    }
}

fn read_workout(workout: &Value) -> Result<Fact, Invalid> {
    let instant = |key: &str| workout.instant(key).ok_or_else(|| format!("the workout has no {key}"));
    let details = Map::from_iter(
        ["routine_id"].into_iter().filter_map(|key| Some((key.to_owned(), workout.text(key)?.into()))),
    );
    let content = Workout {
        title: workout.text("title").unwrap_or("Workout").to_owned(),
        activity: None,
        notes: workout.text("description").map(str::to_owned),
        exercises: in_order(workout, "exercises")?
            .into_iter()
            .map(read_exercise)
            .collect::<Result<_, _>>()?,
        details: (!details.is_empty()).then_some(details),
        ..Workout::default()
    };
    Fact::document(Document {
        key: workout.text("id").map(str::to_owned),
        start: instant("start_time")?,
        end: Some(instant("end_time")?),
        content: Content::Workout(Box::new(content)),
    })
}

fn read_exercise(exercise: &Value) -> Result<Exercise, Invalid> {
    Ok(Exercise {
        title: exercise.text("title").ok_or("an exercise has no title")?.to_owned(),
        template_id: exercise.text("exercise_template_id").map(str::to_owned),
        // Hevy documents one name and has sent the other.
        superset_id: match optional(exercise, "superset_id", Fields::int)? {
            None => optional(exercise, "supersets_id", Fields::int)?,
            id => id,
        },
        notes: exercise.text("notes").map(str::to_owned),
        sets: in_order(exercise, "sets")?.into_iter().map(read_set).collect::<Result<_, _>>()?,
    })
}

fn read_set(set: &Value) -> Result<Set, Invalid> {
    Ok(Set {
        kind: set.text("type").ok_or("a set has no type")?.to_owned(),
        weight_kg: optional(set, "weight_kg", Fields::double)?,
        reps: optional(set, "reps", Fields::int)?,
        distance_meters: optional(set, "distance_meters", Fields::double)?,
        duration_seconds: optional(set, "duration_seconds", Fields::double)?,
        rpe: optional(set, "rpe", Fields::double)?,
        custom_metric: optional(set, "custom_metric", Fields::double)?,
    })
}

/// The items of a list by their `index`. Those without one come first.
fn in_order<'a>(record: &'a Value, key: &str) -> Result<Vec<&'a Value>, Invalid> {
    let items = record.get(key).and_then(Value::as_array).ok_or_else(|| format!("the {key} are missing"))?;
    let mut items: Vec<&Value> = items.iter().collect();
    items.sort_by_key(|item| item.int("index"));
    Ok(items)
}

/// Tells a value that is missing from one that cannot be read. Leaving that out would delete it from a workout
/// that is stored.
fn optional<T>(record: &Value, key: &str, read: fn(&Value, &str) -> Option<T>) -> Result<Option<T>, Invalid> {
    match read(record, key) {
        None if record.get(key).is_some_and(|value| !value.is_null()) => {
            Err(format!("{key} cannot be read").into())
        }
        value => Ok(value),
    }
}

#[cfg(test)]
mod tests {
    use aqt_core::time::parse_instant;
    use serde_json::json;

    use super::*;
    use crate::testing::{
        answer, answer_in_order, client, facts_json, json as respond, query, requests, server,
    };

    fn workout(id: &str, weight: &Value) -> Value {
        json!({"type": "updated", "workout": {
            "id": id, "title": "Push", "description": "", "routine_id": "r1",
            "start_time": "2026-04-01T17:00:00+00:00", "end_time": "2026-04-01T18:00:00+00:00",
            "updated_at": "2026-04-01T18:01:00Z",
            "exercises": [{"index": 0, "title": "Bench Press", "exercise_template_id": "79D0BB3A",
                "superset_id": null, "notes": "", "sets": [
                    {"index": 1, "type": "normal", "weight_kg": weight, "reps": 5, "rpe": null},
                    {"index": 0, "type": "warmup", "weight_kg": 40, "reps": 8}]}],
        }})
    }

    fn normalize(events: &Value) -> Normalized {
        let hevy = Hevy::new(client(), "", String::new());
        let request = Request::Since(Timestamp::UNIX_EPOCH);
        hevy.normalize("workouts", &answer(request, [json!({"events": events})])).unwrap()
    }

    #[test]
    fn the_newest_change_of_a_workout_counts() {
        let normalized = normalize(&json!([
            workout("a", &json!(82.5)),
            {"type": "deleted", "id": "b", "deleted_at": "2026-04-02T00:00:00Z"},
            workout("a", &json!(80)),
            workout("b", &json!(60)),
        ]));
        let ids: Vec<_> =
            normalized.updates.iter().map(|update| (update.origin.key(), update.facts.len())).collect();
        assert_eq!(ids, [("a".to_owned(), 1), ("b".to_owned(), 0)]);
        assert_eq!(
            facts_json(&normalized),
            json!([{"type": "workout", "start": "2026-04-01T17:00:00Z", "end": "2026-04-01T18:00:00Z", "data": {
                "title": "Push",
                "exercises": [{"title": "Bench Press", "templateId": "79D0BB3A", "sets": [
                    {"type": "warmup", "weightKg": 40.0, "reps": 8},
                    {"type": "normal", "weightKg": 82.5, "reps": 5},
                ]}],
                "details": {"routine_id": "r1"},
            }}])
        );
    }

    #[test]
    fn a_workout_with_an_unreadable_value_is_reported_and_not_replaced() {
        let normalized = normalize(&json!([workout("a", &json!("heavy")), workout("b", &json!(60))]));
        assert_eq!(normalized.updates.len(), 1);
        assert_eq!(normalized.skipped, [Skipped::new(Some("a"), "weight_kg cannot be read")]);
        assert_eq!(normalized.unread, ["a"]);
    }

    #[tokio::test(start_paused = true)]
    async fn asks_for_every_page_from_a_second_before_the_last_change() {
        let server = server().await;
        let page = |page| respond(json!({"page": page, "page_count": 2, "events": []}));
        answer_in_order(&server, [page(1), page(2)]).await;
        let hevy = Hevy::new(client(), &server.uri(), "key".to_owned());
        let since = parse_instant("2026-04-01T12:00:00.5Z").unwrap();
        let pages = hevy.fetch("workouts", &Request::Since(since), "").await.unwrap();
        assert_eq!(pages.len(), 2);
        let sent = requests(&server).await;
        assert_eq!(sent[1].headers["api-key"], "key");
        assert_eq!(query(&sent[1])["page"], "2");
        assert_eq!(query(&sent[1])["since"], "2026-04-01T11:59:59Z");
    }
}
