#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// The access token was refused. A refreshed one may work.
    Unauthorized,
    /// The refresh token was refused. The user has to connect again.
    InvalidRefreshToken,
    /// A later attempt may work.
    Retryable,
    /// Every attempt fails until someone changes something.
    Permanent,
}

/// A failed request to a provider. The message goes to the log only and never contains a token.
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct ProviderError {
    pub kind: ErrorKind,
    /// Stable code that clients see, such as `hevy_rate_limited`.
    pub code: &'static str,
    pub message: String,
    /// What to tell the user, when the provider knows more than that the sync failed.
    pub advice: Option<&'static str>,
    /// Values for the log, such as the provider's own status code.
    pub context: Vec<(&'static str, String)>,
}

impl ProviderError {
    pub fn new(kind: ErrorKind, code: &'static str, message: impl Into<String>) -> Self {
        Self { kind, code, message: message.into(), advice: None, context: Vec::new() }
    }

    /// Shows `advice` to the user instead of a general message.
    pub fn with_advice(self, advice: &'static str) -> Self {
        Self { advice: Some(advice), ..self }
    }

    pub fn is_retryable(&self) -> bool {
        self.kind != ErrorKind::Permanent
    }
}
