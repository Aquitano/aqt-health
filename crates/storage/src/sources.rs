use aqt_core::provider::ProviderCode;
use aqt_core::time::Timestamp;
use sqlx::PgConnection;

/// The id of a provider account's source instance. The first batch from an account creates it.
pub async fn resolve(
    db: &mut PgConnection,
    provider: &ProviderCode,
    provider_instance_id: &str,
    now: Timestamp,
) -> Result<i32, sqlx::Error> {
    if let Some(id) = find(db, provider, provider_instance_id).await? {
        return Ok(id);
    }
    sqlx::query!(
        "INSERT INTO sources (code, created_at) VALUES ($1, $2) ON CONFLICT DO NOTHING",
        provider.as_str(),
        now
    )
    .execute(&mut *db)
    .await?;
    sqlx::query!(
        "INSERT INTO source_instances (source_id, provider_instance_id, created_at, updated_at)
         SELECT id, $2, $3, $3 FROM sources WHERE code = $1
         ON CONFLICT DO NOTHING",
        provider.as_str(),
        provider_instance_id,
        now
    )
    .execute(&mut *db)
    .await?;
    find(db, provider, provider_instance_id).await?.ok_or(sqlx::Error::RowNotFound)
}

async fn find(
    db: &mut PgConnection,
    provider: &ProviderCode,
    provider_instance_id: &str,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar!(
        "SELECT instance.id FROM source_instances instance JOIN sources ON sources.id = instance.source_id
         WHERE sources.code = $1 AND instance.provider_instance_id = $2",
        provider.as_str(),
        provider_instance_id
    )
    .fetch_optional(db)
    .await
}
