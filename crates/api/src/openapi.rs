use utoipa::openapi::path::{Operation, PathItem};
use utoipa::openapi::schema::{Object, Schema, Type};
use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};
use utoipa::openapi::{Content, OpenApi, Ref, RefOr, Response};
use utoipa::{Modify, OpenApi as _};
use utoipa_axum::router::OpenApiRouter;

use crate::error::ErrorResponse;

/// Groups of endpoints in the document.
pub const READ: &str = "Read";
pub const RECORDS: &str = "Records";
pub const SOURCES: &str = "Sources";
pub const SERVER: &str = "Server";

#[derive(utoipa::OpenApi)]
#[openapi(
    info(
        title = "aqt-health",
        description = "One person's health data from every service and device, with one source counting where \
                       several measured the same.",
    ),
    tags(
        (name = READ, description = "Health data by day, over time, and in detail."),
        (name = RECORDS, description = "Sending records, and the documents as they are stored."),
        (name = SOURCES, description = "Connecting accounts and syncing them."),
        (name = SERVER, description = "Health check and API keys."),
    ),
    components(schemas(ErrorResponse)),
    security(("key" = [])),
    modifiers(&BearerApiKey),
)]
struct Document;

struct BearerApiKey;

impl Modify for BearerApiKey {
    fn modify(&self, document: &mut OpenApi) {
        let scheme = HttpBuilder::new()
            .scheme(HttpAuthScheme::Bearer)
            .description(Some(
                "`Authorization: Bearer <key>`. A `reader` key reads health data, an `ingest` key only sends records, \
                 and an `owner` key does everything.",
            ))
            .build();
        document
            .components
            .get_or_insert_default()
            .security_schemes
            .insert("key".to_owned(), RefOr::T(SecurityScheme::Http(scheme)));
    }
}

/// The document without its endpoints.
pub fn base() -> OpenApi {
    Document::openapi()
}

/// Adds the errors that every endpoint of `router` can return.
pub fn with_errors<S>(mut router: OpenApiRouter<S>, statuses: &[u16]) -> OpenApiRouter<S>
where
    S: Send + Sync + Clone + 'static,
{
    for operation in operations(router.get_openapi_mut()) {
        for status in statuses {
            operation
                .responses
                .responses
                .entry(status.to_string())
                .or_insert_with(|| Response::default().into());
        }
    }
    router
}

/// Fills in what the handlers leave out: operation IDs in camel case, and the description and body of errors.
pub fn complete(document: &mut OpenApi) {
    for operation in operations(document) {
        operation.operation_id = operation.operation_id.as_deref().map(camel_case);
        for (status, response) in &mut operation.responses.responses {
            let RefOr::T(response) = response else { continue };
            if let Some(description) = describe_error(status) {
                description.clone_into(&mut response.description);
                let body = Content::new(Some(Ref::from_schema_name("ErrorResponse")));
                response.content.insert("application/json".to_owned(), RefOr::T(body));
            }
        }
    }
    if let Some(path) = document.paths.paths.get_mut("/connections/{provider}/callback")
        && let Some(operation) = path.get.as_mut()
    {
        for status in ["200", "400", "404", "409", "500", "502"] {
            if let Some(RefOr::T(response)) = operation.responses.responses.get_mut(status) {
                response.content.insert(
                    "text/html".to_owned(),
                    Content::new(Some(Schema::Object(Object::with_type(Type::String)))).into(),
                );
            }
        }
    }
}

fn describe_error(status: &str) -> Option<&'static str> {
    Some(match status {
        "400" => "The request is invalid",
        "401" => "Missing or invalid API key",
        "403" => "The role of this API key does not allow this",
        "404" => "Resource not found",
        "409" => "Request conflicts with current state",
        "413" => "Request body exceeds the configured size limit",
        "500" => "Unexpected server error",
        "502" => "Upstream provider request failed",
        "503" => "The server is not ready",
        _ => return None,
    })
}

fn operations(document: &mut OpenApi) -> impl Iterator<Item = &mut Operation> {
    document.paths.paths.values_mut().flat_map(|PathItem { get, patch, post, delete, .. }| {
        [get, patch, post, delete].into_iter().filter_map(Option::as_mut)
    })
}

fn camel_case(name: &str) -> String {
    let mut words = name.split('_');
    let mut camel = words.next().unwrap_or_default().to_owned();
    for word in words {
        let (first, rest) = word.split_at(word.len().min(1));
        camel.push_str(&first.to_ascii_uppercase());
        camel.push_str(rest);
    }
    camel
}
