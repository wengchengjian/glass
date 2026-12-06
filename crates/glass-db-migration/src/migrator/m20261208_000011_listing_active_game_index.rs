//! Covers the `/api/dedup` per-game aggregate.
//!
//! `dedup_summary` groups active listings by `game_slug`; without this index the
//! planner used `(is_active, last_seen_at, id)` and did a table lookup for every
//! active row. On the 1 GB catalog that cost ~0.5 s per request (1.4 s under
//! crawler writes). The covering index keeps the scan in the index.

use sea_orm_migration::prelude::*;

pub struct Migration;

impl MigrationName for Migration {
    fn name(&self) -> &str {
        r"crates\glass-db-migration\src\migrator\m20261208_000011_listing_active_game_index"
    }
}

/// Covers `SELECT ... FROM listings WHERE is_active=1 GROUP BY game_slug`.
const CREATE_DEDUP_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS idx_listings_active_game ON listings(is_active, game_slug)";

const DROP_DEDUP_INDEX: &str = "DROP INDEX IF EXISTS idx_listings_active_game";

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(CREATE_DEDUP_INDEX)
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(DROP_DEDUP_INDEX)
            .await?;
        Ok(())
    }
}
