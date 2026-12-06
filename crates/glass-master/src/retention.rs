//! Disk retention for deployment artifacts and binary backups.
//!
//! Every deploy leaves a `backup/deploy-*` or `backup/static-*` snapshot, and every binary
//! swap leaves a `bin/<name>.bak*` file. Without a cap they fill the data disk, so the sweep
//! below keeps only the newest few of each and runs on startup, once a day, and from
//! `glass-master prune`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::Serialize;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::info;

/// Snapshot directories kept per family (`deploy-*` and `static-*`).
pub const SNAPSHOT_KEEP: usize = 5;
/// Binary backups kept per binary name.
pub const BINARY_BACKUP_KEEP: usize = 2;

/// Outcome of one retention sweep.
#[derive(Debug, Default, Serialize, PartialEq, Eq)]
pub struct RetentionReport {
    /// Removed snapshot directories.
    pub snapshots_removed: usize,
    /// Removed binary backup files.
    pub binaries_removed: usize,
    /// Bytes freed by the removals.
    pub freed_bytes: u64,
}

/// Resolves `(bin_dir, backup_dir)` from the running executable (`/opt/glass/bin` + `/opt/glass/backup`).
#[must_use]
pub fn layout() -> Option<(PathBuf, PathBuf)> {
    let exe = std::env::current_exe().ok()?;
    let bin_dir = exe.parent()?.to_path_buf();
    let backup_dir = bin_dir.parent()?.join("backup");
    Some((bin_dir, backup_dir))
}

/// Removes all but the newest `keep` snapshot directories per `deploy-`/`static-` family.
pub fn prune_snapshots(dir: &Path, keep: usize) -> (usize, u64) {
    let Ok(entries) = fs::read_dir(dir) else {
        return (0, 0);
    };
    let mut families: BTreeMap<&'static str, Vec<(String, PathBuf)>> = BTreeMap::new();
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|file_type| file_type.is_dir()) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let family = if name.starts_with("deploy-") {
            "deploy"
        } else if name.starts_with("static-") {
            "static"
        } else {
            continue;
        };
        families
            .entry(family)
            .or_default()
            .push((name, entry.path()));
    }
    let mut removed = 0;
    let mut freed = 0;
    for (_, mut items) in families {
        items.sort_by(|a, b| b.0.cmp(&a.0));
        for (_, path) in items.into_iter().skip(keep) {
            let size = dir_size(&path);
            if fs::remove_dir_all(&path).is_ok() {
                removed += 1;
                freed += size;
            }
        }
    }
    (removed, freed)
}

/// Removes all but the newest `keep` `<binary>.bak*` files per binary name.
pub fn prune_binary_backups(dir: &Path, keep: usize) -> (usize, u64) {
    let Ok(entries) = fs::read_dir(dir) else {
        return (0, 0);
    };
    let mut families: BTreeMap<String, Vec<(SystemTime, String, PathBuf, u64)>> = BTreeMap::new();
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|file_type| file_type.is_file()) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(index) = name.find(".bak") else {
            continue;
        };
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        families.entry(name[..index].to_owned()).or_default().push((
            modified,
            name.clone(),
            entry.path(),
            meta.len(),
        ));
    }
    let mut removed = 0;
    let mut freed = 0;
    for (_, mut items) in families {
        // Ties on mtime (coarse filesystems) fall back to the name, which carries the timestamp.
        items.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        for (_, _, path, size) in items.into_iter().skip(keep) {
            if fs::remove_file(&path).is_ok() {
                removed += 1;
                freed += size;
            }
        }
    }
    (removed, freed)
}

/// Runs the default sweep against the layout next to the running binary.
#[must_use]
pub fn run() -> RetentionReport {
    let Some((bin_dir, backup_dir)) = layout() else {
        return RetentionReport::default();
    };
    let (snapshots_removed, snapshot_bytes) = prune_snapshots(&backup_dir, SNAPSHOT_KEEP);
    let (binaries_removed, binary_bytes) = prune_binary_backups(&bin_dir, BINARY_BACKUP_KEEP);
    RetentionReport {
        snapshots_removed,
        binaries_removed,
        freed_bytes: snapshot_bytes + binary_bytes,
    }
}

/// Runs the sweep on startup and then once a day.
#[must_use]
pub fn spawn_retention_timer(mut shutdown: watch::Receiver<bool>) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let report = tokio::task::spawn_blocking(run).await.unwrap_or_default();
            if report.snapshots_removed > 0 || report.binaries_removed > 0 {
                info!(
                    snapshots = report.snapshots_removed,
                    binaries = report.binaries_removed,
                    freed_bytes = report.freed_bytes,
                    "pruned deployment artifacts"
                );
            }
            tokio::select! {
                () = tokio::time::sleep(Duration::from_secs(24 * 3600)) => {}
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        break;
                    }
                }
            }
        }
    })
}

fn dir_size(path: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.file_type() {
            Ok(file_type) if file_type.is_dir() => dir_size(&entry.path()),
            Ok(_) => entry.metadata().map(|meta| meta.len()).unwrap_or(0),
            Err(_) => 0,
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("glass-retention-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn keeps_only_the_newest_snapshots_per_family() {
        let dir = temp_dir("snapshots");
        for name in [
            "deploy-20260101000000",
            "deploy-20260102000000",
            "deploy-20260103000000",
        ] {
            fs::create_dir(dir.join(name)).expect("snapshot dir");
            fs::write(dir.join(name).join("glass-master.bak"), b"payload").expect("payload");
        }
        fs::create_dir(dir.join("static-20260101000000")).expect("static dir");
        fs::create_dir(dir.join("cutover-20260101000000")).expect("cutover dir");

        let (removed, _bytes) = prune_snapshots(&dir, 2);
        assert_eq!(removed, 1, "one old deploy snapshot removed");
        assert!(!dir.join("deploy-20260101000000").exists());
        assert!(dir.join("deploy-20260103000000").exists());
        assert!(
            dir.join("static-20260101000000").exists(),
            "static is its own family"
        );
        assert!(
            dir.join("cutover-20260101000000").exists(),
            "foreign dirs untouched"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn keeps_only_the_newest_binary_backups_per_name() {
        let dir = temp_dir("binaries");
        for name in [
            "glass-master.bak.1",
            "glass-master.bak.2",
            "glass-master.bak.3",
        ] {
            fs::write(dir.join(name), b"x").expect("backup");
        }
        fs::write(dir.join("glass-host.exe.bak-1"), b"y").expect("host backup");
        fs::write(dir.join("glass-master"), b"binary").expect("current binary");

        let (removed, bytes) = prune_binary_backups(&dir, 1);
        assert_eq!(removed, 2, "two older master backups removed");
        assert!(dir.join("glass-master.bak.3").exists());
        assert!(dir.join("glass-host.exe.bak-1").exists());
        assert!(
            dir.join("glass-master").exists(),
            "current binary untouched"
        );
        assert!(bytes > 0);
        let _ = fs::remove_dir_all(&dir);
    }
}
