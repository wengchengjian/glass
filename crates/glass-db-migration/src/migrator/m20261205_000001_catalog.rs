//! Tombstone for the original catalog baseline.
//!
//! The final catalog schema is owned by `m20261205_000006_catalog_v2`. This
//! struct must stay in the migrator list so existing `seaql_migrations` rows
//! still resolve; `up`/`down` intentionally do nothing.

use sea_orm_migration::prelude::*;

pub struct Migration;

impl MigrationName for Migration {
    fn name(&self) -> &str {
        // Fixed name: production records the build-time `file!()` path, whose
        // `file_stem()` result depends on the runtime OS's path separator.
        r"crates\glass-db-migration\src\migrator\m20261205_000001_catalog"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
        Ok(())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
        Ok(())
    }
}
