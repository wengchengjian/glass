//! Adds adaptive-pacing state, per-lease attribution, and A/B page counts.
//!
//! The same migration runs against both logical databases: every table is
//! guarded by `has_table`, so the catalog migration only touches
//! `crawl_sources` and the runtime migration only touches `crawl_events` /
//! `proxy_fetch_events`.

use sea_orm::{ConnectionTrait, DbErr};
use sea_orm_migration::prelude::*;

pub struct Migration;

impl MigrationName for Migration {
    fn name(&self) -> &str {
        r"crates\glass-db-migration\src\migrator\m20261207_000008_adaptive_crawl"
    }
}

/// Runtime `crawl_events` attribution and page counts.
const CRAWL_EVENT_COLUMNS: &[(&str, &str)] = &[
    ("lease_id", "lease_id TEXT"),
    ("egress", "egress TEXT"),
    ("experiment_arm", "experiment_arm TEXT"),
    ("ceiling_interval_ms", "ceiling_interval_ms INTEGER"),
    ("raw_pages", "raw_pages INTEGER NOT NULL DEFAULT 0"),
    ("valid_pages", "valid_pages INTEGER NOT NULL DEFAULT 0"),
];

/// Broker lease events gain the A/B arm that consumed the IP.
const PROXY_EVENT_COLUMNS: &[(&str, &str)] = &[("arm", "arm TEXT")];

/// Catalog per-source adaptive policy and learned ceiling.
const CRAWL_SOURCE_COLUMNS: &[(&str, &str)] = &[
    (
        "adaptive_mode",
        "adaptive_mode TEXT NOT NULL DEFAULT 'observe'",
    ),
    (
        "adaptive_target_block_rate",
        "adaptive_target_block_rate REAL NOT NULL DEFAULT 0.01",
    ),
    (
        "adaptive_ceiling_interval_ms",
        "adaptive_ceiling_interval_ms INTEGER",
    ),
];

async fn add_column_if_missing(
    manager: &SchemaManager<'_>,
    table: &str,
    column: &str,
    definition: &str,
) -> Result<(), DbErr> {
    if manager.has_table(table).await? && !manager.has_column(table, column).await? {
        let sql = format!("ALTER TABLE {table} ADD COLUMN {definition}");
        manager.get_connection().execute_unprepared(&sql).await?;
    }
    Ok(())
}

async fn drop_column_if_exists(
    manager: &SchemaManager<'_>,
    table: &str,
    column: &str,
) -> Result<(), DbErr> {
    if manager.has_table(table).await? && manager.has_column(table, column).await? {
        let sql = format!("ALTER TABLE {table} DROP COLUMN {column}");
        manager.get_connection().execute_unprepared(&sql).await?;
    }
    Ok(())
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    fn use_transaction(&self) -> Option<bool> {
        Some(true)
    }

    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for (column, definition) in CRAWL_EVENT_COLUMNS {
            add_column_if_missing(manager, "crawl_events", column, definition).await?;
        }
        for (column, definition) in PROXY_EVENT_COLUMNS {
            add_column_if_missing(manager, "proxy_fetch_events", column, definition).await?;
        }
        for (column, definition) in CRAWL_SOURCE_COLUMNS {
            add_column_if_missing(manager, "crawl_sources", column, definition).await?;
        }
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for (column, _) in CRAWL_SOURCE_COLUMNS {
            drop_column_if_exists(manager, "crawl_sources", column).await?;
        }
        for (column, _) in PROXY_EVENT_COLUMNS {
            drop_column_if_exists(manager, "proxy_fetch_events", column).await?;
        }
        for (column, _) in CRAWL_EVENT_COLUMNS {
            drop_column_if_exists(manager, "crawl_events", column).await?;
        }
        Ok(())
    }
}
