//! Accounts of providers: connecting, disconnecting and how often they sync.

use std::collections::BTreeMap;
use std::sync::Arc;

use aqt_core::time::Clock;
use aqt_core::validation::{IssueCode, Issues, ValidationIssue};
use aqt_providers::{Access, OAuth2, Provider};
use aqt_storage::sources::{self, Schedule, SourceStatus};
use aqt_storage::{oauth_states, streams};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use tracing::{info, warn};
use utoipa::ToSchema;

use crate::keys::random_token;
use crate::syncs::Syncs;
use crate::token_cipher::TokenCipher;
use crate::{Error, Providers};

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionStarted {
    /// Open this page to grant access.
    pub authorization_url: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Connected {
    pub source_id: i16,
    pub provider: String,
    pub account: String,
}

/// What the provider sends back after the user decided.
#[derive(Debug, Default)]
pub struct Callback {
    pub code: Option<String>,
    pub state: Option<String>,
    pub error: Option<String>,
}

/// Settings of a source. What is left out stays.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct SourceUpdate {
    /// Whether it syncs on its own.
    pub sync_enabled: Option<bool>,
    #[schema(minimum = 15, maximum = 10080)]
    pub cadence_minutes: Option<i32>,
    /// How many days before the last sync are fetched again, because providers correct and add late data.
    #[schema(minimum = 1, maximum = 90)]
    pub lookback_days: Option<i32>,
    /// Turns streams on or off by their codes.
    pub streams: BTreeMap<String, bool>,
}

pub struct Sources {
    pool: PgPool,
    clock: Clock,
    providers: Providers,
    cipher: Arc<TokenCipher>,
    syncs: Syncs,
}

impl Sources {
    pub(crate) fn new(
        pool: PgPool,
        clock: Clock,
        providers: Providers,
        cipher: Arc<TokenCipher>,
        syncs: Syncs,
    ) -> Self {
        Self { pool, clock, providers, cipher, syncs }
    }

    /// Brings sources and streams in line with the configuration and this version.
    pub(crate) async fn update(&self) -> Result<(), sqlx::Error> {
        let now = self.clock.now();
        for provider in self.providers.iter() {
            if let Access::Key { account, is_configured: true } = provider.access() {
                let id = sources::ensure(&self.pool, provider.code(), account, now).await?;
                // The key may be a new one.
                if sources::mark_connected(&self.pool, id).await? {
                    streams::make_due(&self.pool, id, now).await?;
                }
            }
        }
        for source in sources::list(&self.pool).await? {
            if let Some(provider) = self.providers.find(&source.provider)
                && source.status != SourceStatus::Disconnected
            {
                let codes = granted(&**provider, source.scope.as_deref());
                streams::offer(&self.pool, source.id, &codes, now).await?;
            }
        }
        Ok(())
    }

    /// Starts connecting an account of a provider, new or again.
    pub async fn connect(&self, provider: &str) -> Result<ConnectionStarted, Error> {
        const VALID_FOR: TimeDelta = TimeDelta::minutes(10);
        let provider = self.providers.get(provider)?;
        let oauth = oauth(&**provider)?;
        let (state, now) = (random_token(), self.clock.now());
        let expires_at = now + VALID_FOR;
        oauth_states::insert(&self.pool, &state, provider.code(), now, expires_at).await?;
        Ok(ConnectionStarted { authorization_url: oauth.authorization_url(&state), expires_at })
    }

    /// Finishes a connection and lets its first sync start.
    pub async fn complete(&self, provider: &str, callback: Callback) -> Result<Connected, Error> {
        let now = self.clock.now();
        let provider = self.providers.get(provider)?;
        let oauth = oauth(&**provider)?;
        if callback.error.is_some() {
            warn!(provider = provider.code(), "connection_refused");
            return Err(Error::invalid(
                "error",
                IssueCode::InvalidState,
                "the provider refused the connection",
            ));
        }
        let (Some(code), Some(state)) = (callback.code, callback.state) else {
            let missing = ["code", "state"].map(ValidationIssue::required);
            return Err(Error::Validation(missing.into()));
        };
        if !oauth_states::consume(&self.pool, &state, provider.code(), now).await? {
            return Err(Error::invalid("state", IssueCode::InvalidState, "is unknown, used or expired"));
        }
        let (account, granted_tokens) = oauth.exchange(&code, now).await?;
        let scope = granted_tokens.scope.as_deref();
        let encrypted = self.cipher.seal(&granted_tokens.tokens);
        let credentials =
            sources::Credentials { encrypted: &encrypted, expires_at: granted_tokens.expires_at, scope };
        let mut tx = self.pool.begin().await?;
        let id = sources::connect(&mut *tx, (provider.code(), &account), &credentials, now).await?;
        streams::offer(&mut *tx, id, &granted(&**provider, scope), now).await?;
        streams::make_due(&mut *tx, id, now).await?;
        tx.commit().await?;
        info!(provider = provider.code(), source = id, "source_connected");
        self.syncs.wake();
        Ok(Connected { source_id: id, provider: provider.code().to_owned(), account })
    }

    /// Forgets the tokens of an account. Its data stays.
    pub async fn disconnect(&self, id: i16) -> Result<(), Error> {
        let source = sources::find(&self.pool, id).await?.ok_or_else(unknown_source)?;
        if source.credentials.is_none() && source.status != SourceStatus::NeedsReauth {
            return Err(Error::conflict(
                "This source has no connection of its own. Turn its sync off instead",
            ));
        }
        sources::disconnect(&self.pool, id).await?;
        Ok(())
    }

    pub async fn configure(&self, id: i16, update: SourceUpdate) -> Result<(), Error> {
        let known = streams::of_source(&self.pool, id).await?;
        let mut issues = Issues::default();
        let mut require_between = |field: &str, value: Option<i32>, min: i32, max: i32| {
            if value.is_some_and(|value| !(min..=max).contains(&value)) {
                issues.report(field, IssueCode::OutOfRange, format!("must be between {min} and {max}"));
            }
        };
        require_between("cadenceMinutes", update.cadence_minutes, 15, 10_080);
        require_between("lookbackDays", update.lookback_days, 1, 90);
        for code in update.streams.keys() {
            if !known.iter().any(|stream| stream.code == *code) {
                issues.report("streams", IssueCode::UnsupportedValue, format!("has no '{code}'"));
            }
        }
        issues.finish(()).map_err(Error::Validation)?;
        let schedule = Schedule {
            enabled: update.sync_enabled,
            cadence_minutes: update.cadence_minutes,
            lookback_days: update.lookback_days,
        };
        let mut tx = self.pool.begin().await?;
        if !sources::configure(&mut *tx, id, &schedule).await? {
            return Err(unknown_source());
        }
        for enabled in [true, false] {
            let changed: Vec<String> = update
                .streams
                .iter()
                .filter(|(_, wanted)| **wanted == enabled)
                .map(|(code, _)| code.clone())
                .collect();
            streams::enable(&mut *tx, id, &changed, enabled).await?;
        }
        tx.commit().await?;
        self.syncs.wake();
        Ok(())
    }
}

pub(crate) fn unknown_source() -> Error {
    Error::not_found("There is no such source")
}

fn oauth(provider: &dyn Provider) -> Result<&OAuth2, Error> {
    match provider.access() {
        Access::OAuth(oauth) if oauth.is_configured() => Ok(oauth),
        Access::OAuth(_) => {
            Err(Error::conflict(format!("{} is not configured on the server", provider.name())))
        }
        Access::Key { .. } => {
            Err(Error::conflict(format!("{} uses a key from the server's configuration", provider.name())))
        }
    }
}

fn granted(provider: &dyn Provider, scope: Option<&str>) -> Vec<&'static str> {
    provider.granted(scope.unwrap_or_default())
}
