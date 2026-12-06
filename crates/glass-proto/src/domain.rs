//! Shared cluster domain types shared between `glass-master`, `glass-host`, and storage.

use serde::{Deserialize, Serialize};

use crate::ids::{CredentialId, HostId, Source, TaskId, WorkerId};

/// Kind of crawl task queued in `runtime.db` and leased to a worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskType {
    /// Fetch a paginated listing page for a `(source, game_id, platform)`.
    List,
    /// Fetch full details (and active status) for a batch of product IDs.
    DetailBatch,
    /// Run browser warmup / session refresh for a source.
    Warmup,
    /// Lightweight active/sold status verification batch.
    CheckActive,
}

impl TaskType {
    /// Returns the canonical snake_case string used in SQLite storage.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::List => "list",
            Self::DetailBatch => "detail_batch",
            Self::Warmup => "warmup",
            Self::CheckActive => "check_active",
        }
    }
}

/// Lifecycle state of a task inside `runtime.db`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    /// Waiting in queue to be leased.
    Pending,
    /// Currently leased to an active worker.
    Leased,
    /// Finished successfully.
    Completed,
    /// Permanently failed after exhausting attempts.
    Failed,
    /// Cancelled before completion.
    Cancelled,
}

impl TaskStatus {
    /// Returns the canonical snake_case string used in SQLite storage.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Leased => "leased",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

/// Availability status of a host or worker node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeStatus {
    /// Node is connected and accepting work.
    Online,
    /// Node is running with reduced capacity or warnings.
    Degraded,
    /// Node is finishing in-flight tasks and will not accept new work.
    Draining,
    /// Node heartbeat timed out or disconnected cleanly.
    Offline,
}

impl NodeStatus {
    /// Returns the canonical snake_case string used in SQLite storage.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Online => "online",
            Self::Degraded => "degraded",
            Self::Draining => "draining",
            Self::Offline => "offline",
        }
    }
}

/// Point-in-time capacity and host resource snapshot reported in heartbeats.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CapacitySnapshot {
    /// Current dynamic concurrency slot limit.
    pub capacity: u32,
    /// Configured maximum slot ceiling.
    pub max_capacity: u32,
    /// Currently executing tasks.
    pub active_tasks: u32,
    /// Total CPU utilization percentage (`0.0..=100.0`).
    pub cpu_percent: Option<f32>,
    /// Used physical memory in MiB.
    pub mem_used_mb: Option<f32>,
    /// Total physical memory in MiB.
    pub mem_total_mb: Option<f32>,
    /// Available physical memory in MiB.
    pub mem_avail_mb: Option<f32>,
    /// CPU usage of the host daemon process tree (including browsers), in percent.
    #[serde(default)]
    pub proc_cpu: Option<f32>,
    /// Resident memory of the host daemon process tree (including browsers), in MiB.
    #[serde(default)]
    pub proc_mem_mb: Option<f32>,
}

/// Initial registration payload sent when a `glass-host` connects to `glass-master`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostRegistration {
    /// Unique host identifier.
    pub host_id: HostId,
    /// Human-readable host name.
    pub name: String,
    /// OS/arch target string (e.g. `linux-aarch64-musl`).
    pub platform: String,
    /// Running binary version.
    pub version: String,
    /// Minimum logical worker count managed by this host.
    pub min_workers: u32,
    /// Maximum logical worker count managed by this host.
    pub max_workers: u32,
    /// Stable hardware/machine fingerprint.
    pub machine_id: String,
}

/// Rolling proxy-pool usage statistics reported by a host.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProxyPoolStats {
    /// Successful dynamic proxy fetches.
    pub fetches: u64,
    /// Lease requests served from the local cache.
    pub cache_hits: u64,
    /// Failed provider fetch attempts.
    pub failures: u64,
    /// Successful fetches in the last hour.
    pub fetches_1h: u64,
    /// Successful fetches in the last 24 hours.
    pub fetches_24h: u64,
    /// Successful fetches per source in the last hour.
    pub fetches_by_source_1h: std::collections::BTreeMap<String, u64>,
    /// Successful fetches per source in the last 24 hours.
    pub fetches_by_source_24h: std::collections::BTreeMap<String, u64>,
    /// Successful fetches per task type in the last hour.
    #[serde(default)]
    pub fetches_by_task_type_1h: std::collections::BTreeMap<String, u64>,
    /// Successful fetches per task type in the last 24 hours.
    #[serde(default)]
    pub fetches_by_task_type_24h: std::collections::BTreeMap<String, u64>,
    /// Latest provider surplus quantity, when reported.
    pub surplus: Option<i64>,
    /// Average successful fetches per hour over the last 24 hours.
    pub daily_rate: f64,
    /// Estimated days of remaining quota at the current rate.
    pub est_days: Option<f64>,
    /// Most recent provider error.
    pub last_error: Option<String>,
    /// Provider IPs consumed since the previous heartbeat (durable burn telemetry).
    #[serde(default)]
    pub extractions_delta: u64,
    /// Failed provider fetch attempts since the previous heartbeat.
    #[serde(default)]
    pub failures_delta: u64,
}

/// Periodic host-level telemetry frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostHeartbeat {
    /// Unique host identifier.
    pub host_id: HostId,
    /// Number of active logical workers inside this host process.
    pub active_workers: u32,
    /// Host resource telemetry.
    pub metrics: CapacitySnapshot,
    /// Optional battery percentage (`0..=100`) on mobile devices.
    pub battery_level: Option<u8>,
    /// Whether external power is connected.
    pub battery_charging: Option<bool>,
    /// Disk usage percentage (`0.0..=100.0`).
    pub disk_percent: Option<f32>,
    /// Rolling proxy-pool usage statistics (new hosts only).
    #[serde(default)]
    pub proxy_stats: Option<ProxyPoolStats>,
}

/// Registration payload for a logical worker hosted inside `glass-host`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkerRegistration {
    /// Logical worker identifier.
    pub worker_id: WorkerId,
    /// Owning host identifier.
    pub host_id: HostId,
    /// Display name.
    pub name: String,
    /// OS/arch target string.
    pub platform: String,
    /// Worker version string.
    pub version: String,
    /// Supported sources.
    pub supported_sources: Vec<Source>,
    /// Initial slot capacity.
    pub capacity: u32,
    /// Configured slot ceiling.
    pub max_capacity: u32,
    /// Whether this logical worker was spawned dynamically (`true`) rather than pinned at startup (`false`).
    #[serde(default)]
    pub ephemeral: bool,
}

/// One live short-lived proxy lease reported by a host for ops telemetry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyLeaseInfo {
    /// Logical worker holding the lease.
    pub worker_id: String,
    /// Marketplace source the lease was acquired for.
    pub source: String,
    /// Public exit identifier (`host:port`), never the credential URL.
    pub egress: String,
    /// Seconds left before the provider recycles the IP.
    pub remaining_secs: u64,
    /// Original lease TTL in seconds.
    pub ttl_secs: u64,
    /// Remaining provider quota reported by the last successful fetch, when known.
    #[serde(default)]
    pub surplus: Option<i64>,
    /// Whether this lease is held exclusively by one logical worker (never shared).
    #[serde(default)]
    pub exclusive: bool,
}

/// Periodic per-worker heartbeat frame multiplexed over the host WebSocket.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkerHeartbeat {
    /// Logical worker identifier.
    pub worker_id: WorkerId,
    /// Owning host identifier.
    pub host_id: HostId,
    /// Current capacity and memory snapshot.
    pub metrics: CapacitySnapshot,
    /// Whether an attached browser instance is currently open.
    pub browser_awake: bool,
    /// Currently held proxy leases (empty when the pool is not in use).
    #[serde(default)]
    pub proxy_leases: Vec<ProxyLeaseInfo>,
}

/// Task-specific execution parameters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TaskPayload {
    /// Scrape a single listing page.
    List {
        /// Marketplace source.
        source: Source,
        /// Internal game slug (e.g. `demo`, `demo`).
        game_id: String,
        /// Optional platform qualifier (e.g. `android`, `ios`, or empty).
        platform: String,
        /// 1-based page number.
        page: u32,
        /// Crawl mode (`forward` or `backfill`).
        mode: String,
    },
    /// Fetch details / active status for a batch of product IDs.
    DetailBatch {
        /// Marketplace source.
        source: Source,
        /// Internal game slug.
        game_id: String,
        /// Product IDs in this batch.
        product_ids: Vec<String>,
    },
    /// Refresh browser/session material for a source.
    Warmup {
        /// Marketplace source.
        source: Source,
    },
}

/// Task lease assignment sent from `glass-master` to a logical worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskAssignment {
    /// Assigned task ID.
    pub task_id: TaskId,
    /// Target logical worker within the host.
    pub worker_id: WorkerId,
    /// Task type.
    pub task_type: TaskType,
    /// Execution parameters.
    pub payload: TaskPayload,
    /// Optional credential bound to this task for affinity.
    pub credential_id: Option<CredentialId>,
    /// RFC 3339 or UTC `YYYY-MM-DD HH:MM:SS` deadline for this lease.
    pub lease_expires_at: String,
    /// Whether this task requires an external proxy.
    pub require_proxy: bool,
    /// Operator-configured per-request interval for this source (ms); `None` uses the
    /// host's built-in default. Older hosts ignore the field, older masters omit it.
    #[serde(default)]
    pub rate_ms: Option<u64>,
    /// Whether this source's proxy lease must be held exclusively by this worker.
    /// Older hosts ignore the field, older masters omit it (defaults to shared).
    #[serde(default)]
    pub lease_per_worker: bool,
    /// Scheduler lane derived from `tasks.dedupe_key` (`small-sweep`, `sweep`, ...).
    /// Used only for proxy-use attribution; older hosts ignore it.
    #[serde(default)]
    pub lane: Option<String>,
}

/// Outcome classification reported when a worker finishes a leased task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum TaskOutcome {
    /// Task succeeded cleanly.
    Ok,
    /// Source returned a rate-limit or block challenge signal.
    Blocked {
        /// Suggested minimum cooldown seconds before retrying this source.
        retry_after_secs: u64,
        /// True when the signal is scoped to the proxy egress (challenge window), not
        /// the source as a whole; master then applies only a short cooldown.
        #[serde(default)]
        egress_scoped: bool,
    },
    /// Bound credential returned unauthorized / expired.
    AuthExpired,
    /// Task encountered a non-challenge execution error.
    Error {
        /// Diagnostic error summary.
        message: String,
    },
}

/// Structured diagnostic context captured on the worker when a task fails or hits block.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskErrorContext {
    /// Coarse error category (`proxy`, `blocked`, `auth_expired`, `transient`, `fatal`, `lease_expired`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    /// Execution phase where the failure occurred (`proxy_acquire`, `warmup`, `list`, `detail_batch`, `check_active`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    /// Whether this attempt used (or attempted to use) an egress proxy.
    #[serde(default)]
    pub proxy_used: bool,
    /// Redacted proxy egress endpoint (`host:port`) or `"direct"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub egress: Option<String>,
    /// Proxy broker lease identifier if one was active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_id: Option<String>,
    /// Product ID that failed inside a detail/check batch, if applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_item_id: Option<String>,
    /// Upstream challenge/response signal (`blocked_403`, etc.) when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
    /// Time spent waiting for a proxy lease in milliseconds.
    #[serde(default)]
    pub proxy_wait_ms: u64,
    /// Time spent waiting on rate limiting in milliseconds.
    #[serde(default)]
    pub rate_wait_ms: u64,
    /// Time spent in session warmup in milliseconds.
    #[serde(default)]
    pub warm_ms: u64,
    /// Time spent in HTTP fetch in milliseconds.
    #[serde(default)]
    pub fetch_ms: u64,
    /// Crawl attempts (pages) made by the host for this task.
    #[serde(default)]
    pub raw_pages: u32,
    /// A/B arm of the lease used for this task (`adaptive` or `fixed`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub experiment_arm: Option<String>,
    /// Site ceiling interval (ms) applied to this attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ceiling_interval_ms: Option<u64>,
}

/// Completed task result sent from `glass-host` back to `glass-master`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskResult {
    /// Completed task ID.
    pub task_id: TaskId,
    /// Worker that executed the task.
    pub worker_id: WorkerId,
    /// Classified outcome.
    pub outcome: TaskOutcome,
    /// Execution wall time in milliseconds.
    pub duration_ms: u64,
    /// Number of listings/details extracted.
    pub items_count: u32,
    /// Compact JSON payload containing scraped records.
    pub payload_json: String,
    /// Optional structured failure context attached when `outcome` is not `Ok`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_context: Option<TaskErrorContext>,
    /// Execution phase timing for this attempt, captured for successes as well as
    /// failures. Successes leave `error_kind`/`signal` empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timing: Option<TaskErrorContext>,
}

/// Decrypted credential secret shipped over TLS WebSocket when needed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialSecret {
    /// Cookie header string.
    pub cookie: String,
    /// Optional OAuth/JWT refresh token.
    pub refresh_token: String,
}

/// Versioned credential payload returned to an authorized worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialPayload {
    /// Credential identifier.
    pub credential_id: CredentialId,
    /// Optimistic CAS version number.
    pub version: u64,
    /// Secret values.
    pub secret: CredentialSecret,
}

/// Signed self-update release notice pushed from `glass-master`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseNotice {
    /// Target version string.
    pub version: String,
    /// HTTPS download URL for the platform release bundle.
    pub download_url: String,
    /// Expected lowercase hex SHA-256 digest of the payload.
    pub sha256_hex: String,
    /// Lowercase hex Ed25519 signature over the payload.
    pub ed25519_sig_hex: String,
    /// Lowercase hex ML-DSA-65 signature over the payload (empty for legacy manifests).
    ///
    /// When the host has `update.ml_dsa_public_key_hex` configured, this signature is
    /// required in addition to `ed25519_sig_hex`.
    #[serde(default)]
    pub ml_dsa_sig_hex: String,
}
