use aqt_core::provider::ProviderCode;
use serde::Serialize;
use utoipa::ToSchema;

/// The provider account a record came from.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, ToSchema, sqlx::Type)]
#[serde(rename_all = "camelCase")]
#[sqlx(type_name = "record")]
#[schema(as = SourceMetadataResponse)]
pub struct Source {
    /// The stored spelling with underscores, such as `google_health`.
    pub provider: String,
    pub provider_instance_id: String,
}

/// Keeps records of one provider, of one provider account, or of all.
#[derive(Debug, Clone, Default)]
pub struct SourceFilter {
    pub provider: Option<ProviderCode>,
    pub provider_instance_id: Option<String>,
}

impl SourceFilter {
    pub(crate) fn provider(&self) -> Option<&str> {
        self.provider.as_ref().map(ProviderCode::as_str)
    }

    pub(crate) fn account(&self) -> Option<&str> {
        self.provider_instance_id.as_deref()
    }
}

/// The source of a total, which has one only when every part came from it.
pub(crate) fn only_source(sources: impl IntoIterator<Item = Source>) -> Option<Source> {
    let mut sources = sources.into_iter();
    sources.next().filter(|_| sources.next().is_none())
}
