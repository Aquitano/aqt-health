use std::time::Duration;

use sqlx::migrate::{MigrateError, Migrator};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection, PgPool, PgTransaction};

/// Every migration, embedded in the binary.
pub static MIGRATOR: Migrator = sqlx::migrate!();

/// A connection that was idle for less than this is handed out without a ping.
const TRUSTED_IDLE: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
pub struct DatabaseSettings {
    pub connection: PgConnectOptions,
    pub max_connections: u32,
    /// Ends a session that a dead client left inside a transaction, which would otherwise keep its locks.
    pub idle_in_transaction_timeout: Duration,
}

pub async fn connect(settings: &DatabaseSettings) -> Result<PgPool, sqlx::Error> {
    let timeout = settings.idle_in_transaction_timeout.as_millis().to_string();
    let options = settings.connection.clone().application_name("aqt-health").options([
        ("idle_in_transaction_session_timeout", timeout.as_str()),
        // Compiling a plan takes longer than any of these queries needs to run.
        ("jit", "off"),
        // One statement reads the latest sample and the whole history. A plan made for both reads too much.
        ("plan_cache_mode", "force_custom_plan"),
    ]);
    PgPoolOptions::new()
        .max_connections(settings.max_connections)
        .test_before_acquire(false)
        .before_acquire(|connection, metadata| {
            Box::pin(async move {
                if metadata.idle_for > TRUSTED_IDLE {
                    connection.ping().await?;
                }
                Ok(true)
            })
        })
        .connect_with(options)
        .await
}

/// Starts a transaction that changes facts. One runs at a time, so each sees everything the others wrote.
pub async fn begin_write(pool: &PgPool) -> Result<PgTransaction<'static>, sqlx::Error> {
    const FACTS_LOCK: i64 = 384_730;
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)").bind(FACTS_LOCK).execute(&mut *tx).await?;
    Ok(tx)
}

#[derive(Debug, thiserror::Error)]
pub enum MigrationError {
    #[error("this database belongs to an older version of aqt-health, use a new one")]
    OlderVersion,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Migrate(#[from] MigrateError),
}

/// Brings the schema up to date.
pub async fn migrate(pool: &PgPool) -> Result<(), MigrationError> {
    let is_older: bool =
        sqlx::query_scalar("SELECT to_regclass('ingestion_batches') IS NOT NULL").fetch_one(pool).await?;
    if is_older {
        return Err(MigrationError::OlderVersion);
    }
    MIGRATOR.run(pool).await?;
    Ok(())
}
