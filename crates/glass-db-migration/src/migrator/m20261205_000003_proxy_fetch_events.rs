//! Adds the `proxy_fetch_events` table for restart-durable proxy burn telemetry.

use sea_orm::{ConnectionTrait, Schema, SchemaBuilder};
use sea_orm_migration::prelude::*;

use crate::entity::runtime::proxy_fetch_events;

pub struct Migration;

impl MigrationName for Migration {
    fn name(&self) -> &str {
        r"crates\glass-db-migration\src\migrator\m20261205_000003_proxy_fetch_events"
    }
}

/// Portable secondary indexes; primary keys come from the entity.
const INDEXES: &[&str] = &[
    "CREATE INDEX IF NOT EXISTS idx_proxy_fetch_events_created ON proxy_fetch_events(created_at)",
    "CREATE INDEX IF NOT EXISTS idx_proxy_fetch_events_kind ON proxy_fetch_events(kind, created_at)",
];

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        let backend = db.get_database_backend();
        SchemaBuilder::new(Schema::new(backend))
            .register(proxy_fetch_events::Entity)
            .apply(db)
            .await?;
        for sql in INDEXES {
            db.execute_unprepared(sql).await?;
        }
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared("DROP TABLE IF EXISTS proxy_fetch_events")
            .await?;
        Ok(())
    }
}
