use std::sync::Arc;
use std::time::Duration;

use aqt_core::status::AccountStatus;
use aqt_core::time::Timestamp;
use aqt_providers::{DataType, ErrorKind, Fetched, ProviderError, REQUEST_INTERVAL, Tokens, Window};
use aqt_storage::accounts::{self, Account, RefreshFailure, RefreshedTokens};
use chrono::TimeDelta;
use tokio::time::Instant;
use tracing::warn;

use super::Engine;
use crate::Error;
use crate::providers::KnownProvider;

/// Fetches the windows of one account. It pauses between requests and refreshes the access token when the
/// provider refuses it.
pub(super) struct Access<'a> {
    engine: &'a Arc<Engine>,
    provider: &'a Arc<KnownProvider>,
    account: Option<Account>,
    access_token: Option<String>,
    last_request: Option<Instant>,
}

/// Tokens that expire sooner than this are refreshed before they are used.
const EXPIRY_MARGIN: TimeDelta = TimeDelta::minutes(1);

impl<'a> Access<'a> {
    /// Selects the account to sync: the requested one, or else the one changed last.
    pub async fn open(
        engine: &'a Arc<Engine>,
        provider: &'a Arc<KnownProvider>,
        requested: Option<&str>,
    ) -> Result<Self, Error> {
        let account = if provider.client.oauth().is_some() {
            Some(account(engine, provider, requested).await?)
        } else {
            provider.require_configured()?;
            let info = provider.info();
            if requested.is_some_and(|requested| requested != info.default_instance_id) {
                let message =
                    format!("{} uses the server account {}", info.display_name, info.default_instance_id);
                return Err(Error::conflict(provider.error_code("account_not_found"), message));
            }
            None
        };
        Ok(Self { engine, provider, account, access_token: None, last_request: None })
    }

    pub fn provider_instance_id(&self) -> &str {
        match &self.account {
            Some(account) => &account.provider_instance_id,
            None => self.provider.info().default_instance_id,
        }
    }

    pub fn granted_data_types(&self) -> Vec<&'static DataType> {
        match (self.provider.client.oauth(), &self.account) {
            (Some(oauth), Some(account)) => oauth.granted_data_types(&account.scope),
            _ => self.provider.info().data_types.iter().collect(),
        }
    }

    /// Makes sure that there is a valid access token.
    pub async fn prepare(&mut self) -> Result<(), Error> {
        let Some(account) = &self.account else { return Ok(()) };
        self.access_token = Some(if is_fresh(account, self.engine.clock.now()) {
            self.provider.decrypt(&account.access_token_ciphertext)?
        } else {
            self.replace_token(None).await?
        });
        Ok(())
    }

    pub async fn fetch(&mut self, window: &Window) -> Result<Fetched, Error> {
        match (self.request(window).await, &self.access_token) {
            (Err(ProviderError { kind: ErrorKind::Unauthorized, .. }), Some(refused)) => {
                self.access_token = Some(self.replace_token(Some(refused.clone())).await?);
                Ok(self.request(window).await?)
            }
            (result, _) => Ok(result?),
        }
    }

    async fn request(&mut self, window: &Window) -> Result<Fetched, ProviderError> {
        if let Some(last_request) = self.last_request {
            tokio::time::sleep_until(last_request + REQUEST_INTERVAL).await;
        }
        let access_token = self.access_token.as_deref().unwrap_or_default();
        let result = self.provider.client.fetch(access_token, window).await;
        self.last_request = Some(Instant::now());
        result
    }

    /// Refreshes the tokens in a task that nothing interrupts. Once the provider has replaced a refresh
    /// token, losing the new one would disconnect the account.
    async fn replace_token(&self, rejected: Option<String>) -> Result<String, Error> {
        let (engine, provider) = (Arc::clone(self.engine), Arc::clone(self.provider));
        let instance_id = self.provider_instance_id().to_owned();
        self.engine
            .workload
            .run_to_completion(async move {
                current_or_new_token(&engine, &provider, &instance_id, rejected.as_deref()).await
            })
            .await
    }
}

/// Reads the account again, because another run may have refreshed its tokens in the meantime.
async fn current_or_new_token(
    engine: &Engine,
    provider: &KnownProvider,
    provider_instance_id: &str,
    rejected: Option<&str>,
) -> Result<String, Error> {
    let _lock = engine.token_locks.lock(&format!("{}:{provider_instance_id}", provider.code)).await;
    let account = account(engine, provider, Some(provider_instance_id)).await?;
    let current = provider.decrypt(&account.access_token_ciphertext)?;
    let is_usable = match rejected {
        Some(rejected) => current != rejected,
        None => is_fresh(&account, engine.clock.now()),
    };
    if is_usable { Ok(current) } else { refresh(engine, provider, &account).await }
}

async fn refresh(engine: &Engine, provider: &KnownProvider, account: &Account) -> Result<String, Error> {
    let now = engine.clock.now();
    let refresh_token = provider.decrypt(&account.refresh_token_ciphertext)?;
    match provider.require_oauth()?.refresh(&refresh_token, now).await {
        Ok(tokens) => {
            if !save(engine, provider, account, &tokens, now).await? {
                return Err(account_changed());
            }
            Ok(tokens.access_token)
        }
        Err(cause) => {
            warn!(
                provider = %provider.code, provider_instance_id = account.provider_instance_id,
                error_code = cause.code, error = %cause, provider_error = ?cause.context,
                "provider_token_refresh_failed"
            );
            let refused = cause.kind == ErrorKind::InvalidRefreshToken;
            let message = format!("{} OAuth token refresh failed", provider.info().vendor);
            let code = if refused { provider.error_code("needs_reauth") } else { cause.code.to_owned() };
            let failure = RefreshFailure { code: &code, message: &message, needs_reauth: refused };
            if !accounts::save_refresh_failure(&engine.pool, account, &failure, now).await? {
                return Err(account_changed());
            }
            if refused {
                return Err(needs_reauth(provider));
            }
            let code = provider.error_code("token_refresh_failed").into();
            Err(Error::Upstream { code, message, retryable: true })
        }
    }
}

/// Returns `false` when the user connected or disconnected the account in the meantime.
async fn save(
    engine: &Engine,
    provider: &KnownProvider,
    account: &Account,
    tokens: &Tokens,
    now: Timestamp,
) -> Result<bool, Error> {
    const ATTEMPTS: u32 = 3;
    const BACKOFF: Duration = Duration::from_millis(100);
    let access_token = provider.encrypt(&tokens.access_token)?;
    let refresh_token = tokens.refresh_token.as_deref().map(|token| provider.encrypt(token)).transpose()?;
    let refreshed = RefreshedTokens {
        access_token_ciphertext: &access_token,
        refresh_token_ciphertext: refresh_token.as_deref(),
        token_type: &tokens.token_type,
        expires_at: tokens.expires_at,
        scope: tokens.scope.as_deref(),
    };
    let mut attempt = 1;
    loop {
        match accounts::save_refresh(&engine.pool, account, &refreshed, now).await {
            Err(cause) if attempt < ATTEMPTS => {
                warn!(provider = %provider.code, attempt, error = %cause, "provider_token_save_retry");
                tokio::time::sleep(BACKOFF * attempt).await;
                attempt += 1;
            }
            result => return Ok(result?),
        }
    }
}

async fn account(
    engine: &Engine,
    provider: &KnownProvider,
    requested: Option<&str>,
) -> Result<Account, Error> {
    let mut waits_for_user = false;
    for account in accounts::list(&engine.pool, &provider.code).await? {
        if requested.is_some_and(|requested| requested != account.provider_instance_id) {
            continue;
        }
        if account.can_sync() {
            return Ok(account);
        }
        waits_for_user |= account.account_status == AccountStatus::NeedsReauth;
    }
    let name = provider.info().display_name;
    Err(match requested {
        _ if waits_for_user => needs_reauth(provider),
        None => Error::conflict(provider.error_code("not_connected"), format!("{name} is not connected")),
        Some(id) => Error::conflict(
            provider.error_code("account_not_found"),
            format!("{name} account is not connected for providerInstanceId: {id}"),
        ),
    })
}

fn needs_reauth(provider: &KnownProvider) -> Error {
    let message = format!("{} needs reconnect before syncing", provider.info().display_name);
    Error::conflict(provider.error_code("needs_reauth"), message)
}

fn account_changed() -> Error {
    Error::Upstream {
        code: "provider_account_changed".into(),
        message: "Provider account changed during token refresh; retry the sync".to_owned(),
        retryable: true,
    }
}

fn is_fresh(account: &Account, now: Timestamp) -> bool {
    account.expires_at > now + EXPIRY_MARGIN
}
