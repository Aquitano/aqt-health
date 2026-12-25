use std::sync::Arc;

use aqt_core::validation::IssueCode;
use aqt_queries::documents::{self, Document, DocumentKind};
use aqt_services::App;
use aqt_services::records::{Push, Pushed, Record, push};
use aqt_storage::log;
use axum::Json;
use axum::extract::State;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use chrono::NaiveDate;
use serde::Deserialize;
use utoipa::IntoParams;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use super::{Items, Length, Page, days, page};
use crate::error::ApiError;
use crate::extract::{Body, Path, Query};
use crate::openapi::RECORDS;

pub fn sent() -> OpenApiRouter<Arc<App>> {
    OpenApiRouter::with_openapi(schemas()).routes(routes!(push_records))
}

pub fn stored() -> OpenApiRouter<Arc<App>> {
    OpenApiRouter::new()
        .routes(routes!(list_document_kinds))
        .routes(routes!(list_documents))
        .routes(routes!(get_document))
        .routes(routes!(get_batch))
}

/// The schemas of the parts of a push that are read one by one.
fn schemas() -> utoipa::openapi::OpenApi {
    #[derive(utoipa::OpenApi)]
    #[openapi(components(schemas(Record, aqt_core::facts::FactJson)))]
    struct Schemas;
    <Schemas as utoipa::OpenApi>::openapi()
}

/// Send records
///
/// Each record replaces what was stored under its key, and one without facts deletes it. Sending the same again
/// changes nothing. An invalid record is reported and does not hold up the others.
#[utoipa::path(
    post, path = "/records", tag = RECORDS, request_body = Push,
    responses((status = 200, body = Pushed), (status = 413)),
)]
async fn push_records(State(app): State<Arc<App>>, Body(json): Body) -> Result<Json<Pushed>, ApiError> {
    Ok(Json(push(&app, json.into()).await?))
}

/// The kinds of documents that are stored
#[utoipa::path(
    get, path = "/documents/kinds", tag = RECORDS, responses((status = 200, body = Items<DocumentKind>)),
)]
async fn list_document_kinds(State(app): State<Arc<App>>) -> Result<Json<Items<DocumentKind>>, ApiError> {
    Ok(Json(Items { items: documents::kinds(&app.pool).await? }))
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct DocumentsQuery {
    /// Such as `workout`, `sleep` or `electrocardiogram`.
    kind: String,
    first: Option<NaiveDate>,
    /// Today when left out.
    last: Option<NaiveDate>,
    /// Decides where days start, such as `Europe/Vienna`. The server has a default.
    timezone: Option<String>,
    #[param(minimum = 1, maximum = 1000, default = 100)]
    limit: Option<i64>,
    offset: Option<i64>,
}

/// Documents as they are stored, newest first
///
/// Those of every source, without joining or choosing. Ten years when `first` is left out.
#[utoipa::path(
    get, path = "/documents", tag = RECORDS, params(DocumentsQuery),
    responses((status = 200, body = Page<Document>)),
)]
async fn list_documents(
    State(app): State<Arc<App>>,
    Query(query): Query<DocumentsQuery>,
) -> Result<Json<Page<Document>>, ApiError> {
    let length = Length { default: 3660, longest: 36_600 };
    let (from, to) = days(&app, (query.first, query.last), query.timezone.as_deref(), length)?.bounds();
    let (limit, offset) = page(query.limit, query.offset, 1000)?;
    let documents = documents::list(&app.pool, &query.kind, from, to, (limit + 1, offset)).await?;
    Ok(Json(Page::new(documents, (limit, offset))))
}

/// One document as it is stored
#[utoipa::path(
    get, path = "/documents/{id}", tag = RECORDS, params(("id" = Uuid, Path)),
    responses((status = 200, body = Document), (status = 404)),
)]
async fn get_document(State(app): State<Arc<App>>, Path(id): Path<Uuid>) -> Result<Json<Document>, ApiError> {
    let document = documents::find(&app.pool, id).await?;
    document.map(Json).ok_or_else(|| ApiError::not_found("There is no such document"))
}

/// What a provider answered or a client sent, as it came
#[utoipa::path(
    get, path = "/batches/{id}", tag = RECORDS, params(("id" = i64, Path)),
    responses((status = 200, body = serde_json::Value), (status = 404)),
)]
async fn get_batch(State(app): State<Arc<App>>, Path(id): Path<i64>) -> Result<Response, ApiError> {
    if id < 1 {
        return Err(ApiError::invalid_field("id", IssueCode::OutOfRange, "must be at least 1"));
    }
    let content = log::content(&app.pool, id).await?;
    let content = content.ok_or_else(|| ApiError::not_found("There is no such batch, or it was replaced"))?;
    Ok(([(header::CONTENT_TYPE, "application/json")], content).into_response())
}
