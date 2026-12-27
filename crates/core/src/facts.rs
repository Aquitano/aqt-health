//! What a batch says. A fact can only be created with values that its metric allows.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::ops::RangeInclusive;

use chrono::{DateTime, NaiveDate, SubsecRound, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use utoipa::ToSchema;

use crate::documents::{Content, Document, SLEEP, Sleep, WORKOUT, Workout};
use crate::metrics::{Aggregate, Metric, UNKNOWN};
use crate::number::round_to_scalar_precision;
use crate::time::Timestamp;

/// What was measured: a metric, and where the metric has them the situation and the body part.
#[derive(Debug, Clone, Copy)]
pub struct Quantity {
    pub metric: &'static Metric,
    pub context: Option<&'static str>,
    pub segment: Option<&'static str>,
}

impl PartialEq for Quantity {
    fn eq(&self, other: &Self) -> bool {
        self.metric.code == other.metric.code
            && self.context == other.context
            && self.segment == other.segment
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "FactJson", into = "FactJson")]
pub enum Fact {
    Sample { quantity: Quantity, at: Timestamp, value: f64 },
    Interval { quantity: Quantity, start: Timestamp, end: Timestamp, value: f64 },
    Daily { quantity: Quantity, date: NaiveDate, value: f64 },
    Document(Document),
}

/// A fact as clients send it.
#[serde_with::skip_serializing_none]
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
#[schema(as = Fact)]
pub enum FactJson {
    /// A value at a time.
    Sample {
        metric: String,
        context: Option<String>,
        segment: Option<String>,
        at: DateTime<Utc>,
        value: f64,
    },
    /// An amount over a stretch of time.
    Interval {
        metric: String,
        context: Option<String>,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        value: f64,
    },
    /// A value that the source gives for a whole date. It has one per date, so of several the last one sent counts.
    Daily {
        metric: String,
        context: Option<String>,
        date: NaiveDate,
        value: f64,
    },
    Workout {
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        data: Workout,
    },
    Sleep {
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        data: Sleep,
    },
    /// Anything else, stored as it is.
    Document {
        kind: String,
        start: DateTime<Utc>,
        end: Option<DateTime<Utc>>,
        data: Map<String, Value>,
    },
}

/// Why a value cannot be a fact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invalid {
    /// It was read, and the metric does not allow it. Devices do measure such values.
    OutOfRange(String),
    /// It is not what was expected.
    Unreadable(String),
}

impl From<String> for Invalid {
    fn from(reason: String) -> Self {
        Self::Unreadable(reason)
    }
}

impl From<&str> for Invalid {
    fn from(reason: &str) -> Self {
        Self::Unreadable(reason.to_owned())
    }
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (Self::OutOfRange(reason) | Self::Unreadable(reason)) = self;
        f.write_str(reason)
    }
}

impl Quantity {
    pub fn new(code: &str, context: Option<&str>, segment: Option<&str>) -> Result<Self, Invalid> {
        let metric = Metric::find(code).ok_or_else(|| format!("there is no metric '{code}'"))?;
        let context = match context {
            None if metric.contexts.is_empty() => None,
            None => Some(UNKNOWN),
            Some(context) => Some(one_of(metric.contexts, context, code, "context")?),
        };
        let segment = match segment {
            None if metric.segments.is_empty() => None,
            None => return Err(format!("{code} needs a segment").into()),
            Some(segment) => Some(one_of(metric.segments, segment, code, "segment")?),
        };
        Ok(Self { metric, context, segment })
    }

    pub fn of(code: &'static str) -> Self {
        Self::new(code, None, None).expect("a metric of the catalog without a segment")
    }

    fn check(&self, value: f64) -> Result<f64, Invalid> {
        let Metric { code, range, unit, .. } = self.metric;
        // Providers send values such as 62.861000000000004.
        let value = round_to_scalar_precision(value);
        // The value stays out of the message, because messages end up in logs.
        let out_of_range = || Invalid::OutOfRange(format!("{code} is outside of its range in {unit}"));
        range.contains(value).then_some(value).ok_or_else(out_of_range)
    }
}

fn one_of(
    known: &[&'static str],
    value: &str,
    code: &str,
    name: &'static str,
) -> Result<&'static str, Invalid> {
    known
        .iter()
        .find(|known| **known == value)
        .copied()
        .ok_or_else(|| format!("{code} has no {name} '{value}'").into())
}

/// The local day on which clocks go back. Longer amounts are totals, and a source should send those for a date.
pub const LONGEST_INTERVAL: TimeDelta = TimeDelta::hours(25);
/// Food and drink that a source logs for an instant.
const MOMENT: TimeDelta = TimeDelta::seconds(1);
const LONGEST_SLEEP: TimeDelta = TimeDelta::days(2);

impl Fact {
    pub fn sample(quantity: Quantity, at: Timestamp, value: f64) -> Result<Self, Invalid> {
        if quantity.metric.aggregate != Aggregate::Mean {
            return Err(format!("{} is an amount and needs a start and an end", quantity.metric.code).into());
        }
        Ok(Self::Sample { quantity, at: stored(at), value: quantity.check(value)? })
    }

    pub fn interval(
        quantity: Quantity,
        start: Timestamp,
        end: Timestamp,
        value: f64,
    ) -> Result<Self, Invalid> {
        if quantity.metric.aggregate != Aggregate::Sum {
            let problem = "is measured at a time and cannot cover a stretch";
            return Err(format!("{} {problem}", quantity.metric.code).into());
        }
        let (start, mut end) = (stored(start), stored(end));
        if start == end && quantity.metric.adds_up_at_once {
            end += MOMENT;
        }
        if start >= end || end - start > LONGEST_INTERVAL {
            return Err(
                format!("{} must cover more than nothing and at most a day", quantity.metric.code).into()
            );
        }
        Ok(Self::Interval { quantity, start, end, value: quantity.check(value)? })
    }

    pub fn daily(quantity: Quantity, date: NaiveDate, value: f64) -> Result<Self, Invalid> {
        Ok(Self::Daily { quantity, date, value: quantity.check(value)? })
    }

    pub fn document(document: Document) -> Result<Self, Invalid> {
        let Document { key, start, end, content } = document;
        let (start, end) = (stored(start), end.map(stored));
        let kind = content.kind();
        if kind.trim().is_empty() || kind.contains('\0') {
            return Err("a document needs a kind, without null characters".into());
        }
        if matches!(content, Content::Other { .. }) && [WORKOUT, SLEEP].contains(&kind) {
            return Err(format!("a {kind} has a type of its own").into());
        }
        if end.is_some_and(|end| end < start) {
            return Err(format!("{kind} ends before it starts").into());
        }
        if let Content::Sleep(sleep) = &content {
            check_sleep(sleep, start, end)?;
        }
        Ok(Self::Document(Document { key, start, end, content }))
    }

    /// The UTC day the fact belongs to: where it starts, or for sleep where it ends.
    pub fn day(&self) -> NaiveDate {
        match self {
            Self::Sample { at, .. } => at.date_naive(),
            Self::Interval { start, .. } => start.date_naive(),
            Self::Daily { date, .. } => *date,
            Self::Document(Document { start, end, content: Content::Sleep(_), .. }) => {
                end.unwrap_or(*start).date_naive()
            }
            Self::Document(document) => document.start.date_naive(),
        }
    }
}

fn check_sleep(sleep: &Sleep, start: Timestamp, end: Option<Timestamp>) -> Result<(), Invalid> {
    let end = end.filter(|end| *end > start && *end - start <= LONGEST_SLEEP);
    let end = end.ok_or("sleep must have an end after its start and at most two days later")?;
    if sleep.stages.is_empty() && sleep.summary.is_none() {
        return Err("sleep needs stages or a summary".into());
    }
    let is_inside = |at: Timestamp| (start..=end).contains(&at);
    let fits = sleep
        .stages
        .iter()
        .all(|stage| stage.start < stage.end && is_inside(stage.start) && is_inside(stage.end));
    if fits { Ok(()) } else { Err("a sleep stage lies outside of its night".into()) }
}

/// PostgreSQL stores microseconds, and facts are compared with stored ones.
fn stored(at: Timestamp) -> Timestamp {
    at.trunc_subsecs(6)
}

impl TryFrom<FactJson> for Fact {
    type Error = Invalid;

    fn try_from(json: FactJson) -> Result<Self, Invalid> {
        let document = |start, end, content| Self::document(Document { key: None, start, end, content });
        match json {
            FactJson::Sample { metric, context, segment, at, value } => {
                Self::sample(Quantity::new(&metric, context.as_deref(), segment.as_deref())?, at, value)
            }
            FactJson::Interval { metric, context, start, end, value } => {
                Self::interval(Quantity::new(&metric, context.as_deref(), None)?, start, end, value)
            }
            FactJson::Daily { metric, context, date, value } => {
                Self::daily(Quantity::new(&metric, context.as_deref(), None)?, date, value)
            }
            FactJson::Workout { start, end, data } => {
                document(start, Some(end), Content::Workout(Box::new(data)))
            }
            FactJson::Sleep { start, end, data } => {
                document(start, Some(end), Content::Sleep(Box::new(data)))
            }
            FactJson::Document { kind, start, end, data } => {
                document(start, end, Content::Other { kind, data })
            }
        }
    }
}

impl From<Fact> for FactJson {
    fn from(fact: Fact) -> Self {
        let text = |text: Option<&str>| text.map(str::to_owned);
        match fact {
            Fact::Sample { quantity: Quantity { metric, context, segment }, at, value } => Self::Sample {
                metric: metric.code.to_owned(),
                context: text(context),
                segment: text(segment),
                at,
                value,
            },
            Fact::Interval { quantity, start, end, value } => Self::Interval {
                metric: quantity.metric.code.to_owned(),
                context: text(quantity.context),
                start,
                end,
                value,
            },
            Fact::Daily { quantity, date, value } => Self::Daily {
                metric: quantity.metric.code.to_owned(),
                context: text(quantity.context),
                date,
                value,
            },
            Fact::Document(Document { start, end, content, .. }) => match content {
                Content::Workout(data) => Self::Workout { start, end: end.unwrap_or(start), data: *data },
                Content::Sleep(data) => Self::Sleep { start, end: end.unwrap_or(start), data: *data },
                Content::Other { kind, data } => Self::Document { kind, start, end, data },
            },
        }
    }
}

/// The facts of an answer, and what in it could not be used.
#[derive(Debug, Default)]
pub struct Reading {
    pub facts: Vec<Fact>,
    pub skipped: Vec<Skipped>,
    /// How many of the skipped items were not what was expected.
    pub unreadable: usize,
    /// The first reason recorded by [`Self::skip`].
    pub first_unreadable: Option<String>,
}

/// An item of an answer that gave no fact.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Skipped {
    /// The provider's or client's ID of the item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub reason: String,
}

impl Skipped {
    pub fn new(key: Option<&str>, reason: impl Into<String>) -> Self {
        Self { key: key.map(str::to_owned), reason: reason.into() }
    }
}

impl Reading {
    pub fn add(&mut self, key: Option<&str>, fact: Result<Fact, Invalid>) {
        match fact {
            Ok(fact) => self.facts.push(fact),
            Err(Invalid::OutOfRange(reason)) => self.skipped.push(Skipped::new(key, reason)),
            Err(Invalid::Unreadable(reason)) => self.skip(key, reason),
        }
    }

    pub fn skip(&mut self, key: Option<&str>, reason: impl Into<String>) {
        let reason = reason.into();
        if self.first_unreadable.is_none() {
            self.first_unreadable = Some(reason.clone());
        }
        self.unreadable += 1;
        self.skipped.push(Skipped::new(key, reason));
    }
}

/// What a batch changes.
#[derive(Debug, Default, PartialEq)]
pub struct Normalized {
    pub updates: Vec<Update>,
    pub skipped: Vec<Skipped>,
    /// The keys of records that could not be read. A later version may read them, so the log has to keep them.
    pub unread: Vec<String>,
}

impl Normalized {
    /// Gives every requested day its facts. Facts of other days are dropped, because the answer is complete
    /// only for the days it was requested for.
    ///
    /// Refuses an answer with any unreadable item. A day is replaced as a whole, so storing a partial answer would
    /// delete facts that the provider failed to return.
    pub fn by_day(days: RangeInclusive<NaiveDate>, mut reading: Reading) -> Result<Self, String> {
        if reading.unreadable > 0 {
            let first = reading.first_unreadable.as_deref().unwrap_or("an item could not be read");
            let count = reading.unreadable;
            let readable = reading.facts.len();
            let readable_word = if readable != 1 { "items" } else { "item" };
            let unreadable_word = if count != 1 { "items" } else { "item" };
            let summary = if readable == 0 {
                format!("none of {count} items could be read")
            } else {
                format!("{readable} {readable_word} could be read, but {count} {unreadable_word} could not")
            };
            return Err(format!("{summary}: {first}"));
        }
        name_documents(&mut reading.facts);
        keep_last_versions(&mut reading.facts);
        let mut updates: BTreeMap<NaiveDate, Vec<Fact>> = days
            .start()
            .iter_days()
            .take_while(|day| day <= days.end())
            .map(|day| (day, Vec::new()))
            .collect();
        for fact in reading.facts {
            if let Some(facts) = updates.get_mut(&fact.day()) {
                facts.push(fact);
            }
        }
        let updates = updates.into_iter().map(|(day, facts)| Update { origin: Origin::Day(day), facts });
        Ok(Self { updates: updates.collect(), skipped: reading.skipped, unread: Vec::new() })
    }
}

/// What a batch answers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Request {
    /// Everything between two UTC days, both included.
    Days(NaiveDate, NaiveDate),
    /// Every change since a time.
    Since(Timestamp),
    /// A document about the account as it is now.
    Current,
    /// Nothing was asked. A client sent it.
    Push,
}

/// New content of one origin, which replaces what the origin had.
#[derive(Debug, Clone, PartialEq)]
pub struct Update {
    pub origin: Origin,
    pub facts: Vec<Fact>,
}

/// What is replaced as a whole.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Origin {
    /// Everything a stream has on a UTC day.
    Day(NaiveDate),
    /// One record of a stream that sends changes.
    Record(String),
}

impl Origin {
    pub fn key(&self) -> String {
        match self {
            Self::Day(date) => date.to_string(),
            Self::Record(key) => key.clone(),
        }
    }
}

/// Gives documents without an ID one that stays the same while they do: their time, and a number where several
/// share it.
fn name_documents(facts: &mut Vec<Fact>) {
    let mut unnamed: HashMap<String, Vec<(String, usize)>> = HashMap::new();
    for (index, fact) in facts.iter().enumerate() {
        if let Fact::Document(document @ Document { key: None, start, end, content }) = fact {
            let time = format!("{}/{}/{}", content.kind(), start.timestamp_micros(), micros(*end));
            unnamed.entry(time).or_default().push((document.content.to_json().to_string(), index));
        }
    }
    let mut repeated = Vec::new();
    for (time, mut documents) in unnamed {
        documents.sort_unstable();
        documents.dedup_by(|next, first| {
            next.0 == first.0 && {
                repeated.push(next.1);
                true
            }
        });
        for (number, (_, index)) in documents.into_iter().enumerate() {
            if let Fact::Document(document) = &mut facts[index] {
                document.key = Some(if number == 0 { time.clone() } else { format!("{time}/{number}") });
            }
        }
    }
    repeated.sort_unstable();
    let mut index = 0;
    facts.retain(|_| {
        index += 1;
        repeated.binary_search(&(index - 1)).is_err()
    });
}

/// Of several documents with one key the last one is kept, whatever days they are on.
fn keep_last_versions(facts: &mut Vec<Fact>) {
    let mut seen = HashSet::new();
    facts.reverse();
    facts.retain(|fact| match fact {
        Fact::Document(document) => seen.insert((document.content.kind().to_owned(), document.key.clone())),
        _ => true,
    });
    facts.reverse();
}

fn micros(at: Option<Timestamp>) -> String {
    at.map(|at| at.timestamp_micros().to_string()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::metrics::{HEART_RATE, STEPS, WEIGHT};
    use crate::time::{parse_date, parse_instant};

    fn at(value: &str) -> Timestamp {
        parse_instant(value).expect("instant")
    }

    fn day(value: &str) -> NaiveDate {
        parse_date(value).expect("date")
    }

    fn fact(json: Value) -> Result<Fact, String> {
        serde_json::from_value(json).map_err(|error| error.to_string())
    }

    #[test]
    fn a_fact_keeps_its_json_and_gets_a_context_where_its_metric_has_them() {
        let sample =
            json!({"type": "sample", "metric": "heart_rate", "at": "2026-01-01T10:00:00Z", "value": 61.0});
        let read = fact(sample.clone()).expect("a fact");
        let mut expected = sample;
        expected["context"] = "unknown".into();
        assert_eq!(serde_json::to_value(read).expect("json"), expected);
    }

    #[test]
    fn values_no_metric_allows_are_refused_with_a_reason() {
        let sample = |metric: &str, value: f64| json!({"type": "sample", "metric": metric, "at": "2026-01-01T10:00:00Z", "value": value});
        let refused = [
            (sample("mood", 1.0), "there is no metric 'mood'"),
            (sample("heart_rate", 0.0), "heart_rate is outside of its range in bpm"),
            (
                json!({"type": "document", "kind": "workout", "start": "2026-01-01T10:00:00Z", "data": {}}),
                "a workout has a type of its own",
            ),
            (sample("segmental_fat_mass", 1.0), "segmental_fat_mass needs a segment"),
            (
                json!({"type": "interval", "metric": "steps", "start": "2026-01-01T10:00:00Z",
                       "end": "2026-01-01T10:00:00Z", "value": 5.0}),
                "steps must cover more than nothing and at most a day",
            ),
            (
                json!({"type": "sleep", "start": "2026-01-01T22:00:00Z", "end": "2026-01-02T06:00:00Z", "data": {
                       "stages": [{"stage": "deep", "start": "2026-01-01T21:00:00Z", "end": "2026-01-01T23:00:00Z"}]}}),
                "a sleep stage lies outside of its night",
            ),
        ];
        for (json, reason) in refused {
            assert_eq!(fact(json).expect_err("refused"), reason);
        }
    }

    #[test]
    fn an_answer_only_replaces_the_days_it_was_asked_for() {
        let steps = |start: &str, end: &str| {
            Fact::interval(Quantity::of(STEPS), at(start), at(end), 10.0).expect("steps")
        };
        let evening = steps("2026-01-02T23:55:00Z", "2026-01-03T00:05:00Z");
        let facts = vec![
            steps("2026-01-01T23:50:00Z", "2026-01-02T00:10:00Z"),
            evening.clone(),
            steps("2026-01-04T00:00:00Z", "2026-01-04T00:10:00Z"),
        ];
        let days = day("2026-01-02")..=day("2026-01-03");
        let reading = Reading { facts, ..Reading::default() };
        assert_eq!(
            Normalized::by_day(days, reading).expect("readable").updates,
            [
                Update { origin: Origin::Day(day("2026-01-02")), facts: vec![evening] },
                Update { origin: Origin::Day(day("2026-01-03")), facts: vec![] },
            ]
        );
    }

    #[test]
    fn an_answer_without_any_readable_item_is_refused() {
        let today = day("2026-01-02")..=day("2026-01-02");
        assert!(Normalized::by_day(today.clone(), Reading::default()).is_ok());
        let mut reading = Reading::default();
        reading.skip(None, "has no value");
        let refusal = Normalized::by_day(today, reading).expect_err("refused");
        assert_eq!(refusal, "none of 1 items could be read: has no value");
    }

    #[test]
    fn a_partial_answer_is_refused_before_it_can_replace_a_day() {
        let today = day("2026-01-02")..=day("2026-01-02");
        let mut reading = Reading::default();
        reading.add(None, Fact::sample(Quantity::of(HEART_RATE), at("2026-01-02T10:00:00Z"), 60.0));
        reading.skip(Some("broken"), "has no value");
        let refusal = Normalized::by_day(today, reading).expect_err("refused");
        assert_eq!(refusal, "1 item could be read, but 1 item could not: has no value");
    }

    #[test]
    fn a_refusal_names_the_unreadable_item_after_an_out_of_range_one() {
        let today = day("2026-01-02")..=day("2026-01-02");
        let mut reading = Reading::default();
        reading.add(None, Fact::sample(Quantity::of(HEART_RATE), at("2026-01-02T10:00:00Z"), 12.0));
        reading.skip(None, "has no value");
        let refusal = Normalized::by_day(today, reading).expect_err("refused");
        assert_eq!(refusal, "none of 1 items could be read: has no value");
    }

    #[test]
    fn a_value_out_of_range_empties_its_day_instead_of_refusing_the_answer() {
        let today = day("2026-01-02")..=day("2026-01-02");
        let mut reading = Reading::default();
        reading.add(None, Fact::sample(Quantity::of(HEART_RATE), at("2026-01-02T10:00:00Z"), 12.0));
        let normalized = Normalized::by_day(today, reading).expect("readable");
        assert_eq!((normalized.updates[0].facts.len(), normalized.skipped.len()), (0, 1));
    }

    #[test]
    fn of_two_versions_of_a_document_the_last_one_counts_on_whatever_day() {
        let version = |start: &str| {
            let content = Content::Other { kind: "meal".to_owned(), data: Map::new() };
            Fact::document(Document { key: Some("a".to_owned()), start: at(start), end: None, content })
        };
        let mut reading = Reading::default();
        reading.add(None, version("2026-01-02T10:00:00Z"));
        reading.add(None, version("2026-01-01T10:00:00Z"));
        let days = day("2026-01-01")..=day("2026-01-02");
        let updates = Normalized::by_day(days, reading).expect("readable").updates;
        assert_eq!(updates.iter().map(|update| update.facts.len()).collect::<Vec<_>>(), [1, 0]);
    }

    #[test]
    fn sleep_belongs_to_the_day_it_ends_on() {
        let night =
            fact(json!({"type": "sleep", "start": "2026-01-01T22:00:00Z", "end": "2026-01-02T06:00:00Z",
                                "data": {"summary": {"asleepSeconds": 27_000}}}))
            .expect("a night");
        assert_eq!(night.day(), day("2026-01-02"));
    }

    #[test]
    fn unnamed_documents_get_keys_that_do_not_depend_on_their_order() {
        let meal = |food: &str| {
            fact(json!({"type": "document", "kind": "meal", "start": "2026-01-01T12:00:00Z", "data": {"food": food}}))
                .expect("a meal")
        };
        let keys = |mut facts: Vec<Fact>| {
            name_documents(&mut facts);
            let mut keys: Vec<_> = facts
                .into_iter()
                .filter_map(|fact| match fact {
                    Fact::Document(document) => {
                        Some((document.content.to_json()["food"].to_string(), document.key))
                    }
                    _ => None,
                })
                .collect();
            keys.sort();
            keys
        };
        let first = keys(vec![meal("rice"), meal("beans"), meal("rice")]);
        assert_eq!(first.len(), 2);
        assert_ne!(first[0].1, first[1].1);
        assert_eq!(first, keys(vec![meal("beans"), meal("rice")]));
    }

    #[test]
    fn quantities_are_equal_by_what_they_measure() {
        assert_eq!(Quantity::of(WEIGHT), Quantity::of(WEIGHT));
        let asleep = Quantity::new(HEART_RATE, Some("sleep"), None).expect("a quantity");
        assert_ne!(asleep, Quantity::of(HEART_RATE));
    }
}
