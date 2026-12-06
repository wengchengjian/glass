//! `SeaORM` entities for `catalog.db`.
//!
//! Generated from the production SQLite schema, then trimmed: the FTS5
//! virtual table and its shadow tables are created by raw SQLite DDL in the
//! migration, not by SeaORM.

pub mod prelude;

pub mod backfill_jobs;
pub mod backfill_seen;
pub mod crawl_sources;
pub mod crawl_targets;
pub mod credentials;
pub mod feature_configs;
pub mod host_tokens;
pub mod invite_codes;
pub mod invite_redemptions;
pub mod listing_details;
pub mod listing_raw;
pub mod listing_teams;
pub mod listings;
pub mod price_snapshots;
pub mod settings;
pub mod tenant_canaries;
pub mod user_devices;
pub mod user_favorites;
pub mod user_recovery_codes;
pub mod users;
pub mod valuer_weights;
