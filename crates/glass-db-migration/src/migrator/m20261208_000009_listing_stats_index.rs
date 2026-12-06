//! Adds a covering index for catalog dashboard aggregates.
//!
//! `GROUP BY source` scans and the 7/30-day trend were falling back to the
//! `(source, product_id)` index and doing table lookups for `is_active` /
//! `first_seen_at`; on a 1 GB catalog that cost 3-5 seconds per `/api/stats`
//! and stalled the single SQLite connection for every other API call.

use sea_orm_migration::prelude::*;

pub struct Migration;

impl MigrationName for Migration {
    fn name(&self) -> &str {
        r"crates\glass-db-migration\src\migrator\m20261208_000009_listing_stats_index"
    }
}

/// Covers `catalog_stats`: per-source totals and the first-seen trend.
const CREATE_STATS_INDEX: &str = "CREATE INDEX IF NOT EXISTS \
    idx_listings_stats_source_active_seen \
    ON listings(source, is_active, first_seen_at)";

const DROP_STATS_INDEX: &str = "DROP INDEX IF EXISTS idx_listings_stats_source_active_seen";

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(CREATE_STATS_INDEX)
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(DROP_STATS_INDEX)
            .await?;
        Ok(())
    }
}
