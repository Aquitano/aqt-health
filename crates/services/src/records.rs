//! Records that clients push, such as an importer for Health Connect.

use std::collections::{BTreeSet, HashMap};

use aqt_core::facts::{Fact, FactJson, Normalized, Origin, Request, Skipped, Update};
use aqt_core::provider::is_provider_code;
use aqt_core::validation::IssueCode;
use aqt_storage::log::Content;
use aqt_storage::{sources, streams};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use utoipa::ToSchema;

use crate::store::{Incoming, store};
use crate::{App, Error};

/// Records of one source. Each replaces what was stored under its key.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Push {
    /// Lowercase letters, digits and underscores, such as `health_connect`.
    #[schema(example = "health_connect")]
    pub source: String,
    /// Tells several accounts or devices of a source apart.
    #[serde(default = "default_account")]
    pub account: String,
    #[schema(value_type = Vec<Record>)]
    records: Vec<Box<RawValue>>,
}

fn default_account() -> String {
    "me".to_owned()
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Record {
    /// The source's own ID.
    pub key: String,
    /// Everything the record says. An empty list deletes it.
    #[schema(value_type = Vec<FactJson>)]
    pub facts: Vec<Fact>,
}

#[derive(Debug, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Pushed {
    /// Facts that are new or changed.
    pub added: usize,
    pub removed: usize,
    /// Records that were not taken in. What was stored under their keys stays.
    pub rejected: Vec<Skipped>,
}

const MAX_KEY_LEN: usize = 300;

impl Push {
    pub fn parse(json: &[u8]) -> serde_json::Result<Self> {
        serde_json::from_slice(json)
    }

    /// Reads each record on its own, so one that is invalid does not hold up the others.
    pub fn normalize(&self) -> Normalized {
        let mut normalized = Normalized::default();
        let mut unread = BTreeSet::new();
        let mut positions = HashMap::with_capacity(self.records.len());
        for json in &self.records {
            match read_record(json.get()) {
                Ok(Record { key, facts }) => {
                    unread.remove(&key);
                    let update = Update { facts: name_documents(&key, facts), origin: Origin::Record(key) };
                    // Of two records with one key the later counts.
                    let position = *positions.entry(update.origin.key()).or_insert(normalized.updates.len());
                    match normalized.updates.get_mut(position) {
                        Some(earlier) => *earlier = update,
                        None => normalized.updates.push(update),
                    }
                }
                Err(rejected) => {
                    unread.extend(rejected.key.clone().filter(|key| is_valid_key(key)));
                    normalized.skipped.push(rejected);
                }
            }
        }
        normalized.unread = unread.into_iter().collect();
        normalized
    }
}

fn read_record(json: &str) -> Result<Record, Skipped> {
    #[derive(Deserialize)]
    struct Key {
        key: String,
    }
    let key = || serde_json::from_str::<Key>(json).ok().map(|record| record.key);
    let record: Record =
        serde_json::from_str(json).map_err(|error| Skipped { key: key(), reason: error.to_string() })?;
    if !is_valid_key(&record.key) {
        let reason = format!("a key has 1 to {MAX_KEY_LEN} bytes and no null character");
        return Err(Skipped { key: Some(record.key), reason });
    }
    Ok(record)
}

fn is_valid_key(key: &str) -> bool {
    (1..=MAX_KEY_LEN).contains(&key.len()) && !key.contains('\0')
}

/// Names each document after its record, and further ones of the same kind by number.
fn name_documents(key: &str, mut facts: Vec<Fact>) -> Vec<Fact> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    for fact in &mut facts {
        if let Fact::Document(document) = fact {
            let number = seen.entry(document.content.kind().to_owned()).or_default();
            document.key = Some(if *number == 0 { key.to_owned() } else { format!("{key}/{number}") });
            *number += 1;
        }
    }
    facts
}

/// Takes in a push. `json` is the body as it came, and goes to the log.
pub async fn push(app: &App, json: Vec<u8>) -> Result<Pushed, Error> {
    // Reading a long history takes a while, and other requests should not wait for it.
    let read = tokio::task::spawn_blocking(move || {
        let push = Push::parse(&json)
            .map_err(|error| Error::invalid("body", IssueCode::InvalidFormat, error.to_string()))?;
        let normalized = push.normalize();
        Ok::<_, Error>((push.source, push.account, normalized, Content::new(&json)?))
    });
    let (source, account, normalized, content) =
        read.await.unwrap_or_else(|error| std::panic::resume_unwind(error.into_panic()))?;
    if !is_provider_code(&source) {
        let message = "must consist of lowercase letters, digits and underscores";
        return Err(Error::invalid("source", IssueCode::InvalidFormat, message));
    }
    if app.providers.find(&source).is_some() {
        let message = "is a provider that the server syncs itself";
        return Err(Error::invalid("source", IssueCode::UnsupportedValue, message));
    }
    let now = app.clock.now();
    let source_id = sources::ensure(&app.pool, &source, &account, now).await?;
    let stream_id = streams::ensure_push(&app.pool, source_id).await?;
    let rejected = normalized.skipped.clone();
    let incoming = Incoming {
        stream_id,
        source: (&source, &account),
        request: &Request::Push,
        received_at: now,
        content: &content,
        normalized,
        synced_until: None,
    };
    let applied = store(&app.pool, incoming).await?;
    streams::received(&app.pool, stream_id, now).await?;
    Ok(Pushed { added: applied.added, removed: applied.removed, rejected })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn records_are_read_one_by_one() {
        let steps = |start: &str| json!({"type": "interval", "metric": "steps", "start": start, "end": "2026-01-01T11:00:00Z", "value": 9});
        let meal = json!({"type": "document", "kind": "meal", "start": "2026-01-01T10:00:00Z", "data": {}});
        let json = json!({"source": "phone", "records": [
            {"key": "a", "facts": [steps("2026-01-01T10:00:00Z")]},
            {"key": "b", "facts": [steps("2026-01-01T12:00:00Z")]},
            {"key": "c", "facts": [meal, meal]},
            {"key": "a", "facts": []},
        ]});
        let normalized = Push::parse(json.to_string().as_bytes()).unwrap().normalize();
        let keys: Vec<_> =
            normalized.updates.iter().map(|update| (update.origin.key(), update.facts.len())).collect();
        assert_eq!(keys, [("a".to_owned(), 0), ("c".to_owned(), 2)]);
        let names: Vec<_> = normalized.updates[1]
            .facts
            .iter()
            .map(|fact| match fact {
                Fact::Document(document) => document.key.as_deref(),
                _ => None,
            })
            .collect();
        assert_eq!(names, [Some("c"), Some("c/1")]);
        assert_eq!(normalized.skipped.len(), 1);
        assert_eq!(normalized.skipped[0].key.as_deref(), Some("b"));
    }
}
