use aqt_core::validation::IssueCode;
use aqt_queries::workouts::Notes;
use aqt_storage::keys::{Key, Role};
use axum::extract::{FromRequest, FromRequestParts, Request};
use axum::http::StatusCode;
use axum::http::request::Parts;
use bytes::Bytes;
use serde::de::DeserializeOwned;

use crate::error::ApiError;

/// The whole body, up to the size limit.
pub struct Body(pub Bytes);

impl<S: Send + Sync> FromRequest<S> for Body {
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, ApiError> {
        Bytes::from_request(request, state).await.map(Self).map_err(|rejection| match rejection.status() {
            StatusCode::PAYLOAD_TOO_LARGE => ApiError::payload_too_large(),
            _ => ApiError::invalid_field("body", IssueCode::InvalidFormat, rejection.body_text()),
        })
    }
}

/// A JSON body, whatever content type the client declared.
pub struct JsonBody<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for JsonBody<T> {
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, ApiError> {
        let Body(json) = Body::from_request(request, state).await?;
        serde_json::from_slice(&json)
            .map(Self)
            .map_err(|error| ApiError::invalid_field("body", IssueCode::InvalidFormat, error.to_string()))
    }
}

/// The variable segments of the path.
pub struct Path<T>(pub T);

impl<T: DeserializeOwned + Send, S: Send + Sync> FromRequestParts<S> for Path<T> {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        axum::extract::Path::from_request_parts(parts, state)
            .await
            .map(|axum::extract::Path(segments)| Self(segments))
            .map_err(|rejection| {
                ApiError::invalid_field("path", IssueCode::InvalidFormat, rejection.body_text())
            })
    }
}

/// The query string. Unknown parameters are refused, because a misspelled one would silently change the answer.
pub struct Query<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequestParts<S> for Query<T> {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        axum::extract::Query::from_request_parts(parts, state)
            .await
            .map(|axum::extract::Query(parameters)| Self(parameters))
            .map_err(|rejection| {
                ApiError::invalid_field("query", IssueCode::InvalidFormat, rejection.body_text())
            })
    }
}

/// How much the key of a request may see.
pub struct Viewer(pub Notes);

impl<S: Sync> FromRequestParts<S> for Viewer {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, ApiError> {
        let is_owner = parts.extensions.get::<Key>().is_some_and(|key| key.role == Role::Owner);
        Ok(Self(if is_owner { Notes::Shown } else { Notes::Hidden }))
    }
}
