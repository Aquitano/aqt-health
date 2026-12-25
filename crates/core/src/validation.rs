use serde::Serialize;
use strum::IntoStaticStr;
use utoipa::ToSchema;

/// One reason a request was refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = ErrorDetail)]
pub struct ValidationIssue {
    pub field: String,
    pub code: IssueCode,
    pub message: String,
}

impl ValidationIssue {
    pub fn new(field: impl Into<String>, code: IssueCode, message: impl Into<String>) -> Self {
        Self { field: field.into(), code, message: message.into() }
    }

    pub fn required(field: impl Into<String>) -> Self {
        Self::new(field, IssueCode::Required, "is required")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, IntoStaticStr, ToSchema)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum IssueCode {
    Required,
    InvalidFormat,
    UnsupportedValue,
    OutOfRange,
    InvalidRange,
    InvalidState,
    UnknownParameter,
}

/// Collects every issue of a request, so a client sees all of them at once.
#[derive(Debug, Default)]
pub struct Issues(Vec<ValidationIssue>);

impl Issues {
    pub fn push(&mut self, issue: ValidationIssue) {
        self.0.push(issue);
    }

    pub fn report(&mut self, field: impl Into<String>, code: IssueCode, message: impl Into<String>) {
        self.0.push(ValidationIssue::new(field, code, message));
    }

    pub fn extend(&mut self, issues: impl IntoIterator<Item = ValidationIssue>) {
        self.0.extend(issues);
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn into_vec(self) -> Vec<ValidationIssue> {
        self.0
    }

    /// The value, or every collected issue.
    pub fn finish<T>(self, value: T) -> Result<T, Vec<ValidationIssue>> {
        if self.0.is_empty() { Ok(value) } else { Err(self.0) }
    }
}
