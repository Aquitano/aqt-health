use std::sync::Arc;

use aqt_services::{App, keys};
use aqt_storage::keys::Role;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::error::ApiError;

/// Lets a request through whose key has one of the roles.
pub async fn require(
    State((app, roles)): State<(Arc<App>, &'static [Role])>,
    mut request: Request,
    next: Next,
) -> Response {
    let key = match bearer_token(request.headers()) {
        Some(token) => keys::authenticate(&app, token).await,
        None => Ok(None),
    };
    let key = match key {
        Ok(Some(key)) => key,
        Ok(None) => return ApiError::unauthorized().into_response(),
        Err(cause) => return ApiError::from(cause).into_response(),
    };
    let mut response = if roles.contains(&key.role) {
        request.extensions_mut().insert(key.clone());
        next.run(request).await
    } else {
        ApiError::forbidden().into_response()
    };
    // The log line about the request names the key.
    response.extensions_mut().insert(key);
    response
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let (scheme, token) = headers.get(header::AUTHORIZATION)?.to_str().ok()?.split_once(' ')?;
    (scheme.eq_ignore_ascii_case("bearer") && !token.trim().is_empty()).then(|| token.trim())
}
