mod client;
mod data_type;
mod normalize;
#[cfg(test)]
mod tests;

use std::borrow::Cow;

use aqt_core::provider::GOOGLE_HEALTH;
use aqt_core::time::{Clock, Timestamp};
use aqt_core::validation::ValidationIssue;
use async_trait::async_trait;
use reqwest::Client;
use serde_json::Value;

use self::data_type::GoogleType;
use crate::json::Fields;
use crate::{
    Connection, DataType, ErrorKind, Fetched, OAuth, OAuthSettings, Provider, ProviderError, ProviderInfo,
    Tokens, Window, http,
};

const INSTANCE_ID: &str = "google-health-me";
const TOKEN_EXCHANGE_FAILED: &str = "google_health_token_exchange_failed";
const DEFAULT_TOKEN_LIFETIME_SECONDS: i64 = 3600;

static INFO: ProviderInfo = ProviderInfo {
    code: GOOGLE_HEALTH,
    display_name: "Google Health",
    vendor: "Google",
    setup_advice: "Provider is not configured",
    default_instance_id: INSTANCE_ID,
    data_types: &data_type::DATA_TYPES,
    max_sync_range_days: 31,
    supports_page_size: true,
    reports_empty_data_types: false,
    syncs_whole_history_first: false,
};

pub struct Google {
    http: Client,
    settings: OAuthSettings,
}

impl Google {
    pub fn new(http: Client, settings: OAuthSettings) -> Self {
        Self { http, settings }
    }

    async fn request_tokens(
        &self,
        failure_code: &'static str,
        grant: &[(&str, &str)],
        now: Timestamp,
    ) -> Result<Tokens, ProviderError> {
        let failed = |message: String| ProviderError::new(ErrorKind::Retryable, failure_code, message);
        let credentials =
            [("client_id", &*self.settings.client_id), ("client_secret", &*self.settings.client_secret)];
        let form: Vec<_> = credentials.iter().chain(grant).collect();
        let response =
            self.http.post(&self.settings.token_url).form(&form).send().await.map_err(|error| {
                failed(format!("Google OAuth token request failed: {}", http::describe(error)))
            })?;
        let status = response.status();
        let body = response.text().await.map_err(|error| {
            failed(format!("Google OAuth token response was cut off: {}", http::describe(error)))
        })?;
        if !status.is_success() {
            let mut error = failed(format!("Google OAuth token request failed with {}", status.as_u16()));
            let answer = serde_json::from_str::<Value>(&body).unwrap_or_default();
            if answer.text("error").as_deref() == Some("invalid_grant") {
                error.kind = ErrorKind::InvalidRefreshToken;
            }
            return Err(error);
        }
        read_tokens(&body, now)
    }
}

fn read_tokens(body: &str, now: Timestamp) -> Result<Tokens, ProviderError> {
    let malformed = |message| ProviderError::new(ErrorKind::Retryable, TOKEN_EXCHANGE_FAILED, message);
    // The parse error is dropped because it can quote the tokens.
    let answer = serde_json::from_str::<Value>(body)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| malformed("Google OAuth token response was not a JSON object"))?;
    let text = |key| answer.text(key).map(Cow::into_owned);
    let lifetime_seconds = answer.long("expires_in").unwrap_or(DEFAULT_TOKEN_LIFETIME_SECONDS);
    Ok(Tokens {
        access_token: text("access_token")
            .ok_or_else(|| malformed("Google OAuth token response did not include access_token"))?,
        refresh_token: text("refresh_token"),
        token_type: text("token_type").unwrap_or_else(|| "Bearer".to_owned()),
        expires_at: http::expires_at(now, lifetime_seconds),
        scope: text("scope"),
    })
}

#[async_trait]
impl Provider for Google {
    fn info(&self) -> &'static ProviderInfo {
        &INFO
    }

    fn missing_settings(&self) -> Vec<ValidationIssue> {
        self.settings.missing("googleHealth")
    }

    fn oauth(&self) -> Option<&dyn OAuth> {
        Some(self)
    }

    async fn fetch(&self, access_token: &str, window: &Window) -> Result<Fetched, ProviderError> {
        let google = GoogleType::of(window.data_type);
        let answer = self.fetch_points(access_token, google, window).await?;
        Ok(Fetched {
            pages: answer.pages,
            ..normalize::normalize(google, answer.points, Clock::system().now())
        })
    }
}

#[async_trait]
impl OAuth for Google {
    fn settings(&self) -> &OAuthSettings {
        &self.settings
    }

    fn authorization_url(&self, state: &str) -> String {
        http::with_query(
            &self.settings.authorization_url,
            &[
                ("client_id", &self.settings.client_id),
                ("redirect_uri", &self.settings.redirect_uri),
                ("response_type", "code"),
                ("scope", &data_type::all_scopes()),
                ("state", state),
                ("access_type", "offline"),
                ("prompt", "consent"),
            ],
        )
    }

    async fn exchange_code(&self, code: &str, now: Timestamp) -> Result<Connection, ProviderError> {
        let grant = [
            ("code", code),
            ("grant_type", "authorization_code"),
            ("redirect_uri", &*self.settings.redirect_uri),
        ];
        let tokens = self.request_tokens(TOKEN_EXCHANGE_FAILED, &grant, now).await?;
        let refresh_token = tokens.refresh_token.ok_or_else(|| {
            const PROBLEM: &str = "Google OAuth response did not include a refresh token; start OAuth again \
                                   with prompt=consent";
            ProviderError::new(ErrorKind::Retryable, "google_health_missing_refresh_token", PROBLEM)
                .with_advice(PROBLEM)
        })?;
        Ok(Connection {
            provider_user_id: INSTANCE_ID.to_owned(),
            provider_instance_id: INSTANCE_ID.to_owned(),
            access_token: tokens.access_token,
            refresh_token,
            token_type: tokens.token_type,
            expires_at: tokens.expires_at,
            scope: tokens.scope.unwrap_or_else(data_type::all_scopes),
        })
    }

    async fn refresh(&self, refresh_token: &str, now: Timestamp) -> Result<Tokens, ProviderError> {
        let grant = [("refresh_token", refresh_token), ("grant_type", "refresh_token")];
        self.request_tokens("google_health_token_refresh_failed", &grant, now).await
    }

    fn granted_data_types(&self, scope: &str) -> Vec<&'static DataType> {
        data_type::granted(scope)
    }
}
