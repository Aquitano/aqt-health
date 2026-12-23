//! Connected provider accounts, their encrypted tokens, and the runs that synced them.

use std::collections::HashMap;

use aqt_core::provider::ProviderCode;
use aqt_core::status::{AccountStatus, SyncStatus};
use aqt_core::time::Timestamp;
use sqlx::PgExecutor;

#[derive(Debug, Clone)]
pub struct Account {
    pub id: i32,
    pub provider_instance_id: String,
    pub access_token_ciphertext: String,
    pub refresh_token_ciphertext: String,
    pub token_type: String,
    pub expires_at: Timestamp,
    pub scope: String,
    pub account_status: AccountStatus,
    pub connected_at: Option<Timestamp>,
    pub disconnected_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub last_token_refresh_at: Option<Timestamp>,
    pub last_token_refresh_status: Option<String>,
    pub last_auth_error_code: Option<String>,
    pub last_auth_error_message: Option<String>,
}

impl Account {
    pub fn can_sync(&self) -> bool {
        self.account_status == AccountStatus::Connected && self.has_tokens()
    }

    pub fn has_tokens(&self) -> bool {
        !self.access_token_ciphertext.is_empty() && !self.refresh_token_ciphertext.is_empty()
    }
}

/// Tokens of a new connection, encrypted.
#[derive(Debug)]
pub struct NewConnection<'a> {
    pub provider: &'a ProviderCode,
    pub provider_user_id: &'a str,
    pub provider_instance_id: &'a str,
    pub access_token_ciphertext: &'a str,
    pub refresh_token_ciphertext: &'a str,
    pub token_type: &'a str,
    pub expires_at: Timestamp,
    pub scope: &'a str,
}

/// The result of a token refresh. A provider may leave the refresh token and scope unchanged.
#[derive(Debug)]
pub struct RefreshedTokens<'a> {
    pub access_token_ciphertext: &'a str,
    pub refresh_token_ciphertext: Option<&'a str>,
    pub token_type: &'a str,
    pub expires_at: Timestamp,
    pub scope: Option<&'a str>,
}

/// A failed token refresh. `needs_reauth` means that only the user can fix it.
#[derive(Debug)]
pub struct RefreshFailure<'a> {
    pub code: &'a str,
    pub message: &'a str,
    pub needs_reauth: bool,
}

/// Every account of a provider, most recently changed first.
pub async fn list(db: impl PgExecutor<'_>, provider: &ProviderCode) -> Result<Vec<Account>, sqlx::Error> {
    sqlx::query_as!(
        Account,
        r#"SELECT id, provider_instance_id, access_token_ciphertext, refresh_token_ciphertext, token_type, expires_at,
                  scope, account_status AS "account_status: AccountStatus", connected_at, disconnected_at, created_at,
                  last_token_refresh_at, last_token_refresh_status, last_auth_error_code, last_auth_error_message
           FROM provider_oauth_accounts WHERE provider_code = $1 ORDER BY updated_at DESC"#,
        provider.as_str()
    )
    .fetch_all(db)
    .await
}

pub async fn find(
    db: impl PgExecutor<'_>,
    provider: &ProviderCode,
    provider_instance_id: &str,
) -> Result<Option<Account>, sqlx::Error> {
    sqlx::query_as!(
        Account,
        r#"SELECT id, provider_instance_id, access_token_ciphertext, refresh_token_ciphertext, token_type, expires_at,
                  scope, account_status AS "account_status: AccountStatus", connected_at, disconnected_at, created_at,
                  last_token_refresh_at, last_token_refresh_status, last_auth_error_code, last_auth_error_message
           FROM provider_oauth_accounts WHERE provider_code = $1 AND provider_instance_id = $2
           ORDER BY updated_at DESC LIMIT 1"#,
        provider.as_str(),
        provider_instance_id
    )
    .fetch_optional(db)
    .await
}

/// Stores a completed OAuth connection. Connecting again after a disconnect or an auth failure starts a
/// new connection time.
pub async fn connect(
    db: impl PgExecutor<'_>,
    connection: &NewConnection<'_>,
    now: Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "INSERT INTO provider_oauth_accounts AS account (
            provider_code, provider_user_id, provider_instance_id, access_token_ciphertext,
            refresh_token_ciphertext, token_type, expires_at, scope, account_status, connected_at, created_at,
            updated_at
         ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'connected', $9, $9, $9)
         ON CONFLICT (provider_code, provider_user_id) DO UPDATE SET
            provider_instance_id = EXCLUDED.provider_instance_id,
            access_token_ciphertext = EXCLUDED.access_token_ciphertext,
            refresh_token_ciphertext = EXCLUDED.refresh_token_ciphertext,
            token_type = EXCLUDED.token_type,
            expires_at = EXCLUDED.expires_at,
            scope = EXCLUDED.scope,
            account_status = 'connected',
            connected_at = CASE WHEN account.account_status = 'connected'
                THEN COALESCE(account.connected_at, EXCLUDED.connected_at) ELSE EXCLUDED.connected_at END,
            disconnected_at = NULL,
            last_token_refresh_at = NULL,
            last_token_refresh_status = NULL,
            last_auth_error_code = NULL,
            last_auth_error_message = NULL,
            updated_at = EXCLUDED.updated_at",
        connection.provider.as_str(),
        connection.provider_user_id,
        connection.provider_instance_id,
        connection.access_token_ciphertext,
        connection.refresh_token_ciphertext,
        connection.token_type,
        connection.expires_at,
        connection.scope,
        now
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Saves refreshed tokens unless the account was reconnected or disconnected since `account` was read.
/// Encryption uses a fresh nonce each time, so the stored ciphertext identifies the connection.
pub async fn save_refresh(
    db: impl PgExecutor<'_>,
    account: &Account,
    tokens: &RefreshedTokens<'_>,
    now: Timestamp,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!(
        "UPDATE provider_oauth_accounts SET
            access_token_ciphertext = $3,
            refresh_token_ciphertext = COALESCE($4, refresh_token_ciphertext),
            token_type = $5,
            expires_at = $6,
            scope = COALESCE($7, scope),
            last_token_refresh_at = $8,
            last_token_refresh_status = 'success',
            last_auth_error_code = NULL,
            last_auth_error_message = NULL,
            updated_at = $8
         WHERE id = $1 AND account_status = 'connected' AND refresh_token_ciphertext = $2",
        account.id,
        account.refresh_token_ciphertext,
        tokens.access_token_ciphertext,
        tokens.refresh_token_ciphertext,
        tokens.token_type,
        tokens.expires_at,
        tokens.scope,
        now
    )
    .execute(db)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Notes a failed refresh, under the same condition as [`save_refresh`].
pub async fn save_refresh_failure(
    db: impl PgExecutor<'_>,
    account: &Account,
    failure: &RefreshFailure<'_>,
    now: Timestamp,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!(
        "UPDATE provider_oauth_accounts SET
            account_status = CASE WHEN $5 THEN 'needs_reauth' ELSE account_status END,
            last_token_refresh_at = $6,
            last_token_refresh_status = 'failed',
            last_auth_error_code = left($3, 200),
            last_auth_error_message = left($4, 1000),
            updated_at = $6
         WHERE id = $1 AND account_status = 'connected' AND refresh_token_ciphertext = $2",
        account.id,
        account.refresh_token_ciphertext,
        failure.code,
        failure.message,
        failure.needs_reauth,
        now
    )
    .execute(db)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Forgets an account's tokens. Its health data stays.
pub async fn disconnect(
    db: impl PgExecutor<'_>,
    provider: &ProviderCode,
    provider_instance_id: &str,
    now: Timestamp,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!(
        "UPDATE provider_oauth_accounts SET
            access_token_ciphertext = '',
            refresh_token_ciphertext = '',
            account_status = 'disconnected',
            disconnected_at = $3,
            last_token_refresh_at = NULL,
            last_token_refresh_status = NULL,
            last_auth_error_code = NULL,
            last_auth_error_message = NULL,
            updated_at = $3
         WHERE provider_code = $1 AND provider_instance_id = $2",
        provider.as_str(),
        provider_instance_id,
        now
    )
    .execute(db)
    .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn insert_oauth_state(
    db: impl PgExecutor<'_>,
    state: &str,
    provider: &ProviderCode,
    created_at: Timestamp,
    expires_at: Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "INSERT INTO provider_oauth_states (state, provider_code, created_at, expires_at) VALUES ($1, $2, $3, $4)",
        state,
        provider.as_str(),
        created_at,
        expires_at
    )
    .execute(db)
    .await?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OAuthState {
    Valid,
    AlreadyUsed,
    Expired,
    Unknown,
}

/// Uses up the state of an OAuth callback. Only one caller ever gets [`OAuthState::Valid`].
pub async fn consume_oauth_state(
    db: impl PgExecutor<'_> + Copy,
    state: &str,
    provider: &ProviderCode,
    now: Timestamp,
) -> Result<OAuthState, sqlx::Error> {
    let consumed = sqlx::query!(
        "UPDATE provider_oauth_states SET consumed_at = $3
         WHERE state = $1 AND provider_code = $2 AND consumed_at IS NULL AND expires_at > $3",
        state,
        provider.as_str(),
        now
    )
    .execute(db)
    .await?;
    if consumed.rows_affected() == 1 {
        return Ok(OAuthState::Valid);
    }
    let existing = sqlx::query!(
        "SELECT consumed_at FROM provider_oauth_states WHERE state = $1 AND provider_code = $2",
        state,
        provider.as_str()
    )
    .fetch_optional(db)
    .await?;
    Ok(match existing {
        None => OAuthState::Unknown,
        Some(row) if row.consumed_at.is_some() => OAuthState::AlreadyUsed,
        Some(_) => OAuthState::Expired,
    })
}

pub async fn start_run(
    db: impl PgExecutor<'_>,
    provider: &ProviderCode,
    provider_instance_id: &str,
    (from, to): (Timestamp, Timestamp),
    now: Timestamp,
) -> Result<i32, sqlx::Error> {
    sqlx::query_scalar!(
        "INSERT INTO provider_sync_runs (
            provider_code, provider_instance_id, requested_from, requested_to, status, started_at
         ) VALUES ($1, $2, $3, $4, 'running', $5) RETURNING id",
        provider.as_str(),
        provider_instance_id,
        from,
        to,
        now
    )
    .fetch_one(db)
    .await
}

pub async fn finish_run(
    db: impl PgExecutor<'_>,
    id: i32,
    status: SyncStatus,
    error: Option<&str>,
    now: Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE provider_sync_runs SET status = $2, finished_at = $4, error_message = left($3, 2000) WHERE id = $1",
        id,
        status as _,
        error,
        now
    )
    .execute(db)
    .await?;
    Ok(())
}

/// When the last sync of each account finished.
pub async fn last_finished_runs(
    db: impl PgExecutor<'_>,
    provider: &ProviderCode,
) -> Result<HashMap<String, Timestamp>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT provider_instance_id, max(finished_at) AS "finished_at!" FROM provider_sync_runs
           WHERE provider_code = $1 AND finished_at IS NOT NULL GROUP BY provider_instance_id"#,
        provider.as_str()
    )
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|row| (row.provider_instance_id, row.finished_at)).collect())
}
