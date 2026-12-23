use std::sync::Arc;

use aqt_core::provider::ProviderCode;
use aqt_providers::{OAuth, Provider, ProviderInfo};

use crate::Error;
use crate::token_cipher::TokenCipher;

/// The providers this server knows, in the order of their public codes.
#[derive(Clone)]
pub struct Providers(Arc<[Arc<KnownProvider>]>);

pub struct KnownProvider {
    pub code: ProviderCode,
    pub client: Box<dyn Provider>,
    cipher: Option<TokenCipher>,
}

impl Providers {
    pub fn new(clients: Vec<Box<dyn Provider>>) -> Self {
        let mut providers: Vec<_> =
            clients.into_iter().map(|client| Arc::new(KnownProvider::new(client))).collect();
        providers.sort_by_key(|provider| provider.code.wire());
        Self(providers.into())
    }

    pub fn all(&self) -> &[Arc<KnownProvider>] {
        &self.0
    }

    /// Accepts the stored and the public spelling of a code.
    pub fn find(&self, code: &str) -> Result<&Arc<KnownProvider>, Error> {
        let stored = ProviderCode::new(code);
        let known = self.0.iter().find(|provider| provider.code == stored);
        known.ok_or_else(|| Error::NotFound(format!("Provider '{code}' not found")))
    }
}

impl KnownProvider {
    fn new(client: Box<dyn Provider>) -> Self {
        let cipher = client
            .oauth()
            .map(|oauth| oauth.settings().token_encryption_key.as_str())
            .filter(|key| !key.trim().is_empty())
            .map(TokenCipher::new);
        Self { code: ProviderCode::new(client.info().code), client, cipher }
    }

    pub fn info(&self) -> &'static ProviderInfo {
        self.client.info()
    }

    pub fn is_configured(&self) -> bool {
        self.client.missing_settings().is_empty()
    }

    pub(crate) fn require_configured(&self) -> Result<(), Error> {
        if self.is_configured() { Ok(()) } else { Err(self.not_configured()) }
    }

    fn not_configured(&self) -> Error {
        Error::Configuration {
            code: self.error_code("not_configured").into(),
            message: self.info().setup_advice.to_owned(),
            details: self.client.missing_settings(),
        }
    }

    /// The provider's OAuth side, for operations that a provider with an API key does not have.
    pub(crate) fn require_oauth(&self) -> Result<&dyn OAuth, Error> {
        self.client.oauth().ok_or_else(|| {
            let message = format!("Manage the {} API key on the server", self.info().display_name);
            Error::conflict("provider_uses_api_key", message)
        })
    }

    pub(crate) fn encrypt(&self, token: &str) -> Result<String, Error> {
        Ok(self.cipher()?.encrypt(token))
    }

    pub(crate) fn decrypt(&self, stored: &str) -> Result<String, Error> {
        self.cipher()?.decrypt(stored).ok_or_else(|| Error::Configuration {
            code: "provider_tokens_unreadable".into(),
            message: format!(
                "The stored {name} tokens do not match the configured encryption key. Reconnect {name}.",
                name = self.info().display_name
            ),
            details: Vec::new(),
        })
    }

    fn cipher(&self) -> Result<&TokenCipher, Error> {
        self.cipher.as_ref().ok_or_else(|| self.not_configured())
    }

    /// Error codes start with the provider, such as `withings_needs_reauth`.
    pub(crate) fn error_code(&self, suffix: &str) -> String {
        format!("{}_{suffix}", self.code)
    }
}
