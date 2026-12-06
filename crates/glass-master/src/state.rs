//! Shared control-plane state, event broadcast bus, and runtime caches.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, RwLock as StdRwLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{RwLock, Semaphore, broadcast, mpsc, watch};
use tokio::task::JoinHandle;
use tracing::warn;

use glass_core::config::GlassConfig;
use glass_core::crypto::CredentialCipher;
use glass_core::db_sea::{SeaCatalog, SeaCatalogStats as CatalogStats, SeaRuntime};
use glass_core::runtime_models::{CrawlEventRow, ProxyFetchEvent};
use glass_proto::{HostHeartbeat, HostId, MasterMessage, ReleaseNotice, WorkerHeartbeat, WorkerId};

use crate::clock::{Clock, SystemClock};
use crate::metrics::Metrics;

/// Capacity of the advisory SSE channel (task completions and other high-frequency noise).
const EVENTS_CHANNEL_CAPACITY: usize = 512;
/// Capacity of the critical SSE channel; kept small so it never carries task floods.
const CRITICAL_EVENTS_CHANNEL_CAPACITY: usize = 128;
/// Number of recent critical events retained for `Last-Event-ID` replay.
const CRITICAL_EVENT_REPLAY_CAPACITY: usize = 1024;

/// Live server-sent event emitted by `glass-master` to dashboard subscribers.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS), ts(export))]
pub enum MasterEvent {
    /// A leased task finished execution on a logical worker.
    TaskCompleted {
        /// Task identifier.
        task_id: i64,
        /// Worker that executed the task.
        worker_id: String,
        /// Task outcome summary (`ok`, `blocked`, `auth_expired`, `error`).
        outcome: String,
        /// Items ingested or verified.
        items_count: u32,
    },
    /// Connected host count or node status updated.
    HostStatus {
        /// Host identifier.
        host_id: String,
        /// New status (`online`, `offline`).
        status: String,
    },
}

impl MasterEvent {
    /// Advisory events may be dropped for slow SSE clients; everything else is replayed.
    ///
    /// `TaskCompleted` fires once per task and can flood the bus during heavy crawling,
    /// which must never evict `HostStatus` updates.
    #[must_use]
    pub const fn is_critical(&self) -> bool {
        !matches!(self, Self::TaskCompleted { .. })
    }
}

/// Active WebSocket outbound link tagged with a monotonic connection generation ID.
#[derive(Debug, Clone)]
pub struct HostConnection {
    /// Monotonic generation ID preventing ABA disconnect cleanup races.
    pub conn_id: u64,
    /// Outbound frame sender for this host connection.
    pub tx: mpsc::Sender<MasterMessage>,
}

/// Host reply for one admin exec request: `(exit_code, stdout, stderr)`.
pub type ExecOutcome = (i32, String, String);

/// Pending admin exec requests keyed by correlation ID.
pub type ExecWaiters = StdMutex<HashMap<String, tokio::sync::oneshot::Sender<ExecOutcome>>>;

/// Host reply for one on-demand URL analysis: raw detail JSON or an error.
#[derive(Debug, Clone)]
pub struct AnalyzeOutcome {
    /// Raw marketplace detail payload when the fetch succeeded.
    pub raw: Option<serde_json::Value>,
    /// Failure reason when the fetch did not succeed.
    pub error: Option<String>,
}

/// Pending URL-analysis requests keyed by correlation ID.
pub type AnalyzeWaiters = StdMutex<HashMap<String, tokio::sync::oneshot::Sender<AnalyzeOutcome>>>;

/// Bounded sliding-window rate limiter preventing brute-force & CPU DoS without unbounded RAM growth.
#[derive(Debug)]
pub struct LoginRateLimiter {
    max_entries: usize,
    window: Duration,
    max_attempts: usize,
    entries: StdMutex<HashMap<String, (VecDeque<Instant>, Instant)>>,
}

impl LoginRateLimiter {
    /// Creates a rate limiter enforcing at most `max_attempts` per `window` across at most `max_entries` keys.
    #[must_use]
    pub fn new(max_entries: usize, window: Duration, max_attempts: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            window,
            max_attempts: max_attempts.max(1),
            entries: StdMutex::new(HashMap::new()),
        }
    }

    /// Checks whether `key` is permitted and records an attempt when allowed.
    #[must_use]
    pub fn check_and_record(&self, key: &str) -> bool {
        let now = Instant::now();
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());

        if !guard.contains_key(key) && guard.len() >= self.max_entries {
            guard.retain(|_, (hits, last)| {
                while let Some(&front) = hits.front() {
                    if now.saturating_duration_since(front) >= self.window {
                        hits.pop_front();
                    } else {
                        break;
                    }
                }
                !hits.is_empty() && now.saturating_duration_since(*last) < self.window
            });
            if guard.len() >= self.max_entries
                && let Some(oldest_key) = guard
                    .iter()
                    .min_by_key(|(_, (_, last))| *last)
                    .map(|(k, _)| k.clone())
            {
                guard.remove(&oldest_key);
            }
        }

        let (hits, last_seen) = guard
            .entry(key.to_owned())
            .or_insert_with(|| (VecDeque::new(), now));
        while let Some(&front) = hits.front() {
            if now.saturating_duration_since(front) >= self.window {
                hits.pop_front();
            } else {
                break;
            }
        }
        *last_seen = now;
        if hits.len() >= self.max_attempts {
            return false;
        }
        hits.push_back(now);
        true
    }

    /// Returns current tracked key count (for diagnostics & tests).
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Returns `true` when zero rate-limit buckets are tracked.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Progressive delay after repeated login failures for the same username.
///
/// Failures inside `window` are counted. After `max_failures`, each additional failure
/// adds `step` to the delay, capped at `cap`; a successful login clears the counter.
#[derive(Debug)]
pub struct LoginFailureDelay {
    max_failures: u32,
    step: Duration,
    cap: Duration,
    window: Duration,
    entries: StdMutex<HashMap<String, (u32, Instant)>>,
}

impl LoginFailureDelay {
    /// Creates a tracker with the given free-failure budget, step, and cap.
    #[must_use]
    pub fn new(max_failures: u32, step: Duration, cap: Duration) -> Self {
        Self {
            max_failures,
            step,
            cap,
            window: Duration::from_secs(15 * 60),
            entries: StdMutex::new(HashMap::new()),
        }
    }

    /// Records one failed attempt for `key` (resets stale counters outside the window).
    pub fn record_failure(&self, key: &str) {
        let now = Instant::now();
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.entry(key.to_owned()).or_insert((0, now));
        if now.saturating_duration_since(entry.1) > self.window {
            *entry = (0, now);
        }
        entry.0 = entry.0.saturating_add(1);
        entry.1 = now;
    }

    /// Clears the failure counter for `key` after a successful login.
    pub fn record_success(&self, key: &str) {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(key);
    }

    /// Returns how long the next attempt for `key` should wait before verification.
    #[must_use]
    pub fn delay_for(&self, key: &str) -> Duration {
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some((count, last)) = guard.get(key) else {
            return Duration::ZERO;
        };
        if Instant::now().saturating_duration_since(*last) > self.window {
            return Duration::ZERO;
        }
        let extra = count.saturating_sub(self.max_failures);
        if extra == 0 {
            return Duration::ZERO;
        }
        self.step.saturating_mul(extra).min(self.cap)
    }
}

/// Per-account request quota decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaDecision {
    /// Request may proceed.
    Allowed,
    /// Account is cooling down; retry after the returned seconds.
    Limited {
        /// Suggested `Retry-After` value in seconds.
        retry_after_secs: u64,
    },
    /// The account ignored repeated cooldowns; its sessions must be revoked.
    Kick {
        /// Suggested `Retry-After` value in seconds.
        retry_after_secs: u64,
    },
}

#[derive(Debug, Clone, Copy)]
struct QuotaConfig {
    rate_per_sec: f64,
    burst: f64,
}

#[derive(Debug)]
struct QuotaBucket {
    tokens: f64,
    last: Instant,
    cooldown_until: Instant,
    tier: usize,
    strikes: u8,
}

/// Per-account token-bucket quota with escalating cooldowns.
///
/// A normal over-limit response starts a 30s cooldown. Every further request during a
/// cooldown escalates the cooldown (30 → 60 → 120 → 300 → 900s); the third escalated hit
/// asks the caller to revoke the account's sessions (the automation keeps its cookie, so
/// throttling alone cannot stop it).
#[derive(Debug)]
pub struct AccountQuota {
    clock: Arc<dyn Clock>,
    viewer: QuotaConfig,
    tenant: QuotaConfig,
    entries: StdMutex<HashMap<i64, QuotaBucket>>,
}

const QUOTA_COOLDOWNS: [u64; 5] = [30, 60, 120, 300, 900];
const QUOTA_MAX_ENTRIES: usize = 8192;
const QUOTA_KICK_STRIKES: u8 = 3;

impl AccountQuota {
    /// Builds a quota from the `master.*` RPM/burst settings (`rpm == 0` disables it).
    #[must_use]
    pub fn new(viewer_rpm: u32, viewer_burst: u32, tenant_rpm: u32, tenant_burst: u32) -> Self {
        Self::with_clock(
            viewer_rpm,
            viewer_burst,
            tenant_rpm,
            tenant_burst,
            Arc::new(SystemClock),
        )
    }

    /// Builds a quota using `clock` for deterministic token-bucket and cooldown tests.
    #[must_use]
    pub fn with_clock(
        viewer_rpm: u32,
        viewer_burst: u32,
        tenant_rpm: u32,
        tenant_burst: u32,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let config = |rpm: u32, burst: u32| QuotaConfig {
            rate_per_sec: f64::from(rpm) / 60.0,
            burst: f64::from(burst),
        };
        Self {
            clock,
            viewer: config(viewer_rpm, viewer_burst),
            tenant: config(tenant_rpm, tenant_burst),
            entries: StdMutex::new(HashMap::new()),
        }
    }

    /// Checks and records one request for `user_id` under the role's quota.
    #[must_use]
    pub fn check(&self, user_id: i64, role: &str) -> QuotaDecision {
        let cfg = if role == "tenant" {
            &self.tenant
        } else {
            &self.viewer
        };
        if cfg.burst < 1.0 || cfg.rate_per_sec <= 0.0 {
            return QuotaDecision::Allowed;
        }
        let now = self.clock.now();
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.contains_key(&user_id) && guard.len() >= QUOTA_MAX_ENTRIES {
            guard.retain(|_, bucket| {
                bucket.cooldown_until > now
                    || now.saturating_duration_since(bucket.last) < Duration::from_secs(3600)
            });
            if guard.len() >= QUOTA_MAX_ENTRIES
                && let Some(oldest) = guard
                    .iter()
                    .min_by_key(|(_, bucket)| bucket.last)
                    .map(|(id, _)| *id)
            {
                guard.remove(&oldest);
            }
        }
        let bucket = guard.entry(user_id).or_insert_with(|| QuotaBucket {
            tokens: cfg.burst,
            last: now,
            cooldown_until: now,
            tier: 0,
            strikes: 0,
        });

        if bucket.cooldown_until > now {
            bucket.strikes = bucket.strikes.saturating_add(1);
            bucket.tier = (bucket.tier + 1).min(QUOTA_COOLDOWNS.len() - 1);
            let retry_after_secs = QUOTA_COOLDOWNS[bucket.tier];
            bucket.cooldown_until = now + Duration::from_secs(retry_after_secs);
            if bucket.strikes >= QUOTA_KICK_STRIKES {
                bucket.strikes = 0;
                bucket.tier = 0;
                return QuotaDecision::Kick { retry_after_secs };
            }
            return QuotaDecision::Limited { retry_after_secs };
        }

        let elapsed = now.saturating_duration_since(bucket.last).as_secs_f64();
        bucket.tokens = (bucket.tokens + elapsed * cfg.rate_per_sec).min(cfg.burst);
        bucket.last = now;
        bucket.tier = 0;
        bucket.strikes = 0;
        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            QuotaDecision::Allowed
        } else {
            bucket.cooldown_until = now + Duration::from_secs(QUOTA_COOLDOWNS[0]);
            QuotaDecision::Limited {
                retry_after_secs: QUOTA_COOLDOWNS[0],
            }
        }
    }
}

/// One issued re-authentication grant, bound to user, session, and action scope.
#[derive(Debug, Clone)]
pub struct ReauthEntry {
    /// User the grant belongs to.
    pub user_id: i64,
    /// Session token hash the grant is bound to.
    pub session_hash: String,
    /// Action scope (`device-manage`, `exec`, `backup-download`, ...).
    pub scope: String,
    /// Absolute expiry instant.
    pub expires: Instant,
}

/// Bounded in-memory store for single-use re-authentication tokens.
#[derive(Debug, Default)]
pub struct ReauthTokens {
    inner: StdMutex<HashMap<String, ReauthEntry>>,
}

const REAUTH_MAX_ENTRIES: usize = 1024;

impl ReauthTokens {
    /// Stores a grant, pruning expired entries first.
    pub fn issue(&self, token: String, entry: ReauthEntry) {
        let now = Instant::now();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, existing| existing.expires > now);
        if guard.len() >= REAUTH_MAX_ENTRIES
            && let Some(oldest) = guard
                .iter()
                .min_by_key(|(_, entry)| entry.expires)
                .map(|(token, _)| token.clone())
        {
            guard.remove(&oldest);
        }
        guard.insert(token, entry);
    }

    /// Consumes a grant exactly once; succeeds only when user, session, scope, and expiry all match.
    pub fn consume(&self, token: &str, user_id: i64, session_hash: &str, scope: &str) -> bool {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = guard.remove(token) else {
            return false;
        };
        entry.expires > Instant::now()
            && entry.user_id == user_id
            && entry.session_hash == session_hash
            && entry.scope == scope
    }
}

#[derive(Debug, Default)]
struct TelemetryPending {
    host_hbs: HashMap<HostId, HostHeartbeat>,
    worker_hbs: HashMap<WorkerId, WorkerHeartbeat>,
    events: Vec<CrawlEventRow>,
    proxy_events: Vec<ProxyFetchEvent>,
}

/// Coalesces periodic heartbeats and task telemetry events for batched 2s flushes into `runtime.db`.
#[derive(Debug, Default)]
pub struct TelemetryBatcher {
    inner: StdMutex<TelemetryPending>,
}

impl TelemetryBatcher {
    /// Queues or updates the latest host heartbeat for `hb.host_id`.
    pub fn push_host_heartbeat(&self, hb: HostHeartbeat) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.host_hbs.insert(hb.host_id.clone(), hb);
    }

    /// Queues or updates the latest worker heartbeat for `hb.worker_id`.
    pub fn push_worker_heartbeat(&self, hb: WorkerHeartbeat) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.worker_hbs.insert(hb.worker_id.clone(), hb);
    }

    /// Appends a crawl event row (bounded to 10,000 queued events between flushes).
    pub fn push_crawl_event(&self, event: CrawlEventRow) {
        const MAX_PENDING_CRAWL_EVENTS: usize = 10_000;
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.events.len() >= MAX_PENDING_CRAWL_EVENTS {
            guard.events.remove(0);
            tracing::warn!(
                capacity = MAX_PENDING_CRAWL_EVENTS,
                "telemetry crawl_events buffer full; dropping oldest event"
            );
        }
        guard.events.push(event);
    }

    /// Appends a durable proxy burn event (extraction or failure).
    pub fn push_proxy_event(&self, event: ProxyFetchEvent) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.proxy_events.push(event);
    }

    /// Drains pending coalesced heartbeats and events for transactional batch write.
    #[must_use]
    pub fn take_batch(
        &self,
    ) -> (
        Vec<HostHeartbeat>,
        Vec<WorkerHeartbeat>,
        Vec<CrawlEventRow>,
        Vec<ProxyFetchEvent>,
    ) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let hosts = guard.host_hbs.drain().map(|(_, v)| v).collect();
        let workers = guard.worker_hbs.drain().map(|(_, v)| v).collect();
        let events = std::mem::take(&mut guard.events);
        let proxy_events = std::mem::take(&mut guard.proxy_events);
        (hosts, workers, events, proxy_events)
    }
}

/// Persisted OTA release notice snapshot stored in `catalog.db::settings`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedRelease {
    /// Fallback / primary signed release notice metadata.
    pub notice: ReleaseNotice,
    /// Optional per-platform notices keyed by host platform (`linux-x86_64`, `win32-x86_64`, `linux-aarch64-musl`).
    #[serde(default)]
    pub platform_notices: HashMap<String, ReleaseNotice>,
    /// UTC timestamp when the release notice was pushed.
    pub pushed_at: String,
    /// Host IDs notified by the latest broadcast or canary trigger.
    #[serde(default)]
    pub sent_hosts: Vec<String>,
    /// Whether the release was broadcast to the whole fleet (false for a canary push).
    #[serde(default)]
    pub released_to_all: bool,
    /// Hosts explicitly targeted by a canary push; they keep receiving the notice on
    /// reconnect while the release is not yet fleet-wide.
    #[serde(default)]
    pub canary_hosts: Vec<String>,
}

/// Shared application state owned by Axum routes, WebSocket sessions, and scheduler tasks.
pub struct MasterState {
    /// Loaded YAML configuration.
    pub config: GlassConfig,
    /// Stable machine fingerprint of the master host, shared with local hosts for leader dedupe.
    pub machine_id: String,
    /// Durable asset, auth, and credential store (`catalog.db`).
    pub catalog: Arc<SeaCatalog>,
    /// High-churn queue, lease, and telemetry store (`runtime.db`).
    pub runtime: Arc<SeaRuntime>,
    /// In-process Prometheus counters and histograms.
    pub metrics: Metrics,
    /// Symmetric XChaCha20-Poly1305 cipher protecting credentials.
    pub cipher: CredentialCipher,
    /// Active query window days persisted in `catalog.db::settings`.
    pub query_window_days: AtomicU32,
    /// Monotonic WS connection ID generator.
    pub next_conn_id: AtomicU64,
    /// Unix timestamp of the last runtime-history purge (5-minute cadence).
    pub last_maintenance: AtomicU64,
    /// Whether `glass-master` was started in explicit `--dev` mode.
    pub dev_mode: bool,
    /// Bounded brute-force limiter for login and invite registration endpoints.
    pub login_limiter: LoginRateLimiter,
    /// Per-IP login limiter (30 attempts / 60s per normalized client IP).
    pub login_ip_limiter: LoginRateLimiter,
    /// Progressive delay after repeated failures for the same username.
    pub login_failure_delay: LoginFailureDelay,
    /// Short-lived single-use re-authentication grants for high-risk actions.
    pub reauth_tokens: ReauthTokens,
    /// Per-account API quota with escalating cooldowns.
    pub account_quota: AccountQuota,
    /// Challenge, device-key, and nonce state for per-request signing.
    pub signing: crate::signing::SignatureState,
    /// Concurrency cap for CPU-intensive `scrypt` password hashing/verification.
    pub scrypt_permits: Arc<Semaphore>,
    /// 2-second coalescing buffer for periodic telemetry & crawl events.
    pub telemetry_batcher: TelemetryBatcher,
    /// Active outbound channels to connected `glass-host` daemons.
    pub hosts: RwLock<HashMap<HostId, HostConnection>>,
    /// Pending admin exec requests awaiting a host `ExecResult`.
    pub exec_waiters: ExecWaiters,
    /// Pending on-demand URL fetch requests awaiting a host `AnalyzeUrlResult`.
    pub analyze_waiters: AnalyzeWaiters,
    /// Live master policy (autoscale/crawl limits) updated by `/api/config/live`.
    pub live_config: StdRwLock<crate::live_config::LiveConfig>,
    /// First moment each worker was seen idle, for autoscale idle-down decisions.
    pub worker_idle_since: StdMutex<HashMap<String, Instant>>,
    /// Last autoscale spawn, enforcing `scale_up_cooldown`.
    pub last_scale_up: StdMutex<Option<Instant>>,
    /// Last detail-lane pass, enforcing `crawl.detail_interval_seconds`.
    pub last_detail_pass: StdMutex<Option<Instant>>,
    /// Last weekly-sweep batch, enforcing the low-rate full recheck.
    pub last_weekly_sweep_pass: StdMutex<Option<Instant>>,
    /// Master start time, used by `/api/performance`.
    pub started_at: Instant,
    /// Time source shared with auth, signing, and quota state.
    pub clock: Arc<dyn Clock>,
    /// Manual proxy-egress invalidations, newest first (`egress`, `reason`, epoch seconds).
    pub proxy_invalidations: StdMutex<VecDeque<(String, String, u64)>>,
    /// Patrol reports, newest first (bounded).
    pub patrol_history: StdMutex<VecDeque<Value>>,
    /// Monotonic patrol report ID.
    pub patrol_seq: AtomicU64,
    /// Lookup from logical worker ID to `(conn_id, owning_host_id)`.
    pub worker_to_host: RwLock<HashMap<WorkerId, (u64, HostId)>>,
    /// Broadcast channel feeding `/api/events` SSE clients (advisory, may drop under load).
    pub events_tx: broadcast::Sender<(u64, MasterEvent)>,
    /// Broadcast channel for critical SSE events (never shares capacity with task floods).
    pub critical_events_tx: broadcast::Sender<(u64, MasterEvent)>,
    /// Monotonic sequence for critical SSE events; used as the SSE `id`.
    critical_event_seq: AtomicU64,
    /// Monotonic sequence for advisory SSE events (best-effort, never replayed).
    advisory_event_seq: AtomicU64,
    /// Bounded replay log of critical events for `Last-Event-ID` resumption.
    critical_event_log: StdMutex<VecDeque<(u64, MasterEvent)>>,
    /// Last signed update notice pushed to hosts, persisted across master restarts.
    pub last_release: RwLock<Option<PersistedRelease>>,
    /// Rolling in-process HTTP performance registry (`/api/performance`).
    pub perf: crate::perf::PerfRegistry,
    /// Bounded TTL response cache for read-heavy stats endpoints.
    pub response_cache: crate::cache::ResponseCache,
    /// Short-lived whole-catalog aggregate shared by `/api/overview` and `/api/stats`.
    pub stats_cache: RwLock<Option<(u32, Instant, CatalogStats)>>,
    /// Guards the background stats refresh so expirations cannot stampede the DB.
    pub stats_refreshing: AtomicBool,
    /// Progress of the asynchronous catalog backup job.
    pub backup_progress: StdMutex<crate::backup::BackupProgress>,
    /// Deadline until which crawl scheduling is paused because the proxy pool has no quota.
    pub proxy_pause_until: StdMutex<Option<Instant>>,
    /// Ordered proxy-pool provider endpoints managed from the settings page.
    pub proxy_pools: StdRwLock<Vec<glass_proto::ProxyPoolEndpoint>>,
    /// Leader-side lease broker shared by every host.
    pub proxy_broker: crate::proxy_broker::ProxyBroker,
    /// Global daily proxy-IP budget shared by the claim gate and broker route.
    pub daily_budget: crate::budget::DailyBudget,
    /// Site-level adaptive pacing controller.
    pub adaptive: crate::adaptive::AdaptiveController,
    /// Persisted global proxy-pool toggle (`None` uses inferred pool configuration).
    pub proxy_pool_enabled: StdRwLock<Option<bool>>,
    /// Persisted proxy-pool fallback strategy (`direct` | `static` | `raise`).
    pub proxy_pool_fallback: StdRwLock<String>,
    /// Last provider surplus quantity reported by any host (`-1` = unknown).
    pub proxy_surplus: AtomicI64,
    /// UTC timestamp of the last surplus report.
    pub proxy_surplus_at: StdMutex<Option<String>>,
    /// Rolling proxy-pool usage statistics reported by hosts, keyed by host id.
    pub proxy_stats: StdMutex<HashMap<String, glass_proto::ProxyPoolStats>>,
}

impl MasterState {
    /// Constructs a new `MasterState` wrapping `config`, `catalog`, and `runtime`.
    pub async fn new(
        config: GlassConfig,
        catalog: Arc<SeaCatalog>,
        runtime: Arc<SeaRuntime>,
    ) -> Self {
        Self::new_with_clock(
            config,
            catalog,
            runtime,
            Arc::new(crate::clock::SystemClock),
        )
        .await
    }

    /// Constructs a `MasterState` with an injected clock for deterministic simulation tests.
    pub async fn new_with_clock(
        config: GlassConfig,
        catalog: Arc<SeaCatalog>,
        runtime: Arc<SeaRuntime>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let live_config = crate::live_config::LiveConfig::load(&catalog).await;
        let proxy_pools: Vec<glass_proto::ProxyPoolEndpoint> = catalog
            .get_setting("proxy_pools_json")
            .await
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        let proxy_pool_enabled = catalog
            .get_setting("proxy_pool_enabled")
            .await
            .ok()
            .flatten()
            .and_then(|raw| match raw.trim() {
                "true" | "1" => Some(true),
                "false" | "0" => Some(false),
                _ => None,
            });
        let proxy_pool_fallback = catalog
            .get_setting("proxy_pool_fallback")
            .await
            .ok()
            .flatten()
            .map(|s| s.trim().to_owned())
            .filter(|s| matches!(s.as_str(), "direct" | "static" | "raise"))
            .unwrap_or_else(|| "raise".to_owned());
        let key_seed = if config.master.credential_key.trim().is_empty() {
            warn!("master.credential_key is empty; using the insecure development credential key");
            "glass-dev-insecure-credential-key"
        } else {
            config.master.credential_key.trim()
        };
        let cipher = CredentialCipher::from_passphrase(key_seed);
        let persisted_days = catalog
            .get_setting("query_window_days")
            .await
            .ok()
            .flatten()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .filter(|&d| d >= 1)
            .unwrap_or_else(|| config.master.query_window_days.max(1));
        let query_window_days = AtomicU32::new(persisted_days);
        let (events_tx, _) = broadcast::channel(EVENTS_CHANNEL_CAPACITY);
        let (critical_events_tx, _) = broadcast::channel(CRITICAL_EVENTS_CHANNEL_CAPACITY);
        let account_quota = AccountQuota::with_clock(
            config.master.viewer_rpm,
            config.master.viewer_burst,
            config.master.tenant_rpm,
            config.master.tenant_burst,
            Arc::clone(&clock),
        );
        let last_release: Option<PersistedRelease> = catalog
            .get_setting("last_release_json")
            .await
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str(&raw).ok());
        let daily_limit = catalog
            .get_setting("daily_proxy_budget")
            .await
            .ok()
            .flatten()
            .and_then(|raw| raw.trim().parse::<u64>().ok())
            .unwrap_or(2000);
        let budget_now = crate::budget::now_from_clock(clock.as_ref());
        let budget_day_start = crate::budget::shanghai_day_start(budget_now)
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        let budget_used_today = runtime
            .proxy_extractions_since(&budget_day_start)
            .await
            .unwrap_or(0);
        let daily_budget =
            crate::budget::DailyBudget::new(daily_limit, budget_used_today, budget_now);
        let adaptive_rows = catalog.list_adaptive_sources().await.unwrap_or_default();
        let adaptive = crate::adaptive::AdaptiveController::new(adaptive_rows, true);
        Self {
            machine_id: glass_core::machine::machine_id(),
            account_quota,
            signing: crate::signing::SignatureState::with_clock(Arc::clone(&clock)),
            config,
            catalog,
            runtime,
            cipher,
            query_window_days,
            next_conn_id: AtomicU64::new(1),
            last_maintenance: AtomicU64::new(0),
            dev_mode: false,
            login_limiter: LoginRateLimiter::new(10_000, Duration::from_secs(60), 10),
            login_ip_limiter: LoginRateLimiter::new(10_000, Duration::from_secs(60), 30),
            login_failure_delay: LoginFailureDelay::new(
                5,
                Duration::from_secs(1),
                Duration::from_secs(30),
            ),
            reauth_tokens: ReauthTokens::default(),
            scrypt_permits: Arc::new(Semaphore::new(4)),
            telemetry_batcher: TelemetryBatcher::default(),
            hosts: RwLock::new(HashMap::new()),
            exec_waiters: StdMutex::new(HashMap::new()),
            analyze_waiters: StdMutex::new(HashMap::new()),
            live_config: StdRwLock::new(live_config),
            worker_idle_since: StdMutex::new(HashMap::new()),
            last_scale_up: StdMutex::new(None),
            last_detail_pass: StdMutex::new(None),
            last_weekly_sweep_pass: StdMutex::new(None),
            started_at: clock.now(),
            clock,
            proxy_invalidations: StdMutex::new(VecDeque::new()),
            patrol_history: StdMutex::new(VecDeque::new()),
            patrol_seq: AtomicU64::new(1),
            worker_to_host: RwLock::new(HashMap::new()),
            events_tx,
            critical_events_tx,
            metrics: Metrics::default(),
            critical_event_seq: AtomicU64::new(0),
            advisory_event_seq: AtomicU64::new(0),
            critical_event_log: StdMutex::new(VecDeque::new()),
            last_release: RwLock::new(last_release),
            perf: crate::perf::PerfRegistry::new(),
            response_cache: crate::cache::ResponseCache::new(256),
            stats_cache: RwLock::new(None),
            stats_refreshing: AtomicBool::new(false),
            backup_progress: StdMutex::new(crate::backup::BackupProgress::default()),
            proxy_pause_until: StdMutex::new(None),
            proxy_pools: StdRwLock::new(proxy_pools),
            proxy_broker: crate::proxy_broker::ProxyBroker::new(),
            daily_budget,
            adaptive,
            proxy_pool_enabled: StdRwLock::new(proxy_pool_enabled),
            proxy_pool_fallback: StdRwLock::new(proxy_pool_fallback),
            proxy_surplus: AtomicI64::new(-1),
            proxy_surplus_at: StdMutex::new(None),
            proxy_stats: StdMutex::new(HashMap::new()),
        }
    }

    /// Pauses crawl scheduling for `seconds` after the proxy pool reports no quota.
    pub fn pause_proxy_pool(&self, seconds: u64) {
        let until = Instant::now() + Duration::from_secs(seconds);
        *self
            .proxy_pause_until
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(until);
    }

    /// Remaining pause duration, or `None` when crawling is allowed.
    #[must_use]
    pub fn proxy_pause_remaining(&self) -> Option<Duration> {
        let guard = self
            .proxy_pause_until
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.and_then(|until| until.checked_duration_since(Instant::now()))
    }

    /// Clears any proxy-pool pause (used after the operator saves new pool APIs).
    pub fn resume_proxy_pool(&self) {
        *self
            .proxy_pause_until
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Records the remaining provider quota reported with a proxy fetch.
    pub fn report_proxy_surplus(&self, surplus: i64) {
        // Provider quota decreases as leases are consumed, so keep the latest report
        // rather than a monotonic maximum.
        self.proxy_surplus.store(surplus, Ordering::Relaxed);
        *self
            .proxy_surplus_at
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(glass_core::db::utc_now_str());
    }

    /// Last known provider quota, or `None` before any host reports one.
    #[must_use]
    pub fn proxy_surplus(&self) -> Option<i64> {
        let value = self.proxy_surplus.load(Ordering::Relaxed);
        (value >= 0).then_some(value)
    }

    /// UTC timestamp of the last surplus report, so the UI can flag stale quota.
    #[must_use]
    pub fn proxy_surplus_updated_at(&self) -> Option<String> {
        self.proxy_surplus_at
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Returns the whole-catalog aggregate, refreshing it in the background when stale.
    ///
    /// `/api/overview` and `/api/stats` both need total/active/by-source/trend counts;
    /// the trend GROUP BY scans the account table and costs ~100ms cold. Serving the
    /// last snapshot avoids putting that scan on the request path after startup.
    ///
    /// # Errors
    ///
    /// Returns the database error string when there is no cached snapshot and the
    /// aggregate query fails.
    pub async fn catalog_stats_cached(
        self: &Arc<Self>,
        window_days: u32,
    ) -> Result<CatalogStats, String> {
        const TTL: Duration = Duration::from_secs(30);
        let cached = {
            let guard = self.stats_cache.read().await;
            guard
                .as_ref()
                .filter(|(days, _, _)| *days == window_days)
                .map(|(_, at, stats)| (at.elapsed(), stats.clone()))
        };
        if let Some((age, stats)) = cached {
            if age >= TTL && !self.stats_refreshing.swap(true, Ordering::AcqRel) {
                let state = Arc::clone(self);
                tokio::spawn(async move {
                    if let Ok(stats) = state.catalog.catalog_stats(window_days).await {
                        *state.stats_cache.write().await =
                            Some((window_days, Instant::now(), stats));
                    }
                    state.stats_refreshing.store(false, Ordering::Release);
                });
            }
            return Ok(stats);
        }
        let stats = self
            .catalog
            .catalog_stats(window_days)
            .await
            .map_err(|e| e.to_string())?;
        *self.stats_cache.write().await = Some((window_days, Instant::now(), stats.clone()));
        Ok(stats)
    }

    /// Records the most recent signed update notice pushed from the admin UI and persists it.
    pub async fn record_release(&self, notice: ReleaseNotice, sent_hosts: Vec<String>) {
        self.record_release_with_platforms(notice, HashMap::new(), sent_hosts, true)
            .await;
    }

    /// Records the most recent signed release notice plus per-platform notices and persists them.
    ///
    /// `released_to_all` distinguishes a fleet broadcast from a canary push: only
    /// broadcast releases (or their explicit canary targets) may be re-sent to hosts
    /// when they reconnect.
    pub async fn record_release_with_platforms(
        &self,
        notice: ReleaseNotice,
        platform_notices: HashMap<String, ReleaseNotice>,
        sent_hosts: Vec<String>,
        released_to_all: bool,
    ) {
        let canary_hosts = if released_to_all {
            Vec::new()
        } else {
            sent_hosts.clone()
        };
        let entry = PersistedRelease {
            notice,
            platform_notices,
            pushed_at: glass_core::db::utc_now_str(),
            sent_hosts,
            released_to_all,
            canary_hosts,
        };
        if let Ok(raw) = serde_json::to_string(&entry) {
            let _ = self.catalog.set_setting("last_release_json", &raw).await;
        }
        *self.last_release.write().await = Some(entry);
    }

    /// Resolves the active release notice for a host, if it is allowed to see it.
    ///
    /// Canary releases stay invisible to every host except the explicit canary target
    /// until a fleet-wide broadcast records `released_to_all`.
    pub async fn release_notice_for_host(
        &self,
        platform: &str,
        host_id: &str,
    ) -> Option<ReleaseNotice> {
        let guard = self.last_release.read().await;
        let rel = guard.as_ref()?;
        if !rel.released_to_all && !rel.canary_hosts.iter().any(|host| host == host_id) {
            return None;
        }
        Some(
            rel.platform_notices
                .get(platform)
                .cloned()
                .unwrap_or_else(|| rel.notice.clone()),
        )
    }

    /// Sets explicit `--dev` mode flag (controls dev CORS/empty cluster token fallbacks).
    #[must_use]
    pub const fn with_dev_mode(mut self, dev_mode: bool) -> Self {
        self.dev_mode = dev_mode;
        self
    }

    /// Emits a non-blocking SSE event to any connected listeners.
    ///
    /// Critical events also go into a bounded replay log so a reconnecting client can
    /// resume from `Last-Event-ID`; advisory events (task completions) stay best-effort.
    pub fn emit_event(&self, event: MasterEvent) {
        if event.is_critical() {
            let seq = self.critical_event_seq.fetch_add(1, Ordering::Relaxed) + 1;
            {
                let mut log = self
                    .critical_event_log
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                log.push_back((seq, event.clone()));
                while log.len() > CRITICAL_EVENT_REPLAY_CAPACITY {
                    log.pop_front();
                }
            }
            let _ = self.critical_events_tx.send((seq, event));
        } else {
            let seq = self.advisory_event_seq.fetch_add(1, Ordering::Relaxed) + 1;
            let _ = self.events_tx.send((seq, event));
        }
    }

    /// Returns buffered critical events after `last_id`, plus whether older events were
    /// evicted (the client should then treat the gap as a full resync).
    #[must_use]
    pub fn critical_events_since(&self, last_id: u64) -> (Vec<(u64, MasterEvent)>, bool) {
        let log = self
            .critical_event_log
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let oldest = log.front().map(|(seq, _)| *seq);
        let newest = log.back().map(|(seq, _)| *seq);
        let gap = if last_id == 0 {
            false
        } else if newest.is_none_or(|newest| last_id > newest) {
            // Master restarted (sequence restarted) or the client is ahead of the log.
            true
        } else {
            oldest.is_some_and(|oldest| last_id.saturating_add(1) < oldest)
        };
        let events = log
            .iter()
            .filter(|(seq, _)| *seq > last_id)
            .cloned()
            .collect();
        (events, gap)
    }

    /// Broadcasts a signed self-update notice to all connected `glass-host` daemons,
    /// returning the sorted list of notified host IDs.
    pub async fn broadcast_update(&self, notice: ReleaseNotice) -> Vec<String> {
        self.broadcast_update_for_platforms(Some(&notice), &HashMap::new())
            .await
    }

    /// Broadcasts platform-matched signed update notices to connected `glass-host` daemons,
    /// falling back to `fallback` when a host's platform has no specific artifact entry.
    pub async fn broadcast_update_for_platforms(
        &self,
        fallback: Option<&ReleaseNotice>,
        platform_notices: &HashMap<String, ReleaseNotice>,
    ) -> Vec<String> {
        let platform_by_host: HashMap<String, String> = self
            .runtime
            .list_hosts()
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|h| (h.host_id, h.platform))
            .collect();

        let mut hosts: Vec<(String, mpsc::Sender<MasterMessage>)> = {
            let guard = self.hosts.read().await;
            guard
                .iter()
                .map(|(id, conn)| (id.as_str().to_owned(), conn.tx.clone()))
                .collect()
        };
        hosts.sort_by(|a, b| a.0.cmp(&b.0));
        let mut sent_hosts = Vec::new();
        for (host_id, tx) in hosts {
            // A host only ever installs an artifact built for its own platform.
            // Falling back to another platform's binary would hand a Linux ELF to
            // a Windows host, so hosts without a matching artifact are skipped.
            let chosen = if platform_notices.is_empty() {
                fallback
            } else {
                platform_by_host
                    .get(&host_id)
                    .and_then(|plat| platform_notices.get(plat))
            };
            let Some(notice) = chosen else {
                continue;
            };
            if tx
                .send(MasterMessage::UpdateAvailable(notice.clone()))
                .await
                .is_ok()
            {
                sent_hosts.push(host_id);
            }
        }
        sent_hosts
    }
}

/// Immediately flushes all buffered host/worker heartbeats and crawl events.
pub async fn flush_telemetry_now(state: &Arc<MasterState>) -> usize {
    let (host_hbs, worker_hbs, events, mut proxy_events) = state.telemetry_batcher.take_batch();

    // Hosts report how many provider IPs they consumed (and how many fetches failed)
    // since their previous heartbeat. Persist those deltas so the dashboard's "24h"
    // numbers survive master restarts; the host owns the baseline, so a host restart
    // simply resumes from zero without double counting.
    for hb in &host_hbs {
        let Some(stats) = &hb.proxy_stats else {
            continue;
        };
        if stats.extractions_delta > 0 {
            proxy_events.push(ProxyFetchEvent::host_delta(
                "extract",
                i64::try_from(stats.extractions_delta).unwrap_or(i64::MAX),
            ));
        }
        if stats.failures_delta > 0 {
            proxy_events.push(ProxyFetchEvent::host_delta(
                "fail",
                i64::try_from(stats.failures_delta).unwrap_or(i64::MAX),
            ));
        }
    }

    if host_hbs.is_empty() && worker_hbs.is_empty() && events.is_empty() && proxy_events.is_empty()
    {
        return 0;
    }
    match state
        .runtime
        .flush_telemetry_batch(&host_hbs, &worker_hbs, &events, &proxy_events)
        .await
    {
        Ok(applied) => applied,
        Err(err) => {
            warn!(error = %err, "flush_telemetry_batch failed");
            0
        }
    }
}

/// Spawns a 2-second background telemetry flusher that performs a final forced flush on shutdown.
#[must_use]
pub fn spawn_telemetry_flusher(
    state: Arc<MasterState>,
    mut shutdown: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    let _ = flush_telemetry_now(&state).await;
                }
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        let _ = flush_telemetry_now(&state).await;
                        break;
                    }
                }
            }
        }
    })
}
