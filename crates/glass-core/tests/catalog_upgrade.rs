#![cfg(feature = "db-sea")]

//! In-place v2 → v3 catalog upgrade: rename listings/details/raw/teams,
//! drop the identity table, rebuild FTS, preserve data and foreign keys.

use std::time::{SystemTime, UNIX_EPOCH};

use glass_core::db_sea::{SeaCatalog, connect};
use sea_orm::{ConnectionTrait, DbBackend, Statement};

fn temp_path() -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    std::env::temp_dir().join(format!(
        "glass-catalog-upgrade-{}-{nanos}.db",
        std::process::id()
    ))
}

async fn exec(db: &impl ConnectionTrait, sql: &str) {
    db.execute_unprepared(sql).await.expect(sql);
}

#[tokio::test]
async fn v2_catalog_upgrades_in_place() {
    let path = temp_path();
    let path_str = path.to_string_lossy().to_string();

    // 1. Build the final schema first, then walk it back to the v2 shape.
    {
        let catalog = SeaCatalog::open(&path_str).await.expect("open");
        catalog.migrate().await.expect("migrate");
    }
    let db = connect(&path_str).await.expect("raw connect");
    for sql in [
        "DROP TRIGGER IF EXISTS listings_ai",
        "DROP TRIGGER IF EXISTS listings_ad",
        "DROP TRIGGER IF EXISTS listings_au",
        "DROP TABLE IF EXISTS listings_fts",
        "ALTER TABLE listings RENAME TO accounts",
        "ALTER TABLE listing_details RENAME TO account_details",
        "ALTER TABLE listing_raw RENAME TO account_detail_raw",
        "ALTER TABLE listing_teams RENAME TO account_teams",
        "ALTER TABLE accounts RENAME COLUMN source_game_id TO game_id",
        "ALTER TABLE accounts RENAME COLUMN last_seen_at TO created_at",
        "ALTER TABLE accounts RENAME COLUMN last_checked_at TO last_detail_check",
        "ALTER TABLE accounts RENAME COLUMN list_raw TO raw_data",
        "ALTER TABLE accounts RENAME COLUMN title_tags TO tags",
        "ALTER TABLE user_favorites RENAME COLUMN listing_id TO account_id",
        "ALTER TABLE account_details RENAME COLUMN listing_id TO account_id",
        "ALTER TABLE account_details RENAME COLUMN captured_at TO detail_captured_at",
        "ALTER TABLE account_details RENAME COLUMN detail_tags TO tags",
        "ALTER TABLE account_detail_raw RENAME COLUMN listing_id TO account_id",
        "ALTER TABLE account_teams RENAME COLUMN listing_id TO account_id",
        "ALTER TABLE account_details ADD COLUMN source TEXT NOT NULL DEFAULT 'demo-market'",
        "ALTER TABLE account_details ADD COLUMN game_id TEXT NOT NULL DEFAULT '1'",
        "ALTER TABLE account_details ADD COLUMN identity_id INTEGER",
        "ALTER TABLE account_detail_raw ADD COLUMN source TEXT NOT NULL DEFAULT 'demo-market'",
    ] {
        exec(&db, sql).await;
    }
    for sql in [
        "INSERT INTO accounts(source, game_id, game_slug, product_id, title, price, raw_data, is_active, first_seen_at, created_at, last_detail_check, is_low_value) \
         VALUES ('demo-market', '1', 'demo', 'p1', 'Sample listing', 500, '{}', 1, '2026-01-01 00:00:00', '2026-01-02 00:00:00', NULL, 0)",
        "INSERT INTO account_details(account_id, game_id, source, parsed_data, features, tags, value, score, value_ratio, computed_at, fingerprint, fingerprint_version, fingerprint_confidence, identity_id, detail_captured_at) \
         VALUES (1, '1', 'demo-market', '{\"level\":60,\"rarity\":5}', '{}', NULL, NULL, NULL, NULL, NULL, 'fingerprint-1', 1, 1, NULL, '2026-01-02 00:00:00')",
        "INSERT INTO account_detail_raw(account_id, source, payload, raw_len, captured_at) VALUES (1, 'demo-market', X'00', 1, '2026-01-02 00:00:00')",
        "INSERT INTO account_teams(account_id, team_id) VALUES (1, 'team-a')",
        "INSERT INTO user_favorites(user_id, account_id, created_at) VALUES (1, 1, '2026-01-02 00:00:00')",
        // Production records the build-time `file!()` path: a Windows-built
        // binary running on Linux keeps the backslashes, so `file_stem()` never
        // strips the directory. The tombstones must match that exact string.
        "DELETE FROM seaql_migrations",
        r"INSERT INTO seaql_migrations(version, applied_at) VALUES
            ('crates\glass-db-migration\src\migrator\m20261205_000001_catalog', 0),
            ('crates\glass-db-migration\src\migrator\m20261205_000004_account_detail_raw', 0),
            ('crates\glass-db-migration\src\migrator\m20261205_000005_account_identities', 0)",
    ] {
        exec(&db, sql).await;
    }
    drop(db);

    // 2. Reopen: tombstones no-op, m000006 upgrades the v2 schema in place.
    let catalog = SeaCatalog::open(&path_str).await.expect("reopen");
    catalog.migrate().await.expect("upgrade");

    let count = |table: &'static str| {
        let conn = catalog.connection();
        async move {
            conn.query_one_raw(Statement::from_string(
                DbBackend::Sqlite,
                format!("SELECT COUNT(*) AS n FROM {table}"),
            ))
            .await
            .expect("count")
            .expect("row")
            .try_get::<i64>("", "n")
            .expect("n")
        }
    };
    assert_eq!(count("listings").await, 1);
    assert_eq!(count("listing_details").await, 1);
    assert_eq!(count("listing_raw").await, 1);
    assert_eq!(count("listing_teams").await, 1);

    let conn = catalog.connection();
    let row = conn
        .query_one_raw(Statement::from_string(
            DbBackend::Sqlite,
            "SELECT source_game_id, list_raw, title_tags FROM listings WHERE id = 1".to_owned(),
        ))
        .await
        .expect("select")
        .expect("row");
    assert_eq!(row.try_get::<String>("", "source_game_id").unwrap(), "1");
    assert_eq!(row.try_get::<String>("", "list_raw").unwrap(), "{}");

    let fav = conn
        .query_one_raw(Statement::from_string(
            DbBackend::Sqlite,
            "SELECT listing_id FROM user_favorites WHERE user_id = 1".to_owned(),
        ))
        .await
        .expect("select favorite")
        .expect("row");
    assert_eq!(fav.try_get::<i64>("", "listing_id").unwrap(), 1);

    assert!(
        conn.query_all_raw(Statement::from_string(
            DbBackend::Sqlite,
            "SELECT name FROM sqlite_master WHERE name = 'account_identities'".to_owned(),
        ))
        .await
        .expect("sqlite_master")
        .is_empty()
    );
    let columns = conn
        .query_all_raw(Statement::from_string(
            DbBackend::Sqlite,
            "SELECT name FROM pragma_table_info('listing_details')".to_owned(),
        ))
        .await
        .expect("table_info");
    assert!(!columns.iter().any(|row| {
        row.try_get::<String>("", "name")
            .is_ok_and(|name| name == "identity_id")
    }));

    let found = catalog
        .search_listings_fts("Sample", 10)
        .await
        .expect("fts search");
    assert_eq!(found.len(), 1);

    let violations = conn
        .query_all_raw(Statement::from_string(
            DbBackend::Sqlite,
            "PRAGMA foreign_key_check".to_owned(),
        ))
        .await
        .expect("fk check");
    assert!(
        violations.is_empty(),
        "foreign key violations after upgrade"
    );

    drop(catalog);
    let _ = std::fs::remove_file(&path);
}
