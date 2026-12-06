//! Local `catalog.db` snapshots (`data_dir/backups/glass-YYYYMMDD-HHMMSS.db.gz`).
//!
//! Snapshots are produced with `VACUUM INTO` (consistent without stopping writers),
//! integrity-checked, then gzip-compressed to roughly a ninth of their raw size.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{Local, TimeZone, Utc};
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use serde::Serialize;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::state::MasterState;

/// Number of newest snapshots kept on disk.
pub const KEEP: usize = 5;

/// Progress of the asynchronous backup job, serialized by `/api/admin/backup/status`.
#[derive(Debug, Clone, Serialize)]
pub struct BackupProgress {
    /// Whether a backup is currently running.
    pub running: bool,
    /// Current stage (`snapshot`, `verify`, `compress`, `done`, `failed`).
    pub stage: String,
    /// Best-effort completion percentage.
    pub percent: u8,
    /// Finished snapshot file name.
    pub name: Option<String>,
    /// Finished snapshot size in bytes.
    pub size: Option<u64>,
    /// Account count in the snapshot.
    pub accounts: Option<u64>,
    /// Detail count in the snapshot.
    pub details: Option<u64>,
    /// Failure message, if any.
    pub error: Option<String>,
    /// Start timestamp (UTC string).
    pub started_at: Option<String>,
}

impl Default for BackupProgress {
    fn default() -> Self {
        Self {
            running: false,
            stage: "idle".to_owned(),
            percent: 0,
            name: None,
            size: None,
            accounts: None,
            details: None,
            error: None,
            started_at: None,
        }
    }
}

impl BackupProgress {
    /// Marks a new job as running.
    pub fn begin(&mut self) {
        self.running = true;
        self.stage = "snapshot".to_owned();
        self.percent = 5;
        self.name = None;
        self.size = None;
        self.accounts = None;
        self.details = None;
        self.error = None;
        self.started_at = Some(Utc::now().format("%Y-%m-%d %H:%M:%S").to_string());
    }

    fn set(&mut self, stage: &str, percent: u8) {
        self.stage = stage.to_owned();
        self.percent = percent;
    }

    fn finish(&mut self, name: String, size: u64, accounts: u64, details: u64) {
        self.running = false;
        self.stage = "done".to_owned();
        self.percent = 100;
        self.name = Some(name);
        self.size = Some(size);
        self.accounts = Some(accounts);
        self.details = Some(details);
    }

    fn fail(&mut self, error: String) {
        self.running = false;
        self.stage = "failed".to_owned();
        self.error = Some(error);
    }
}

fn update_progress(state: &MasterState, f: impl FnOnce(&mut BackupProgress)) {
    let mut progress = state
        .backup_progress
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    f(&mut progress);
}

/// Snapshot metadata rendered by `GET /api/admin/backups`.
#[derive(Debug, Clone, Serialize)]
pub struct BackupItem {
    /// File name (`glass-YYYYMMDD-HHMMSS.db.gz`).
    pub name: String,
    /// File size in bytes.
    pub size: u64,
    /// Creation timestamp (UTC).
    pub created_at: String,
}

/// Returns the snapshot directory (`{storage.data_dir}/backups`).
#[must_use]
pub fn backup_dir(state: &MasterState) -> PathBuf {
    PathBuf::from(&state.config.storage.data_dir).join("backups")
}

/// Accepts only `glass-YYYYMMDD-HHMMSS.db` / `.db.gz`, rejecting path traversal.
#[must_use]
pub fn valid_backup_name(name: &str) -> bool {
    let Some(stem) = name
        .strip_suffix(".db.zst")
        .or_else(|| name.strip_suffix(".db.gz"))
        .or_else(|| name.strip_suffix(".db"))
    else {
        return false;
    };
    let Some(rest) = stem.strip_prefix("glass-") else {
        return false;
    };
    let Some((date, time)) = rest.split_once('-') else {
        return false;
    };
    date.len() == 8
        && time.len() == 6
        && date.bytes().chain(time.bytes()).all(|b| b.is_ascii_digit())
}

/// Creates, verifies, compresses, and prunes a snapshot.
///
/// Returns `(name, size, accounts, details)`. Progress is written to
/// `state.backup_progress` so the UI can poll `/api/admin/backup/status`.
///
/// # Errors
///
/// Returns an error string if the snapshot, verification, or compression fails.
pub async fn create_backup(state: &MasterState) -> Result<(String, u64, u64, u64), String> {
    update_progress(state, |progress| progress.set("snapshot", 10));
    let result = create_backup_inner(state).await;
    match &result {
        Ok((name, size, accounts, details)) => update_progress(state, |progress| {
            progress.finish(name.clone(), *size, *accounts, *details);
        }),
        Err(err) => update_progress(state, |progress| progress.fail(err.clone())),
    }
    result
}

async fn create_backup_inner(state: &MasterState) -> Result<(String, u64, u64, u64), String> {
    let dir = backup_dir(state);
    fs::create_dir_all(&dir).map_err(|e| format!("create backup dir: {e}"))?;

    let stem = format!("glass-{}", Utc::now().format("%Y%m%d-%H%M%S"));
    let raw = dir.join(format!(".{stem}.tmp"));
    let target = dir.join(format!("{stem}.db.zst"));
    let _ = fs::remove_file(&raw);

    state
        .catalog
        .backup_to(&raw)
        .await
        .map_err(|e| format!("VACUUM INTO failed: {e}"))?;

    update_progress(state, |progress| progress.set("verify", 45));
    let (accounts, details) = if state.catalog.backend() == DbBackend::Postgres {
        verify_pg_dump(&raw).await?;
        count_catalog_rows(state.catalog.connection()).await?
    } else {
        verify_snapshot(&raw).await?
    };
    update_progress(state, |progress| progress.set("compress", 70));
    let size = compress_file(&raw, &target)?;
    let _ = fs::remove_file(&raw);
    let _ = prune(state, KEEP);
    Ok((format!("{stem}.db.zst"), size, accounts, details))
}

/// Spawns the automatic catalog snapshot loop: one backup at 03:30 local time each day.
///
/// On startup a backup is taken immediately when the newest snapshot is older than
/// `master.backup_auto_hours` (or none exists), so a machine that was offline at 03:30
/// still catches up. `master.backup_auto_hours = 0` disables the loop.
#[must_use]
pub fn spawn_backup_timer(
    state: Arc<MasterState>,
    mut shutdown: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let hours = state.config.master.backup_auto_hours;
        if hours == 0 {
            info!("catalog auto-backup disabled (master.backup_auto_hours=0)");
            return;
        }
        if latest_backup_age(&state).is_none_or(|age| age >= Duration::from_secs(hours * 3600)) {
            info!(hours, "no recent catalog snapshot; creating one now");
            run_backup(&state).await;
        }
        loop {
            let now = Local::now();
            let next = next_backup_at(now);
            let wait = (next - now).to_std().unwrap_or(Duration::from_secs(60));
            info!(next = %next.format("%Y-%m-%d %H:%M:%S"), "next catalog snapshot scheduled");
            tokio::select! {
                () = tokio::time::sleep(wait) => run_backup(&state).await,
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        break;
                    }
                }
            }
        }
    })
}

async fn run_backup(state: &Arc<MasterState>) {
    match create_backup(state).await {
        Ok((name, size, accounts, details)) => {
            info!(name, size, accounts, details, "catalog snapshot created");
        }
        Err(err) => warn!(error = %err, "catalog snapshot failed"),
    }
}

/// Age of the newest snapshot, or `None` when no snapshot exists.
fn latest_backup_age(state: &MasterState) -> Option<Duration> {
    let entries = fs::read_dir(backup_dir(state)).ok()?;
    let mut newest: Option<std::time::SystemTime> = None;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !valid_backup_name(&name) {
            continue;
        }
        if let Ok(modified) = entry.metadata().and_then(|meta| meta.modified()) {
            newest = Some(newest.map_or(modified, |current| current.max(modified)));
        }
    }
    newest.and_then(|time| std::time::SystemTime::now().duration_since(time).ok())
}

/// Next local 03:30 strictly after `now`.
fn next_backup_at(now: chrono::DateTime<Local>) -> chrono::DateTime<Local> {
    let date = now.date_naive();
    let today = date.and_hms_opt(3, 30, 0).expect("03:30 is a valid time");
    if let Some(at) = Local.from_local_datetime(&today).single()
        && at > now
    {
        return at;
    }
    let tomorrow = (date + chrono::Duration::days(1))
        .and_hms_opt(3, 30, 0)
        .expect("03:30 is a valid time");
    Local
        .from_local_datetime(&tomorrow)
        .single()
        .unwrap_or_else(|| now + chrono::Duration::days(1))
}

/// Validates a `pg_dump --format=custom` archive by listing its table of contents.
async fn verify_pg_dump(path: &Path) -> Result<(), String> {
    let output = tokio::process::Command::new("pg_restore")
        .arg("--list")
        .arg(path)
        .output()
        .await
        .map_err(|e| format!("cannot run pg_restore: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "pg_restore --list failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(())
}

/// Counts catalog rows from the live connection (PostgreSQL backups verify against the source).
async fn count_catalog_rows(conn: &sea_orm::DatabaseConnection) -> Result<(u64, u64), String> {
    let backend = conn.get_database_backend();
    let mut counts = Vec::with_capacity(2);
    for table in ["listings", "listing_details"] {
        let count: i64 = conn
            .query_one_raw(Statement::from_string(
                backend,
                format!("SELECT COUNT(*) FROM {table}"),
            ))
            .await
            .map_err(|e| format!("count {table}: {e}"))?
            .ok_or_else(|| format!("count {table}: no row"))?
            .try_get_by_index(0)
            .map_err(|e| format!("count {table}: {e}"))?;
        counts.push(u64::try_from(count.max(0)).unwrap_or(0));
    }
    Ok((counts[0], counts[1]))
}

async fn verify_snapshot(path: &Path) -> Result<(u64, u64), String> {
    let raw = path
        .to_str()
        .ok_or_else(|| "non-UTF-8 snapshot path".to_owned())?;
    let catalog = glass_core::db_sea::SeaCatalog::open(raw)
        .await
        .map_err(|e| format!("open snapshot: {e}"))?;
    let conn = catalog.connection();
    let backend = conn.get_database_backend();
    let verdict: String = conn
        .query_one_raw(Statement::from_string(
            backend,
            "PRAGMA integrity_check".to_owned(),
        ))
        .await
        .map_err(|e| format!("integrity_check: {e}"))?
        .ok_or_else(|| "integrity_check returned no row".to_owned())?
        .try_get_by_index(0)
        .map_err(|e| format!("integrity_check: {e}"))?;
    if !verdict.eq_ignore_ascii_case("ok") {
        return Err(format!("integrity_check failed: {verdict}"));
    }
    let mut counts = Vec::with_capacity(2);
    for table in ["listings", "listing_details"] {
        let count: i64 = conn
            .query_one_raw(Statement::from_string(
                backend,
                format!("SELECT COUNT(*) FROM {table}"),
            ))
            .await
            .map_err(|e| format!("count {table}: {e}"))?
            .ok_or_else(|| format!("count {table}: no row"))?
            .try_get_by_index(0)
            .map_err(|e| format!("count {table}: {e}"))?;
        counts.push(u64::try_from(count.max(0)).unwrap_or(0));
    }
    Ok((counts[0], counts[1]))
}

fn compress_file(source: &Path, target: &Path) -> Result<u64, String> {
    let input = fs::File::open(source).map_err(|e| format!("open snapshot: {e}"))?;
    let part = target.with_extension("zst.part");
    let output = fs::File::create(&part).map_err(|e| format!("create zstd: {e}"))?;
    zstd::stream::copy_encode(input, output, 12).map_err(|e| format!("zstd compress: {e}"))?;
    fs::rename(&part, target).map_err(|e| format!("rename zstd: {e}"))?;
    fs::metadata(target)
        .map(|meta| meta.len())
        .map_err(|e| format!("stat zstd: {e}"))
}

/// Lists valid snapshots newest first.
#[must_use]
pub fn list_backups(state: &MasterState) -> Vec<BackupItem> {
    let Ok(entries) = fs::read_dir(backup_dir(state)) else {
        return Vec::new();
    };
    let mut items: Vec<BackupItem> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !valid_backup_name(&name) {
                return None;
            }
            let meta = entry.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            let created_at = meta
                .modified()
                .ok()
                .map(|t| {
                    chrono::DateTime::<Utc>::from(t)
                        .format("%Y-%m-%d %H:%M:%S")
                        .to_string()
                })
                .unwrap_or_default();
            Some(BackupItem {
                name,
                size: meta.len(),
                created_at,
            })
        })
        .collect();
    items.sort_by(|a, b| b.name.cmp(&a.name));
    items
}

/// Resolves a validated snapshot name to its path.
#[must_use]
pub fn find_backup(state: &MasterState, name: &str) -> Option<PathBuf> {
    if !valid_backup_name(name) {
        return None;
    }
    let path = backup_dir(state).join(name);
    path.is_file().then_some(path)
}

/// Deletes a snapshot; returns `false` when the name is invalid or missing.
///
/// # Errors
///
/// Returns an error string if the file exists but cannot be removed.
pub fn delete_backup(state: &MasterState, name: &str) -> Result<bool, String> {
    let Some(path) = find_backup(state, name) else {
        return Ok(false);
    };
    fs::remove_file(&path).map_err(|e| format!("remove snapshot: {e}"))?;
    Ok(true)
}

/// Removes all but the newest `keep` snapshots.
#[must_use]
pub fn prune(state: &MasterState, keep: usize) -> usize {
    let items = list_backups(state);
    let mut removed = 0;
    for item in items.into_iter().skip(keep) {
        if fs::remove_file(backup_dir(state).join(&item.name)).is_ok() {
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_names_outside_the_whitelist() {
        assert!(valid_backup_name("glass-20260101-120000.db.gz"));
        assert!(valid_backup_name("glass-20260101-120000.db"));
        assert!(!valid_backup_name("../glass-20260101-120000.db.gz"));
        assert!(!valid_backup_name("glass-2026-120000.db.gz"));
        assert!(!valid_backup_name("glass-20260101-120000.db.gz.bak"));
        assert!(!valid_backup_name("other-20260101-120000.db.gz"));
    }

    #[test]
    fn next_backup_before_0330_is_today() {
        let now = Local.with_ymd_and_hms(2026, 11, 28, 2, 0, 0).unwrap();
        assert_eq!(
            next_backup_at(now),
            Local.with_ymd_and_hms(2026, 11, 28, 3, 30, 0).unwrap()
        );
    }

    #[test]
    fn next_backup_after_0330_is_tomorrow() {
        let now = Local.with_ymd_and_hms(2026, 11, 28, 4, 0, 0).unwrap();
        assert_eq!(
            next_backup_at(now),
            Local.with_ymd_and_hms(2026, 11, 29, 3, 30, 0).unwrap()
        );
    }
}
