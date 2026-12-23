use std::fmt;

use serde::Serialize;
use strum::IntoStaticStr;
use utoipa::ToSchema;

/// One reason a request was refused.
#[serde_with::skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = ErrorDetail)]
pub struct ValidationIssue {
    pub field: String,
    pub code: IssueCode,
    pub message: String,
    /// The ingestion record the issue belongs to, so a client can find it in its source data.
    pub provider_record_id: Option<String>,
}

impl ValidationIssue {
    pub fn new(field: impl Into<String>, code: IssueCode, message: impl Into<String>) -> Self {
        Self { field: field.into(), code, message: message.into(), provider_record_id: None }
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

/// Where a value sits in a request. It is rendered only when an issue is reported, so valid records
/// allocate no field names.
#[derive(Clone, Copy)]
pub struct Path<'a> {
    parent: Option<&'a Path<'a>>,
    name: &'static str,
    index: Option<usize>,
}

impl<'a> Path<'a> {
    pub fn root_at(name: &'static str, index: usize) -> Self {
        Self { parent: None, name, index: Some(index) }
    }

    pub fn field(&'a self, name: &'static str) -> Self {
        Self { parent: Some(self), name, index: None }
    }

    pub fn item(&'a self, name: &'static str, index: usize) -> Self {
        Self { parent: Some(self), name, index: Some(index) }
    }
}

impl fmt::Display for Path<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(parent) = self.parent {
            write!(f, "{parent}.")?;
        }
        f.write_str(self.name)?;
        match self.index {
            Some(index) => write!(f, "[{index}]"),
            None => Ok(()),
        }
    }
}

/// Collects every issue of a request, so a client sees all of them at once.
#[derive(Debug, Default)]
pub struct Issues(Vec<ValidationIssue>);

impl Issues {
    pub fn push(&mut self, issue: ValidationIssue) {
        self.0.push(issue);
    }

    pub fn report(&mut self, at: impl fmt::Display, code: IssueCode, message: impl Into<String>) {
        self.0.push(ValidationIssue::new(at.to_string(), code, message));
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
