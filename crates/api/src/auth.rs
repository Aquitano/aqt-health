use std::sync::Arc;

use aqt_services::App;
use aqt_services::api_keys::hash_api_key;
use aqt_storage::clients::{self, ApiClient};
use axum::extract::{FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::error::ApiError;

/// Lets any valid key through. Agent keys stop here at everything that is not a read.
pub async fn require_key(State(app): State<Arc<App>>, request: Request, next: Next) -> Response {
    authorize(&app, request, next, true).await
}

/// Lets only owner keys through.
pub async fn require_owner(State(app): State<Arc<App>>, request: Request, next: Next) -> Response {
    authorize(&app, request, next, false).await
}

async fn authorize(app: &App, mut request: Request, next: Next, agents_allowed: bool) -> Response {
    let client = match authenticate(app, request.headers()).await {
        Ok(client) => client,
        Err(refused) => return refused.into_response(),
    };
    let mut response = if client.read_only && !agents_allowed {
        ApiError::owner_key_required().into_response()
    } else {
        request.extensions_mut().insert(client.clone());
        next.run(request).await
    };
    response.extensions_mut().insert(client);
    response
}

async fn authenticate(app: &App, headers: &HeaderMap) -> Result<ApiClient, ApiError> {
    let key = bearer_token(headers).ok_or_else(ApiError::unauthorized)?;
    let client = clients::authenticate(&app.pool, &hash_api_key(key), app.clock.now()).await?;
    client.ok_or_else(ApiError::unauthorized)
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let (scheme, token) = headers.get(header::AUTHORIZATION)?.to_str().ok()?.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}

/// Whether the request uses an agent key. Agents do not see the user's private notes.
pub struct IsAgent(pub bool);

impl<S: Sync> FromRequestParts<S> for IsAgent {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, ApiError> {
        let client = parts.extensions.get::<ApiClient>().ok_or_else(ApiError::unauthorized)?;
        Ok(Self(client.read_only))
    }
}
