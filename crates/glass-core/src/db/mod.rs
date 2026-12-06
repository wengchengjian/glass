//! Stored-timestamp helpers shared by the SeaORM storage layer and its callers.
//!
//! Timestamps are stored as `YYYY-MM-DD HH:MM:SS` UTC text on both SQLite and
//! PostgreSQL so the wire format and comparisons stay identical.

use chrono::{DateTime, Duration, NaiveDateTime, Utc};
use thiserror::Error;

/// Timestamp format shared across the storage layer (`YYYY-MM-DD HH:MM:SS`).
pub const SQLITE_TIME_FORMAT: &str = "%Y-%m-%d %H:%M:%S";

/// Timestamp helper error.
#[derive(Debug, Error)]
pub enum DbError {
    /// Timestamp string did not match [`SQLITE_TIME_FORMAT`].
    #[error("invalid timestamp format: {0}")]
    InvalidTimestamp(String),
}

/// Returns current UTC timestamp formatted as `YYYY-MM-DD HH:MM:SS`.
#[must_use]
pub fn utc_now_str() -> String {
    Utc::now().format(SQLITE_TIME_FORMAT).to_string()
}

/// Adds `seconds` to a `YYYY-MM-DD HH:MM:SS` UTC timestamp string.
///
/// # Errors
///
/// Returns [`DbError::InvalidTimestamp`] if `base` cannot be parsed.
pub fn add_seconds_utc(base: &str, seconds: i64) -> Result<String, DbError> {
    let dt = parse_utc_str(base)?;
    Ok((dt + Duration::seconds(seconds))
        .format(SQLITE_TIME_FORMAT)
        .to_string())
}

/// Parses a `YYYY-MM-DD HH:MM:SS` UTC timestamp string.
///
/// # Errors
///
/// Returns [`DbError::InvalidTimestamp`] if `raw` is malformed.
pub fn parse_utc_str(raw: &str) -> Result<DateTime<Utc>, DbError> {
    let naive = NaiveDateTime::parse_from_str(raw.trim(), SQLITE_TIME_FORMAT)
        .map_err(|_| DbError::InvalidTimestamp(raw.to_owned()))?;
    Ok(naive.and_utc())
}
