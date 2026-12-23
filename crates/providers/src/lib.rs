//! The services health data comes from.
//!
//! A provider names its streams, fetches the raw answers for a request and turns them into facts. Fetching goes
//! through [`api`], which paces, retries and follows pages. Reading is a pure function, so stored answers can be
//! read again. Tokens, schedules and storage belong to `aqt-services`.

pub mod api;
mod demo;
mod error;
mod google;
mod hevy;
mod json;
mod oauth;
#[cfg(test)]
mod testing;
mod withings;

use aqt_core::facts::{Normalized, Request};
use aqt_core::time::Timestamp;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

pub use api::http_client;
pub use demo::Demo;
pub use error::{ErrorKind, ProviderError};
pub use google::Google;
pub use hevy::Hevy;
pub use oauth::{Granted, OAuth2, OAuthSettings, Tokens};
pub use withings::Withings;

/// Raise it when a provider reads its answers differently. The server then reads every stored one again.
pub const NORMALIZER_VERSION: i32 = 1;

#[async_trait]
pub trait Provider: Send + Sync {
    /// The code in the database and the API, such as `google_health`.
    fn code(&self) -> &'static str;

    fn name(&self) -> &'static str;

    fn streams(&self) -> &'static [Stream];

    fn access(&self) -> Access<'_>;

    /// The streams that a granted scope covers.
    fn granted(&self, _scope: &str) -> Vec<&'static str> {
        self.streams().iter().map(|stream| stream.code).collect()
    }

    /// Fetches everything a request asks for. `token` is empty for a provider without OAuth.
    async fn fetch(&self, stream: &str, request: &Request, token: &str) -> Result<Vec<Page>, ProviderError>;

    /// Turns an answer into facts. It must depend on nothing but the answer.
    fn normalize(&self, stream: &str, answer: &Answer) -> Result<Normalized, ProviderError>;
}

/// How the server gets into an account.
pub enum Access<'a> {
    /// Users connect their accounts.
    OAuth(&'a OAuth2),
    /// The configuration has the key of the only account, or lacks it.
    Key { account: &'static str, is_configured: bool },
}

impl Access<'_> {
    pub fn is_configured(&self) -> bool {
        match self {
            Self::OAuth(oauth) => oauth.is_configured(),
            Self::Key { is_configured, .. } => *is_configured,
        }
    }
}

/// One kind of data of a provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stream {
    pub code: &'static str,
    pub fetching: Fetching,
}

/// What a stream is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fetching {
    /// [`Request::Days`], at most this many at once.
    Days(u16),
    /// [`Request::Since`].
    Changes,
    /// [`Request::Current`].
    Snapshot,
}

/// One answer of a provider as it came.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Page {
    /// The path it came from.
    pub call: String,
    pub body: Box<RawValue>,
}

/// Every page that answers a request.
#[derive(Debug, Clone)]
pub struct Answer {
    pub request: Request,
    pub received_at: Timestamp,
    pub pages: Vec<Page>,
}

impl Page {
    fn json(&self) -> Result<serde_json::Value, ProviderError> {
        serde_json::from_str(self.body.get())
            .map_err(|_| ProviderError::invalid_answer(format!("{}: the page is not JSON", self.call)))
    }
}

/// The days of a request, for streams that are only asked for days.
fn days(request: &Request) -> Result<(chrono::NaiveDate, chrono::NaiveDate), ProviderError> {
    match request {
        Request::Days(first, last) => Ok((*first, *last)),
        other => Err(ProviderError::new(ErrorKind::Rejected, format!("cannot answer {other:?}"))),
    }
}
