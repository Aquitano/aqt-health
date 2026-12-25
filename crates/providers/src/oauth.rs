//! OAuth 2, with what providers do differently as data.

use std::time::Duration;

use aqt_core::time::Timestamp;
use chrono::TimeDelta;
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use url::form_urlencoded::Serializer;

use crate::api::describe;
use crate::{ErrorKind, ProviderError};

/// The application at a provider. An empty value means that it is not configured.
#[derive(Clone)]
pub struct OAuthSettings {
    pub client_id: String,
    pub client_secret: String,
    pub redirect_uri: String,
    pub token_url: String,
    pub authorization_url: String,
}

/// How a provider differs from others.
pub struct Dialect {
    pub name: &'static str,
    pub scope: fn() -> String,
    pub authorization_parameters: &'static [(&'static str, &'static str)],
    pub token_parameters: &'static [(&'static str, &'static str)],
    pub default_lifetime: Duration,
    /// Finds the tokens in an answer, or why there are none.
    pub read: fn(StatusCode, &str) -> Result<TokenAnswer, ErrorKind>,
    /// The account that a new connection belongs to.
    pub account: fn(&TokenAnswer) -> Option<String>,
}

#[derive(Deserialize)]
pub struct TokenAnswer {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_in: Option<i64>,
    pub scope: Option<String>,
    pub userid: Option<serde_json::Value>,
}

/// What a source stores, encrypted.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Tokens {
    pub access: String,
    pub refresh: String,
}

/// Tokens that a provider just gave out.
pub struct Granted {
    pub tokens: Tokens,
    pub expires_at: Timestamp,
    /// `None` when it is what it was before.
    pub scope: Option<String>,
}

pub struct OAuth2 {
    http: Client,
    settings: OAuthSettings,
    dialect: &'static Dialect,
}

impl OAuth2 {
    pub fn new(http: Client, settings: OAuthSettings, dialect: &'static Dialect) -> Self {
        Self { http, settings, dialect }
    }

    pub fn is_configured(&self) -> bool {
        let OAuthSettings { client_id, client_secret, redirect_uri, .. } = &self.settings;
        [client_id, client_secret, redirect_uri].into_iter().all(|value| !value.is_empty())
    }

    /// Where the user grants access. The provider sends `state` back to the callback.
    pub fn authorization_url(&self, state: &str) -> String {
        let scope = (self.dialect.scope)();
        let query = Serializer::new(String::new())
            .extend_pairs([
                ("response_type", "code"),
                ("client_id", &self.settings.client_id),
                ("redirect_uri", &self.settings.redirect_uri),
                ("scope", &scope),
                ("state", state),
            ])
            .extend_pairs(self.dialect.authorization_parameters)
            .finish();
        format!("{}?{query}", self.settings.authorization_url)
    }

    /// Turns the code of a callback into tokens. Also returns the account they belong to.
    pub async fn exchange(&self, code: &str, now: Timestamp) -> Result<(String, Granted), ProviderError> {
        let grant = [
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", &*self.settings.redirect_uri),
        ];
        let answer = self.request_tokens(&grant).await?;
        let missing = |what| ProviderError::invalid_answer(format!("{} sent no {what}", self.dialect.name));
        let account = (self.dialect.account)(&answer).ok_or_else(|| missing("user ID"))?;
        let refresh = answer.refresh_token.clone().ok_or_else(|| missing("refresh token"))?;
        let mut granted = self.granted(answer, refresh, now);
        granted.scope.get_or_insert_with(self.dialect.scope);
        Ok((account, granted))
    }

    /// Gets a new access token. Some providers also replace the refresh token, and then the old one is dead:
    /// save the result before anything else can fail.
    pub async fn refresh(&self, refresh_token: &str, now: Timestamp) -> Result<Granted, ProviderError> {
        let grant = [("grant_type", "refresh_token"), ("refresh_token", refresh_token)];
        let answer = self.request_tokens(&grant).await?;
        let refresh = answer.refresh_token.clone().unwrap_or_else(|| refresh_token.to_owned());
        Ok(self.granted(answer, refresh, now))
    }

    fn granted(&self, answer: TokenAnswer, refresh: String, now: Timestamp) -> Granted {
        let default = self.dialect.default_lifetime.as_secs() as i64;
        let lifetime = TimeDelta::try_seconds(answer.expires_in.unwrap_or(default)).unwrap_or_default();
        Granted {
            tokens: Tokens { access: answer.access_token, refresh },
            expires_at: now.checked_add_signed(lifetime).unwrap_or(now),
            scope: answer.scope,
        }
    }

    /// Sends the request once. A repeated one could use up a refresh token whose answer got lost.
    async fn request_tokens(&self, grant: &[(&str, &str)]) -> Result<TokenAnswer, ProviderError> {
        let client =
            [("client_id", &*self.settings.client_id), ("client_secret", &*self.settings.client_secret)];
        let form: Vec<_> = self.dialect.token_parameters.iter().chain(&client).chain(grant).collect();
        let failed = |kind, problem: String| {
            ProviderError::new(kind, format!("{} token request: {problem}", self.dialect.name))
        };
        let unreachable = |error| failed(ErrorKind::Unreachable, describe(error));
        let response =
            self.http.post(&self.settings.token_url).form(&form).send().await.map_err(unreachable)?;
        let status = response.status();
        let body = response.text().await.map_err(unreachable)?;
        // The body is left out because it can hold tokens.
        (self.dialect.read)(status, &body)
            .map_err(|kind| failed(kind, format!("refused with HTTP {}", status.as_u16())))
    }
}
