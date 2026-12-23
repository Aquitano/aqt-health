//! Connecting provider accounts through OAuth, and disconnecting them.

use aqt_core::time::Clock;
use aqt_core::validation::{IssueCode, ValidationIssue};
use aqt_storage::accounts::{self, NewConnection, OAuthState};
use aqt_storage::schedules;
use chrono::{DateTime, TimeDelta, Utc};
use serde::Serialize;
use sqlx::PgPool;
use tracing::{info, warn};
use utoipa::ToSchema;

use crate::api_keys::random_token;
use crate::provider_reports::AccountLifecycle;
use crate::{Error, Providers};

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OAuthStarted {
    pub provider: String,
    /// Open this page to grant access.
    pub authorization_url: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Connected {
    pub provider: String,
    pub provider_instance_id: String,
    pub connected: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Disconnected {
    pub provider: String,
    pub provider_instance_id: String,
    pub disconnected: bool,
    pub status: AccountLifecycle,
}

/// What the provider sends back after the user decided.
#[derive(Debug, Clone, Default)]
pub struct Callback {
    pub code: Option<String>,
    pub state: Option<String>,
    pub error: Option<String>,
}

pub struct Connections {
    pool: PgPool,
    clock: Clock,
    providers: Providers,
}

impl Connections {
    pub fn new(pool: PgPool, clock: Clock, providers: Providers) -> Self {
        Self { pool, clock, providers }
    }

    pub async fn start(&self, provider_code: &str) -> Result<OAuthStarted, Error> {
        const VALID_FOR: TimeDelta = TimeDelta::minutes(10);
        let provider = self.providers.find(provider_code)?;
        let oauth = provider.require_oauth()?;
        provider.require_configured()?;
        let state = random_token();
        let now = self.clock.now();
        let expires_at = now + VALID_FOR;
        accounts::insert_oauth_state(&self.pool, &state, &provider.code, now, expires_at).await?;
        info!(provider = %provider.code, %expires_at, "provider_oauth_start_created");
        Ok(OAuthStarted {
            provider: provider.code.to_string(),
            authorization_url: oauth.authorization_url(&state),
            expires_at,
        })
    }

    /// Finishes an OAuth connection and starts the account's schedule again if a failure had parked it.
    pub async fn complete(&self, provider_code: &str, callback: Callback) -> Result<Connected, Error> {
        let now = self.clock.now();
        let provider = self.providers.find(provider_code)?;
        let oauth = provider.require_oauth()?;
        if let Some(error) = callback.error {
            warn!(provider = %provider.code, error, "provider_oauth_callback_rejected");
            return Err(Error::invalid("error", IssueCode::InvalidState, error));
        }
        let (Some(code), Some(state)) = (callback.code, callback.state) else {
            return Err(Error::Validation(vec![
                ValidationIssue::required("code"),
                ValidationIssue::required("state"),
            ]));
        };
        let refused = match accounts::consume_oauth_state(&self.pool, &state, &provider.code, now).await? {
            OAuthState::Valid => None,
            OAuthState::AlreadyUsed => Some("was already used"),
            OAuthState::Expired => Some("has expired"),
            OAuthState::Unknown => Some("is invalid"),
        };
        if let Some(reason) = refused {
            return Err(Error::invalid("state", IssueCode::InvalidState, reason));
        }
        provider.require_configured()?;
        let connection = oauth.exchange_code(&code, now).await.inspect_err(|cause| {
            warn!(provider = %provider.code, error_code = cause.code, error = %cause, "provider_token_exchange_failed");
        })?;
        let new = NewConnection {
            provider: &provider.code,
            provider_user_id: &connection.provider_user_id,
            provider_instance_id: &connection.provider_instance_id,
            access_token_ciphertext: &provider.encrypt(&connection.access_token)?,
            refresh_token_ciphertext: &provider.encrypt(&connection.refresh_token)?,
            token_type: &connection.token_type,
            expires_at: connection.expires_at,
            scope: &connection.scope,
        };
        let mut tx = self.pool.begin().await?;
        accounts::connect(&mut *tx, &new, now).await?;
        schedules::resume_parked(&mut *tx, &provider.code, &connection.provider_instance_id, now).await?;
        tx.commit().await?;
        info!(
            provider = %provider.code, provider_instance_id = connection.provider_instance_id,
            expires_at = %connection.expires_at, scope = connection.scope, "provider_oauth_connected"
        );
        Ok(Connected {
            provider: provider.code.to_string(),
            provider_instance_id: connection.provider_instance_id,
            connected: true,
        })
    }

    /// Forgets an account's tokens. Its data and its schedule stay.
    pub async fn disconnect(
        &self,
        provider_code: &str,
        provider_instance_id: &str,
    ) -> Result<Disconnected, Error> {
        let provider = self.providers.find(provider_code)?;
        provider.require_oauth()?;
        if !accounts::disconnect(&self.pool, &provider.code, provider_instance_id, self.clock.now()).await? {
            return Err(account_not_found(provider_instance_id));
        }
        Ok(Disconnected {
            provider: provider.code.wire(),
            provider_instance_id: provider_instance_id.to_owned(),
            disconnected: true,
            status: AccountLifecycle::Disconnected,
        })
    }

    /// Starts OAuth again for an account that exists.
    pub async fn reconnect(
        &self,
        provider_code: &str,
        provider_instance_id: &str,
    ) -> Result<OAuthStarted, Error> {
        let provider = self.providers.find(provider_code)?;
        provider.require_oauth()?;
        accounts::find(&self.pool, &provider.code, provider_instance_id)
            .await?
            .ok_or_else(|| account_not_found(provider_instance_id))?;
        self.start(provider_code).await
    }
}

pub(crate) fn account_not_found(provider_instance_id: &str) -> Error {
    Error::NotFound(format!("Provider account '{provider_instance_id}' not found"))
}
