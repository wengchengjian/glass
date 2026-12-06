//! Core utilities, configuration, cryptography, timestamp helpers, the generic
//! parser registry, and the SQLite/SeaORM storage layer.

pub mod clock;
pub mod config;
pub mod crypto;
pub mod db;
#[cfg(feature = "db-sea")]
pub mod db_sea;
pub mod games;
pub mod links;
pub mod machine;
pub mod parser;
pub mod price;
pub mod redact;
#[cfg(feature = "db-sea")]
pub mod runtime_models;
pub mod search_schema;
pub mod urls;
