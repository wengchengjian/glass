//! Shared runtime DTOs and the pure source-health state machine.
//!
//! The SeaORM runtime exposes these types so master routes stay independent of
//! the storage backend.

use glass_proto::TaskType;
use serde::Serialize;

/// Session row resolved from `runtime.db::user_sessions` (user activity/role is checked via `CatalogDb`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeSessionRow {
    /// SHA-256 hex digest of the session cookie token.
    pub token_hash: String,
    /// User primary key in `catalog.db::users` (no cross-DB FK).
    pub user_id: i64,
    /// Absolute session expiry timestamp (`YYYY-MM-DD HH:MM:SS`).
    pub expires_at: String,
    /// Last activity timestamp, used for the idle timeout.
    pub last_seen_at: String,
    /// SHA-256 of the passive browser fingerprint bound at first use.
    pub fingerprint_hash: Option<String>,
}

/// Result of updating tenant scan heuristics for one list request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantScanOutcome {
    /// Whether this request crossed the sequential-page threshold.
    pub flagged: bool,
    /// Cooldown applied by this request (seconds), otherwise the existing one.
    pub cooldown_secs: i64,
    /// Pages seen in the current burst window.
    pub pages: i64,
    /// Rows seen in the current burst window.
    pub rows: i64,
    /// Largest offset requested in the window.
    pub max_offset: i64,
}

/// Input row for `runtime.db::audit_events`.
#[derive(Debug, Clone)]
pub struct NewAuditEvent<'a> {
    /// Authenticated user primary key, when the actor was signed in.
    pub actor_id: Option<i64>,
    /// Username (or attempted username for failed logins).
    pub actor: &'a str,
    /// Role at the time of the action.
    pub role: &'a str,
    /// Action slug (`login`, `reauth`, `device-approve`, `quota-limit`, ...).
    pub action: &'a str,
    /// Affected object or endpoint.
    pub target: &'a str,
    /// Normalized client IP.
    pub ip: &'a str,
    /// Device registry record ID (never the raw device id).
    pub device_record: Option<i64>,
    /// Outcome (`ok`, `denied`, `error`).
    pub result: &'a str,
    /// JSON metadata encoded as text.
    pub meta: &'a str,
}

/// Aggregated tenant activity for the admin audit report.
#[derive(Debug, Clone, Serialize)]
pub struct TenantActivityRow {
    /// Tenant username.
    pub actor: String,
    /// Action slug.
    pub action: String,
    /// Number of events in the window.
    pub count: i64,
    /// Most recent event timestamp.
    pub last_ts: String,
}

/// One audit row resolved from `runtime.db::audit_events`.
#[derive(Debug, Clone, Serialize)]
pub struct AuditEventRow {
    /// Monotonic row id.
    pub id: i64,
    /// UTC timestamp (`YYYY-MM-DD HH:MM:SS`).
    pub ts: String,
    /// Actor user primary key when known.
    pub actor_id: Option<i64>,
    /// Username or attempted username.
    pub actor: String,
    /// Role at the time of the action.
    pub role: String,
    /// Action slug.
    pub action: String,
    /// Affected object or endpoint.
    pub target: String,
    /// Normalized client IP.
    pub ip: String,
    /// Device registry record ID.
    pub device_record: Option<i64>,
    /// Outcome (`ok`, `denied`, `error`).
    pub result: String,
    /// Parsed JSON metadata.
    pub meta: serde_json::Value,
}

/// Specification used to enqueue a crawl task into `runtime.db`.
#[derive(Debug, Clone)]
pub struct NewTask {
    /// Kind of crawl task.
    pub task_type: TaskType,
    /// Optional deduplication key; skips enqueue when a `pending` or `leased` match exists.
    pub dedupe_key: Option<String>,
    /// Source slug (`demo-market`, `demo-exchange`).
    pub source: String,
    /// Target grouping key (`{source}:{game_id}:{platform}`).
    pub target_key: String,
    /// Serialized task payload JSON.
    pub payload_json: String,
    /// Scheduling priority (higher value is leased first).
    pub priority: i32,
    /// Optional credential identifier enforcing sticky worker affinity.
    pub credential_id: Option<String>,
    /// Maximum execution attempts before permanently failing.
    pub max_attempts: u32,
    /// Optional earliest execution timestamp (`YYYY-MM-DD HH:MM:SS` UTC).
    pub not_before: Option<String>,
    /// Whether this task requires an external proxy.
    pub require_proxy: bool,
}

/// Task row leased exclusively to a worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeasedTask {
    /// Database task identifier.
    pub id: i64,
    /// Task type string (`list`, `detail_batch`, etc.).
    pub task_type: String,
    /// Source slug.
    pub source: String,
    /// Serialized payload JSON.
    pub payload_json: String,
    /// Stable lane key (`small-sweep:demo-market:...`); `None` for legacy rows.
    pub dedupe_key: Option<String>,
    /// Bound credential ID, if any.
    pub credential_id: Option<String>,
    /// Incremented attempt counter after leasing.
    pub attempts: u32,
    /// Maximum attempts configured for this task.
    pub max_attempts: u32,
    /// Lease expiration timestamp (`YYYY-MM-DD HH:MM:SS` UTC).
    pub lease_expires_at: String,
    /// Whether proxy usage is mandatory.
    pub require_proxy: bool,
    /// Task creation timestamp (`YYYY-MM-DD HH:MM:SS` UTC).
    pub created_at: String,
}

/// One live proxy lease reported by a host worker.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProxyLeaseRow {
    /// `<source>:<egress>` key.
    pub proxy_key: String,
    /// Worker holding the lease.
    pub worker_id: String,
    /// Marketplace source.
    pub source: String,
    /// UTC timestamp the lease was first observed.
    pub leased_at: String,
    /// UTC timestamp the provider recycles the IP.
    pub expires_at: String,
    /// Original lease TTL in seconds.
    pub ttl_secs: u32,
    /// Seconds left before the provider recycles the IP.
    pub remaining_secs: i64,
    /// Whether the lease is held exclusively by one logical worker.
    pub exclusive: bool,
}

/// Summary of a registered `glass-host` daemon in `runtime.db`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HostRow {
    /// Unique host ID.
    pub host_id: String,
    /// Display name.
    pub name: String,
    /// Host target platform (`linux-aarch64-musl`, etc.).
    pub platform: String,
    /// Binary version string.
    pub version: String,
    /// Configured minimum logical workers.
    pub min_workers: u32,
    /// Configured maximum logical workers (elastic ceiling).
    pub max_workers: u32,
    /// Active logical workers inside this host.
    pub active_workers: u32,
    /// CPU usage percentage if reported.
    pub cpu_percent: Option<f64>,
    /// Used physical memory in MiB if reported.
    pub mem_used_mb: Option<f64>,
    /// Total physical memory in MiB if reported.
    pub mem_total_mb: Option<f64>,
    /// Available physical memory in MiB if reported.
    pub mem_avail_mb: Option<f64>,
    /// Disk usage percentage if reported.
    pub disk_percent: Option<f64>,
    /// Battery charge percentage if reported.
    pub battery_level: Option<u8>,
    /// Whether external power is connected if reported.
    pub battery_charging: Option<bool>,
    /// Status string (`online`, `degraded`, `offline`).
    pub status: String,
    /// UTC timestamp of last heartbeat.
    pub last_heartbeat: String,
    /// 16-hex machine fingerprint.
    pub machine_id: String,
}

/// Summary of a logical worker inside `runtime.db`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WorkerRow {
    /// Logical worker ID.
    pub worker_id: String,
    /// Owning host ID.
    pub host_id: String,
    /// Worker display name.
    pub name: String,
    /// Platform string.
    pub platform: String,
    /// Version string.
    pub version: String,
    /// JSON list of supported marketplace sources.
    pub supported_sources_json: String,
    /// Current capacity slots.
    pub capacity: u32,
    /// Maximum capacity ceiling.
    pub max_capacity: u32,
    /// Currently running tasks.
    pub active_tasks: u32,
    /// Host CPU usage percentage if reported.
    pub cpu_percent: Option<f64>,
    /// Host used physical memory in MiB if reported.
    pub mem_used_mb: Option<f64>,
    /// Host total physical memory in MiB if reported.
    pub mem_total_mb: Option<f64>,
    /// Host available physical memory in MiB if reported.
    pub mem_avail_mb: Option<f64>,
    /// Daemon process-tree CPU usage percentage if reported.
    pub proc_cpu: Option<f64>,
    /// Daemon process-tree resident memory in MiB if reported.
    pub proc_mem_mb: Option<f64>,
    /// Whether an attached browser helper is currently open.
    pub browser_awake: bool,
    /// Availability status string.
    pub status: String,
    /// Role: `worker` (crawls) or `storage` (reserved, never claims tasks).
    pub node_type: String,
    /// Whether this logical worker is an elastic/ephemeral worker (`true`) or pinned/fallback (`false`).
    pub ephemeral: bool,
    /// UTC timestamp of last heartbeat.
    pub last_heartbeat: String,
}

/// Row counts removed by [`RuntimeDb::prune_history`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PurgeStats {
    /// Finished task rows removed.
    pub tasks: usize,
    /// Crawl event rows removed.
    pub crawl_events: usize,
    /// Worker metric rows removed.
    pub worker_metrics: usize,
    /// Expired proxy lease rows removed.
    pub proxy_leases: usize,
    /// Proxy burn event rows removed.
    pub proxy_fetch_events: usize,
    /// Proxy minute-aggregate rows removed.
    pub proxy_usage_minute: usize,
}

/// Task queue depth snapshot from `runtime.db`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct QueueSummary {
    /// Tasks waiting in `pending`.
    pub pending: u64,
    /// Tasks currently `leased`.
    pub leased: u64,
    /// Tasks marked `completed`.
    pub completed: u64,
    /// Tasks marked `failed`.
    pub failed: u64,
}

/// Full single-task row returned by `/api/tasks/{id}`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TaskDetailRow {
    /// Task ID.
    pub id: i64,
    /// Task type (`list`, `detail_batch`, `warmup`, `check_active`).
    pub task_type: String,
    /// Source slug.
    pub source: String,
    /// Status (`pending`, `leased`, `done`, `dead`, `cancelled`).
    pub status: String,
    /// Execution attempt counter.
    pub attempts: u32,
    /// Execution duration in milliseconds.
    pub duration_ms: Option<u64>,
    /// Last error diagnostic if any.
    pub last_error: Option<String>,
    /// Accumulated per-attempt diagnostic context (including successful attempts).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_context: Option<serde_json::Value>,
    /// Leasing worker ID if any.
    pub lease_owner: Option<String>,
    /// Creation timestamp.
    pub created_at: String,
    /// Last update timestamp.
    pub updated_at: String,
    /// Serialized task payload JSON.
    pub payload_json: String,
    /// Compacted result summary JSON, if the task finished successfully.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result_json: Option<String>,
    /// Whether this task required an egress proxy.
    pub require_proxy: bool,
}

/// Recent task row rendered in `/api/tasks`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TaskListItem {
    /// Task ID.
    pub id: i64,
    /// Task type (`list`, `detail_batch`, `warmup`, `check_active`).
    pub task_type: String,
    /// Source slug.
    pub source: String,
    /// Status (`pending`, `leased`, `done`, `dead`, `cancelled`).
    pub status: String,
    /// Execution attempt counter.
    pub attempts: u32,
    /// Execution duration in milliseconds.
    pub duration_ms: Option<u64>,
    /// Last error diagnostic if any.
    pub last_error: Option<String>,
    /// Accumulated per-attempt diagnostic context for failed/retried tasks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_context: Option<serde_json::Value>,
    /// Leasing worker ID if any.
    pub lease_owner: Option<String>,
    /// Creation timestamp.
    pub created_at: String,
    /// Last update timestamp.
    pub updated_at: String,
    /// Serialized task payload JSON.
    pub payload: String,
}

/// Telemetry event appended to `runtime.db::crawl_events` during batched flushes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrawlEventRow {
    /// Marketplace source slug.
    pub source: String,
    /// Task type (`list`, `detail_batch`, `warmup`, `check_active`).
    pub task_type: String,
    /// Game slug.
    pub game_id: String,
    /// Executing worker ID.
    pub worker_id: String,
    /// Outcome (`ok`, `blocked`, `auth_expired`, `error`).
    pub outcome: String,
    /// Execution latency in milliseconds.
    pub duration_ms: u64,
    /// Number of items scraped or verified.
    pub items_count: u32,
    /// Retry delay hint on blocks.
    pub retry_after_secs: u64,
    /// Broker lease that served this task; `None` for direct/local-pool work.
    pub lease_id: Option<String>,
    /// Public egress identifier (`host:port`) used for this task.
    pub egress: Option<String>,
    /// A/B arm (`adaptive` or `fixed`); `None` for legacy/direct work.
    pub experiment_arm: Option<String>,
    /// Site ceiling interval (ms) applied to this attempt.
    pub ceiling_interval_ms: Option<u64>,
    /// Crawl attempts (pages) made by the host.
    pub raw_pages: u32,
    /// Records accepted by master ingest filters plus inactive updates.
    pub valid_pages: u32,
}

/// Restart-durable proxy burn event appended to `runtime.db::proxy_fetch_events`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProxyFetchEvent {
    /// `extract` for a consumed provider IP, `fail` for a failed attempt, `reuse`
    /// for a broker lease served from an existing egress.
    pub kind: &'static str,
    /// `host` (local provider pool) or `broker` (leader broker).
    pub origin: &'static str,
    /// Number of IPs represented by this event.
    pub count: i64,
    /// Marketplace source slug.
    pub source: Option<String>,
    /// Scheduler lane derived from `tasks.dedupe_key`.
    pub lane: Option<String>,
    /// Task type (`list`, `detail_batch`, `check_active`, `warmup`).
    pub task_type: Option<String>,
    /// Internal game slug.
    pub game_id: Option<String>,
    /// Logical worker that requested the lease.
    pub worker_id: Option<String>,
    /// Public egress identifier (`host:port`).
    pub egress: Option<String>,
    /// Broker lease identifier.
    pub lease_id: Option<String>,
    /// A/B arm that consumed the lease (`adaptive` or `fixed`).
    pub arm: Option<String>,
    /// Task that first used the lease.
    pub task_id: Option<i64>,
    /// Remaining lease TTL at grant time.
    pub ttl_secs: Option<i64>,
}

impl ProxyFetchEvent {
    /// Builds an unattributed host delta (the host reports only counts).
    #[must_use]
    pub fn host_delta(kind: &'static str, count: i64) -> Self {
        Self {
            kind,
            origin: "host",
            count,
            ..Self::default()
        }
    }
}

/// Active source block cooldown row from `runtime.db::block_cooldowns`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BlockCooldownRow {
    /// Marketplace source slug.
    pub source: String,
    /// Consecutive block counter.
    pub consecutive_blocks: i64,
    /// UTC timestamp until which the source stays cooled down.
    pub cooldown_until: String,
    /// UTC timestamp of the last block signal.
    pub last_blocked_at: String,
}

/// Aggregated 1-hour crawl risk and latency summary per source.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SourceRiskStats {
    /// Successful tasks in the last hour.
    pub ok: u64,
    /// challenge blocked tasks in the last hour.
    pub blocked: u64,
    /// Auth-expired or error tasks in the last hour.
    pub errors: u64,
    /// Total scraped/verified items in the last hour.
    pub items: u64,
    /// Median task latency in milliseconds.
    pub p50_ms: f64,
    /// 95th percentile task latency in milliseconds.
    pub p95_ms: f64,
}

/// Consecutive structural failures required before a source is declared broken.
pub const BROKEN_FAILURE_THRESHOLD: u32 = 5;
/// Minimum time between the first structural failure and the broken verdict.
pub const BROKEN_WINDOW_SECS: i64 = 15 * 60;

/// Crawlability state of one marketplace source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceHealthState {
    /// No result has been observed yet.
    Unknown,
    /// The latest observed crawl succeeded.
    Healthy,
    /// Recent structural failures, not yet enough to pause the source.
    Degraded,
    /// The source is structurally uncrawlable and is auto-paused.
    Broken,
}

impl SourceHealthState {
    /// Canonical string stored in SQLite and returned by the API.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Healthy => "healthy",
            Self::Degraded => "degraded",
            Self::Broken => "broken",
        }
    }

    /// Parses a stored state, defaulting unknown values to [`Self::Unknown`].
    #[must_use]
    pub(crate) fn from_db(raw: &str) -> Self {
        match raw {
            "healthy" => Self::Healthy,
            "degraded" => Self::Degraded,
            "broken" => Self::Broken,
            _ => Self::Unknown,
        }
    }
}

/// One `runtime.db::source_health` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SourceHealthRow {
    /// Marketplace source slug.
    pub source: String,
    /// Current crawlability state.
    pub state: SourceHealthState,
    /// Latest structural failure reason (`blocked`, `fatal`, `auth_expired`, empty).
    pub reason: String,
    /// Consecutive structural failures since the last success.
    pub consecutive_failures: u32,
    /// When the current state began.
    pub state_since: String,
    /// First structural failure in the current run.
    pub first_failure_at: Option<String>,
    /// Most recent structural failure.
    pub last_failure_at: Option<String>,
    /// Most recent successful crawl.
    pub last_success_at: Option<String>,
    /// Last update timestamp.
    pub updated_at: String,
}

/// One observed crawl signal for a source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceHealthSignal {
    /// A real crawl completed and its payload was accepted.
    Success,
    /// A structural failure (challenge or fatal parse/request error).
    Failure {
        /// Failure kind (`blocked` or `fatal`).
        reason: String,
    },
    /// The bound credential expired; this does not auto-pause the source.
    AuthExpired,
}

/// Computes the next health row. Pure, so the transition is testable with fixed timestamps.
///
/// `window_cutoff` is `now - BROKEN_WINDOW_SECS`; a run becomes broken only when its first
/// failure is at or before that cutoff.
#[must_use]
pub fn next_source_health(
    source: &str,
    current: Option<&SourceHealthRow>,
    signal: &SourceHealthSignal,
    now: &str,
    window_cutoff: &str,
) -> SourceHealthRow {
    let previous_state = current.map_or(SourceHealthState::Unknown, |row| row.state);
    let mut row = current.cloned().unwrap_or(SourceHealthRow {
        source: source.to_owned(),
        state: SourceHealthState::Unknown,
        reason: String::new(),
        consecutive_failures: 0,
        state_since: now.to_owned(),
        first_failure_at: None,
        last_failure_at: None,
        last_success_at: None,
        updated_at: now.to_owned(),
    });
    row.source = source.to_owned();
    row.updated_at = now.to_owned();

    match signal {
        SourceHealthSignal::Success => {
            row.state = SourceHealthState::Healthy;
            row.reason.clear();
            row.consecutive_failures = 0;
            row.first_failure_at = None;
            row.last_success_at = Some(now.to_owned());
            if previous_state != SourceHealthState::Healthy {
                row.state_since = now.to_owned();
            }
        }
        SourceHealthSignal::Failure { reason } => {
            row.consecutive_failures = row.consecutive_failures.saturating_add(1);
            row.last_failure_at = Some(now.to_owned());
            if row.first_failure_at.is_none() {
                row.first_failure_at = Some(now.to_owned());
            }
            row.reason.clone_from(reason);
            if previous_state != SourceHealthState::Broken {
                let window_elapsed = row
                    .first_failure_at
                    .as_deref()
                    .is_some_and(|first| first <= window_cutoff);
                let next = if row.consecutive_failures >= BROKEN_FAILURE_THRESHOLD && window_elapsed
                {
                    SourceHealthState::Broken
                } else {
                    SourceHealthState::Degraded
                };
                if next != previous_state {
                    row.state_since = now.to_owned();
                }
                row.state = next;
            }
        }
        SourceHealthSignal::AuthExpired => {
            row.reason = "auth_expired".to_owned();
            if previous_state != SourceHealthState::Broken {
                if previous_state != SourceHealthState::Degraded {
                    row.state_since = now.to_owned();
                }
                row.state = SourceHealthState::Degraded;
            }
        }
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failure(reason: &str, now: &str, cutoff: &str) -> SourceHealthRow {
        next_source_health(
            "demo-exchange",
            None,
            &SourceHealthSignal::Failure {
                reason: reason.to_owned(),
            },
            now,
            cutoff,
        )
    }

    #[test]
    fn first_failure_is_degraded_not_broken() {
        let row = failure("fatal", "2026-12-04 12:00:00", "2026-12-04 11:45:00");
        assert_eq!(row.state, SourceHealthState::Degraded);
        assert_eq!(row.consecutive_failures, 1);
        assert_eq!(row.first_failure_at.as_deref(), Some("2026-12-04 12:00:00"));
    }

    #[test]
    fn threshold_requires_the_window_to_elapse() {
        let now = "2026-12-04 12:00:00";
        let cutoff = "2026-12-04 11:45:00";
        let mut row = failure("fatal", now, cutoff);
        for _ in 1..BROKEN_FAILURE_THRESHOLD {
            row = next_source_health(
                "demo-exchange",
                Some(&row),
                &SourceHealthSignal::Failure {
                    reason: "fatal".to_owned(),
                },
                now,
                cutoff,
            );
        }
        assert_eq!(row.consecutive_failures, BROKEN_FAILURE_THRESHOLD);
        assert_eq!(row.state, SourceHealthState::Degraded);

        let later = "2026-12-04 12:16:00";
        let later_cutoff = "2026-12-04 12:01:00";
        row = next_source_health(
            "demo-exchange",
            Some(&row),
            &SourceHealthSignal::Failure {
                reason: "fatal".to_owned(),
            },
            later,
            later_cutoff,
        );
        assert_eq!(row.state, SourceHealthState::Broken);
        assert_eq!(row.reason, "fatal");
    }

    #[test]
    fn success_clears_a_broken_source() {
        let row = SourceHealthRow {
            source: "demo-exchange".to_owned(),
            state: SourceHealthState::Broken,
            reason: "blocked".to_owned(),
            consecutive_failures: 9,
            state_since: "2026-12-04 12:00:00".to_owned(),
            first_failure_at: Some("2026-12-04 12:00:00".to_owned()),
            last_failure_at: Some("2026-12-04 12:10:00".to_owned()),
            last_success_at: None,
            updated_at: "2026-12-04 12:10:00".to_owned(),
        };
        let next = next_source_health(
            "demo-exchange",
            Some(&row),
            &SourceHealthSignal::Success,
            "2026-12-04 12:20:00",
            "2026-12-04 12:05:00",
        );
        assert_eq!(next.state, SourceHealthState::Healthy);
        assert_eq!(next.consecutive_failures, 0);
        assert!(next.first_failure_at.is_none());
        assert_eq!(next.last_success_at.as_deref(), Some("2026-12-04 12:20:00"));
    }

    #[test]
    fn auth_expired_degrades_but_does_not_break() {
        let row = SourceHealthRow {
            source: "demo-exchange".to_owned(),
            state: SourceHealthState::Degraded,
            reason: "fatal".to_owned(),
            consecutive_failures: 8,
            state_since: "2026-12-04 12:00:00".to_owned(),
            first_failure_at: Some("2026-12-04 12:00:00".to_owned()),
            last_failure_at: Some("2026-12-04 12:10:00".to_owned()),
            last_success_at: None,
            updated_at: "2026-12-04 12:10:00".to_owned(),
        };
        let next = next_source_health(
            "demo-exchange",
            Some(&row),
            &SourceHealthSignal::AuthExpired,
            "2026-12-04 12:20:00",
            "2026-12-04 12:05:00",
        );
        assert_eq!(next.state, SourceHealthState::Degraded);
        assert_eq!(next.reason, "auth_expired");
        assert_eq!(next.consecutive_failures, 8);
    }

    #[test]
    fn broken_stays_broken_until_success() {
        let row = SourceHealthRow {
            source: "demo-exchange".to_owned(),
            state: SourceHealthState::Broken,
            reason: "blocked".to_owned(),
            consecutive_failures: 5,
            state_since: "2026-12-04 12:00:00".to_owned(),
            first_failure_at: Some("2026-12-04 11:40:00".to_owned()),
            last_failure_at: Some("2026-12-04 12:00:00".to_owned()),
            last_success_at: None,
            updated_at: "2026-12-04 12:00:00".to_owned(),
        };
        let next = next_source_health(
            "demo-exchange",
            Some(&row),
            &SourceHealthSignal::Failure {
                reason: "blocked".to_owned(),
            },
            "2026-12-04 12:30:00",
            "2026-12-04 12:15:00",
        );
        assert_eq!(next.state, SourceHealthState::Broken);
        assert_eq!(next.state_since, "2026-12-04 12:00:00");
    }
}
