use std::borrow::Cow;

use aqt_core::validation::{IssueCode, ValidationIssue};
use aqt_providers::ProviderError;

/// Why an operation failed. Everything except [`Error::Database`] may be shown to a client.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{}", describe(.0))]
    Validation(Vec<ValidationIssue>),
    #[error("{0}")]
    NotFound(String),
    #[error("{message}")]
    Conflict { code: Cow<'static, str>, message: String, retryable: bool },
    /// The server is missing a setting that only its owner can add.
    #[error("{message}")]
    Configuration { code: Cow<'static, str>, message: String, details: Vec<ValidationIssue> },
    /// A sync failed because of the provider.
    #[error("{message}")]
    Upstream { code: Cow<'static, str>, message: String, retryable: bool },
    #[error(transparent)]
    Provider(#[from] ProviderError),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

impl Error {
    pub fn invalid(field: impl Into<String>, code: IssueCode, message: impl Into<String>) -> Self {
        Self::Validation(vec![ValidationIssue::new(field, code, message)])
    }

    pub fn conflict(code: impl Into<Cow<'static, str>>, message: impl Into<String>) -> Self {
        Self::Conflict { code: code.into(), message: message.into(), retryable: false }
    }

    /// Whether the same operation may succeed later without anyone changing something.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Validation(_) | Self::NotFound(_) | Self::Configuration { .. } => false,
            Self::Conflict { retryable, .. } | Self::Upstream { retryable, .. } => *retryable,
            Self::Provider(error) => error.is_retryable(),
            Self::Database(_) => true,
        }
    }
}

fn describe(issues: &[ValidationIssue]) -> String {
    let issues: Vec<String> =
        issues.iter().map(|issue| format!("{} {}", issue.field, issue.message)).collect();
    issues.join(", ")
}
