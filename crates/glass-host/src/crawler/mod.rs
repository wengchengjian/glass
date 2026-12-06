//! Task execution pipeline: proxy leases, adaptive pacing, and marketplace adapters.
//!
//! The open-source shell ships [`DemoMarketplace`], which serves synthetic local
//! fixtures. Implement [`Marketplace`] to add a real source.

pub mod demo;
pub mod marketplace;

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use glass_proto::{
    CredentialPayload, ProxyReportOutcome, Source, TaskAssignment, TaskErrorContext, TaskOutcome,
    TaskPayload, TaskResult, TaskType, WorkerId,
};
use serde_json::{Value, json};
use thiserror::Error;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tracing::{info, warn};

use crate::proxy::{LeaseContext, ProxyLease, ProxyManager};

pub use self::marketplace::{CrawlContext, Marketplace, PhaseTiming};

use self::demo::DemoMarketplace;

const BLOCK_STATUSES: [u16; 5] = [403, 405, 412, 429, 503];
/// Tasks at or above this wall time are labelled slow in logs.
const SLOW_TASK_LOG_MS: u64 = 10_000;
/// Tasks at or above this wall time are logged at WARN instead of INFO.
const SLOW_TASK_WARN_MS: u64 = 30_000;
/// A single detail item at or above this wall time is logged at WARN immediately.
const SLOW_ITEM_LOG_MS: u64 = 10_000;

/// Wall-time breakdown for one crawl task, filled in by the executor phases.
#[derive(Debug, Default)]
struct TaskTiming {
    proxy_wait: Duration,
    rate_wait: Duration,
    warm: Duration,
    fetch: Duration,
    max_item: Duration,
    /// Fetch attempts made for this task (one list page or one detail item each).
    raw_pages: u32,
    /// Source ceiling interval (ms) from the broker grant, when adaptive.
    ceiling_interval_ms: Option<u64>,
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Errors raised during task execution.
#[derive(Debug, Error)]
pub enum CrawlError {
    /// Upstream returned a deterministic block, block challenge, or rate-limit signal.
    #[error("blocked ({signal}), retry after {retry_after_secs}s")]
    Blocked {
        /// Minimum cooldown seconds before retrying this source.
        retry_after_secs: u64,
        /// Diagnostic classification label.
        signal: String,
    },
    /// Bound credential or login session expired.
    #[error("authentication expired: {0}")]
    AuthExpired(String),
    /// The proxy egress itself is unusable; retry on a fresh lease.
    #[error("proxy egress failed: {0}")]
    Proxy(String),
    /// Retryable transport or parse error.
    #[error("transient crawl error: {0}")]
    Transient(String),
    /// Non-retryable configuration or script error.
    #[error("fatal crawl error: {0}")]
    Fatal(String),
}

/// Classifies an HTTP response into a deterministic block signal (`glass/crawler/base.py` parity).
#[must_use]
pub fn classify_response(status: u16, text: &str, expect_json: bool) -> Option<&'static str> {
    if BLOCK_STATUSES.contains(&status) {
        return Some(match status {
            403 => "status_403",
            405 => "status_405",
            412 => "status_412",
            429 => "status_429",
            _ => "status_503",
        });
    }
    if expect_json {
        let first = text.trim_start().as_bytes().first().copied();
        if !matches!(first, Some(b'{' | b'[')) {
            return Some("non_json");
        }
    }
    None
}

/// Maps a proxy acquisition failure to a crawl error.
///
/// An exclusive lease with no free egress is not a proxy-pool outage: it must park
/// just this task, so it uses a distinct message the master recognises.
fn proxy_acquire_error(err: crate::proxy::ProxyError) -> CrawlError {
    match err {
        crate::proxy::ProxyError::NoExclusiveEgress(detail) => CrawlError::Transient(format!(
            "exclusive proxy unavailable; parking task: {detail}"
        )),
        crate::proxy::ProxyError::BudgetExhausted => {
            CrawlError::Transient("proxy budget exhausted; parking task".into())
        }
        other => CrawlError::Transient(format!("proxy acquire failed: {other}")),
    }
}

/// Maximum simultaneous requests allowed per `(source, egress)` bucket.
///
/// The pacer below bounds request *starts*, not overlap: when responses stall,
/// every worker holding a task on the same egress piles another request onto the
/// same IP. Two keeps the configured rate saturated at normal page latency while
/// capping what the block observes during stalls.
const MAX_IN_FLIGHT_PER_EGRESS: usize = 2;
/// Requests served at the base interval before an adaptive bucket jumps toward
/// the learned ceiling.
const ADAPTIVE_WARMUP_REQUESTS: u8 = 4;
/// A block suppresses upward probing for this long.
const ADAPTIVE_BLOCK_COOLDOWN_SECS: u64 = 120;

#[derive(Debug, Clone)]
struct LimiterBucket {
    /// Operator/default interval (ms) before any adaptation.
    base_interval_ms: u64,
    /// Interval currently used for new slots (lower = faster).
    effective_interval_ms: u64,
    /// Learned minimum safe interval from the master, when adaptive.
    ceiling_interval_ms: Option<u64>,
    /// Whether this bucket follows the adaptive arm.
    adaptive: bool,
    /// Requests still served at the base interval before jumping toward ceiling.
    warmup_remaining: u8,
    /// Requests served on this bucket.
    requests: u32,
    /// Last block instant; suppresses acceleration right after a block.
    last_block_at: Option<Instant>,
    next_allowed: Instant,
    consecutive_ok: u32,
    /// Last operator-configured interval applied to this bucket (`None` = never set).
    configured_ms: Option<u64>,
    /// Caps simultaneous in-flight requests on this `(source, egress)`.
    in_flight: Arc<Semaphore>,
    /// Desired in-flight cap for this bucket.
    in_flight_limit: usize,
}

fn new_bucket(base_interval_ms: u64, now: Instant) -> LimiterBucket {
    LimiterBucket {
        base_interval_ms,
        effective_interval_ms: base_interval_ms,
        ceiling_interval_ms: None,
        adaptive: false,
        warmup_remaining: 0,
        requests: 0,
        last_block_at: None,
        next_allowed: now,
        consecutive_ok: 0,
        configured_ms: None,
        in_flight: Arc::new(Semaphore::new(MAX_IN_FLIGHT_PER_EGRESS)),
        in_flight_limit: MAX_IN_FLIGHT_PER_EGRESS,
    }
}

/// Result of reserving a rate slot: the in-flight permit plus the time spent
/// waiting for the rate slot (not the in-flight gate).
pub struct Waited {
    /// Must be held until the request completes.
    pub permit: OwnedSemaphorePermit,
    /// Milliseconds spent sleeping for the rate slot.
    pub waited_ms: u64,
}

/// Per-`(Source, egress_id)` AIMD request pacer preventing burst blocks.
#[derive(Debug, Default)]
pub struct AdaptiveLimiter {
    buckets: StdMutex<HashMap<(Source, String), LimiterBucket>>,
}

impl AdaptiveLimiter {
    /// Creates an empty AIMD limiter.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the in-flight gate for `(source, egress_id)`, creating its bucket.
    fn gate(&self, source: Source, egress_id: &str) -> Arc<Semaphore> {
        let now = Instant::now();
        let mut guard = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        let base = default_interval_ms(source);
        guard
            .entry((source, egress_id.to_owned()))
            .or_insert_with(|| new_bucket(base, now))
            .in_flight
            .clone()
    }

    /// Reserves the next request slot for `(source, egress_id)` and sleeps until
    /// permitted.
    ///
    /// The returned permit bounds simultaneous in-flight requests per
    /// `(source, egress_id)` and must be held until the request finishes.
    pub async fn wait_turn(&self, source: Source, egress_id: &str) -> Waited {
        let permit = self
            .gate(source, egress_id)
            .acquire_owned()
            .await
            .expect("rate-limit gate is never closed");
        let now = Instant::now();
        let target = {
            let mut guard = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
            let base = default_interval_ms(source);
            let bucket = guard
                .entry((source, egress_id.to_owned()))
                .or_insert_with(|| new_bucket(base, now));
            bucket.requests = bucket.requests.saturating_add(1);
            let interval = if bucket.warmup_remaining > 0 {
                let base = bucket.base_interval_ms;
                // A degraded site's ceiling can be slower than the base; warm-up
                // must respect it instead of running at the faster base rate.
                let warmup_interval = base.max(bucket.ceiling_interval_ms.unwrap_or(0));
                bucket.effective_interval_ms = warmup_interval;
                bucket.warmup_remaining = bucket.warmup_remaining.saturating_sub(1);
                if bucket.warmup_remaining == 0
                    && bucket.adaptive
                    && let Some(ceiling) = bucket.ceiling_interval_ms
                {
                    bucket.effective_interval_ms = adaptive_start_interval(base, ceiling);
                }
                warmup_interval
            } else {
                bucket.effective_interval_ms
            };
            let slot = bucket.next_allowed.max(now);
            bucket.next_allowed = slot + Duration::from_millis(interval);
            slot
        };
        let waited_ms =
            u64::try_from(target.saturating_duration_since(now).as_millis()).unwrap_or(u64::MAX);
        if target > now {
            tokio::time::sleep_until(tokio::time::Instant::from_std(target)).await;
        }
        Waited { permit, waited_ms }
    }

    /// Earliest instant `(source, egress_id)` may start another request without
    /// reserving a slot. Used to decide whether a batch item still fits inside the
    /// current proxy lease.
    #[must_use]
    pub fn next_slot(&self, source: Source, egress_id: &str) -> Instant {
        let now = Instant::now();
        let guard = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(&(source, egress_id.to_owned()))
            .map_or(now, |bucket| bucket.next_allowed.max(now))
    }

    /// Number of rate slots this `(source, egress)` has consumed since the bucket was created.
    #[must_use]
    pub fn requests_on(&self, source: Source, egress_id: &str) -> u32 {
        self.buckets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(source, egress_id.to_owned()))
            .map_or(0, |bucket| bucket.requests)
    }

    /// Applies the lease's A/B policy to `(source, egress_id)`.
    ///
    /// The broker assigns the arm at lease grant; a bucket first seen on the
    /// adaptive arm warms up at the base interval before jumping toward the
    /// learned ceiling. Reusing the same bucket keeps its current pacing.
    pub fn set_policy(
        &self,
        source: Source,
        egress_id: &str,
        adaptive: bool,
        ceiling_interval_ms: Option<u64>,
    ) {
        let now = Instant::now();
        let base = default_interval_ms(source);
        let mut guard = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        let bucket = guard
            .entry((source, egress_id.to_owned()))
            .or_insert_with(|| new_bucket(base, now));
        let was_adaptive = bucket.adaptive;
        bucket.adaptive = adaptive;
        bucket.ceiling_interval_ms = ceiling_interval_ms.map(|ms| ms.clamp(100, 30_000));
        if adaptive {
            if !was_adaptive || bucket.requests == 0 {
                bucket.warmup_remaining = ADAPTIVE_WARMUP_REQUESTS;
                bucket.effective_interval_ms = bucket.base_interval_ms;
            }
            if let Some(ceiling) = bucket.ceiling_interval_ms {
                bucket.effective_interval_ms = bucket.effective_interval_ms.max(ceiling);
            }
            set_in_flight_limit(bucket, 1);
        } else {
            // Fixed leases may still carry a ceiling (observe mode holds the last
            // learned value); the floor is the slower of base and ceiling. Only
            // clear adaptive pacing when the arm actually changes; a fixed bucket
            // keeps the AIMD backoff accumulated after a block.
            let floor = bucket
                .base_interval_ms
                .max(ceiling_interval_ms.unwrap_or(0));
            if was_adaptive {
                bucket.warmup_remaining = 0;
                bucket.effective_interval_ms = floor;
            } else if bucket.effective_interval_ms < floor {
                bucket.effective_interval_ms = floor;
            }
            set_in_flight_limit(bucket, MAX_IN_FLIGHT_PER_EGRESS);
        }
    }

    /// Records a clean response. Adaptive buckets recover from backoff toward the
    /// learned ceiling; fixed buckets relax toward the max of base and any observe
    /// ceiling.
    pub fn on_success(&self, source: Source, egress_id: &str) {
        let mut guard = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        let Some(bucket) = guard.get_mut(&(source, egress_id.to_owned())) else {
            return;
        };
        if bucket.adaptive {
            // The learned ceiling is the current speed limit; backoff recovery
            // must not go faster than it. Below-base ceilings allow probing
            // down to the ceiling, not past it.
            let floor = bucket
                .ceiling_interval_ms
                .unwrap_or(bucket.base_interval_ms)
                .max(100);
            if bucket.effective_interval_ms > floor {
                bucket.effective_interval_ms = (bucket.effective_interval_ms * 3 / 4).max(floor);
            }
            set_in_flight_limit(bucket, MAX_IN_FLIGHT_PER_EGRESS);
            return;
        }
        bucket.consecutive_ok = bucket.consecutive_ok.saturating_add(1);
        let floor = bucket
            .base_interval_ms
            .max(bucket.ceiling_interval_ms.unwrap_or(0));
        if bucket.consecutive_ok >= 8 && bucket.effective_interval_ms > floor {
            bucket.effective_interval_ms = (bucket.effective_interval_ms * 3 / 4).max(floor);
            bucket.consecutive_ok = 0;
        }
    }

    /// Probes faster when our own rate slot (not the site) made the caller wait.
    ///
    /// Suppressed during warm-up and for a cool-down after a block, so a fresh
    /// block cannot immediately turn into another upward probe.
    pub fn on_throttled(&self, source: Source, egress_id: &str) {
        let now = Instant::now();
        let mut guard = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        let Some(bucket) = guard.get_mut(&(source, egress_id.to_owned())) else {
            return;
        };
        if !bucket.adaptive || bucket.warmup_remaining > 0 {
            return;
        }
        if bucket.last_block_at.is_some_and(|at| {
            now.saturating_duration_since(at) < Duration::from_secs(ADAPTIVE_BLOCK_COOLDOWN_SECS)
        }) {
            return;
        }
        let Some(ceiling) = bucket.ceiling_interval_ms else {
            return;
        };
        bucket.effective_interval_ms = (bucket.effective_interval_ms * 9 / 10)
            .max(ceiling)
            .max(100);
    }

    /// Backs off immediately upon a rate-limit block signal.
    pub fn on_block(&self, source: Source, egress_id: &str, retry_after_secs: u64) {
        let now = Instant::now();
        let base = default_interval_ms(source);
        let mut guard = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        let bucket = guard
            .entry((source, egress_id.to_owned()))
            .or_insert_with(|| new_bucket(base, now));
        bucket.consecutive_ok = 0;
        bucket.last_block_at = Some(now);
        bucket.effective_interval_ms = (bucket.effective_interval_ms * 2).min(30_000);
        set_in_flight_limit(bucket, 1);
        let cooldown_until = now + Duration::from_secs(retry_after_secs.min(900));
        if cooldown_until > bucket.next_allowed {
            bucket.next_allowed = cooldown_until;
        }
    }

    /// Applies the operator's per-source interval to `(source, egress_id)`.
    ///
    /// Only reacts when the configured value changes, so a stable setting never erases
    /// the AIMD backoff accumulated after blocks. An explicit change is authoritative:
    /// pacing switches to the new interval immediately instead of waiting for relaxation.
    pub fn set_base_interval(&self, source: Source, egress_id: &str, rate_ms: u64) {
        if std::env::var_os("GLASS_BENCH_NO_RATE_LIMIT").is_some() {
            return;
        }
        let rate_ms = rate_ms.clamp(100, 60_000);
        let now = Instant::now();
        let mut guard = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        let bucket = guard
            .entry((source, egress_id.to_owned()))
            .or_insert_with(|| new_bucket(rate_ms, now));
        if bucket.configured_ms == Some(rate_ms) {
            return;
        }
        bucket.configured_ms = Some(rate_ms);
        bucket.base_interval_ms = rate_ms;
        bucket.effective_interval_ms = rate_ms;
        bucket.warmup_remaining = 0;
        bucket.consecutive_ok = 0;
    }
}

fn set_in_flight_limit(bucket: &mut LimiterBucket, limit: usize) {
    let limit = limit.max(1);
    if limit > bucket.in_flight_limit {
        bucket.in_flight.add_permits(limit - bucket.in_flight_limit);
    } else if limit < bucket.in_flight_limit {
        let _ = bucket
            .in_flight
            .forget_permits(bucket.in_flight_limit - limit);
    }
    bucket.in_flight_limit = limit;
}

fn adaptive_start_interval(base: u64, ceiling: u64) -> u64 {
    let at_ceiling = ceiling.clamp(100, 30_000);
    if at_ceiling < base {
        at_ceiling.saturating_mul(4).saturating_div(3).min(30_000)
    } else {
        at_ceiling
    }
}

fn default_interval_ms(source: Source) -> u64 {
    // Benchmark replay must measure parse/DB/scheduling cost without the
    // production pacer dominating both stacks. Never set this in production.
    if std::env::var_os("GLASS_BENCH_NO_RATE_LIMIT").is_some() {
        return 0;
    }
    source.default_rate_ms()
}

/// Requests one egress may spend on a source before the host rotates to a new IP.
///
/// Real adapters can lower this to rotate on provider-side rate limits. The demo
/// marketplace has no upstream quota, so it allows the full batch.
fn egress_page_budget(_source: Source) -> u32 {
    u32::MAX
}

/// Abstract executor invoked by logical workers inside `HostDaemon`.
pub trait CrawlExecutor: Send + Sync {
    /// Live proxy leases held by this executor, for host ops telemetry.
    fn proxy_leases(&self) -> Vec<glass_proto::ProxyLeaseInfo> {
        Vec::new()
    }

    /// Drops every cached lease using `egress`; returns how many were removed.
    fn invalidate_proxy_egress(&self, _egress: &str) -> usize {
        0
    }

    /// Replaces the proxy-pool provider list pushed by the master settings page.
    fn set_proxy_pools(&self, _pools: Vec<glass_proto::ProxyPoolEndpoint>) {}

    /// Rolling proxy-pool usage statistics for host heartbeats.
    fn proxy_stats(&self) -> glass_proto::ProxyPoolStats {
        glass_proto::ProxyPoolStats::default()
    }

    /// Executes a single leased task with optional decrypted credential material.
    fn execute<'a>(
        &'a self,
        task: &'a TaskAssignment,
        cred: Option<&'a CredentialPayload>,
    ) -> Pin<Box<dyn Future<Output = TaskResult> + Send + 'a>>;

    /// Fetches one detail page on demand for `/api/analyze-url`.
    ///
    /// Test executors may keep the default, which reports the capability as absent.
    fn fetch_detail_once<'a>(
        &'a self,
        source: Source,
        game_id: &'a str,
        product_id: &'a str,
        platform: &'a str,
        cred: Option<&'a CredentialPayload>,
    ) -> Pin<Box<dyn Future<Output = Result<Option<Value>, CrawlError>> + Send + 'a>> {
        let _ = (source, game_id, product_id, platform, cred);
        Box::pin(async {
            Err(CrawlError::Fatal(
                "on-demand fetch is not supported".to_owned(),
            ))
        })
    }
}

/// Executor backing `glass-host`: proxy leases, adaptive pacing, and marketplace adapters.
pub struct LiveCrawlExecutor {
    proxy_manager: Arc<ProxyManager>,
    limiter: Arc<AdaptiveLimiter>,
    marketplaces: HashMap<Source, Arc<dyn Marketplace>>,
}

impl LiveCrawlExecutor {
    /// Builds the demo executor with one [`DemoMarketplace`] per demo source.
    #[must_use]
    pub fn new(proxy_manager: Arc<ProxyManager>) -> Self {
        Self::with_marketplaces(
            proxy_manager,
            Source::ALL
                .into_iter()
                .map(|source| Arc::new(DemoMarketplace::new(source)) as Arc<dyn Marketplace>)
                .collect(),
        )
    }

    /// Builds an executor wired to an explicit list of [`Marketplace`] adapters.
    #[must_use]
    pub fn with_marketplaces(
        proxy_manager: Arc<ProxyManager>,
        marketplaces: Vec<Arc<dyn Marketplace>>,
    ) -> Self {
        let registry = marketplaces
            .into_iter()
            .map(|marketplace| (marketplace.source(), marketplace))
            .collect();
        Self {
            proxy_manager,
            limiter: Arc::new(AdaptiveLimiter::new()),
            marketplaces: registry,
        }
    }

    fn marketplace(&self, source: Source, op: &str) -> Result<&Arc<dyn Marketplace>, CrawlError> {
        self.marketplaces.get(&source).ok_or_else(|| {
            CrawlError::Fatal(format!("unsupported source for {op}: {}", source.as_str()))
        })
    }

    fn context<'a>(
        &'a self,
        worker_key: &'a str,
        proxy: Option<&'a str>,
        egress_id: &'a str,
        cred: Option<&'a CredentialPayload>,
    ) -> CrawlContext<'a> {
        CrawlContext {
            worker_key,
            proxy,
            egress_id,
            cred,
        }
    }

    async fn run_task(
        &self,
        task: &TaskAssignment,
        cred: Option<&CredentialPayload>,
    ) -> Result<(u32, String, TaskErrorContext), Box<(CrawlError, TaskErrorContext)>> {
        let started = Instant::now();
        let source = payload_source(&task.payload);
        let mut timing = TaskTiming::default();
        let proxy_start = Instant::now();
        let lease_context = LeaseContext {
            task_id: Some(task.task_id.0),
            task_type: task.task_type.as_str(),
            lane: task.lane.as_deref().unwrap_or(""),
            game_id: payload_game(&task.payload),
        };
        let acquired = match self
            .proxy_manager
            .acquire_for_task(
                &task.worker_id,
                source,
                lease_context,
                task.lease_per_worker,
                lease_need_secs(task, source),
            )
            .await
        {
            Ok(opt) => opt,
            Err(e) if task.require_proxy => {
                timing.proxy_wait = proxy_start.elapsed();
                let err = proxy_acquire_error(e);
                let ctx = build_error_context(
                    task,
                    &err,
                    Some("proxy_acquire"),
                    true,
                    None,
                    None,
                    None,
                    None,
                    &timing,
                );
                return Err(Box::new((err, ctx)));
            }
            Err(_) => None,
        };
        let lease = match (task.require_proxy, acquired) {
            (true, None) => {
                // No lease means no proxy: park the task rather than leak the host IP.
                timing.proxy_wait = proxy_start.elapsed();
                let err = CrawlError::Transient(
                    "no proxy lease available; refusing to crawl without a proxy".into(),
                );
                let ctx = build_error_context(
                    task,
                    &err,
                    Some("proxy_acquire"),
                    true,
                    None,
                    None,
                    None,
                    None,
                    &timing,
                );
                return Err(Box::new((err, ctx)));
            }
            (_, lease) => lease,
        };
        timing.proxy_wait = proxy_start.elapsed();
        let proxy_url = lease.as_ref().map(|l| l.url.clone());
        let egress_id = lease
            .as_ref()
            .map(|l| l.egress_id.clone())
            .unwrap_or_else(|| "direct".to_owned());
        // `0` means "use the host's built-in interval for this source"; only a
        // positive override replaces the adaptive bucket's base.
        if let Some(rate_ms) = task.rate_ms.filter(|&ms| ms > 0) {
            self.limiter.set_base_interval(source, &egress_id, rate_ms);
        }
        self.limiter.set_policy(
            source,
            &egress_id,
            lease.as_ref().and_then(|l| l.arm.as_deref()) == Some("adaptive"),
            lease.as_ref().and_then(|l| l.ceiling_interval_ms),
        );

        let mut failed_item_id: Option<String> = None;
        let lease_deadline = lease.as_ref().map(ProxyLease::usable_until);
        let result = match &task.payload {
            TaskPayload::Warmup { source } => {
                self.warmup_source(
                    task.worker_id.as_str(),
                    *source,
                    proxy_url.as_deref(),
                    &egress_id,
                    cred,
                    &mut timing,
                )
                .await
            }
            TaskPayload::List {
                source,
                game_id,
                platform,
                page,
                mode: _,
            } => {
                self.execute_list(
                    task.worker_id.as_str(),
                    *source,
                    game_id,
                    platform,
                    *page,
                    proxy_url.as_deref(),
                    &egress_id,
                    cred,
                    &mut timing,
                )
                .await
            }
            TaskPayload::DetailBatch {
                source,
                game_id,
                product_ids,
            } => {
                let check_only = task.task_type == TaskType::CheckActive;
                self.execute_detail_batch(
                    task.worker_id.as_str(),
                    *source,
                    game_id,
                    product_ids,
                    check_only,
                    proxy_url.as_deref(),
                    &egress_id,
                    lease_deadline,
                    cred,
                    &mut timing,
                    &mut failed_item_id,
                )
                .await
            }
        };

        let lease_id = lease.as_ref().and_then(|l| l.lease_id.clone());
        let lease_arm = lease.as_ref().and_then(|l| l.arm.clone());
        timing.ceiling_interval_ms = lease.as_ref().and_then(|l| l.ceiling_interval_ms);
        // A blocked/refused exclusive lease is dead for this worker: tell the broker to
        // drop it so the next attempt extracts a fresh IP instead of re-quarantining it.
        let block_outcome = if task.lease_per_worker {
            ProxyReportOutcome::Dead
        } else {
            ProxyReportOutcome::Blocked
        };
        match &result {
            Ok(_) => {
                self.limiter.on_success(source, &egress_id);
                self.proxy_manager
                    .report_proxy(lease_id.as_deref(), source, ProxyReportOutcome::Success)
                    .await;
            }
            Err(CrawlError::Blocked {
                retry_after_secs, ..
            }) => {
                self.limiter.on_block(source, &egress_id, *retry_after_secs);
                self.proxy_manager
                    .report_proxy(lease_id.as_deref(), source, block_outcome)
                    .await;
                // A block is scoped to the site: quarantine this (lease, source)
                // pair only, so other sources keep using the same egress.
                self.proxy_manager.block_source(&task.worker_id, source);
                self.drop_cached_client(task.worker_id.as_str(), source)
                    .await;
            }
            // A dead egress must never be leased again; the task retries on a fresh IP.
            Err(CrawlError::Proxy(_)) => {
                let outcome = if task.lease_per_worker {
                    ProxyReportOutcome::Dead
                } else {
                    ProxyReportOutcome::ProxyError
                };
                self.proxy_manager
                    .report_proxy(lease_id.as_deref(), source, outcome)
                    .await;
                self.proxy_manager.invalidate(&task.worker_id, source);
                self.drop_cached_client(task.worker_id.as_str(), source)
                    .await;
            }
            Err(_) => {}
        }
        log_task_finished(task, source, &timing, started.elapsed(), &result);
        match result {
            Ok(ok) => {
                let ctx = build_timing_context(
                    task,
                    lease.is_some(),
                    Some(&egress_id),
                    lease_id.as_deref(),
                    lease_arm.as_deref(),
                    &timing,
                );
                Ok((ok.0, ok.1, ctx))
            }
            Err(err) => {
                let ctx = build_error_context(
                    task,
                    &err,
                    None,
                    lease.is_some(),
                    Some(&egress_id),
                    lease_id.as_deref(),
                    lease_arm.as_deref(),
                    failed_item_id,
                    &timing,
                );
                Err(Box::new((err, ctx)))
            }
        }
    }

    async fn drop_cached_client(&self, worker_key: &str, source: Source) {
        if let Some(marketplace) = self.marketplaces.get(&source) {
            marketplace.drop_client(worker_key).await;
        }
    }

    async fn warmup_source(
        &self,
        worker_key: &str,
        source: Source,
        proxy: Option<&str>,
        egress_id: &str,
        cred: Option<&CredentialPayload>,
        timing: &mut TaskTiming,
    ) -> Result<(u32, String), CrawlError> {
        let marketplace = self.marketplace(source, "warmup")?;
        let wait_start = Instant::now();
        let waited = self.limiter.wait_turn(source, egress_id).await;
        timing.rate_wait += wait_start.elapsed();
        if waited.waited_ms > 0 {
            self.limiter.on_throttled(source, egress_id);
        }
        timing.raw_pages = timing.raw_pages.saturating_add(1);
        let ctx = self.context(worker_key, proxy, egress_id, cred);
        let warm_start = Instant::now();
        let result = marketplace.warmup(&ctx).await;
        if result.is_ok() {
            self.limiter.on_success(source, egress_id);
        }
        timing.warm += warm_start.elapsed();
        result
    }

    #[expect(clippy::too_many_arguments)]
    async fn execute_list(
        &self,
        worker_key: &str,
        source: Source,
        game_id: &str,
        platform: &str,
        page: u32,
        proxy: Option<&str>,
        egress_id: &str,
        cred: Option<&CredentialPayload>,
        timing: &mut TaskTiming,
    ) -> Result<(u32, String), CrawlError> {
        let marketplace = self.marketplace(source, "list")?;
        let wait_start = Instant::now();
        let waited = self.limiter.wait_turn(source, egress_id).await;
        timing.rate_wait += wait_start.elapsed();
        if waited.waited_ms > 0 {
            self.limiter.on_throttled(source, egress_id);
        }
        timing.raw_pages = timing.raw_pages.saturating_add(1);
        let ctx = self.context(worker_key, proxy, egress_id, cred);
        let (records, phase) = marketplace
            .fetch_list(&ctx, game_id, platform, page)
            .await?;
        self.limiter.on_success(source, egress_id);
        timing.warm += phase.warm;
        timing.fetch += phase.fetch;
        let count = u32::try_from(records.len()).unwrap_or(u32::MAX);
        let payload = json!({
            "source": source.as_str(),
            "game_id": game_id,
            "platform": platform,
            "page": page,
            "records": records,
        })
        .to_string();
        Ok((count, payload))
    }

    #[expect(clippy::too_many_arguments)]
    async fn execute_detail_batch(
        &self,
        worker_key: &str,
        source: Source,
        game_id: &str,
        product_ids: &[String],
        check_only: bool,
        proxy: Option<&str>,
        egress_id: &str,
        lease_deadline: Option<Instant>,
        cred: Option<&CredentialPayload>,
        timing: &mut TaskTiming,
        failed_item_id: &mut Option<String>,
    ) -> Result<(u32, String), CrawlError> {
        let marketplace = self.marketplace(source, "detail_batch")?;
        let ctx = self.context(worker_key, proxy, egress_id, cred);
        let mut details: Vec<Value> = Vec::with_capacity(product_ids.len());
        let mut inactive_ids: Vec<String> = Vec::new();
        let mut active_ids: Vec<String> = Vec::new();
        let mut deferred_ids: Vec<String> = Vec::new();

        let budget = egress_page_budget(source);
        for (index, product_id) in product_ids.iter().enumerate() {
            if self.limiter.requests_on(source, egress_id) >= budget {
                deferred_ids.extend(product_ids[index..].iter().cloned());
                break;
            }
            // A short-lived lease is the scarce resource: never start an item whose
            // rate-limit slot lands past the lease expiry, because the fetch would
            // fail on a dead egress and waste the whole item. Hand the remainder
            // back to the queue instead.
            if let Some(deadline) = lease_deadline
                && self.limiter.next_slot(source, egress_id) >= deadline
            {
                deferred_ids.push(product_id.clone());
                continue;
            }
            let wait_start = Instant::now();
            let waited = self.limiter.wait_turn(source, egress_id).await;
            timing.rate_wait += wait_start.elapsed();
            if waited.waited_ms > 0 {
                self.limiter.on_throttled(source, egress_id);
            }
            // Another worker may have reserved the slot we raced for; re-check
            // against the real clock before spending a request on a dead lease.
            if lease_deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                deferred_ids.push(product_id.clone());
                continue;
            }
            let item_start = Instant::now();
            // One slow item must not take the other six down with it: a transient
            // error is retried on its own before it can fail the whole batch.
            let mut attempt = 0;
            let detail = loop {
                attempt += 1;
                timing.raw_pages = timing.raw_pages.saturating_add(1);
                match marketplace
                    .fetch_detail(&ctx, game_id, product_id, "")
                    .await
                {
                    Ok((value, phase)) => {
                        timing.warm += phase.warm;
                        timing.fetch += phase.fetch;
                        break value;
                    }
                    Err(CrawlError::Transient(_)) if attempt < 2 => {}
                    Err(err) => {
                        *failed_item_id = Some(product_id.clone());
                        return Err(err);
                    }
                }
            };
            self.limiter.on_success(source, egress_id);
            let item_elapsed = item_start.elapsed();
            timing.max_item = timing.max_item.max(item_elapsed);
            let item_ms = millis(item_elapsed);
            if item_ms >= SLOW_ITEM_LOG_MS {
                warn!(
                    worker_id = worker_key,
                    source = source.as_str(),
                    product_id = %product_id,
                    elapsed_ms = item_ms,
                    "slow detail item"
                );
            }

            match detail {
                Some(d) if glass_core::parser::listing_inactive(source.as_str(), &d) => {
                    // Marketplaces keep returning a full detail payload after a sale
                    // or off-shelf; only the source status field proves it is gone.
                    inactive_ids.push(product_id.clone());
                }
                Some(d) => {
                    active_ids.push(product_id.clone());
                    if !check_only {
                        details.push(json!({ "product_id": product_id, "detail": d }));
                    }
                }
                None => {
                    inactive_ids.push(product_id.clone());
                }
            }
        }

        if self.limiter.requests_on(source, egress_id) >= budget
            && let Ok(worker_id) = WorkerId::try_new(worker_key)
        {
            // The egress has spent its per-source budget: quarantine the lease so
            // the next task fetches a fresh IP instead of reusing a blocked one.
            self.proxy_manager.block_source(&worker_id, source);
        }

        let count = u32::try_from(active_ids.len() + inactive_ids.len()).unwrap_or(u32::MAX);
        let payload = json!({
            "source": source.as_str(),
            "game_id": game_id,
            "check_only": check_only,
            "active_ids": active_ids,
            "inactive_ids": inactive_ids,
            "details": details,
            // Items whose rate-limit slot would land past the lease expiry. They
            // keep their missing-detail / stale-check state, so the next scheduler
            // pass re-enqueues them without consuming an attempt.
            "deferred_ids": deferred_ids,
        })
        .to_string();
        Ok((count, payload))
    }

    /// Fetches one marketplace detail page on demand (`POST /api/analyze-url`).
    ///
    /// Mirrors the detail lane's client selection but runs without a task lease,
    /// so it borrows a proxy lease and rate-limit slot from the shared manager.
    ///
    /// # Errors
    ///
    /// Returns [`CrawlError`] on transport, block, or unsupported-source failures.
    pub async fn fetch_detail_once(
        &self,
        source: Source,
        game_id: &str,
        product_id: &str,
        platform: &str,
        cred: Option<&CredentialPayload>,
    ) -> Result<Option<Value>, CrawlError> {
        let marketplace = self.marketplace(source, "analyze-url")?;
        let worker_key = "analyze-url";
        let worker = WorkerId::try_new(worker_key)
            .map_err(|e| CrawlError::Fatal(format!("invalid analyze worker id: {e}")))?;
        let lease = self
            .proxy_manager
            .acquire_for(&worker, source, "detail_batch", false)
            .await
            .unwrap_or(None);
        let proxy_url = lease.as_ref().map(|lease| lease.url.clone());
        let egress_id = lease
            .as_ref()
            .map_or_else(|| "direct".to_owned(), |lease| lease.egress_id.clone());
        let (adaptive, ceiling) = lease.as_ref().map_or((false, None), |lease| {
            (
                lease.arm.as_deref() == Some("adaptive"),
                lease.ceiling_interval_ms,
            )
        });
        self.limiter
            .set_policy(source, &egress_id, adaptive, ceiling);
        let waited = self.limiter.wait_turn(source, &egress_id).await;
        if waited.waited_ms > 0 {
            self.limiter.on_throttled(source, &egress_id);
        }

        let ctx = self.context(worker_key, proxy_url.as_deref(), &egress_id, cred);
        let result = marketplace
            .fetch_detail(&ctx, game_id, product_id, platform)
            .await;
        match &result {
            Ok(_) => self.limiter.on_success(source, &egress_id),
            Err(CrawlError::Blocked {
                retry_after_secs, ..
            }) => {
                self.limiter.on_block(source, &egress_id, *retry_after_secs);
                self.proxy_manager
                    .report_proxy(
                        lease.as_ref().and_then(|lease| lease.lease_id.as_deref()),
                        source,
                        ProxyReportOutcome::Blocked,
                    )
                    .await;
            }
            Err(_) => {}
        }
        result.map(|(detail, _phase)| detail)
    }
}

impl CrawlExecutor for LiveCrawlExecutor {
    fn proxy_leases(&self) -> Vec<glass_proto::ProxyLeaseInfo> {
        self.proxy_manager.snapshot()
    }

    fn invalidate_proxy_egress(&self, egress: &str) -> usize {
        self.proxy_manager.invalidate_egress(egress)
    }

    fn set_proxy_pools(&self, pools: Vec<glass_proto::ProxyPoolEndpoint>) {
        self.proxy_manager.set_pools(pools);
    }

    fn proxy_stats(&self) -> glass_proto::ProxyPoolStats {
        self.proxy_manager.stats()
    }

    fn fetch_detail_once<'a>(
        &'a self,
        source: Source,
        game_id: &'a str,
        product_id: &'a str,
        platform: &'a str,
        cred: Option<&'a CredentialPayload>,
    ) -> Pin<Box<dyn Future<Output = Result<Option<Value>, CrawlError>> + Send + 'a>> {
        Box::pin(LiveCrawlExecutor::fetch_detail_once(
            self, source, game_id, product_id, platform, cred,
        ))
    }

    fn execute<'a>(
        &'a self,
        task: &'a TaskAssignment,
        cred: Option<&'a CredentialPayload>,
    ) -> Pin<Box<dyn Future<Output = TaskResult> + Send + 'a>> {
        Box::pin(async move {
            let started = Instant::now();
            match self.run_task(task, cred).await {
                Ok((items_count, payload_json, timing)) => TaskResult {
                    task_id: task.task_id,
                    worker_id: task.worker_id.clone(),
                    outcome: TaskOutcome::Ok,
                    duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                    items_count,
                    payload_json,
                    error_context: None,
                    timing: Some(timing),
                },
                Err(boxed) => {
                    let (err, ctx) = *boxed;
                    let outcome = match err {
                        CrawlError::Blocked {
                            retry_after_secs, ..
                        } => TaskOutcome::Blocked {
                            retry_after_secs,
                            egress_scoped: self
                                .marketplaces
                                .get(&payload_source(&task.payload))
                                .is_some_and(|marketplace| marketplace.egress_scoped_block()),
                        },
                        CrawlError::AuthExpired(_) => TaskOutcome::AuthExpired,
                        other => TaskOutcome::Error {
                            message: other.to_string(),
                        },
                    };
                    TaskResult {
                        task_id: task.task_id,
                        worker_id: task.worker_id.clone(),
                        outcome,
                        duration_ms: u64::try_from(started.elapsed().as_millis())
                            .unwrap_or(u64::MAX),
                        items_count: 0,
                        payload_json: String::new(),
                        error_context: Some(ctx.clone()),
                        timing: Some(ctx),
                    }
                }
            }
        })
    }
}

fn crawl_error_kind(err: &CrawlError) -> &'static str {
    match err {
        CrawlError::Proxy(_) => "proxy",
        CrawlError::Blocked { .. } => "blocked",
        CrawlError::AuthExpired(_) => "auth_expired",
        CrawlError::Transient(_) => "transient",
        CrawlError::Fatal(_) => "fatal",
    }
}

fn build_timing_context(
    task: &TaskAssignment,
    proxy_used: bool,
    egress: Option<&str>,
    lease_id: Option<&str>,
    arm: Option<&str>,
    timing: &TaskTiming,
) -> TaskErrorContext {
    let phase = if matches!(task.payload, TaskPayload::Warmup { .. }) {
        "warmup"
    } else {
        task.task_type.as_str()
    };
    TaskErrorContext {
        error_kind: None,
        phase: Some(phase.to_owned()),
        proxy_used,
        egress: egress.map(glass_core::redact::redact_proxy),
        lease_id: lease_id.map(str::to_owned),
        failed_item_id: None,
        signal: None,
        proxy_wait_ms: millis(timing.proxy_wait),
        rate_wait_ms: millis(timing.rate_wait),
        warm_ms: millis(timing.warm),
        fetch_ms: millis(timing.fetch),
        raw_pages: timing.raw_pages,
        experiment_arm: arm.map(str::to_owned),
        ceiling_interval_ms: timing.ceiling_interval_ms,
    }
}

#[expect(clippy::too_many_arguments)]
fn build_error_context(
    task: &TaskAssignment,
    err: &CrawlError,
    phase_override: Option<&str>,
    proxy_used: bool,
    egress: Option<&str>,
    lease_id: Option<&str>,
    arm: Option<&str>,
    failed_item_id: Option<String>,
    timing: &TaskTiming,
) -> TaskErrorContext {
    let msg = err.to_string();
    let mut ctx = build_timing_context(task, proxy_used, egress, lease_id, arm, timing);
    if let Some(phase) = phase_override {
        ctx.phase = Some(phase.to_owned());
    } else if msg.contains("warmup") {
        ctx.phase = Some("warmup".to_owned());
    }
    ctx.error_kind = Some(crawl_error_kind(err).to_owned());
    ctx.failed_item_id = failed_item_id;
    ctx.signal = match err {
        CrawlError::Blocked { signal, .. } if !signal.is_empty() => Some(signal.clone()),
        _ => None,
    };
    ctx
}

fn log_task_finished(
    task: &TaskAssignment,
    source: Source,
    timing: &TaskTiming,
    total: Duration,
    result: &Result<(u32, String), CrawlError>,
) {
    let outcome = match result {
        Ok(_) => "ok",
        Err(CrawlError::Blocked { .. }) => "blocked",
        Err(CrawlError::AuthExpired(_)) => "auth_expired",
        Err(_) => "error",
    };
    let items = result.as_ref().map_or(0, |(count, _)| *count);
    let total_ms = millis(total);
    let proxy_wait_ms = millis(timing.proxy_wait);
    let rate_wait_ms = millis(timing.rate_wait);
    let warm_ms = millis(timing.warm);
    let fetch_ms = millis(timing.fetch);
    let max_item_ms = millis(timing.max_item);
    let work_ms = total_ms.saturating_sub(rate_wait_ms);
    let task_id = task.task_id;
    let worker_id = &task.worker_id;
    let task_type = task.task_type.as_str();
    let source = source.as_str();
    if total_ms >= SLOW_TASK_WARN_MS {
        warn!(
            %task_id,
            %worker_id,
            task_type,
            source,
            outcome,
            total_ms,
            work_ms,
            proxy_wait_ms,
            rate_wait_ms,
            warm_ms,
            fetch_ms,
            max_item_ms,
            items,
            "slow crawl task"
        );
    } else if total_ms >= SLOW_TASK_LOG_MS {
        info!(
            %task_id,
            %worker_id,
            task_type,
            source,
            outcome,
            total_ms,
            work_ms,
            proxy_wait_ms,
            rate_wait_ms,
            warm_ms,
            fetch_ms,
            max_item_ms,
            items,
            "slow crawl task"
        );
    } else {
        info!(
            %task_id,
            %worker_id,
            task_type,
            source,
            outcome,
            total_ms,
            work_ms,
            proxy_wait_ms,
            rate_wait_ms,
            warm_ms,
            fetch_ms,
            max_item_ms,
            items,
            "crawl task finished"
        );
    }
}

const fn payload_source(payload: &TaskPayload) -> Source {
    match payload {
        TaskPayload::List { source, .. }
        | TaskPayload::DetailBatch { source, .. }
        | TaskPayload::Warmup { source } => *source,
    }
}

fn payload_game(payload: &TaskPayload) -> &str {
    match payload {
        TaskPayload::List { game_id, .. } | TaskPayload::DetailBatch { game_id, .. } => game_id,
        TaskPayload::Warmup { .. } => "",
    }
}

/// Seconds a lease must remain usable for this task at the source's base interval.
///
/// Reusing a shared lease that is about to expire makes the batch defer every item
/// whose rate-limit slot lands past the expiry; requiring enough headroom keeps the
/// whole batch on one egress instead of burning a new proxy on each retry.
fn lease_need_secs(task: &TaskAssignment, source: Source) -> u64 {
    const MARGIN_SECS: u64 = 5;
    let rate_ms = task
        .rate_ms
        .filter(|&ms| ms > 0)
        .unwrap_or_else(|| source.default_rate_ms());
    match &task.payload {
        TaskPayload::DetailBatch { product_ids, .. } => {
            let items = u64::try_from(product_ids.len()).unwrap_or(u64::MAX);
            items
                .saturating_mul(rate_ms)
                .saturating_div(1000)
                .saturating_add(MARGIN_SECS)
        }
        // A list page plus its warmup/preflight.
        _ => MARGIN_SECS.saturating_mul(2),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_response_detects_status_and_non_json() {
        assert_eq!(
            classify_response(403, "forbidden", false),
            Some("status_403")
        );
        assert_eq!(
            classify_response(429, "slow down", true),
            Some("status_429")
        );
        assert_eq!(
            classify_response(200, "<html>bad gateway</html>", true),
            Some("non_json")
        );
        assert_eq!(classify_response(200, r#"{"success":true}"#, true), None);
        assert_eq!(classify_response(200, "plain text", false), None);
    }

    #[tokio::test]
    async fn adaptive_limiter_backs_off_on_block() {
        let limiter = AdaptiveLimiter::new();
        let source = Source::DemoMarket;
        let egress = "127.0.0.1:9000";
        let _permit = limiter.wait_turn(source, egress).await;
        limiter.on_block(source, egress, 30);
        let guard = limiter.buckets.lock().unwrap();
        let bucket = guard
            .get(&(source, egress.to_owned()))
            .expect("bucket created");
        assert!(bucket.effective_interval_ms >= 1000);
        assert!(bucket.next_allowed > Instant::now() + Duration::from_secs(20));
    }

    #[tokio::test]
    async fn adaptive_limiter_caps_in_flight_per_egress() {
        let limiter = AdaptiveLimiter::new();
        let source = Source::DemoMarket;
        let egress = "127.0.0.1:9001";
        limiter.set_base_interval(source, egress, 100);
        let first = limiter.wait_turn(source, egress).await;
        let second = limiter.wait_turn(source, egress).await;

        assert!(
            tokio::time::timeout(Duration::from_millis(50), limiter.wait_turn(source, egress))
                .await
                .is_err(),
            "a third concurrent request must block on the in-flight gate"
        );

        drop(first);
        let third = tokio::time::timeout(
            Duration::from_millis(500),
            limiter.wait_turn(source, egress),
        )
        .await
        .expect("a released permit must admit the waiting request");
        drop((second, third));
    }

    #[test]
    fn demo_budget_is_unbounded() {
        for source in Source::ALL {
            assert_eq!(egress_page_budget(source), u32::MAX);
        }
    }
}
