use std::sync::Arc;
use std::time::Duration;

use aqt_core::facts::Request;
use aqt_core::time::Clock;
use aqt_providers::{Access, ErrorKind, Granted, Page, Provider, ProviderError, Tokens};
use aqt_storage::sources::{self, Source};
use chrono::TimeDelta;
use sqlx::PgPool;
use tracing::warn;

use crate::Workload;
use crate::token_cipher::TokenCipher;

/// Fetches from one account, and renews its access token when that is due or refused.
pub struct Session {
    pool: PgPool,
    clock: Clock,
    workload: Workload,
    cipher: Arc<TokenCipher>,
    provider: Arc<dyn Provider>,
    source: Source,
    /// `None` for a provider without tokens.
    tokens: Option<Tokens>,
}

/// Tokens that expire sooner than this are renewed before they are used.
const EXPIRY_MARGIN: TimeDelta = TimeDelta::minutes(1);

impl Session {
    pub fn open(
        pool: PgPool,
        clock: Clock,
        workload: Workload,
        cipher: Arc<TokenCipher>,
        provider: Arc<dyn Provider>,
        source: Source,
    ) -> Result<Self, ProviderError> {
        let refused = |problem: &str| {
            ProviderError::new(ErrorKind::CredentialsRefused, format!("{} {problem}", provider.name()))
        };
        if !provider.access().is_configured() {
            return Err(ProviderError::new(
                ErrorKind::Rejected,
                format!("{} is not configured on the server", provider.name()),
            ));
        }
        let tokens = match provider.access() {
            Access::Key { .. } => None,
            Access::OAuth(_) => {
                let stored = source.credentials.as_deref().ok_or_else(|| refused("is not connected"))?;
                // Not a refusal, because the tokens still work once the right key is back.
                let unreadable = || {
                    let problem = "tokens were encrypted with another AQT_HEALTH_ENCRYPTION_KEY";
                    ProviderError::new(ErrorKind::Rejected, format!("{} {problem}", provider.name()))
                };
                Some(cipher.open(stored).ok_or_else(unreadable)?)
            }
        };
        Ok(Self { pool, clock, workload, cipher, provider, source, tokens })
    }

    pub async fn fetch(&mut self, stream: &str, request: &Request) -> Result<Vec<Page>, Failure> {
        let expires_at = self.source.token_expires_at;
        if self.tokens.is_some() && expires_at.is_none_or(|at| at <= self.clock.now() + EXPIRY_MARGIN) {
            self.renew().await?;
        }
        match self.request(stream, request).await {
            Err(error) if error.kind == ErrorKind::Unauthorized && self.tokens.is_some() => {
                self.renew().await?;
                Ok(self.request(stream, request).await?)
            }
            result => Ok(result?),
        }
    }

    async fn request(&self, stream: &str, request: &Request) -> Result<Vec<Page>, ProviderError> {
        let token = self.tokens.as_ref().map(|tokens| tokens.access.as_str()).unwrap_or_default();
        self.provider.fetch(stream, request, token).await
    }

    /// Renews the tokens in a task that nothing interrupts. Once the provider has replaced a refresh token,
    /// losing the new one would disconnect the account.
    async fn renew(&mut self) -> Result<(), Failure> {
        let Some(Tokens { refresh, .. }) = self.tokens.clone() else { return Ok(()) };
        let (pool, provider, cipher) =
            (self.pool.clone(), Arc::clone(&self.provider), Arc::clone(&self.cipher));
        let (source, now) = (self.source.clone(), self.clock.now());
        let (source, tokens) = self
            .workload
            .run_to_completion(async move {
                let Access::OAuth(oauth) = provider.access() else { return Err(changed()) };
                let Granted { tokens, expires_at, scope } = oauth.refresh(&refresh, now).await?;
                let encrypted = cipher.seal(&tokens);
                let credentials =
                    sources::Credentials { encrypted: &encrypted, expires_at, scope: scope.as_deref() };
                if !save(&pool, &source, &credentials).await? {
                    return Err(changed());
                }
                let scope = scope.or_else(|| source.scope.clone());
                let source = Source {
                    credentials: Some(encrypted),
                    token_expires_at: Some(expires_at),
                    scope,
                    ..source
                };
                Ok::<_, Failure>((source, tokens))
            })
            .await?;
        self.source = source;
        self.tokens = Some(tokens);
        Ok(())
    }

    /// The source with its current credentials.
    pub fn source(&self) -> &Source {
        &self.source
    }
}

async fn save(
    pool: &PgPool,
    source: &Source,
    credentials: &sources::Credentials<'_>,
) -> Result<bool, sqlx::Error> {
    const ATTEMPTS: u32 = 5;
    const BACKOFF: Duration = Duration::from_millis(200);
    let mut attempt = 1;
    loop {
        match sources::save_credentials(pool, source, credentials).await {
            Err(cause) if attempt < ATTEMPTS => {
                warn!(source = source.id, attempt, error = %cause, "token_save_retried");
                tokio::time::sleep(BACKOFF * attempt).await;
                attempt += 1;
            }
            result => return result,
        }
    }
}

fn changed() -> Failure {
    let message = "the account was connected or disconnected during the sync";
    Failure::Provider(ProviderError::new(ErrorKind::Unavailable, message))
}

/// Why fetching or storing failed.
#[derive(Debug, thiserror::Error)]
pub enum Failure {
    #[error(transparent)]
    Provider(#[from] ProviderError),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

impl Failure {
    pub fn kind(&self) -> Option<ErrorKind> {
        match self {
            Self::Provider(error) => Some(error.kind),
            Self::Database(_) => None,
        }
    }
}
