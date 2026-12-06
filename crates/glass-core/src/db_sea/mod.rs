//! SeaORM-backed dual-dialect storage (feature `db-sea`).
//!
//! SeaORM-backed catalog and runtime storage shared by `glass-master` and
//! `glass-host`.

mod admin;
mod catalog;
mod diagnostics;
mod filter;
mod runtime;
mod write;

pub use admin::{
    SeaAdaptiveSourceRow, SeaAdminUserRow, SeaBackfillJobRow, SeaCrawlSourceRow, SeaCrawlTargetRow,
    SeaCredentialRow, SeaDeviceRow, SeaHostTokenRow, SeaInviteCodeRow, SeaUserRow,
};
pub use catalog::{
    SeaAccountExportRow, SeaAccountListRow, SeaAccountRow, SeaCatalog, SeaCatalogStats,
    SeaDayCount, SeaDetailProgressRow, SeaGameCount, SeaListAccountsParams, SeaNewAccountsBucket,
    SeaSourceCount,
};
pub use diagnostics::{
    AdaptiveArmReport, AdaptiveReport, BudgetReport, CrawlDiagnostics, DiagFlag, LaneQueue,
    LeaseReport, LeaseRowReport, QueueReport, SourceReport, UsageBucket, UsageReport,
    crawl_diagnostics,
};
pub use runtime::{AdaptiveArmStats, AdaptiveWindowStats, SeaRuntime};
pub use write::{
    SeaAccountUpsert, SeaDetailRawUpsert, SeaDetailUpsert, compress_detail_payload,
    decompress_detail_payload,
};

/// Maximum number of ids accepted by `IN (...)` filters. Matches the legacy
/// `crate::db::MAX_ID_FILTER_SIZE` so both backends stay behaviourally equal;
/// this copy keeps both backends behaviourally identical.
pub(crate) const MAX_ID_FILTER_SIZE: usize = 1000;

use std::path::Path;
use std::time::Duration;

use chrono::NaiveDateTime;
use sea_orm::sqlx::sqlite::{SqliteJournalMode, SqliteSynchronous};
use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DbBackend, Statement,
};
use thiserror::Error;

/// Pool size for file-backed databases.
///
/// SQLite still serialises writers, but WAL mode lets readers proceed while a
/// writer (or a multi-second reporting query) holds the write lock. A pool of
/// one would queue every API request behind that one query.
const MAX_CONNECTIONS: u32 = 8;

/// Storage error returned by the SeaORM backend.
#[derive(Debug, Error)]
pub enum SeaDbError {
    /// Underlying SeaORM/driver error.
    #[error("database error: {0}")]
    Db(#[from] sea_orm::DbErr),
    /// A plain path was supplied but cannot be turned into a SQLite URL.
    #[error("invalid database URL: {0}")]
    Url(String),
    /// A listing carried a sentinel or non-finite price.
    #[error("implausible listing price {price} for {marketplace}:{product_id}")]
    ImplausiblePrice {
        /// Marketplace source slug.
        marketplace: String,
        /// Marketplace product identifier.
        product_id: String,
        /// Rejected price.
        price: f64,
    },
    /// A credential CAS update saw an unexpected stored version.
    #[error(
        "credential version conflict for {credential_id}: expected {expected_version:?}, actual {actual_version:?}"
    )]
    CredentialConflict {
        /// Credential identifier.
        credential_id: String,
        /// Version the caller expected.
        expected_version: Option<u64>,
        /// Version actually stored.
        actual_version: Option<u64>,
    },
    /// A stored timestamp did not match `YYYY-MM-DD HH:MM:SS`.
    #[error("invalid timestamp: {0}")]
    InvalidTimestamp(String),
    /// A database snapshot could not be produced.
    #[error("backup failed: {0}")]
    Backup(String),
    /// Creating the database parent directory failed.
    #[error("failed to create database directory: {0}")]
    Io(#[from] std::io::Error),
    /// Generic operational failure not covered by a more specific variant.
    #[error("{0}")]
    Other(String),
}

impl From<sea_orm::TransactionError<SeaDbError>> for SeaDbError {
    fn from(err: sea_orm::TransactionError<SeaDbError>) -> Self {
        match err {
            sea_orm::TransactionError::Connection(err) => SeaDbError::Db(err),
            sea_orm::TransactionError::Transaction(err) => err,
        }
    }
}

/// Normalizes a configured storage target into a SeaORM connection URL.
///
/// Accepts `sqlite:...` and `postgres:...` URLs unchanged. Anything else is
/// treated as a filesystem path for backward compatibility with the current
/// `storage.catalog_db` / `storage.runtime_db` values.
///
/// # Errors
///
/// Returns [`SeaDbError::Url`] when a path contains characters that cannot be
/// represented in a SQLite URL.
pub fn normalize_database_url(raw: &str) -> Result<String, SeaDbError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(SeaDbError::Url("empty database target".to_owned()));
    }
    if trimmed.starts_with("sqlite:") || trimmed.starts_with("postgres:") {
        return Ok(trimmed.to_owned());
    }
    if trimmed.contains('?') || trimmed.contains('#') {
        return Err(SeaDbError::Url(format!(
            "path contains URL query/fragment characters: {trimmed}"
        )));
    }
    // `sqlx` refuses to create a missing SQLite file unless asked to, and its
    // URL parser rejects Windows backslashes.
    let path = trimmed.replace('\\', "/");
    Ok(format!("sqlite://{path}?mode=rwc"))
}

/// Opens a SeaORM connection from a URL or filesystem path.
///
/// File-backed SQLite uses WAL plus a small pool so a slow reporting query does
/// not stall every API request. In-memory SQLite keeps one connection because
/// each connection would otherwise get its own empty database.
///
/// # Errors
///
/// Returns [`SeaDbError`] when the URL is invalid or the connection fails.
pub async fn connect(raw: &str) -> Result<DatabaseConnection, SeaDbError> {
    let trimmed = raw.trim();
    let url = normalize_database_url(trimmed)?;
    // Plain paths (the config-file form) keep the legacy behaviour of creating
    // the database's parent directory on first start; `mode=rwc` only creates
    // the file, not its directory.
    if !trimmed.starts_with("sqlite:") && !trimmed.starts_with("postgres:") {
        let path = trimmed.replace('\\', "/");
        if let Some(parent) = std::path::Path::new(&path).parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
    }
    let is_memory = url.contains(":memory:") || url.contains("mode=memory");
    let mut options = ConnectOptions::new(url.clone());
    options
        .max_connections(if is_memory { 1 } else { MAX_CONNECTIONS })
        .connect_lazy(false)
        .sqlx_logging(false);
    if url.starts_with("sqlite:") && !is_memory {
        options.map_sqlx_sqlite_opts(|opts| {
            opts.journal_mode(SqliteJournalMode::Wal)
                .synchronous(SqliteSynchronous::Normal)
                .busy_timeout(Duration::from_secs(5))
        });
    }
    Ok(Database::connect(options).await?)
}

/// Returns the backend of an open connection.
#[must_use]
pub fn backend(db: &DatabaseConnection) -> DbBackend {
    db.get_database_backend()
}

/// Returns the current UTC timestamp formatted as `YYYY-MM-DD HH:MM:SS`.
pub(crate) fn utc_now_str() -> String {
    chrono::Utc::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

/// Returns `count` placeholder tokens (`$n` on PostgreSQL, `?n` elsewhere).
pub(crate) fn placeholders(backend: DbBackend, count: usize) -> Vec<String> {
    (1..=count)
        .map(|idx| match backend {
            DbBackend::Postgres => format!("${idx}"),
            _ => format!("?{idx}"),
        })
        .collect()
}

/// Stored timestamp format used by both dialects.
pub(crate) const TIME_FORMAT: &str = "%Y-%m-%d %H:%M:%S";

/// Parses a stored `YYYY-MM-DD HH:MM:SS` UTC timestamp.
pub(crate) fn parse_utc_str(raw: &str) -> Result<chrono::DateTime<chrono::Utc>, SeaDbError> {
    chrono::NaiveDateTime::parse_from_str(raw.trim(), TIME_FORMAT)
        .map(|naive| chrono::DateTime::from_naive_utc_and_offset(naive, chrono::Utc))
        .map_err(|err| SeaDbError::InvalidTimestamp(format!("{raw}: {err}")))
}

/// Adds `seconds` to a stored UTC timestamp.
pub(crate) fn add_seconds_utc(base: &str, seconds: i64) -> Result<String, SeaDbError> {
    Ok((parse_utc_str(base)? + chrono::Duration::seconds(seconds))
        .format(TIME_FORMAT)
        .to_string())
}

/// Offset applied when grouping stored UTC timestamps into Beijing-time buckets.
pub(crate) const CST_OFFSET_SECS: i64 = 8 * 3600;

/// Returns the timeline bucket size, in minutes, for a scheduler window.
///
/// Both scheduler throughput and new-account trends share these buckets so the
/// dashboard's two lines stay aligned on the same x-axis.
pub(crate) fn timeline_bucket_minutes(window_minutes: u32) -> i64 {
    let window = i64::from(window_minutes.clamp(5, 30 * 24 * 60));
    if window <= 60 {
        5
    } else if window <= 360 {
        15
    } else if window <= 1_440 {
        60
    } else if window <= 7 * 1_440 {
        360
    } else {
        1_440
    }
}

/// Floors a UTC timestamp to the start of its Beijing-time bucket.
///
/// Shifting before flooring keeps daily (and 6-hour) buckets on Beijing
/// midnight boundaries rather than UTC midnight, which is 08:00 locally.
pub(crate) fn floor_timeline_bucket(dt: NaiveDateTime, bucket_minutes: i64) -> NaiveDateTime {
    let bucket_secs = bucket_minutes * 60;
    let cst_secs = dt.and_utc().timestamp() + CST_OFFSET_SECS;
    let floored = cst_secs.div_euclid(bucket_secs) * bucket_secs - CST_OFFSET_SECS;
    chrono::DateTime::from_timestamp(floored, 0).map_or(dt, |d| d.naive_utc())
}

/// Formats a bucket-start UTC timestamp as a Beijing-time axis label.
pub(crate) fn timeline_label(bucket_minutes: i64, bucket_start_utc: NaiveDateTime) -> String {
    let cst = (bucket_start_utc.and_utc() + chrono::Duration::seconds(CST_OFFSET_SECS)).naive_utc();
    if bucket_minutes >= 1_440 {
        cst.format("%m-%d").to_string()
    } else if bucket_minutes >= 360 {
        cst.format("%m-%d %H:%M").to_string()
    } else {
        cst.format("%H:%M").to_string()
    }
}

/// Produces a consistent snapshot of the database at `path`.
///
/// SQLite uses `VACUUM INTO`; PostgreSQL shells out to `pg_dump` in custom format.
pub(crate) async fn backup_database(
    db: &DatabaseConnection,
    url: &str,
    path: &Path,
) -> Result<(), SeaDbError> {
    if db.get_database_backend() == DbBackend::Postgres {
        let output = tokio::process::Command::new("pg_dump")
            .args(["--format=custom", "--no-owner", "--file"])
            .arg(path)
            .arg(url)
            .output()
            .await
            .map_err(|err| SeaDbError::Backup(format!("cannot run pg_dump: {err}")))?;
        if !output.status.success() {
            return Err(SeaDbError::Backup(format!(
                "pg_dump failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        return Ok(());
    }
    if url.contains(":memory:") || url.contains("mode=memory") {
        return Err(SeaDbError::Backup(
            "cannot back up an in-memory SQLite database".to_owned(),
        ));
    }
    if path.exists() {
        return Err(SeaDbError::Backup(format!(
            "target already exists: {}",
            path.display()
        )));
    }
    let raw = path
        .to_str()
        .ok_or_else(|| SeaDbError::Backup("non-UTF-8 backup path".to_owned()))?;
    let escaped = raw.replace('\'', "''");
    let stmt = Statement::from_string(DbBackend::Sqlite, format!("VACUUM INTO '{escaped}'"));
    db.execute_raw(stmt).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{TIME_FORMAT, floor_timeline_bucket, timeline_bucket_minutes, timeline_label};
    use sea_orm::{ConnectionTrait, DbBackend, Statement};

    #[tokio::test]
    async fn file_backed_sqlite_uses_wal() {
        let path = std::env::temp_dir().join(format!("glass-wal-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let db = super::connect(&path.to_string_lossy())
            .await
            .expect("connect file sqlite");
        let row = db
            .query_one_raw(Statement::from_string(
                DbBackend::Sqlite,
                "PRAGMA journal_mode".to_owned(),
            ))
            .await
            .expect("pragma")
            .expect("pragma row");
        let mode: String = row.try_get("", "journal_mode").expect("journal mode");
        assert_eq!(mode.to_ascii_lowercase(), "wal");
        drop(db);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }

    #[test]
    fn timeline_buckets_align_to_beijing_midnight() {
        // 2026-12-01 15:30 UTC is 2026-12-01 23:30 Beijing.
        let dt = chrono::NaiveDateTime::parse_from_str("2026-12-01 15:30:00", TIME_FORMAT)
            .expect("timestamp");
        let floored = floor_timeline_bucket(dt, 1_440);
        // Beijing midnight on 2026-12-01 is 2026-11-30 16:00 UTC.
        assert_eq!(
            floored.format(TIME_FORMAT).to_string(),
            "2026-11-30 16:00:00"
        );
        assert_eq!(timeline_label(1_440, floored), "12-01");
    }

    #[test]
    fn timeline_bucket_sizes_follow_window() {
        assert_eq!(timeline_bucket_minutes(60), 5);
        assert_eq!(timeline_bucket_minutes(360), 15);
        assert_eq!(timeline_bucket_minutes(1_440), 60);
        assert_eq!(timeline_bucket_minutes(7 * 1_440), 360);
        assert_eq!(timeline_bucket_minutes(30 * 1_440), 1_440);
    }
}
