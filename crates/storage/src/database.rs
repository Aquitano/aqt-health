use std::time::Duration;

use sqlx::migrate::{MigrateError, Migrator};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection, PgPool, PgTransaction};
use tracing::info;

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

/// Starts a transaction whose commit does not wait for the disk. After a crash the last few of them can be
/// missing, so they may only hold work that is still queued or that can be started again.
pub async fn begin_repeatable(pool: &PgPool) -> Result<PgTransaction<'static>, sqlx::Error> {
    pool.begin_with("BEGIN; SET LOCAL synchronous_commit = off").await
}

#[derive(Debug, thiserror::Error)]
pub enum MigrationError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Migrate(#[from] MigrateError),
}

/// Brings the schema up to date.
pub async fn migrate(pool: &PgPool) -> Result<(), MigrationError> {
    adopt_flyway_history(pool).await?;
    MIGRATOR.run(pool).await?;
    Ok(())
}

/// Databases created by the Kotlin backend recorded the same migrations in Flyway's table. Their
/// versions are marked as applied here once, all or none. Flyway's table stays as it is.
async fn adopt_flyway_history(pool: &PgPool) -> Result<(), MigrationError> {
    const ADOPTION_LOCK: i32 = 384_732;
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1, 0)").bind(ADOPTION_LOCK).execute(&mut *tx).await?;
    let pending: bool = sqlx::query_scalar(
        "SELECT to_regclass('flyway_schema_history') IS NOT NULL AND to_regclass('_sqlx_migrations') IS NULL",
    )
    .fetch_one(&mut *tx)
    .await?;
    if !pending {
        return Ok(());
    }
    let applied: Option<i64> =
        sqlx::query_scalar("SELECT max(version::bigint) FROM flyway_schema_history WHERE success")
            .fetch_one(&mut *tx)
            .await?;
    if let Some(version) = applied {
        MIGRATOR.skip(&mut *tx, Some(version)).await?;
        tx.commit().await?;
        info!(version, "flyway_history_adopted");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[sqlx::test(migrations = false)]
    async fn takes_over_a_database_that_flyway_migrated(pool: PgPool) -> Result<(), MigrationError> {
        MIGRATOR.run_to(56, &pool).await?;
        sqlx::raw_sql(
            "DROP TABLE _sqlx_migrations;
             CREATE TABLE flyway_schema_history (version varchar(50), success boolean);
             INSERT INTO flyway_schema_history SELECT version, true FROM generate_series(1, 56) version",
        )
        .execute(&pool)
        .await?;

        migrate(&pool).await?;
        migrate(&pool).await?;
        let applied: i64 = sqlx::query_scalar("SELECT count(*) FROM _sqlx_migrations WHERE success")
            .fetch_one(&pool)
            .await?;
        assert_eq!(applied as usize, MIGRATOR.iter().count());
        Ok(())
    }
}
