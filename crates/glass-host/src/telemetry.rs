//! Host machine fingerprint and cross-platform system telemetry collection.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use glass_proto::CapacitySnapshot;
use sysinfo::{Disks, Pid, ProcessesToUpdate, System};

pub use glass_core::machine::{machine_id, raw_machine_id};

/// Canonical platform/architecture string reported in `HostRegistration` and `WorkerRegistration`.
#[must_use]
pub const fn host_platform() -> &'static str {
    if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        "win32-x86_64"
    } else if cfg!(all(target_os = "windows", target_arch = "aarch64")) {
        "win32-aarch64"
    } else if cfg!(all(target_os = "android", target_arch = "aarch64")) {
        "android-aarch64"
    } else if cfg!(all(
        target_os = "linux",
        target_arch = "aarch64",
        target_env = "musl"
    )) {
        "linux-aarch64-musl"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "linux-aarch64"
    } else if cfg!(all(
        target_os = "linux",
        target_arch = "x86_64",
        target_env = "musl"
    )) {
        "linux-x86_64-musl"
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "linux-x86_64"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "darwin-aarch64"
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        "darwin-x86_64"
    } else {
        std::env::consts::OS
    }
}

/// Snapshot of host-level capacity and device telemetry fields.
#[derive(Debug, Clone, PartialEq)]
pub struct HostSystemMetrics {
    /// Host capacity & memory snapshot.
    pub capacity: CapacitySnapshot,
    /// Optional battery charge percentage (`0..=100`).
    pub battery_level: Option<u8>,
    /// Optional AC charging flag.
    pub battery_charging: Option<bool>,
    /// Optional disk usage percentage (`0.0..=100.0`).
    pub disk_percent: Option<f32>,
}

/// Persistent cross-platform sampler backing the host heartbeat.
///
/// Holds the `sysinfo` state needed for CPU deltas and keeps the selected data
/// disk stable across samples.
pub struct HostMonitor {
    system: System,
    disks: Disks,
    disk_mount: Option<PathBuf>,
    pid: Pid,
    proc_sample_tick: u32,
    cached_proc: (Option<f32>, Option<f32>),
}

impl Default for HostMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl HostMonitor {
    /// Creates a sampler and primes CPU/process deltas for the first sample.
    #[must_use]
    pub fn new() -> Self {
        let mut system = System::new();
        system.refresh_memory();
        system.refresh_cpu_usage();
        system.refresh_processes(ProcessesToUpdate::All, true);
        let disks = Disks::new_with_refreshed_list();
        let cwd = std::env::current_dir().ok();
        let disk_mount = pick_disk_mount(&disks, cwd.as_deref());
        let pid = sysinfo::get_current_pid().unwrap_or_else(|_| Pid::from_u32(std::process::id()));
        Self {
            system,
            disks,
            disk_mount,
            pid,
            proc_sample_tick: 0,
            cached_proc: (None, None),
        }
    }

    /// Samples host CPU, memory, disk, battery, and the daemon process tree.
    pub fn sample(
        &mut self,
        active_tasks: u32,
        capacity: u32,
        max_capacity: u32,
    ) -> HostSystemMetrics {
        self.system.refresh_memory();
        self.system.refresh_cpu_usage();
        if self.proc_sample_tick.is_multiple_of(3) {
            self.system.refresh_processes(ProcessesToUpdate::All, true);
            self.cached_proc = process_tree_usage(&self.system, self.pid);
        }
        self.proc_sample_tick = self.proc_sample_tick.wrapping_add(1);

        let mem_total_mb = bytes_to_mb(self.system.total_memory());
        let mem_avail_mb = bytes_to_mb(self.system.available_memory());
        let mem_used_mb = mem_total_mb
            .zip(mem_avail_mb)
            .map(|(total, avail)| (total - avail).max(0.0));
        let (proc_cpu, proc_mem_mb) = self.cached_proc;
        let disk_percent = self.sample_disk();
        let (battery_level, battery_charging) = read_linux_battery();

        HostSystemMetrics {
            capacity: CapacitySnapshot {
                capacity,
                max_capacity,
                active_tasks,
                cpu_percent: Some(self.system.global_cpu_usage()),
                mem_used_mb,
                mem_total_mb,
                mem_avail_mb,
                proc_cpu,
                proc_mem_mb,
            },
            battery_level,
            battery_charging,
            disk_percent,
        }
    }

    fn sample_disk(&mut self) -> Option<f32> {
        self.disks.refresh(false);
        let mount = self.disk_mount.as_deref()?;
        let disk = self
            .disks
            .list()
            .iter()
            .find(|disk| disk.mount_point() == mount)?;
        let total = disk.total_space();
        if total == 0 {
            return None;
        }
        let used = total.saturating_sub(disk.available_space());
        Some((used as f64 * 100.0 / total as f64) as f32)
    }
}

fn bytes_to_mb(bytes: u64) -> Option<f32> {
    (bytes > 0).then(|| (bytes as f64 / (1024.0 * 1024.0)) as f32)
}

/// Picks the disk containing `cwd`, falling back to the first reported disk.
fn pick_disk_mount(disks: &Disks, cwd: Option<&Path>) -> Option<PathBuf> {
    if let Some(cwd) = cwd {
        let best = disks
            .list()
            .iter()
            .filter(|disk| cwd.starts_with(disk.mount_point()))
            .max_by_key(|disk| disk.mount_point().as_os_str().len());
        if let Some(disk) = best {
            return Some(disk.mount_point().to_path_buf());
        }
    }
    disks
        .list()
        .first()
        .map(|disk| disk.mount_point().to_path_buf())
}

/// Sums CPU and RSS over `root` and every descendant process (browsers included) in O(N).
fn process_tree_usage(system: &System, root: Pid) -> (Option<f32>, Option<f32>) {
    let processes = system.processes();
    let mut children: HashMap<Pid, Vec<Pid>> = HashMap::new();
    for (pid, process) in processes {
        if let Some(parent) = process.parent() {
            children.entry(parent).or_default().push(*pid);
        }
    }

    let mut visited = HashSet::from([root]);
    let mut queue = VecDeque::from([root]);
    let mut cpu = 0.0_f32;
    let mut mem_bytes = 0_u64;
    let mut found = false;

    while let Some(pid) = queue.pop_front() {
        if let Some(process) = processes.get(&pid) {
            found = true;
            cpu += process.cpu_usage();
            mem_bytes = mem_bytes.saturating_add(process.memory());
        }
        if let Some(kids) = children.get(&pid) {
            for &kid in kids {
                if visited.insert(kid) {
                    queue.push_back(kid);
                }
            }
        }
    }

    if !found {
        return (None, None);
    }
    (Some(cpu), Some(bytes_to_mb(mem_bytes).unwrap_or(0.0)))
}

fn read_linux_battery() -> (Option<u8>, Option<bool>) {
    let power_dir = Path::new("/sys/class/power_supply");
    let Ok(entries) = fs::read_dir(power_dir) else {
        return (None, None);
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    // Prefer the real fuel gauge (bq27xxx) over PMIC approximations such as
    // qcom-battery, which can report a wildly different state of charge.
    entries.sort_by_key(|entry| {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("bq27") {
            0
        } else if name.contains("battery") {
            1
        } else {
            2
        }
    });
    for entry in entries {
        let path = entry.path();
        let is_battery = fs::read_to_string(path.join("type"))
            .map(|t| t.trim() == "Battery")
            .unwrap_or(false);
        if !is_battery {
            continue;
        }
        let level = fs::read_to_string(path.join("capacity"))
            .ok()
            .and_then(|s| s.trim().parse::<u8>().ok())
            .map(|v| v.min(100));
        let charging = fs::read_to_string(path.join("status"))
            .ok()
            .map(|s| matches!(s.trim(), "Charging" | "Full"));
        if level.is_some() || charging.is_some() {
            return (level, charging);
        }
    }
    (None, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_platform_non_empty() {
        let plat = host_platform();
        assert!(!plat.is_empty());
        assert!(plat.len() >= 4);
    }

    #[test]
    fn host_monitor_reports_memory_and_cpu() {
        let mut monitor = HostMonitor::new();
        std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
        let sample = monitor.sample(0, 4, 8);
        assert!(sample.capacity.mem_total_mb.unwrap_or(0.0) > 0.0);
        assert!(sample.capacity.mem_avail_mb.is_some());
        assert!(sample.capacity.cpu_percent.is_some());
        assert!(sample.capacity.proc_mem_mb.unwrap_or(0.0) > 0.0);

        let cached_sample = monitor.sample(1, 4, 8);
        assert_eq!(
            cached_sample.capacity.proc_mem_mb,
            sample.capacity.proc_mem_mb
        );
    }
}
