use utoipa::openapi::path::{Operation, PathItem};
use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};
use utoipa::openapi::{Content, OpenApi, Ref, RefOr, Response};
use utoipa::{Modify, OpenApi as _};
use utoipa_axum::router::OpenApiRouter;

use crate::error::ErrorResponse;

/// Groups of endpoints in the document.
pub const ADMIN: &str = "Admin";
pub const INGESTION: &str = "Ingestion";
pub const PROVIDERS: &str = "Providers";
pub const READ: &str = "Read";

#[derive(utoipa::OpenApi)]
#[openapi(
    info(
        title = "aqt-health",
        version = "0.0.1",
        description = "Personal health data hub API for normalized ingestion, provider OAuth and sync workflows, \
                       metric reads, and local administration.",
    ),
    servers(
        (url = "/", description = "Same-origin deployment"),
        (url = "http://localhost:8080", description = "Local development"),
    ),
    tags(
        (name = ADMIN, description = "Health checks and ingestion administration."),
        (name = INGESTION, description = "Normalized health batch ingestion for trusted clients and provider adapters."),
        (name = PROVIDERS, description = "Provider discovery, OAuth connection, status, and synchronization workflows."),
        (name = READ, description = "Metric catalog and read endpoints for health data queries."),
    ),
    components(schemas(ErrorResponse)),
    security(("bearerApiKey" = [])),
    modifiers(&BearerApiKey),
)]
struct Document;

struct BearerApiKey;

impl Modify for BearerApiKey {
    fn modify(&self, document: &mut OpenApi) {
        let scheme = HttpBuilder::new()
            .scheme(HttpAuthScheme::Bearer)
            .description(Some(
                "Use `Authorization: Bearer <api-key>` with an API key registered in aqt-health.",
            ))
            .build();
        document
            .components
            .get_or_insert_default()
            .security_schemes
            .insert("bearerApiKey".to_owned(), RefOr::T(SecurityScheme::Http(scheme)));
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
}

fn describe_error(status: &str) -> Option<&'static str> {
    Some(match status {
        "400" => "Request validation failed",
        "401" => "Missing or invalid API key",
        "403" => "This operation requires an owner key",
        "404" => "Resource not found",
        "409" => "Request conflicts with current state",
        "413" => "Request body exceeds the configured size limit",
        "500" => "Unexpected server error",
        "502" => "Upstream provider request failed",
        _ => return None,
    })
}

fn operations(document: &mut OpenApi) -> impl Iterator<Item = &mut Operation> {
    document.paths.paths.values_mut().flat_map(|PathItem { get, put, post, delete, .. }| {
        [get, put, post, delete].into_iter().filter_map(Option::as_mut)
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
