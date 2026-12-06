//! SeaORM entities for the two logical databases.
//!
//! `catalog` maps to `catalog.db` (SQLite) or a PostgreSQL database/schema;
//! `runtime` maps to `runtime.db` (SQLite) or a second PostgreSQL database.

pub mod catalog;
pub mod runtime;
