/// What to do about a failed request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// The access token was refused. A new one may work.
    Unauthorized,
    /// The credentials were refused. The user has to connect the account again or replace the key.
    CredentialsRefused,
    /// The provider wants fewer requests.
    RateLimited,
    /// No answer came, so other requests will not get one either.
    Unreachable,
    /// The provider could not answer now.
    Unavailable,
    /// The provider has nothing at this address.
    NotFound,
    /// The provider refuses this request.
    Rejected,
    /// The answer is not what the provider documents.
    InvalidAnswer,
}

/// A failed request to a provider. The message never contains a token.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{message}")]
pub struct ProviderError {
    pub kind: ErrorKind,
    pub message: String,
}

impl ProviderError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into() }
    }

    pub fn invalid_answer(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::InvalidAnswer, message)
    }
}
