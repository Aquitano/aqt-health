mod client;
mod normalize;
#[cfg(test)]
mod tests;

use aqt_core::provider::WITHINGS;
use aqt_core::time::Timestamp;
use aqt_core::validation::ValidationIssue;
use async_trait::async_trait;
use reqwest::Client;

use crate::{
    Connection, DataType, Fetched, OAuth, OAuthSettings, Provider, ProviderError, ProviderInfo, Tokens,
    Window, Windowing, http,
};

const SCOPES: &str = "user.info,user.metrics,user.activity";

const ACTIVITY: &str = "activity";
const MEASURES: &str = "measures";
const SLEEP_SUMMARY: &str = "sleep-summary";
const SLEEP: &str = "sleep";

static INFO: ProviderInfo = ProviderInfo {
    code: WITHINGS,
    display_name: "Withings",
    vendor: "Withings",
    setup_advice: "Provider is not configured",
    default_instance_id: "withings-me",
    data_types: &[daily(ACTIVITY), daily(MEASURES), daily(SLEEP_SUMMARY), daily(SLEEP)],
    max_sync_range_days: 31,
    supports_page_size: false,
    reports_empty_data_types: true,
    syncs_whole_history_first: false,
};

const fn daily(code: &'static str) -> DataType {
    DataType { code, cache_key: code, windowing: Windowing::UtcDays, always_refresh: false }
}

pub struct Withings {
    http: Client,
    settings: OAuthSettings,
}

impl Withings {
    pub fn new(http: Client, settings: OAuthSettings) -> Self {
        Self { http, settings }
    }
}

#[async_trait]
impl Provider for Withings {
    fn info(&self) -> &'static ProviderInfo {
        &INFO
    }

    fn missing_settings(&self) -> Vec<ValidationIssue> {
        self.settings.missing("withings")
    }

    fn oauth(&self) -> Option<&dyn OAuth> {
        Some(self)
    }

    async fn fetch(&self, access_token: &str, window: &Window) -> Result<Fetched, ProviderError> {
        let (from, to) = (window.from, window.to);
        let (answer, records) = match window.data_type.code {
            ACTIVITY => {
                let answer = self.fetch_activity(access_token, from, to).await?;
                let records = normalize::activity(&answer.records);
                (answer, records)
            }
            MEASURES => {
                let answer = self.fetch_measures(access_token, from, to).await?;
                let records = normalize::measures(&answer.records);
                (answer, records)
            }
            SLEEP_SUMMARY => {
                let answer = self.fetch_sleep_summary(access_token, from, to).await?;
                let records = normalize::sleep_summary(&answer.records);
                (answer, records)
            }
            SLEEP => {
                let answer = self.fetch_sleep(access_token, from, to).await?;
                let records = normalize::sleep(&answer.records, from, to);
                (answer, records)
            }
            other => unreachable!("Withings has no data type {other}"),
        };
        Ok(Fetched { pages: answer.pages, source_records: answer.records, records, ..Fetched::default() })
    }
}

#[async_trait]
impl OAuth for Withings {
    fn settings(&self) -> &OAuthSettings {
        &self.settings
    }

    fn authorization_url(&self, state: &str) -> String {
        http::with_query(
            &self.settings.authorization_url,
            &[
                ("response_type", "code"),
                ("client_id", &self.settings.client_id),
                ("scope", SCOPES),
                ("redirect_uri", &self.settings.redirect_uri),
                ("state", state),
            ],
        )
    }

    async fn exchange_code(&self, code: &str, now: Timestamp) -> Result<Connection, ProviderError> {
        let redirect_uri = &self.settings.redirect_uri;
        let grant = [("grant_type", "authorization_code"), ("code", code), ("redirect_uri", redirect_uri)];
        let (tokens, user_id) = self.request_tokens(&grant, now).await?;
        let incomplete = |code, problem| self.token_error(code, problem).with_advice(problem);
        let refresh_token = tokens.refresh_token.ok_or_else(|| {
            incomplete(
                "withings_missing_refresh_token",
                "Withings OAuth token response did not include refresh_token",
            )
        })?;
        let user_id = user_id.filter(|id| !id.trim().is_empty()).ok_or_else(|| {
            incomplete("withings_missing_userid", "Withings OAuth token response did not include userid")
        })?;
        Ok(Connection {
            provider_instance_id: format!("withings-{user_id}"),
            provider_user_id: user_id,
            access_token: tokens.access_token,
            refresh_token,
            token_type: tokens.token_type,
            expires_at: tokens.expires_at,
            scope: tokens.scope.unwrap_or_else(|| SCOPES.to_owned()),
        })
    }

    async fn refresh(&self, refresh_token: &str, now: Timestamp) -> Result<Tokens, ProviderError> {
        let grant = [("grant_type", "refresh_token"), ("refresh_token", refresh_token)];
        let (tokens, _) = self.request_tokens(&grant, now).await?;
        Ok(tokens)
    }

    /// Withings grants all of its scopes or none.
    fn granted_data_types(&self, _scope: &str) -> Vec<&'static DataType> {
        INFO.data_types.iter().collect()
    }
}
