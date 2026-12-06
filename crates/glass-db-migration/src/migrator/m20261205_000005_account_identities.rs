//! Tombstone for the account identity migration.
//!
//! Account identity is now derived from `listing_details.fingerprint`; the
//! final schema is created/upgraded by `m20261205_000006_catalog_v2`.

use sea_orm_migration::prelude::*;

pub struct Migration;

impl MigrationName for Migration {
    fn name(&self) -> &str {
        r"crates\glass-db-migration\src\migrator\m20261205_000005_account_identities"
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
