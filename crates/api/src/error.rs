use std::borrow::Cow;
use std::sync::Arc;

use aqt_core::validation::{IssueCode, ValidationIssue};
use aqt_services::Error;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use tracing::{error, info, warn};
use utoipa::ToSchema;

/// A request that did not succeed: what the client is told, and the cause for the log.
#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    code: Cow<'static, str>,
    message: Cow<'static, str>,
    details: Vec<ValidationIssue>,
    cause: Option<Box<Error>>,
}

#[derive(Serialize, ToSchema)]
pub struct ErrorResponse {
    pub error: ErrorBody,
}

#[serde_with::skip_serializing_none]
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ErrorBody {
    /// A stable code for programs, such as `validation_failed`, `unauthorized`, `not_found` or
    /// `internal_error`. Syncs and ingestion have more specific ones, such as `idempotency_key_conflict` or
    /// `withings_needs_reauth`.
    #[schema(value_type = String)]
    pub code: Cow<'static, str>,
    #[schema(value_type = String)]
    pub message: Cow<'static, str>,
    /// Also sent as `X-Request-Id`, and part of every log line about the request.
    pub request_id: String,
    pub details: Option<Vec<ValidationIssue>>,
}

impl ApiError {
    fn new(
        status: StatusCode,
        code: impl Into<Cow<'static, str>>,
        message: impl Into<Cow<'static, str>>,
    ) -> Self {
        Self { status, code: code.into(), message: message.into(), details: Vec::new(), cause: None }
    }

    pub fn invalid(details: Vec<ValidationIssue>) -> Self {
        let error = Self::new(StatusCode::BAD_REQUEST, "validation_failed", "Request validation failed");
        Self { details, ..error }
    }

    pub fn invalid_field(field: &str, code: IssueCode, message: impl Into<String>) -> Self {
        Self::invalid(vec![ValidationIssue::new(field, code, message)])
    }

    pub fn unauthorized() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "unauthorized", "Missing or invalid API key")
    }

    pub fn owner_key_required() -> Self {
        Self::new(StatusCode::FORBIDDEN, "owner_key_required", "This operation requires an owner key")
    }

    pub fn not_found(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }

    pub fn method_not_allowed() -> Self {
        let message = "This endpoint does not support the request method";
        Self::new(StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed", message)
    }

    pub fn payload_too_large() -> Self {
        let message = "Request body exceeds the configured size limit";
        Self::new(StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large", message)
    }

    pub fn internal() -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", "Unexpected server error")
    }

    pub(crate) fn log(&self) {
        let error_code = &*self.code;
        let fields: Vec<&str> = self.details.iter().map(|issue| issue.field.as_str()).collect();
        let cause = self.cause.as_ref().map(tracing::field::display);
        match self.status {
            StatusCode::CONFLICT | StatusCode::BAD_GATEWAY => {
                warn!(error_code, reason = &*self.message, cause, "request_failed");
            }
            status if status.is_client_error() => info!(error_code, ?fields, "request_refused"),
            _ => error!(error_code, reason = &*self.message, ?fields, cause, "request_failed"),
        }
    }

    pub(crate) fn render(&self, request_id: &str) -> Vec<u8> {
        let body = ErrorResponse {
            error: ErrorBody {
                code: self.code.clone(),
                message: self.message.clone(),
                request_id: request_id.to_owned(),
                details: (self.status == StatusCode::BAD_REQUEST).then(|| self.details.clone()),
            },
        };
        serde_json::to_vec(&body).expect("an error body always serializes")
    }
}

impl From<Error> for ApiError {
    fn from(error: Error) -> Self {
        match error {
            Error::Validation(details) => Self::invalid(details),
            Error::NotFound(message) => Self::not_found(message),
            Error::Conflict { code, message, .. } => Self::new(StatusCode::CONFLICT, code, message),
            Error::Upstream { code, message, .. } => Self::new(StatusCode::BAD_GATEWAY, code, message),
            Error::Configuration { code, message, details } => {
                Self { details, ..Self::new(StatusCode::INTERNAL_SERVER_ERROR, code, message) }
            }
            Error::Provider(ref cause) => {
                let message = cause.advice.unwrap_or("Provider request failed");
                let refused = Self::new(StatusCode::BAD_GATEWAY, cause.code, message);
                Self { cause: Some(error.into()), ..refused }
            }
            Error::Database(_) => Self { cause: Some(error.into()), ..Self::internal() },
        }
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(error: sqlx::Error) -> Self {
        Error::from(error).into()
    }
}

impl From<Vec<ValidationIssue>> for ApiError {
    fn from(details: Vec<ValidationIssue>) -> Self {
        Self::invalid(details)
    }
}

/// The response has no body yet, because only [`crate::context::track`] knows the request ID.
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut response = self.status.into_response();
        if self.status == StatusCode::UNAUTHORIZED {
            response.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        response.extensions_mut().insert(Arc::new(self));
        response
    }
}
