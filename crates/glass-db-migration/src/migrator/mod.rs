//! Migrators for the two logical databases.

pub mod m20261205_000001_catalog;
pub mod m20261205_000002_runtime;
pub mod m20261205_000003_proxy_fetch_events;
pub mod m20261205_000004_account_detail_raw;
pub mod m20261205_000005_account_identities;
pub mod m20261205_000006_catalog_v2;
pub mod m20261206_000007_proxy_budget;
pub mod m20261207_000008_adaptive_crawl;
pub mod m20261208_000009_listing_stats_index;
pub mod m20261208_000011_listing_active_game_index;

use sea_orm_migration::prelude::*;

/// Schema migrator for `catalog.db` (or its PostgreSQL equivalent).
pub struct CatalogMigrator;

impl MigratorTrait for CatalogMigrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![
            Box::new(m20261205_000001_catalog::Migration),
            Box::new(m20261205_000004_account_detail_raw::Migration),
            Box::new(m20261205_000005_account_identities::Migration),
            Box::new(m20261205_000006_catalog_v2::Migration),
            Box::new(m20261207_000008_adaptive_crawl::Migration),
            Box::new(m20261208_000009_listing_stats_index::Migration),
            Box::new(m20261208_000011_listing_active_game_index::Migration),
        ]
    }
}

/// Schema migrator for `runtime.db` (or its PostgreSQL equivalent).
pub struct RuntimeMigrator;

impl MigratorTrait for RuntimeMigrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![
            Box::new(m20261205_000002_runtime::Migration),
            Box::new(m20261205_000003_proxy_fetch_events::Migration),
            Box::new(m20261206_000007_proxy_budget::Migration),
            Box::new(m20261207_000008_adaptive_crawl::Migration),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_names_match_recorded_production_paths() {
        let catalog_migrations = CatalogMigrator::migrations();
        let catalog: Vec<&str> = catalog_migrations
            .iter()
            .map(|migration| migration.name())
            .collect();
        assert_eq!(
            catalog,
            vec![
                r"crates\glass-db-migration\src\migrator\m20261205_000001_catalog",
                r"crates\glass-db-migration\src\migrator\m20261205_000004_account_detail_raw",
                r"crates\glass-db-migration\src\migrator\m20261205_000005_account_identities",
                r"crates\glass-db-migration\src\migrator\m20261205_000006_catalog_v2",
                r"crates\glass-db-migration\src\migrator\m20261207_000008_adaptive_crawl",
                r"crates\glass-db-migration\src\migrator\m20261208_000009_listing_stats_index",
                r"crates\glass-db-migration\src\migrator\m20261208_000011_listing_active_game_index",
            ]
        );
        let runtime_migrations = RuntimeMigrator::migrations();
        let runtime: Vec<&str> = runtime_migrations
            .iter()
            .map(|migration| migration.name())
            .collect();
        assert_eq!(
            runtime,
            vec![
                r"crates\glass-db-migration\src\migrator\m20261205_000002_runtime",
                r"crates\glass-db-migration\src\migrator\m20261205_000003_proxy_fetch_events",
                r"crates\glass-db-migration\src\migrator\m20261206_000007_proxy_budget",
                r"crates\glass-db-migration\src\migrator\m20261207_000008_adaptive_crawl",
            ]
        );
    }
}
