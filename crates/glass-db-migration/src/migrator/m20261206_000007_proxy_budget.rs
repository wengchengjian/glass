//! Adds per-event proxy attribution to `proxy_fetch_events` and the long-lived
//! `proxy_usage_minute` aggregate table.

use sea_orm::{ConnectionTrait, DbErr};
use sea_orm_migration::prelude::*;

pub struct Migration;

impl MigrationName for Migration {
    fn name(&self) -> &str {
        r"crates\glass-db-migration\src\migrator\m20261206_000007_proxy_budget"
    }
}

/// Nullable attribution columns. Existing rows (host deltas) keep NULL.
const COLUMNS: &[(&str, &str)] = &[
    ("source", "source TEXT"),
    ("lane", "lane TEXT"),
    ("task_type", "task_type TEXT"),
    ("game_id", "game_id TEXT"),
    ("worker_id", "worker_id TEXT"),
    ("egress", "egress TEXT"),
    ("lease_id", "lease_id TEXT"),
    ("task_id", "task_id INTEGER"),
    ("ttl_secs", "ttl_secs INTEGER"),
];

const CREATE_USAGE_MINUTE: &str = "CREATE TABLE IF NOT EXISTS proxy_usage_minute (
    bucket_at TEXT NOT NULL,
    source TEXT NOT NULL,
    lane TEXT NOT NULL,
    task_type TEXT NOT NULL,
    game_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    origin TEXT NOT NULL,
    count INTEGER NOT NULL,
    PRIMARY KEY (bucket_at, source, lane, task_type, game_id, kind, origin)
)";

async fn exec(db: &impl ConnectionTrait, sql: &str) -> Result<(), DbErr> {
    db.execute_unprepared(sql).await?;
    Ok(())
}

async fn add_column_if_missing(
    manager: &SchemaManager<'_>,
    table: &str,
    column: &str,
    definition: &str,
) -> Result<(), DbErr> {
    if manager.has_table(table).await? && !manager.has_column(table, column).await? {
        exec(
            manager.get_connection(),
            &format!("ALTER TABLE {table} ADD COLUMN {definition}"),
        )
        .await?;
    }
    Ok(())
}

async fn drop_column_if_exists(
    manager: &SchemaManager<'_>,
    table: &str,
    column: &str,
) -> Result<(), DbErr> {
    if manager.has_table(table).await? && manager.has_column(table, column).await? {
        exec(
            manager.get_connection(),
            &format!("ALTER TABLE {table} DROP COLUMN {column}"),
        )
        .await?;
    }
    Ok(())
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    fn use_transaction(&self) -> Option<bool> {
        Some(true)
    }

    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for (column, definition) in COLUMNS {
            add_column_if_missing(manager, "proxy_fetch_events", column, definition).await?;
        }
        exec(manager.get_connection(), CREATE_USAGE_MINUTE).await?;
        exec(
            manager.get_connection(),
            "CREATE INDEX IF NOT EXISTS idx_proxy_usage_minute_bucket ON proxy_usage_minute(bucket_at)",
        )
        .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        exec(
            manager.get_connection(),
            "DROP TABLE IF EXISTS proxy_usage_minute",
        )
        .await?;
        for (column, _) in COLUMNS {
            drop_column_if_exists(manager, "proxy_fetch_events", column).await?;
        }
        Ok(())
    }
}
