//! Which providers exist, whether they work, and what the user has to do next.

use std::collections::HashMap;

use aqt_core::status::AccountStatus;
use aqt_core::time::{Clock, Timestamp};
use aqt_storage::accounts::{self, Account};
use chrono::{DateTime, Utc};
use futures::future::try_join_all;
use serde::Serialize;
use sqlx::PgPool;
use utoipa::ToSchema;

use crate::connections::account_not_found;
use crate::providers::KnownProvider;
use crate::{Error, Providers};

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct ProviderList {
    pub items: Vec<ProviderDescription>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProviderDescription {
    pub provider_code: String,
    pub display_name: &'static str,
    pub supported_data_types: Vec<&'static str>,
    pub default_data_types: Vec<&'static str>,
    pub max_sync_range_days: i32,
    pub supports_page_size: bool,
    pub authentication: Authentication,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Authentication {
    Oauth,
    ApiKey,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct ProviderStatusList {
    pub items: Vec<ProviderStatus>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProviderStatus {
    pub provider_code: String,
    pub display_name: &'static str,
    pub configured: bool,
    pub connected: bool,
    pub needs_authentication: bool,
    pub can_sync: bool,
    pub next_action: NextAction,
    pub accounts: Vec<AccountReport>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NextAction {
    Configure,
    Connect,
    Reconnect,
    Sync,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct AccountList {
    pub provider: String,
    pub accounts: Vec<AccountReport>,
}

#[serde_with::skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AccountReport {
    pub provider_instance_id: String,
    pub status: AccountLifecycle,
    pub connected_at: Option<DateTime<Utc>>,
    pub disconnected_at: Option<DateTime<Utc>>,
    pub last_sync_at: Option<DateTime<Utc>>,
    pub token_status: TokenStatus,
    pub expires_at: Option<DateTime<Utc>>,
    pub last_token_refresh_at: Option<DateTime<Utc>>,
    pub last_token_refresh_status: Option<String>,
    pub last_auth_error_code: Option<String>,
    pub last_auth_error_message: Option<String>,
    pub available_data_types: Vec<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AccountLifecycle {
    NotConnected,
    Connected,
    NeedsReauth,
    Disconnected,
    ConfigurationError,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TokenStatus {
    Valid,
    Expired,
    Missing,
    Unknown,
}

pub struct ProviderReports {
    pool: PgPool,
    clock: Clock,
    providers: Providers,
}

impl ProviderReports {
    pub fn new(pool: PgPool, clock: Clock, providers: Providers) -> Self {
        Self { pool, clock, providers }
    }

    pub fn describe_all(&self) -> ProviderList {
        let providers = self.providers.all().iter();
        ProviderList { items: providers.map(|provider| ProviderDescription::new(provider)).collect() }
    }

    pub fn describe(&self, provider_code: &str) -> Result<ProviderDescription, Error> {
        Ok(ProviderDescription::new(self.providers.find(provider_code)?))
    }

    pub async fn status_of_all(&self) -> Result<ProviderStatusList, Error> {
        let statuses = self.providers.all().iter().map(|provider| self.status_of(provider));
        Ok(ProviderStatusList { items: try_join_all(statuses).await? })
    }

    pub async fn status(&self, provider_code: &str) -> Result<ProviderStatus, Error> {
        Ok(self.status_of(self.providers.find(provider_code)?).await?)
    }

    pub async fn accounts(&self, provider_code: &str) -> Result<AccountList, Error> {
        let provider = self.providers.find(provider_code)?;
        Ok(AccountList { provider: provider.code.wire(), accounts: self.accounts_of(provider).await? })
    }

    pub async fn account(
        &self,
        provider_code: &str,
        provider_instance_id: &str,
    ) -> Result<AccountReport, Error> {
        let accounts = self.accounts_of(self.providers.find(provider_code)?).await?;
        accounts
            .into_iter()
            .find(|account| account.provider_instance_id == provider_instance_id)
            .ok_or_else(|| account_not_found(provider_instance_id))
    }

    async fn status_of(&self, provider: &KnownProvider) -> Result<ProviderStatus, sqlx::Error> {
        let configured = provider.is_configured();
        let accounts = self.accounts_of(provider).await?;
        let has = |status| accounts.iter().any(|account| account.status == status);
        let connected = configured && has(AccountLifecycle::Connected);
        let can_sync = connected && accounts.iter().any(|account| !account.available_data_types.is_empty());
        let next_action = match () {
            () if !configured => NextAction::Configure,
            () if can_sync => NextAction::Sync,
            // Connected without any granted data type, or the provider refused the tokens.
            () if connected || has(AccountLifecycle::NeedsReauth) => NextAction::Reconnect,
            () => NextAction::Connect,
        };
        Ok(ProviderStatus {
            provider_code: provider.code.wire(),
            display_name: provider.info().display_name,
            configured,
            connected,
            needs_authentication: configured && !can_sync,
            can_sync,
            next_action,
            accounts,
        })
    }

    async fn accounts_of(&self, provider: &KnownProvider) -> Result<Vec<AccountReport>, sqlx::Error> {
        let configured = provider.is_configured();
        if provider.client.oauth().is_none() && !configured {
            return Ok(Vec::new());
        }
        let (accounts, last_syncs) = futures::try_join!(
            accounts::list(&self.pool, &provider.code),
            accounts::last_finished_runs(&self.pool, &provider.code)
        )?;
        if provider.client.oauth().is_none() {
            return Ok(vec![api_key_account(provider, &last_syncs)]);
        }
        let now = self.clock.now();
        let reports = accounts
            .into_iter()
            .map(|account| oauth_account(provider, account, &last_syncs, configured, now));
        Ok(reports.collect())
    }
}

/// A provider with an API key has one account as soon as the key is configured.
fn api_key_account(provider: &KnownProvider, last_syncs: &HashMap<String, Timestamp>) -> AccountReport {
    let info = provider.info();
    AccountReport {
        provider_instance_id: info.default_instance_id.to_owned(),
        status: AccountLifecycle::Connected,
        connected_at: None,
        disconnected_at: None,
        last_sync_at: last_syncs.get(info.default_instance_id).copied(),
        token_status: TokenStatus::Unknown,
        expires_at: None,
        last_token_refresh_at: None,
        last_token_refresh_status: None,
        last_auth_error_code: None,
        last_auth_error_message: None,
        available_data_types: info.data_types.iter().map(|data_type| data_type.code).collect(),
    }
}

fn oauth_account(
    provider: &KnownProvider,
    account: Account,
    last_syncs: &HashMap<String, Timestamp>,
    configured: bool,
    now: Timestamp,
) -> AccountReport {
    let granted = match provider.client.oauth() {
        Some(oauth) if account.can_sync() => oauth.granted_data_types(&account.scope),
        _ => Vec::new(),
    };
    let status = match account.account_status {
        _ if !configured => AccountLifecycle::ConfigurationError,
        AccountStatus::NeedsReauth => AccountLifecycle::NeedsReauth,
        AccountStatus::Disconnected => AccountLifecycle::Disconnected,
        AccountStatus::Connected if account.has_tokens() => AccountLifecycle::Connected,
        AccountStatus::Connected => AccountLifecycle::NotConnected,
    };
    let token_status = match () {
        () if !account.has_tokens() => TokenStatus::Missing,
        () if account.expires_at <= now => TokenStatus::Expired,
        () => TokenStatus::Valid,
    };
    AccountReport {
        last_sync_at: last_syncs.get(&account.provider_instance_id).copied(),
        provider_instance_id: account.provider_instance_id,
        status,
        connected_at: Some(account.connected_at.unwrap_or(account.created_at)),
        disconnected_at: account.disconnected_at,
        token_status,
        expires_at: Some(account.expires_at),
        last_token_refresh_at: account.last_token_refresh_at,
        last_token_refresh_status: account.last_token_refresh_status,
        last_auth_error_code: account.last_auth_error_code,
        last_auth_error_message: account.last_auth_error_message,
        available_data_types: granted.into_iter().map(|data_type| data_type.code).collect(),
    }
}

impl ProviderDescription {
    fn new(provider: &KnownProvider) -> Self {
        let info = provider.info();
        let data_types: Vec<&str> = info.data_types.iter().map(|data_type| data_type.code).collect();
        Self {
            provider_code: provider.code.wire(),
            display_name: info.display_name,
            supported_data_types: data_types.clone(),
            default_data_types: data_types,
            max_sync_range_days: info.max_sync_range_days,
            supports_page_size: info.supports_page_size,
            authentication: match provider.client.oauth() {
                Some(_) => Authentication::Oauth,
                None => Authentication::ApiKey,
            },
        }
    }
}
