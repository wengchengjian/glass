//! Final `catalog.db` schema: listings / listing_details / listing_raw /
//! listing_teams. Account identity is derived from the fingerprint at query
//! time, so there is no identity table.
//!
//! Fresh databases get the final schema directly. Existing v1/v2.1 databases
//! are upgraded in place with metadata-only renames; the three older catalog
//! migrations are tombstones kept for `seaql_migrations` compatibility.

use sea_orm::{ConnectionTrait, DbBackend, Schema, SchemaBuilder, Statement};
use sea_orm_migration::prelude::*;

use crate::entity::catalog::{
    backfill_jobs, backfill_seen, crawl_sources, crawl_targets, credentials, feature_configs,
    host_tokens, invite_codes, invite_redemptions, listing_details, listing_raw, listing_teams,
    listings, price_snapshots, settings, tenant_canaries, user_devices, user_favorites,
    user_recovery_codes, users, valuer_weights,
};

pub struct Migration;

impl MigrationName for Migration {
    fn name(&self) -> &str {
        r"crates\glass-db-migration\src\migrator\m20261205_000006_catalog_v2"
    }
}

/// Final secondary indexes and composite unique constraints.
const INDEXES: &[&str] = &[
    "CREATE INDEX IF NOT EXISTS idx_listings_source_game ON listings(source, source_game_id)",
    "CREATE INDEX IF NOT EXISTS idx_listings_game_active_seen ON listings(source_game_id, is_active, first_seen_at)",
    "CREATE INDEX IF NOT EXISTS idx_listings_price ON listings(price)",
    "CREATE INDEX IF NOT EXISTS idx_listings_last_seen ON listings(last_seen_at)",
    "CREATE INDEX IF NOT EXISTS idx_listings_active_check ON listings(is_active, last_checked_at)",
    "CREATE INDEX IF NOT EXISTS idx_listings_active_price ON listings(is_active, price)",
    "CREATE INDEX IF NOT EXISTS idx_listings_active_source_game_price ON listings(is_active, source, source_game_id, price)",
    "CREATE INDEX IF NOT EXISTS idx_listings_last_seen_source ON listings(last_seen_at, source)",
    "CREATE INDEX IF NOT EXISTS idx_listings_active_first_seen_sg ON listings(is_active, first_seen_at, source, source_game_id)",
    "CREATE INDEX IF NOT EXISTS idx_listings_active_check_seen ON listings(is_active, last_checked_at, first_seen_at DESC, id ASC)",
    "CREATE INDEX IF NOT EXISTS idx_listings_active_last_seen_id ON listings(is_active, last_seen_at DESC, id DESC)",
    "CREATE INDEX IF NOT EXISTS idx_listings_slug_active_seen ON listings(game_slug, is_active, first_seen_at)",
    "CREATE INDEX IF NOT EXISTS idx_listings_slug_active_last_seen ON listings(game_slug, is_active, last_seen_at DESC, id DESC)",
    "CREATE UNIQUE INDEX IF NOT EXISTS uq_listings_source_product ON listings(source, product_id)",
    "CREATE INDEX IF NOT EXISTS idx_listing_details_value_ratio ON listing_details(value_ratio)",
    "CREATE INDEX IF NOT EXISTS idx_listing_details_value ON listing_details(value)",
    "CREATE INDEX IF NOT EXISTS idx_listing_details_fingerprint \
     ON listing_details(fingerprint_version, fingerprint, listing_id) \
     WHERE fingerprint IS NOT NULL",
    "CREATE INDEX IF NOT EXISTS idx_price_snapshots_sp ON price_snapshots(source, product_id, observed_at)",
    "CREATE INDEX IF NOT EXISTS idx_user_devices_user ON user_devices(user_id)",
    "CREATE UNIQUE INDEX IF NOT EXISTS uq_user_devices_user_device ON user_devices(user_id, device_id_hash)",
    "CREATE INDEX IF NOT EXISTS idx_user_recovery_user ON user_recovery_codes(user_id)",
    "CREATE UNIQUE INDEX IF NOT EXISTS uq_user_recovery_user_code ON user_recovery_codes(user_id, code_hash)",
    "CREATE INDEX IF NOT EXISTS idx_tenant_canaries_tenant ON tenant_canaries(tenant_id, day)",
    "CREATE UNIQUE INDEX IF NOT EXISTS uq_tenant_canaries_tenant_day_fp ON tenant_canaries(tenant_id, day, fingerprint)",
    "CREATE INDEX IF NOT EXISTS idx_host_tokens_host ON host_tokens(host_id)",
    "CREATE UNIQUE INDEX IF NOT EXISTS uq_host_tokens_hash ON host_tokens(token_hash)",
    "CREATE INDEX IF NOT EXISTS idx_invite_redemptions_code ON invite_redemptions(code)",
    "CREATE INDEX IF NOT EXISTS idx_user_favorites_listing ON user_favorites(listing_id)",
    "CREATE INDEX IF NOT EXISTS idx_listing_teams_team ON listing_teams(team_id)",
];

/// Index names from the v1/v2 schema; dropped before the final indexes are
/// created so renamed tables/columns do not leave stale definitions behind.
const OLD_INDEXES: &[&str] = &[
    "idx_source_game",
    "idx_game_active_seen",
    "idx_price",
    "idx_created",
    "idx_active_check",
    "idx_active_price",
    "idx_active_source_game_price",
    "idx_created_source",
    "idx_active_first_seen_sg",
    "idx_active_check_seen",
    "idx_active_created_id",
    "idx_accounts_slug_active_seen",
    "idx_accounts_slug_active_created",
    "uq_accounts_source_product",
    "idx_details_game",
    "idx_details_value_ratio",
    "idx_details_value",
    "idx_details_source_game_account",
    "idx_details_identity",
    "idx_price_snapshots_sp",
    "idx_user_devices_user",
    "uq_user_devices_user_device",
    "idx_user_recovery_user",
    "uq_user_recovery_user_code",
    "idx_tenant_canaries_tenant",
    "uq_tenant_canaries_tenant_day_fp",
    "idx_host_tokens_host",
    "uq_host_tokens_hash",
    "idx_invite_redemptions_code",
    "idx_user_favorites_account",
    "idx_account_teams_team",
];

/// SQLite-only FTS5 objects. The virtual table mirrors `listings.title`.
const SQLITE_FTS: &[&str] = &[
    "CREATE VIRTUAL TABLE IF NOT EXISTS listings_fts USING fts5(
        title, content='listings', content_rowid='id'
    )",
    "CREATE TRIGGER IF NOT EXISTS listings_ai AFTER INSERT ON listings BEGIN
        INSERT INTO listings_fts(rowid, title) VALUES (new.id, new.title);
    END",
    "CREATE TRIGGER IF NOT EXISTS listings_ad AFTER DELETE ON listings BEGIN
        INSERT INTO listings_fts(listings_fts, rowid, title) VALUES('delete', old.id, old.title);
    END",
    "CREATE TRIGGER IF NOT EXISTS listings_au AFTER UPDATE ON listings
     WHEN old.title IS NOT new.title BEGIN
        INSERT INTO listings_fts(listings_fts, rowid, title) VALUES('delete', old.id, old.title);
        INSERT INTO listings_fts(rowid, title) VALUES (new.id, new.title);
    END",
];

async fn exec(db: &impl ConnectionTrait, sql: &str) -> Result<(), DbErr> {
    db.execute_unprepared(sql).await?;
    Ok(())
}

async fn rename_table(manager: &SchemaManager<'_>, from: &str, to: &str) -> Result<(), DbErr> {
    if manager.has_table(from).await? && !manager.has_table(to).await? {
        exec(
            manager.get_connection(),
            &format!("ALTER TABLE {from} RENAME TO {to}"),
        )
        .await?;
    }
    Ok(())
}

async fn rename_column(
    manager: &SchemaManager<'_>,
    table: &str,
    from: &str,
    to: &str,
) -> Result<(), DbErr> {
    if manager.has_column(table, from).await? && !manager.has_column(table, to).await? {
        exec(
            manager.get_connection(),
            &format!("ALTER TABLE {table} RENAME COLUMN {from} TO {to}"),
        )
        .await?;
    }
    Ok(())
}

async fn drop_column(manager: &SchemaManager<'_>, table: &str, column: &str) -> Result<(), DbErr> {
    if manager.has_column(table, column).await? {
        exec(
            manager.get_connection(),
            &format!("ALTER TABLE {table} DROP COLUMN {column}"),
        )
        .await?;
    }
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

fn drop_old_fts() -> Vec<String> {
    vec![
        "DROP TRIGGER IF EXISTS accounts_ai".to_owned(),
        "DROP TRIGGER IF EXISTS accounts_ad".to_owned(),
        "DROP TRIGGER IF EXISTS accounts_au".to_owned(),
        "DROP TABLE IF EXISTS accounts_fts".to_owned(),
        "DROP TRIGGER IF EXISTS listings_ai".to_owned(),
        "DROP TRIGGER IF EXISTS listings_ad".to_owned(),
        "DROP TRIGGER IF EXISTS listings_au".to_owned(),
        "DROP TABLE IF EXISTS listings_fts".to_owned(),
    ]
}

async fn create_final_schema(db: &impl ConnectionTrait) -> Result<(), DbErr> {
    let backend = db.get_database_backend();
    let builder = SchemaBuilder::new(Schema::new(backend))
        .register(listings::Entity)
        .register(listing_details::Entity)
        .register(listing_raw::Entity)
        .register(listing_teams::Entity)
        .register(backfill_jobs::Entity)
        .register(backfill_seen::Entity)
        .register(crawl_sources::Entity)
        .register(crawl_targets::Entity)
        .register(credentials::Entity)
        .register(feature_configs::Entity)
        .register(host_tokens::Entity)
        .register(invite_codes::Entity)
        .register(invite_redemptions::Entity)
        .register(price_snapshots::Entity)
        .register(settings::Entity)
        .register(tenant_canaries::Entity)
        .register(user_devices::Entity)
        .register(user_favorites::Entity)
        .register(user_recovery_codes::Entity)
        .register(users::Entity)
        .register(valuer_weights::Entity);
    builder.apply(db).await?;
    Ok(())
}

async fn upgrade_v1(manager: &SchemaManager<'_>) -> Result<(), DbErr> {
    let db = manager.get_connection();
    if db.get_database_backend() == DbBackend::Sqlite {
        for sql in drop_old_fts() {
            exec(db, &sql).await?;
        }
    }

    // Rename parents before children so SQLite can rewrite the FK targets.
    rename_table(manager, "accounts", "listings").await?;
    rename_table(manager, "account_details", "listing_details").await?;
    rename_table(manager, "account_detail_raw", "listing_raw").await?;
    rename_table(manager, "account_teams", "listing_teams").await?;

    for (table, from, to) in [
        ("listings", "game_id", "source_game_id"),
        ("listings", "created_at", "last_seen_at"),
        ("listings", "last_detail_check", "last_checked_at"),
        ("listings", "raw_data", "list_raw"),
        ("listings", "tags", "title_tags"),
        ("user_favorites", "account_id", "listing_id"),
    ] {
        rename_column(manager, table, from, to).await?;
    }

    if manager.has_table("listing_details").await? {
        for (from, to) in [
            ("account_id", "listing_id"),
            ("detail_captured_at", "captured_at"),
            ("tags", "detail_tags"),
        ] {
            rename_column(manager, "listing_details", from, to).await?;
        }
        for (column, definition) in [
            ("fingerprint", "fingerprint TEXT"),
            ("fingerprint_version", "fingerprint_version INTEGER"),
            ("fingerprint_confidence", "fingerprint_confidence INTEGER"),
            ("captured_at", "captured_at TEXT"),
        ] {
            add_column_if_missing(manager, "listing_details", column, definition).await?;
        }
    }
    if manager.has_table("listing_raw").await? {
        rename_column(manager, "listing_raw", "account_id", "listing_id").await?;
    }
    if manager.has_table("listing_teams").await? {
        rename_column(manager, "listing_teams", "account_id", "listing_id").await?;
    }
    add_column_if_missing(
        manager,
        "listings",
        "is_low_value",
        "is_low_value INTEGER NOT NULL DEFAULT 0",
    )
    .await?;

    // Columns and indexes that only existed on the derived identity model.
    for sql in [
        "DROP INDEX IF EXISTS idx_details_identity",
        "DROP INDEX IF EXISTS idx_details_game",
        "DROP INDEX IF EXISTS idx_details_source_game_account",
    ] {
        exec(db, sql).await?;
    }
    drop_column(manager, "listing_details", "identity_id").await?;
    drop_column(manager, "listing_details", "source").await?;
    drop_column(manager, "listing_details", "game_id").await?;
    drop_column(manager, "listing_raw", "source").await?;

    for sql in [
        "DROP TABLE IF EXISTS account_identities",
        "DROP TABLE IF EXISTS account_feature_snapshots",
    ] {
        exec(db, sql).await?;
    }

    // Old databases (pre-000004/000005) may miss these tables entirely.
    let backend = db.get_database_backend();
    if !manager.has_table("listing_details").await? {
        SchemaBuilder::new(Schema::new(backend))
            .register(listing_details::Entity)
            .apply(db)
            .await?;
    }
    if !manager.has_table("listing_raw").await? {
        SchemaBuilder::new(Schema::new(backend))
            .register(listing_raw::Entity)
            .apply(db)
            .await?;
    }
    if !manager.has_table("listing_teams").await? {
        SchemaBuilder::new(Schema::new(backend))
            .register(listing_teams::Entity)
            .apply(db)
            .await?;
    }
    Ok(())
}

async fn create_indexes_and_fts(db: &impl ConnectionTrait) -> Result<(), DbErr> {
    for index in OLD_INDEXES {
        exec(db, &format!("DROP INDEX IF EXISTS {index}")).await?;
    }
    for sql in INDEXES {
        exec(db, sql).await?;
    }
    if db.get_database_backend() == DbBackend::Sqlite {
        for sql in SQLITE_FTS {
            exec(db, sql).await?;
        }
        exec(
            db,
            "INSERT INTO listings_fts(listings_fts) VALUES('rebuild')",
        )
        .await?;
    }
    Ok(())
}

async fn check_foreign_keys(db: &impl ConnectionTrait) -> Result<(), DbErr> {
    if db.get_database_backend() != DbBackend::Sqlite {
        return Ok(());
    }
    let rows = db
        .query_all_raw(Statement::from_string(
            DbBackend::Sqlite,
            "PRAGMA foreign_key_check".to_owned(),
        ))
        .await?;
    if !rows.is_empty() {
        return Err(DbErr::Migration(format!(
            "catalog v2: {} foreign key violation(s)",
            rows.len()
        )));
    }
    Ok(())
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    fn use_transaction(&self) -> Option<bool> {
        Some(true)
    }

    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        let has_listings = manager.has_table("listings").await?;
        let has_accounts = manager.has_table("accounts").await?;
        if has_listings && has_accounts {
            return Err(DbErr::Migration(
                "catalog v2: both `accounts` and `listings` exist".to_owned(),
            ));
        }
        if has_listings || has_accounts {
            upgrade_v1(manager).await?;
        } else {
            create_final_schema(db).await?;
        }
        create_indexes_and_fts(db).await?;
        check_foreign_keys(db).await?;
        Ok(())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
        Err(DbErr::Migration(
            "catalog v2 is irreversible; restore the pre-migration backup".to_owned(),
        ))
    }
}
