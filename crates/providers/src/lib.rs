//! The services health data comes from. A provider only talks to its service and translates the answers.
//! Tokens, sync windows and storage belong to `aqt-services`.

mod error;
mod google;
mod hevy;
mod http;
mod json;
#[cfg(test)]
mod testing;
mod withings;

use std::collections::HashMap;
use std::time::Duration;

use aqt_core::ingestion::SnapshotGroup;
use aqt_core::record::wire::Record;
use aqt_core::time::Timestamp;
use aqt_core::validation::ValidationIssue;
use async_trait::async_trait;
use serde_json::value::RawValue;

pub use error::{ErrorKind, ProviderError};
pub use google::Google;
pub use hevy::Hevy;
pub use http::http_client;
pub use withings::Withings;

/// Pause between two windows of a sync, so that a long history stays below the provider's rate limit.
pub const REQUEST_INTERVAL: Duration = Duration::from_millis(500);

#[async_trait]
pub trait Provider: Send + Sync {
    fn info(&self) -> &'static ProviderInfo;

    /// The settings that have to be filled in before the provider can be used.
    fn missing_settings(&self) -> Vec<ValidationIssue>;

    /// `None` for a provider that uses an API key from the server's configuration.
    fn oauth(&self) -> Option<&dyn OAuth> {
        None
    }

    /// Fetches everything in a window. `access_token` is empty for a provider without OAuth.
    async fn fetch(&self, access_token: &str, window: &Window) -> Result<Fetched, ProviderError>;
}

#[async_trait]
pub trait OAuth: Send + Sync {
    fn settings(&self) -> &OAuthSettings;

    /// Where the user grants access. The provider sends `state` back to the callback.
    fn authorization_url(&self, state: &str) -> String;

    async fn exchange_code(&self, code: &str, now: Timestamp) -> Result<Connection, ProviderError>;

    async fn refresh(&self, refresh_token: &str, now: Timestamp) -> Result<Tokens, ProviderError>;

    /// The data types that a granted scope covers.
    fn granted_data_types(&self, scope: &str) -> Vec<&'static DataType>;
}

#[derive(Debug)]
pub struct ProviderInfo {
    /// The stored spelling, such as `google_health`.
    pub code: &'static str,
    pub display_name: &'static str,
    /// The company named in token errors, such as `Google`.
    pub vendor: &'static str,
    /// What to tell the user when a setting is missing.
    pub setup_advice: &'static str,
    /// The account id used while the provider does not name one.
    pub default_instance_id: &'static str,
    pub data_types: &'static [DataType],
    pub max_sync_range_days: i32,
    pub supports_page_size: bool,
    /// Whether a sync reports the data types that had no records.
    pub reports_empty_data_types: bool,
    /// Whether the first sync fetches the whole history instead of the lookback.
    pub syncs_whole_history_first: bool,
}

impl ProviderInfo {
    pub fn data_type(&self, code: &str) -> Option<&'static DataType> {
        self.data_types.iter().find(|data_type| data_type.code == code)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct DataType {
    pub code: &'static str,
    /// Part of the key that marks a window as fetched. A new key makes every window fetch again.
    pub cache_key: &'static str,
    pub windowing: Windowing,
    /// Never skip a window because it was fetched before.
    pub always_refresh: bool,
}

/// How a requested range is split into windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Windowing {
    /// One window per UTC day, starting at midnight even if the range starts later.
    UtcDays,
    /// One window per UTC day, and the first starts where the range does.
    ClippedUtcDays,
    /// One window for the whole range.
    FullRange,
}

/// One data type and time range `[from, to)` to fetch.
#[derive(Debug, Clone)]
pub struct Window {
    pub data_type: &'static DataType,
    pub from: Timestamp,
    pub to: Timestamp,
    pub page_size: Option<u32>,
}

#[derive(Debug, Default)]
pub struct Fetched {
    /// The provider's responses, stored with the batch as they came.
    pub pages: Vec<Box<RawValue>>,
    /// The records found in `pages`. Together with `records` they decide whether a window changed.
    pub source_records: Vec<serde_json::Value>,
    pub records: Vec<Record>,
    /// The snapshot group of each record that belongs to one, by provider record ID.
    pub groups: HashMap<String, SnapshotGroup>,
    /// When the provider last changed each record, by provider record ID.
    pub changed_at: HashMap<String, Timestamp>,
    /// Some records could not be used yet, so a later sync has to fetch the window again.
    pub has_deferred_records: bool,
}

/// The settings of an OAuth provider. An empty value means that it is not configured.
#[derive(Clone)]
pub struct OAuthSettings {
    pub client_id: String,
    pub client_secret: String,
    pub redirect_uri: String,
    pub token_encryption_key: String,
    pub api_base_url: String,
    pub token_url: String,
    pub authorization_url: String,
}

impl OAuthSettings {
    /// Lists the empty settings under the provider's configuration `section`.
    pub fn missing(&self, section: &str) -> Vec<ValidationIssue> {
        [
            ("clientId", &self.client_id),
            ("clientSecret", &self.client_secret),
            ("redirectUri", &self.redirect_uri),
            ("tokenEncryptionKey", &self.token_encryption_key),
            ("apiBaseUrl", &self.api_base_url),
            ("oauthTokenUrl", &self.token_url),
            ("oauthAuthUrl", &self.authorization_url),
        ]
        .into_iter()
        .filter(|(_, value)| value.trim().is_empty())
        .map(|(name, _)| ValidationIssue::required(format!("{section}.{name}")))
        .collect()
    }
}

/// A user's account at the provider, right after they granted access.
pub struct Connection {
    pub provider_user_id: String,
    pub provider_instance_id: String,
    pub access_token: String,
    pub refresh_token: String,
    pub token_type: String,
    pub expires_at: Timestamp,
    pub scope: String,
}

/// Refreshed tokens. `None` means that the earlier value stays valid.
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub token_type: String,
    pub expires_at: Timestamp,
    pub scope: Option<String>,
}
