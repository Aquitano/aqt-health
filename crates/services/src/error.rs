use std::borrow::Cow;

use aqt_core::validation::{IssueCode, ValidationIssue};
use aqt_providers::ProviderError;

/// Why an operation failed. Everything except [`Error::Database`] may be shown to a client.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{}", describe(.0))]
    Validation(Vec<ValidationIssue>),
    #[error("{0}")]
    NotFound(Cow<'static, str>),
    /// The state of something does not allow it now.
    #[error("{0}")]
    Conflict(Cow<'static, str>),
    #[error(transparent)]
    Provider(#[from] ProviderError),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

impl Error {
    pub fn invalid(field: impl Into<String>, code: IssueCode, message: impl Into<String>) -> Self {
        Self::Validation(vec![ValidationIssue::new(field, code, message)])
    }

    pub fn not_found(message: impl Into<Cow<'static, str>>) -> Self {
        Self::NotFound(message.into())
    }

    pub fn conflict(message: impl Into<Cow<'static, str>>) -> Self {
        Self::Conflict(message.into())
    }
}

fn describe(issues: &[ValidationIssue]) -> String {
    let issues: Vec<String> =
        issues.iter().map(|issue| format!("{} {}", issue.field, issue.message)).collect();
    issues.join(", ")
}
