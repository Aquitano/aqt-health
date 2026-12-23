//! The keys that clients authenticate with. The server stores their hashes only.

use aqt_core::validation::IssueCode;
use aqt_storage::keys::{self, Key, Role};
use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use utoipa::ToSchema;

use crate::{App, Error};

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewKey {
    /// 1 to 64 letters, digits, dots, underscores or hyphens, starting with a letter or digit.
    pub name: String,
    pub role: Role,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct IssuedKey {
    pub id: i32,
    pub name: String,
    pub role: Role,
    /// The key itself. It is shown only once.
    pub key: String,
}

fn hash(key: &str) -> [u8; 32] {
    Sha256::digest(key).into()
}

pub(crate) fn random_token() -> String {
    BASE64_URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>())
}

/// Makes the owner key of the configuration the valid one. Without one, an earlier one stops working.
pub async fn configure(app: &App, owner_key: &str) -> Result<(), sqlx::Error> {
    let hash = (!owner_key.is_empty()).then(|| hash(owner_key));
    keys::set_configured(&app.pool, hash.as_ref().map(|hash| &hash[..]), app.clock.now()).await
}

pub async fn authenticate(app: &App, key: &str) -> Result<Option<Key>, sqlx::Error> {
    keys::authenticate(&app.pool, &hash(key), app.clock.now()).await
}

pub async fn issue(app: &App, NewKey { name, role }: NewKey) -> Result<IssuedKey, Error> {
    if !is_valid_name(&name) {
        let message =
            "must be 1 to 64 letters, digits, dots, underscores or hyphens, starting with a letter or digit";
        return Err(Error::invalid("name", IssueCode::InvalidFormat, message));
    }
    let key = format!("aqt_{}_{}", role.into_str(), random_token());
    let id = keys::insert(&app.pool, &name, role, &hash(&key), app.clock.now())
        .await?
        .ok_or_else(|| Error::conflict("There is a key of this name"))?;
    Ok(IssuedKey { id, name, role, key })
}

pub async fn list(pool: &PgPool) -> Result<Vec<Key>, sqlx::Error> {
    keys::list(pool).await
}

pub async fn revoke(pool: &PgPool, id: i32) -> Result<(), Error> {
    if keys::delete(pool, id).await? {
        return Ok(());
    }
    Err(Error::not_found("There is no such key, or it is the one of the configuration"))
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
