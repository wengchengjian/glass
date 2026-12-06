//! SeaORM runtime facade: queues, leases, hosts, sessions, and source health.

mod adaptive;
mod cluster;
mod sessions;
mod source_health;
mod tasks;

pub use adaptive::{AdaptiveArmStats, AdaptiveWindowStats};

use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement};

use super::{SeaDbError, connect};

pub(super) fn greatest2(backend: DbBackend, left: &str, right: &str) -> String {
    if backend == DbBackend::Postgres {
        format!("GREATEST({left}, {right})")
    } else {
        format!("max({left}, {right})")
    }
}

/// SeaORM-backed handle to the runtime database.
pub struct SeaRuntime {
    pub(super) db: DatabaseConnection,
    pub(super) url: String,
}

impl SeaRuntime {
    /// Opens the runtime database from a URL or filesystem path.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] when the URL is invalid or the connection fails.
    pub async fn open(raw: &str) -> Result<Self, SeaDbError> {
        Ok(Self {
            db: connect(raw).await?,
            url: super::normalize_database_url(raw)?,
        })
    }

    /// Opens a migrated in-memory runtime (tests and local simulation).
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] when the connection or migration fails.
    pub async fn open_in_memory() -> Result<Self, SeaDbError> {
        let runtime = Self::open("sqlite::memory:").await?;
        runtime.migrate().await?;
        Ok(runtime)
    }

    /// Writes a consistent snapshot of the runtime to `path`.
    ///
    /// SQLite uses `VACUUM INTO`; PostgreSQL requires `pg_dump` on `PATH`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError::Backup`] when the snapshot cannot be produced.
    pub async fn backup_to(&self, path: &std::path::Path) -> Result<(), SeaDbError> {
        super::backup_database(&self.db, &self.url, path).await
    }

    /// Applies the runtime schema migrations.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] when a migration fails.
    pub async fn migrate(&self) -> Result<(), SeaDbError> {
        glass_db_migration::migrate_runtime(&self.db).await?;
        Ok(())
    }

    /// Sets the SQLite busy timeout so read-only CLI diagnostics can wait out
    /// master writes instead of failing with `database is locked`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] when the PRAGMA fails.
    pub async fn set_sqlite_busy_timeout(&self, millis: u64) -> Result<(), SeaDbError> {
        if self.db.get_database_backend() == DbBackend::Sqlite {
            self.db
                .execute_unprepared(&format!("PRAGMA busy_timeout = {millis}"))
                .await?;
        }
        Ok(())
    }

    /// Returns the underlying connection.
    #[must_use]
    pub fn connection(&self) -> &DatabaseConnection {
        &self.db
    }

    /// Returns the SQL dialect of the open connection.
    #[must_use]
    pub fn backend(&self) -> DbBackend {
        self.db.get_database_backend()
    }

    pub(super) async fn exec(
        &self,
        sql: String,
        values: Vec<sea_orm::Value>,
    ) -> Result<u64, SeaDbError> {
        let stmt = Statement::from_sql_and_values(self.backend(), sql, values);
        Ok(self.db.execute_raw(stmt).await?.rows_affected())
    }

    /// Runs lightweight periodic maintenance.
    ///
    /// SQLite vacuum/optimize pragmas are a no-op on PostgreSQL; autovacuum
    /// handles the equivalent work there.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn maintenance_tick(&self, had_deletions: bool) -> Result<(), SeaDbError> {
        if self.backend() == DbBackend::Postgres {
            return Ok(());
        }
        self.db.execute_unprepared("PRAGMA optimize;").await?;
        if had_deletions {
            self.db
                .execute_unprepared("PRAGMA incremental_vacuum(200);")
                .await?;
        }
        Ok(())
    }
}
