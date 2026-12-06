//! Shared SeaORM entities and schema migrations for `catalog.db` and `runtime.db`.
//!
//! `CatalogMigrator` and `RuntimeMigrator` are the single source of truth for
//! the table/index shape on both SQLite and PostgreSQL. The FTS5 objects are
//! SQLite-only and live in the catalog migration.

pub mod entity;
pub mod migrator;

pub use migrator::{CatalogMigrator, RuntimeMigrator};

use sea_orm::{DatabaseConnection, DbErr};
use sea_orm_migration::MigratorTrait;

/// Applies every pending `catalog` migration.
///
/// # Errors
///
/// Returns [`DbErr`] when a migration fails.
pub async fn migrate_catalog(db: &DatabaseConnection) -> Result<(), DbErr> {
    CatalogMigrator::up(db, None).await
}

/// Applies every pending `runtime` migration.
///
/// # Errors
///
/// Returns [`DbErr`] when a migration fails.
pub async fn migrate_runtime(db: &DatabaseConnection) -> Result<(), DbErr> {
    RuntimeMigrator::up(db, None).await
}
