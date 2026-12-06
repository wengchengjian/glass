//! In-process rolling performance statistics for `/api/performance`.
//!
//! HTTP requests are aggregated per normalized route (numeric path segments become
//! `:id`) with a bounded sample window, so the settings page can show hot spots and
//! slow calls without an external tracing stack.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{Value, json};

/// Samples kept per route.
const MAX_SAMPLES: usize = 512;
/// Slow-call log capacity.
const MAX_SLOW: usize = 100;
/// Calls at or above this duration (ms) land in the slow log.
pub const SLOW_THRESHOLD_MS: f64 = 500.0;
/// Process-memory samples retained for the performance panel (10 minutes at 10s).
pub const MEMORY_HISTORY: usize = 60;
/// Interval between process-memory samples.
pub const MEMORY_SAMPLE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10);

#[derive(Debug, Clone)]
struct Sample {
    ms: f64,
    ok: bool,
    at: u64,
}

/// One aggregated route row returned by `/api/performance`.
#[derive(Debug, Clone, Serialize)]
pub struct PerfSpan {
    /// Normalized route name (e.g. `/api/accounts/:id/comparables`).
    pub name: String,
    /// Number of recorded calls.
    pub count: u64,
    /// Number of calls that returned 4xx/5xx.
    pub errors: u64,
    /// Sum of all call durations.
    pub total_ms: f64,
    /// Mean duration.
    pub avg_ms: f64,
    /// Median duration.
    pub p50_ms: f64,
    /// 95th percentile duration.
    pub p95_ms: f64,
    /// 99th percentile duration.
    pub p99_ms: f64,
    /// Slowest recorded call.
    pub max_ms: f64,
    /// Most recent call duration.
    pub last_ms: f64,
    /// Epoch seconds of the most recent call.
    pub last_at: u64,
}

/// One slow-call event.
#[derive(Debug, Clone, Serialize)]
pub struct SlowEvent {
    /// Route name.
    pub name: String,
    /// Duration in milliseconds.
    pub ms: f64,
    /// Whether it succeeded.
    pub ok: bool,
    /// Epoch seconds.
    pub at: u64,
}

/// One process-memory sample.
#[derive(Debug, Clone, Serialize)]
pub struct MemorySample {
    /// Epoch seconds when the sample was taken.
    pub at: u64,
    /// Resident set size in MiB.
    pub rss_mb: f64,
    /// Peak resident set size since process start, in MiB.
    pub rss_peak_mb: f64,
    /// `[heap]` resident MiB.
    pub heap_mb: f64,
    /// Anonymous non-heap mappings (glibc arenas, thread-local scratch) in MiB.
    pub anon_mb: f64,
    /// SQLite database file mappings (`*.db`, `-wal`, `-shm`) in MiB.
    pub db_mb: f64,
    /// Executable and shared-library file mappings in MiB.
    pub file_mb: f64,
    /// Stack, vdso, and other mappings in MiB.
    pub other_mb: f64,
}

/// Resident bytes attributed to one kind of mapping.
#[derive(Debug, Default, Clone, Copy)]
struct MemoryBreakdown {
    heap_kb: u64,
    anon_kb: u64,
    db_kb: u64,
    file_kb: u64,
    other_kb: u64,
}

/// Rolling in-process registry shared by the router middleware and `/api/performance`.
#[derive(Debug)]
pub struct PerfRegistry {
    spans: Mutex<BTreeMap<String, VecDeque<Sample>>>,
    slow: Mutex<VecDeque<SlowEvent>>,
    memory: Mutex<VecDeque<MemorySample>>,
}

impl Default for PerfRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl PerfRegistry {
    /// Creates an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self {
            spans: Mutex::new(BTreeMap::new()),
            slow: Mutex::new(VecDeque::new()),
            memory: Mutex::new(VecDeque::new()),
        }
    }

    /// Appends one process-memory sample, keeping the newest [`MEMORY_HISTORY`] points.
    pub fn sample_memory(&self) {
        let (rss_kb, peak_kb, _threads) = read_linux_process_stats();
        let breakdown = read_memory_breakdown();
        let sample = MemorySample {
            at: epoch_secs(),
            rss_mb: kb_to_mb(rss_kb),
            rss_peak_mb: kb_to_mb(peak_kb),
            heap_mb: kb_to_mb(breakdown.heap_kb),
            anon_mb: kb_to_mb(breakdown.anon_kb),
            db_mb: kb_to_mb(breakdown.db_kb),
            file_mb: kb_to_mb(breakdown.file_kb),
            other_mb: kb_to_mb(breakdown.other_kb),
        };
        if let Ok(mut history) = self.memory.lock() {
            if history.len() >= MEMORY_HISTORY {
                history.pop_front();
            }
            history.push_back(sample);
        }
    }

    /// Returns the retained process-memory samples, oldest first.
    #[must_use]
    pub fn memory_history(&self) -> Vec<MemorySample> {
        self.memory
            .lock()
            .map(|history| history.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Records one finished call.
    pub fn record(&self, name: &str, ms: f64, ok: bool) {
        if !ms.is_finite() || ms < 0.0 {
            return;
        }
        let at = epoch_secs();
        if let Ok(mut spans) = self.spans.lock() {
            let queue = spans.entry(name.to_owned()).or_default();
            if queue.len() >= MAX_SAMPLES {
                queue.pop_front();
            }
            queue.push_back(Sample { ms, ok, at });
        }
        if ms >= SLOW_THRESHOLD_MS
            && let Ok(mut slow) = self.slow.lock()
        {
            if slow.len() >= MAX_SLOW {
                slow.pop_back();
            }
            slow.push_front(SlowEvent {
                name: name.to_owned(),
                ms,
                ok,
                at,
            });
        }
    }

    /// Records a `db:{op}` database query duration span.
    pub fn record_db(&self, op: &str, ms: f64, ok: bool) {
        self.record(&format!("db:{op}"), ms, ok);
    }

    /// Executes `f` and records its wall-clock latency under `db:{op}`.
    ///
    /// # Errors
    ///
    /// Propagates the error returned by `f` after recording `ok = false`.
    pub async fn time_db<T, E, F>(&self, op: &str, f: F) -> Result<T, E>
    where
        F: AsyncFnOnce() -> Result<T, E>,
    {
        let started = std::time::Instant::now();
        let res = f().await;
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        self.record_db(op, ms, res.is_ok());
        res
    }

    /// Returns `(spans newest data first? no—name sorted, slow events, total samples)`.
    #[must_use]
    pub fn snapshot(&self) -> (Vec<PerfSpan>, Vec<SlowEvent>, u64) {
        let mut out = Vec::new();
        let mut total = 0_u64;
        if let Ok(spans) = self.spans.lock() {
            for (name, samples) in spans.iter() {
                if samples.is_empty() {
                    continue;
                }
                let mut values: Vec<f64> = samples.iter().map(|sample| sample.ms).collect();
                values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                let count = samples.len() as u64;
                let errors = samples.iter().filter(|sample| !sample.ok).count() as u64;
                let total_ms: f64 = values.iter().sum();
                let last = samples.back().expect("non-empty");
                total += count;
                out.push(PerfSpan {
                    name: name.clone(),
                    count,
                    errors,
                    total_ms,
                    avg_ms: total_ms / count as f64,
                    p50_ms: percentile(&values, 50.0),
                    p95_ms: percentile(&values, 95.0),
                    p99_ms: percentile(&values, 99.0),
                    max_ms: values.last().copied().unwrap_or(0.0),
                    last_ms: last.ms,
                    last_at: last.at,
                });
            }
        }
        let slow = self
            .slow
            .lock()
            .map(|slow| slow.iter().cloned().collect())
            .unwrap_or_default();
        (out, slow, total)
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = (p / 100.0) * (sorted.len().saturating_sub(1)) as f64;
    let idx = rank.round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// Returns process RSS / thread count for the performance panel.
///
/// Reads `/proc/self/status` directly instead of constructing a fresh `sysinfo::System`
/// and enumerating every process: the full refresh costs ~50ms on this host and made
/// the performance panel itself the slowest route in its own hot-spot table.
#[must_use]
pub fn process_snapshot() -> Value {
    let (rss_kb, peak_kb, threads) = read_linux_process_stats();
    json!({
        "rss_mb": kb_to_mb(rss_kb),
        "rss_peak_mb": kb_to_mb(peak_kb),
        // CPU is intentionally not sampled here: a single sysinfo refresh always reports
        // 0% and wall-clock CPU sampling would need background state just for this field.
        "cpu_percent": 0.0,
        "threads": threads,
    })
}

fn kb_to_mb(kb: u64) -> f64 {
    ((kb as f64 / 1024.0) * 10.0).round() / 10.0
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy)]
enum MemKind {
    Heap,
    Anon,
    Db,
    File,
    Other,
}

#[cfg(target_os = "linux")]
fn classify_mapping(path: &str) -> MemKind {
    if path == "[heap]" {
        MemKind::Heap
    } else if path.starts_with("[anon") || path.is_empty() {
        MemKind::Anon
    } else if path.ends_with(".db") || path.ends_with(".db-wal") || path.ends_with(".db-shm") {
        MemKind::Db
    } else if path.starts_with('/') {
        MemKind::File
    } else {
        MemKind::Other
    }
}

/// Parses one `/proc/self/smaps` mapping header into its resident category.
#[cfg(target_os = "linux")]
fn parse_smaps_header(line: &str) -> Option<MemKind> {
    let mut parts = line.split_whitespace();
    let range = parts.next()?;
    let (start, _end) = range.split_once('-')?;
    if start.is_empty() || !start.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return None;
    }
    let perms = parts.next()?;
    if perms.len() < 3 {
        return None;
    }
    let _offset = parts.next()?;
    let _dev = parts.next()?;
    let _inode = parts.next()?;
    let path = parts.collect::<Vec<_>>().join(" ");
    Some(classify_mapping(&path))
}

#[cfg(target_os = "linux")]
fn read_memory_breakdown() -> MemoryBreakdown {
    let Ok(smaps) = std::fs::read_to_string("/proc/self/smaps") else {
        return MemoryBreakdown::default();
    };
    let mut out = MemoryBreakdown::default();
    let mut kind = MemKind::Other;
    for line in smaps.lines() {
        if let Some(next) = parse_smaps_header(line) {
            kind = next;
            continue;
        }
        let Some(rest) = line.strip_prefix("Rss:") else {
            continue;
        };
        let kb = rest
            .split_whitespace()
            .next()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0);
        match kind {
            MemKind::Heap => out.heap_kb += kb,
            MemKind::Anon => out.anon_kb += kb,
            MemKind::Db => out.db_kb += kb,
            MemKind::File => out.file_kb += kb,
            MemKind::Other => out.other_kb += kb,
        }
    }
    out
}

#[cfg(not(target_os = "linux"))]
fn read_memory_breakdown() -> MemoryBreakdown {
    MemoryBreakdown::default()
}

#[cfg(target_os = "linux")]
fn read_linux_process_stats() -> (u64, u64, u32) {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let mut rss_kb: u64 = 0;
    let mut peak_kb: u64 = 0;
    let mut threads: u32 = 0;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            rss_kb = rest
                .split_whitespace()
                .next()
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("VmHWM:") {
            peak_kb = rest
                .split_whitespace()
                .next()
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("Threads:") {
            threads = rest
                .split_whitespace()
                .next()
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
        }
    }
    (rss_kb, peak_kb, threads)
}

#[cfg(not(target_os = "linux"))]
fn read_linux_process_stats() -> (u64, u64, u32) {
    (0, 0, 0)
}

/// Normalizes a request path into a bounded low-cardinality metric name.
#[must_use]
pub fn normalize_path(path: &str) -> String {
    if path.starts_with("/static/") {
        return "/static".to_owned();
    }
    let mut out = String::new();
    for (index, part) in path.split('/').filter(|part| !part.is_empty()).enumerate() {
        if index >= 4 {
            break;
        }
        out.push('/');
        if part.chars().all(|ch| ch.is_ascii_digit()) {
            out.push_str(":id");
        } else {
            out.push_str(part);
        }
    }
    if out.is_empty() { "/".to_owned() } else { out }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentile_and_normalization() {
        assert_eq!(
            normalize_path("/api/accounts/12345/comparables"),
            "/api/accounts/:id/comparables"
        );
        assert_eq!(normalize_path("/static/assets/index-abc.js"), "/static");
        assert_eq!(percentile(&[1.0, 2.0, 3.0], 50.0), 2.0);
    }

    #[test]
    fn records_and_aggregates() {
        let registry = PerfRegistry::new();
        registry.record("/api/test", 10.0, true);
        registry.record("/api/test", 20.0, false);
        let (spans, _, total) = registry.snapshot();
        assert_eq!(total, 2);
        assert_eq!(spans[0].count, 2);
        assert_eq!(spans[0].errors, 1);
        assert_eq!(spans[0].avg_ms, 15.0);
    }

    #[tokio::test]
    async fn time_db_records_prefixed_span_and_errors() {
        let registry = PerfRegistry::new();
        let ok_res: Result<i32, &str> = registry.time_db("catalog_stats", async || Ok(42)).await;
        assert_eq!(ok_res.unwrap(), 42);
        let err_res: Result<i32, &str> = registry
            .time_db("catalog_stats", async || Err("boom"))
            .await;
        assert!(err_res.is_err());

        let (spans, _, _) = registry.snapshot();
        let db_span = spans
            .iter()
            .find(|s| s.name == "db:catalog_stats")
            .expect("db span recorded");
        assert_eq!(db_span.count, 2);
        assert_eq!(db_span.errors, 1);
    }

    #[test]
    fn memory_history_is_bounded_and_newest_last() {
        let registry = PerfRegistry::new();
        for _ in 0..MEMORY_HISTORY + 5 {
            registry.sample_memory();
        }
        let history = registry.memory_history();
        assert_eq!(history.len(), MEMORY_HISTORY);
        assert!(history.windows(2).all(|pair| pair[0].at <= pair[1].at));
        assert!(history.iter().all(|sample| sample.rss_mb >= 0.0));
    }
}
