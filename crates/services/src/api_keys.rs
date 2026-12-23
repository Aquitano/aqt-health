//! The keys that clients authenticate with. The server stores hashes only.

use aqt_core::time::Timestamp;
use aqt_core::validation::IssueCode;
use aqt_storage::clients::{self, BootstrapOutcome};
use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tracing::info;
use utoipa::ToSchema;

use crate::Error;

/// A new key for an agent. Agent keys can only read.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewAgentKey {
    /// 1 to 64 letters, digits, dots, underscores or hyphens, starting with a letter or digit.
    pub name: String,
}

#[derive(Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct IssuedAgentKey {
    pub id: i32,
    pub name: String,
    /// The key itself. It is shown only once.
    pub api_key: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct AgentKeyList {
    pub items: Vec<AgentKeySummary>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentKeySummary {
    pub id: i32,
    pub name: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RevokedAgentKey {
    pub revoked_id: i32,
}

pub fn hash_api_key(key: &str) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(key)))
}

pub(crate) fn random_token() -> String {
    BASE64_URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>())
}

/// Stores the configured owner key, replacing the one from an earlier start.
pub async fn bootstrap(
    pool: &PgPool,
    client_name: &str,
    api_key: &str,
    now: Timestamp,
) -> Result<(), sqlx::Error> {
    let outcome = match api_key.trim() {
        "" => BootstrapOutcome::Unchanged,
        _ => clients::save_bootstrap(pool, client_name, &hash_api_key(api_key), now).await?,
    };
    match outcome {
        BootstrapOutcome::Created => info!(client_name, "api_client_bootstrap_created"),
        BootstrapOutcome::Rotated => info!(client_name, "api_client_bootstrap_rotated"),
        BootstrapOutcome::Unchanged => info!(client_name, "api_client_bootstrap_skipped"),
    }
    Ok(())
}

pub async fn issue_agent_key(
    pool: &PgPool,
    new: NewAgentKey,
    now: Timestamp,
) -> Result<IssuedAgentKey, Error> {
    if !is_valid_name(&new.name) {
        let message =
            "Use 1 to 64 letters, digits, dots, underscores or hyphens, starting with a letter or digit";
        return Err(Error::invalid("name", IssueCode::InvalidFormat, message));
    }
    let api_key = format!("aqt_read_{}", random_token());
    let id = clients::insert_agent_key(pool, &new.name, &hash_api_key(&api_key), now)
        .await?
        .ok_or_else(|| Error::conflict("agent_key_exists", "This agent name is already in use"))?;
    Ok(IssuedAgentKey { id, name: new.name, api_key })
}

pub async fn list_agent_keys(pool: &PgPool) -> Result<AgentKeyList, sqlx::Error> {
    let keys = clients::list_agent_keys(pool).await?.into_iter();
    let items = keys.map(|key| AgentKeySummary { id: key.id, name: key.name, created_at: key.created_at });
    Ok(AgentKeyList { items: items.collect() })
}

pub async fn revoke_agent_key(pool: &PgPool, id: i32) -> Result<RevokedAgentKey, Error> {
    if clients::delete_agent_key(pool, id).await? {
        Ok(RevokedAgentKey { revoked_id: id })
    } else {
        Err(Error::NotFound("Agent key not found".to_owned()))
    }
}

fn is_valid_name(name: &str) -> bool {
    const MAX_LEN: usize = 64;
    name.len() <= MAX_LEN
        && name.starts_with(|first: char| first.is_ascii_alphanumeric())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_start_with_a_letter_or_digit_and_stay_short() {
        assert!(is_valid_name("claude-1.home_server"));
        for name in ["", "-claude", "clau de", "klaüs", &"a".repeat(65)] {
            assert!(!is_valid_name(name), "{name}");
        }
    }
}
