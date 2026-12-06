//! Proxy lease management and credential redaction (`glass/crawler/proxy_pool.py` parity).

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use glass_core::clock::{Clock, SystemClock};
use glass_core::config::ProxyConfig;
use glass_proto::{
    ProxyLeaseGrant, ProxyLeaseInfo, ProxyLeaseReport, ProxyPoolEndpoint, ProxyPoolStats,
    ProxyReportOutcome, Source, WorkerId,
};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::Value;
use thiserror::Error;
use url::Url;

use crate::http::{HttpClient, HttpError};

const LEASE_SAFETY_MARGIN_SECS: u64 = 5;
const DEFAULT_POOL_TTL_SECS: u64 = 60;

/// Errors raised while fetching or parsing dynamic proxy leases.
#[derive(Debug, Error)]
pub enum ProxyError {
    /// Failed calling the short-lived proxy provider HTTP endpoint.
    #[error("proxy pool HTTP error: {0}")]
    Http(#[from] HttpError),
    /// Provider returned an unexpected status or malformed payload.
    #[error("invalid proxy provider response: {0}")]
    InvalidResponse(String),
    /// A per-worker exclusive lease could not be obtained: every candidate egress is
    /// already held by another worker. The task must park and retry later.
    #[error("exclusive proxy unavailable: {0}")]
    NoExclusiveEgress(String),
    /// The leader's daily proxy budget is paced out. Do not fall back to a local
    /// provider pool: that would spend the IP the budget is trying to protect.
    #[error("proxy budget exhausted")]
    BudgetExhausted,
}

/// Task attribution attached to a broker lease request.
#[derive(Debug, Clone, Copy)]
pub struct LeaseContext<'a> {
    /// Task that is about to use the lease.
    pub task_id: Option<u64>,
    /// Task type (`list`, `detail_batch`, `check_active`, `warmup`).
    pub task_type: &'a str,
    /// Scheduler lane derived from the dedupe key.
    pub lane: &'a str,
    /// Internal game slug.
    pub game_id: &'a str,
}

impl Default for LeaseContext<'_> {
    fn default() -> Self {
        Self {
            task_id: None,
            task_type: "unknown",
            lane: "",
            game_id: "",
        }
    }
}

/// Active proxy lease scoped to a logical worker and marketplace source.
#[derive(Clone)]
pub struct ProxyLease {
    /// Full proxy URL (`http://user:pass@host:port` or similar).
    pub url: String,
    /// Public exit IP/port identifier (`host:port`) without credentials.
    pub egress_id: String,
    /// Local monotonic expiry timestamp.
    pub expires_at: Instant,
    /// Original lease TTL in seconds.
    pub ttl_secs: u64,
    /// Remaining provider quota from the response that produced this lease.
    pub surplus: Option<i64>,
    /// Leader broker lease id when this lease came from the broker.
    pub lease_id: Option<String>,
    /// A/B arm from the broker grant (`adaptive` or `fixed`).
    pub arm: Option<String>,
    /// Site ceiling interval (ms) from the broker grant.
    pub ceiling_interval_ms: Option<u64>,
    /// Sources this lease is currently allowed to serve.
    pub supported_sources: Vec<Source>,
}

impl std::fmt::Debug for ProxyLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProxyLease")
            .field("url", &redact_proxy_url(&self.url))
            .field("egress_id", &self.egress_id)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

impl ProxyLease {
    /// Latest instant this lease may start a request: the provider expiry minus the
    /// host's safety margin.
    #[must_use]
    pub fn usable_until(&self) -> Instant {
        self.expires_at
            .checked_sub(Duration::from_secs(LEASE_SAFETY_MARGIN_SECS))
            .unwrap_or(self.expires_at)
    }
}

/// One lease shared by every worker and source on this host.
struct SharedLease {
    lease: ProxyLease,
    /// Sources that actually acquired this lease, mapped to the last worker that
    /// used it. The lease is usable for every source, but only these were really
    /// requested; ops telemetry must not invent leases for idle sources.
    sources: HashMap<Source, String>,
    /// Sources this egress was refused for, until when. A block is per site, so
    /// other sources keep using the same egress instead of rotating the IP.
    blocked: HashMap<Source, Instant>,
}

impl SharedLease {
    fn new(lease: ProxyLease, worker_id: &WorkerId, source: Source) -> Self {
        Self {
            lease,
            sources: HashMap::from([(source, worker_id.as_str().to_owned())]),
            blocked: HashMap::new(),
        }
    }

    fn mark_used(&mut self, worker_id: &WorkerId, source: Source) {
        self.sources.insert(source, worker_id.as_str().to_owned());
    }

    fn is_blocked(&self, source: Source, now: Instant) -> bool {
        self.blocked.get(&source).is_some_and(|until| *until > now)
    }
}

/// HTTP client for the leader-side proxy lease broker.
struct ProxyBrokerClient {
    base: String,
    token: String,
    host_id: String,
    client: HttpClient,
}

/// Broker failure classification: a budget refusal must not trigger local fallback.
enum BrokerClientError {
    BudgetExhausted,
    Other(String),
}

impl ProxyBrokerClient {
    fn new(
        base: String,
        token: String,
        host_id: String,
        ca_pem_path: Option<&Path>,
    ) -> Option<Self> {
        let client = HttpClient::new_with_ca(None, Duration::from_secs(10), ca_pem_path).ok()?;
        Some(Self {
            base,
            token,
            host_id,
            client,
        })
    }

    fn headers(&self) -> HashMap<String, String> {
        HashMap::from([
            ("X-Cluster-Token".to_owned(), self.token.clone()),
            ("Content-Type".to_owned(), "application/json".to_owned()),
        ])
    }

    async fn acquire(
        &self,
        source: Source,
        worker_id: &str,
        min_ttl_secs: u64,
        context: &LeaseContext<'_>,
    ) -> Result<ProxyLeaseGrant, BrokerClientError> {
        let body = serde_json::json!({
            "host_id": self.host_id,
            "source": source.as_str(),
            "worker_id": worker_id,
            "min_ttl_secs": min_ttl_secs,
            "task_id": context.task_id,
            "task_type": context.task_type,
            "lane": context.lane,
            "game_id": context.game_id,
        })
        .to_string();
        let response = self
            .client
            .post_raw(
                &format!("{}/api/proxy/lease", self.base),
                body,
                &self.headers(),
            )
            .await
            .map_err(|err| BrokerClientError::Other(err.to_string()))?;
        if response.status == 429 && response.text.contains("budget_exhausted") {
            return Err(BrokerClientError::BudgetExhausted);
        }
        if response.status != 200 {
            return Err(BrokerClientError::Other(format!(
                "proxy broker HTTP {}: {}",
                response.status, response.text
            )));
        }
        serde_json::from_str(&response.text)
            .map_err(|err| BrokerClientError::Other(format!("invalid proxy grant: {err}")))
    }

    async fn report(&self, lease_id: &str, source: Source, outcome: ProxyReportOutcome) {
        let report = ProxyLeaseReport {
            lease_id: lease_id.to_owned(),
            source,
            outcome,
        };
        let Ok(body) = serde_json::to_string(&report) else {
            return;
        };
        if let Ok(response) = self
            .client
            .post_raw(
                &format!("{}/api/proxy/report", self.base),
                body,
                &self.headers(),
            )
            .await
            && response.status != 200
        {
            tracing::warn!(
                status = response.status,
                body = %response.text,
                "proxy broker report rejected"
            );
        }
    }
}

/// Masks `username:password@` in a proxy URL while keeping scheme, host, and port intact.
#[must_use]
pub fn redact_proxy_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(mut parsed) = Url::parse(trimmed)
        && (!parsed.username().is_empty() || parsed.password().is_some())
    {
        let _ = parsed.set_username("***");
        let _ = parsed.set_password(Some("***"));
        return parsed.to_string();
    }
    trimmed.to_owned()
}

/// Parses a proxy-provider JSON response (`{"code":200,"data":{"proxy_list":["host:port,ttl:user:pass"]}}`)
/// or plain `host:port` / `host:port:user:pass` line into `(url, egress_id, ttl_secs)`.
///
/// # Errors
///
/// Returns [`ProxyError::InvalidResponse`] if the payload cannot be parsed into a valid proxy.
pub fn parse_proxy_offer(
    body: &str,
    default_ttl_secs: u64,
) -> Result<(String, String, u64, Option<i64>), ProxyError> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err(ProxyError::InvalidResponse("empty proxy response".into()));
    }
    if trimmed.starts_with('{') {
        let payload: Value = serde_json::from_str(trimmed)
            .map_err(|e| ProxyError::InvalidResponse(format!("malformed JSON: {e}")))?;
        let code = payload.get("code").and_then(Value::as_i64).unwrap_or(0);
        if code != 200 {
            let msg = payload.get("msg").and_then(Value::as_str).unwrap_or("");
            return Err(ProxyError::InvalidResponse(format!(
                "provider returned code={code} {msg}"
            )));
        }
        let first = payload
            .pointer("/data/proxy_list/0")
            .and_then(Value::as_str)
            .ok_or_else(|| ProxyError::InvalidResponse("empty proxy_list".into()))?;
        let surplus = payload
            .pointer("/data/surplus_quantity")
            .and_then(Value::as_i64);
        let (url, egress, ttl) = parse_proxy_item(first, default_ttl_secs)?;
        return Ok((url, egress, ttl, surplus));
    }

    let first_line = trimmed
        .lines()
        .find(|line| !line.trim().is_empty())
        .ok_or_else(|| ProxyError::InvalidResponse("no proxy entry found".into()))?;
    let (url, egress, ttl) = parse_proxy_item(first_line.trim(), default_ttl_secs)?;
    Ok((url, egress, ttl, None))
}

fn parse_proxy_item(
    item: &str,
    default_ttl_secs: u64,
) -> Result<(String, String, u64), ProxyError> {
    let trimmed = item.trim();
    if trimmed.contains("://") {
        let parsed = Url::parse(trimmed)
            .map_err(|e| ProxyError::InvalidResponse(format!("invalid proxy URL: {e}")))?;
        let host = parsed
            .host_str()
            .ok_or_else(|| ProxyError::InvalidResponse("proxy URL missing host".into()))?;
        let port = parsed
            .port()
            .ok_or_else(|| ProxyError::InvalidResponse("proxy URL missing port".into()))?;
        return Ok((
            trimmed.to_owned(),
            format!("{host}:{port}"),
            default_ttl_secs,
        ));
    }

    if let Some((hostport, meta)) = trimmed.split_once(',') {
        let (host, port) = split_host_port(hostport)?;
        let (ttl_text, credentials) = meta.split_once(':').unwrap_or((meta, ""));
        let ttl_secs = ttl_text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|v| v.round() as u64)
            .unwrap_or(default_ttl_secs);
        let url = build_http_proxy_url(&host, port, credentials);
        return Ok((url, format!("{host}:{port}"), ttl_secs));
    }

    // Fallback plain formats: `host:port` or `host:port:user:pass`
    let parts: Vec<&str> = trimmed.split(':').collect();
    match parts.as_slice() {
        [host, port_s] => {
            let port = parse_port(port_s)?;
            if host.trim().is_empty() {
                return Err(ProxyError::InvalidResponse("empty proxy host".into()));
            }
            let h = host.trim();
            Ok((
                format!("http://{h}:{port}"),
                format!("{h}:{port}"),
                default_ttl_secs,
            ))
        }
        [host, port_s, user, pass] => {
            let port = parse_port(port_s)?;
            if host.trim().is_empty() {
                return Err(ProxyError::InvalidResponse("empty proxy host".into()));
            }
            let h = host.trim();
            let url = build_http_proxy_url(h, port, &format!("{user}:{pass}"));
            Ok((url, format!("{h}:{port}"), default_ttl_secs))
        }
        _ => Err(ProxyError::InvalidResponse(format!(
            "unrecognized proxy item format: {trimmed}"
        ))),
    }
}

fn split_host_port(hostport: &str) -> Result<(String, u16), ProxyError> {
    let candidate = format!("http://{}", hostport.trim());
    let parsed = Url::parse(&candidate)
        .map_err(|e| ProxyError::InvalidResponse(format!("invalid host:port `{hostport}`: {e}")))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| ProxyError::InvalidResponse("proxy item missing host".into()))?;
    let port = parsed
        .port()
        .ok_or_else(|| ProxyError::InvalidResponse("proxy item missing port".into()))?;
    Ok((host.to_owned(), port))
}

fn parse_port(raw: &str) -> Result<u16, ProxyError> {
    raw.trim()
        .parse::<u16>()
        .map_err(|e| ProxyError::InvalidResponse(format!("invalid proxy port `{raw}`: {e}")))
}

fn build_http_proxy_url(host: &str, port: u16, credentials: &str) -> String {
    let Some((user, pass)) = credentials.split_once(':') else {
        return format!("http://{host}:{port}");
    };
    if user.trim().is_empty() {
        return format!("http://{host}:{port}");
    }
    let u = utf8_percent_encode(user.trim(), NON_ALPHANUMERIC);
    let p = utf8_percent_encode(pass.trim(), NON_ALPHANUMERIC);
    format!("http://{u}:{p}@{host}:{port}")
}

/// Manages static proxy URLs and per-source leases shared by this host's workers.
pub struct ProxyManager {
    config: ProxyConfig,
    leases: Mutex<Option<SharedLease>>,
    /// Exclusive leases for per-worker sources, keyed by `(worker, source)`.
    worker_leases: Mutex<HashMap<(String, Source), ProxyLease>>,
    client: Option<HttpClient>,
    /// Provider APIs pushed from the master settings page, in preference order.
    pools: RwLock<Vec<ProxyPoolEndpoint>>,
    broker: Option<ProxyBrokerClient>,
    /// Round-robin cursor across `pools`.
    next_pool: AtomicUsize,
    /// Whether the master has supplied an explicit pool list (even an empty one).
    /// Successful provider fetches.
    fetches: AtomicU64,
    /// Lease requests served from the local cache.
    cache_hits: AtomicU64,
    /// Failed provider fetch attempts.
    failures: AtomicU64,
    /// Most recent provider error.
    last_error: Mutex<Option<String>>,
    /// Successful fetch count already reported in a heartbeat (for deltas).
    reported_fetches: AtomicU64,
    /// Failed fetch count already reported in a heartbeat (for deltas).
    reported_failures: AtomicU64,
    /// Successful fetch timestamps and task types for rolling 1h/24h statistics.
    fetches_log: Mutex<VecDeque<(Instant, Source, String)>>,
    /// Latest provider surplus quantity reported by any host.
    surplus: Mutex<Option<i64>>,
    /// Per-pool `(consecutive_failures, cooldown_until)` backoff state.
    pool_cooldowns: Mutex<HashMap<String, (u32, Instant)>>,
    /// Time source; deterministic tests install a manual clock.
    clock: Arc<dyn Clock>,
}

impl ProxyManager {
    /// Creates a new proxy manager from host configuration.
    #[must_use]
    pub fn new(config: ProxyConfig) -> Self {
        Self::with_clock(config, Arc::new(SystemClock))
    }

    /// Creates a proxy manager with an injected clock (deterministic lease tests).
    #[must_use]
    pub fn with_clock(config: ProxyConfig, clock: Arc<dyn Clock>) -> Self {
        let pools = Vec::new();
        let client = HttpClient::new_with_ca(None, Duration::from_secs(10), None).ok();
        Self {
            config,
            leases: Mutex::new(None),
            worker_leases: Mutex::new(HashMap::new()),
            client,
            pools: RwLock::new(pools),
            broker: None,
            next_pool: AtomicUsize::new(0),
            fetches: AtomicU64::new(0),
            cache_hits: AtomicU64::new(0),
            failures: AtomicU64::new(0),
            last_error: Mutex::new(None),
            reported_fetches: AtomicU64::new(0),
            reported_failures: AtomicU64::new(0),
            fetches_log: Mutex::new(VecDeque::new()),
            surplus: Mutex::new(None),
            pool_cooldowns: Mutex::new(HashMap::new()),
            clock,
        }
    }

    fn now(&self) -> Instant {
        self.clock.now()
    }

    /// Returns how much `counter` grew past `reported`, then advances `reported`.
    fn advance_reported(&self, reported: &AtomicU64, counter: &AtomicU64) -> u64 {
        let current = counter.load(Ordering::Relaxed);
        let previous = reported.swap(current, Ordering::Relaxed);
        current.saturating_sub(previous)
    }

    /// Attaches the leader-side proxy broker.
    #[must_use]
    pub fn with_broker(
        mut self,
        base: String,
        token: String,
        host_id: String,
        ca_pem_path: Option<&Path>,
    ) -> Self {
        self.broker = ProxyBrokerClient::new(base, token, host_id, ca_pem_path);
        self
    }

    fn mark_pool_healthy(&self, pool_id: &str) {
        if let Ok(mut guard) = self.pool_cooldowns.lock() {
            guard.remove(pool_id);
        }
    }

    fn mark_pool_failed(&self, pool_id: &str) {
        if let Ok(mut guard) = self.pool_cooldowns.lock() {
            let prev = guard.get(pool_id).map_or(0, |(n, _)| *n);
            let failures = prev.saturating_add(1);
            let shift = failures.saturating_sub(1).min(4);
            let secs = (30_u64.saturating_mul(1_u64 << shift)).min(300);
            guard.insert(
                pool_id.to_owned(),
                (failures, self.now() + Duration::from_secs(secs)),
            );
        }
    }

    fn record_fetch(&self, source: Source, task_type: &str, surplus: Option<i64>) {
        self.fetches.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut log) = self.fetches_log.lock() {
            log.push_back((self.now(), source, task_type.to_owned()));
            let cutoff = self.now() - Duration::from_secs(24 * 3600);
            while log.front().is_some_and(|(at, _, _)| *at < cutoff) {
                log.pop_front();
            }
        }
        if let Some(value) = surplus
            && let Ok(mut current) = self.surplus.lock()
        {
            *current = Some(value);
        }
        if let Ok(mut error) = self.last_error.lock() {
            *error = None;
        }
    }

    /// Snapshots rolling proxy-pool usage statistics for host heartbeats.
    #[must_use]
    pub fn stats(&self) -> ProxyPoolStats {
        let now = self.now();
        let mut by_1h: BTreeMap<String, u64> = BTreeMap::new();
        let mut by_24h: BTreeMap<String, u64> = BTreeMap::new();
        let mut by_task_1h: BTreeMap<String, u64> = BTreeMap::new();
        let mut by_task_24h: BTreeMap<String, u64> = BTreeMap::new();
        let mut fetches_1h = 0_u64;
        let mut fetches_24h = 0_u64;
        if let Ok(mut log) = self.fetches_log.lock() {
            let cutoff = now - Duration::from_secs(24 * 3600);
            while log.front().is_some_and(|(at, _, _)| *at < cutoff) {
                log.pop_front();
            }
            for (at, source, task_type) in log.iter() {
                let key = source.as_str().to_owned();
                *by_24h.entry(key.clone()).or_default() += 1;
                *by_task_24h.entry(task_type.clone()).or_default() += 1;
                fetches_24h += 1;
                if now.duration_since(*at) <= Duration::from_secs(3600) {
                    *by_1h.entry(key).or_default() += 1;
                    *by_task_1h.entry(task_type.clone()).or_default() += 1;
                    fetches_1h += 1;
                }
            }
        }
        let surplus = *self.surplus.lock().unwrap_or_else(|e| e.into_inner());
        // Report the increase since the previous heartbeat so the master can persist
        // durable burn telemetry without keeping its own baseline (which would be lost
        // on a master restart).
        let extractions_delta = self.advance_reported(&self.reported_fetches, &self.fetches);
        let failures_delta = self.advance_reported(&self.reported_failures, &self.failures);
        // `daily_rate` is consumed IPs per day, matching the UI's "估算 X/天".
        // Prefer the recent 1h pace: a quiet 24h average makes a nearly-empty pool
        // still look like it has a week left.
        let daily_rate = (fetches_1h as f64 * 24.0).max(fetches_24h as f64);
        let est_days = match surplus {
            Some(value) if daily_rate > 0.0 => Some(value as f64 / daily_rate),
            _ => None,
        };
        ProxyPoolStats {
            fetches: self.fetches.load(Ordering::Relaxed),
            cache_hits: self.cache_hits.load(Ordering::Relaxed),
            failures: self.failures.load(Ordering::Relaxed),
            fetches_1h,
            fetches_24h,
            fetches_by_source_1h: by_1h,
            fetches_by_source_24h: by_24h,
            fetches_by_task_type_1h: by_task_1h,
            fetches_by_task_type_24h: by_task_24h,
            surplus,
            daily_rate,
            est_days,
            last_error: self
                .last_error
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
            extractions_delta,
            failures_delta,
        }
    }

    /// Replaces the provider list pushed by the master settings page.
    pub fn set_pools(&self, pools: Vec<ProxyPoolEndpoint>) {
        let pools: Vec<ProxyPoolEndpoint> = pools
            .into_iter()
            .filter(|pool| !pool.url.trim().is_empty())
            .collect();
        *self.pools.write().unwrap_or_else(|e| e.into_inner()) = pools;
        self.next_pool.store(0, Ordering::Relaxed);
    }

    async fn fetch_pool_lease(&self, url: &str) -> Result<ProxyLease, ProxyError> {
        let client = self
            .client
            .as_ref()
            .ok_or_else(|| ProxyError::InvalidResponse("proxy pool client unavailable".into()))?;
        let resp = client.get_text(url, &HashMap::new()).await?;
        if resp.status != 200 {
            return Err(ProxyError::InvalidResponse(format!(
                "provider HTTP status {}",
                resp.status
            )));
        }
        let (url, egress_id, ttl_secs, surplus) =
            parse_proxy_offer(&resp.text, DEFAULT_POOL_TTL_SECS)?;
        Ok(ProxyLease {
            url,
            egress_id,
            expires_at: self.now() + Duration::from_secs(ttl_secs),
            ttl_secs,
            surplus,
            lease_id: None,
            arm: None,
            ceiling_interval_ms: None,
            supported_sources: Source::ALL.to_vec(),
        })
    }

    /// Acquires an active proxy lease for `(worker_id, source)` when proxy is enabled or required.
    ///
    /// This compatibility wrapper is used by callers that do not have a task type.
    ///
    /// # Errors
    ///
    /// Returns [`ProxyError`] if the dynamic proxy pool fetch fails or returns malformed data.
    pub async fn acquire(
        &self,
        worker_id: &WorkerId,
        source: Source,
    ) -> Result<Option<ProxyLease>, ProxyError> {
        self.acquire_for(worker_id, source, "unknown", false).await
    }

    /// Acquires a lease and attributes the provider fetch to `task_type`.
    ///
    /// When `exclusive` is set the lease is cached per `(worker, source)` and never
    /// handed to another worker; if every candidate egress is already held by a
    /// different worker this returns [`ProxyError::NoExclusiveEgress`] so the caller
    /// can park the task instead of sharing an IP.
    ///
    /// # Errors
    ///
    /// Returns [`ProxyError`] if the dynamic proxy pool fetch fails or returns malformed data.
    pub async fn acquire_for(
        &self,
        worker_id: &WorkerId,
        source: Source,
        task_type: &str,
        exclusive: bool,
    ) -> Result<Option<ProxyLease>, ProxyError> {
        let context = LeaseContext {
            task_type,
            ..LeaseContext::default()
        };
        self.acquire_for_task(
            worker_id,
            source,
            context,
            exclusive,
            LEASE_SAFETY_MARGIN_SECS,
        )
        .await
    }

    /// Acquires a lease and attributes the provider fetch to `task_type`, requiring
    /// enough remaining TTL for the caller's next batch.
    ///
    /// A shared lease with less than `required_secs` left is not reused: handing it
    /// to a batch would defer every item whose rate-limit slot lands past the expiry,
    /// wasting a proxy fetch and a retry generation. Fetch a fresh egress instead.
    ///
    /// # Errors
    ///
    /// Returns [`ProxyError`] if the dynamic proxy pool fetch fails or returns malformed data.
    pub async fn acquire_for_task(
        &self,
        worker_id: &WorkerId,
        source: Source,
        context: LeaseContext<'_>,
        exclusive: bool,
        required_secs: u64,
    ) -> Result<Option<ProxyLease>, ProxyError> {
        if exclusive {
            return self
                .acquire_exclusive(worker_id, source, &context, required_secs)
                .await;
        }
        let now = self.now();
        let hold = Duration::from_secs(LEASE_SAFETY_MARGIN_SECS.max(required_secs));
        {
            let mut guard = self.leases.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = guard.as_mut()
                && existing.lease.expires_at > now + hold
                && existing.lease.supported_sources.contains(&source)
                && !existing.is_blocked(source, now)
            {
                existing.mark_used(worker_id, source);
                let lease = existing.lease.clone();
                self.cache_hits.fetch_add(1, Ordering::Relaxed);
                return Ok(Some(lease));
            }
        }

        if let Some(broker) = self.broker.as_ref() {
            match broker
                .acquire(source, worker_id.as_str(), required_secs, &context)
                .await
            {
                Ok(grant) => {
                    let ttl_secs = grant.ttl_secs.max(1);
                    self.record_fetch(source, context.task_type, None);
                    let lease = ProxyLease {
                        url: grant.url,
                        egress_id: grant.egress,
                        expires_at: self.now() + Duration::from_secs(ttl_secs),
                        ttl_secs,
                        surplus: None,
                        lease_id: Some(grant.lease_id),
                        arm: grant.arm,
                        ceiling_interval_ms: grant.ceiling_interval_ms,
                        supported_sources: grant.supported_sources,
                    };
                    let mut guard = self.leases.lock().unwrap_or_else(|e| e.into_inner());
                    *guard = Some(SharedLease::new(lease.clone(), worker_id, source));
                    return Ok(Some(lease));
                }
                Err(BrokerClientError::BudgetExhausted) => {
                    return Err(ProxyError::BudgetExhausted);
                }
                Err(BrokerClientError::Other(err)) => {
                    tracing::warn!(error = %err, "leader proxy broker acquire failed; using local pool");
                }
            }
        }

        let pools: Vec<ProxyPoolEndpoint> = self
            .pools
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|pool| pool.enabled)
            .cloned()
            .collect();
        if !pools.is_empty() {
            let now = self.now();
            let mut healthy: Vec<ProxyPoolEndpoint> = Vec::new();
            let mut cooling: Vec<(Instant, ProxyPoolEndpoint)> = Vec::new();
            {
                let mut cd = self
                    .pool_cooldowns
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                cd.retain(|_, (_, until)| *until > now);
                for pool in pools {
                    if let Some(&(_, until)) = cd.get(&pool.id) {
                        cooling.push((until, pool));
                    } else {
                        healthy.push(pool);
                    }
                }
            }
            let mut ordered: Vec<ProxyPoolEndpoint> = Vec::new();
            if !healthy.is_empty() {
                let start = self.next_pool.fetch_add(1, Ordering::Relaxed) % healthy.len();
                for offset in 0..healthy.len() {
                    ordered.push(healthy[(start + offset) % healthy.len()].clone());
                }
            }
            cooling.sort_by_key(|(until, _)| *until);
            for (_, pool) in cooling {
                ordered.push(pool);
            }

            let mut last_error = None;
            for pool in &ordered {
                match self.fetch_pool_lease(pool.url.trim()).await {
                    Ok(lease) => {
                        self.mark_pool_healthy(&pool.id);
                        self.record_fetch(source, context.task_type, lease.surplus);
                        let mut guard = self.leases.lock().unwrap_or_else(|e| e.into_inner());
                        *guard = Some(SharedLease::new(lease.clone(), worker_id, source));
                        return Ok(Some(lease));
                    }
                    Err(err) => {
                        self.mark_pool_failed(&pool.id);
                        tracing::warn!(
                            pool = %pool.name,
                            error = %err,
                            "proxy pool endpoint failed; trying next"
                        );
                        last_error = Some(err);
                    }
                }
            }
            let error = last_error
                .unwrap_or_else(|| ProxyError::InvalidResponse("no enabled proxy pool".into()));
            self.failures.fetch_add(1, Ordering::Relaxed);
            if let Ok(mut slot) = self.last_error.lock() {
                *slot = Some(error.to_string());
            }
            return self.handle_pool_failure(error);
        }

        Ok(self.static_lease())
    }

    /// Per-worker exclusive acquisition: reuse this worker's own lease, otherwise ask
    /// the broker/pool for a fresh egress and reject one already held by another worker.
    async fn acquire_exclusive(
        &self,
        worker_id: &WorkerId,
        source: Source,
        context: &LeaseContext<'_>,
        required_secs: u64,
    ) -> Result<Option<ProxyLease>, ProxyError> {
        let key = (worker_id.as_str().to_owned(), source);
        let now = self.now();
        let hold = Duration::from_secs(LEASE_SAFETY_MARGIN_SECS.max(required_secs));
        {
            let mut guard = self.worker_leases.lock().unwrap_or_else(|e| e.into_inner());
            guard.retain(|_, lease| lease.expires_at > now + hold);
            if let Some(existing) = guard.get(&key) {
                self.cache_hits.fetch_add(1, Ordering::Relaxed);
                return Ok(Some(existing.clone()));
            }
        }

        let lease = if let Some(broker) = self.broker.as_ref() {
            match broker
                .acquire(source, worker_id.as_str(), required_secs, context)
                .await
            {
                Ok(grant) => {
                    self.record_fetch(source, context.task_type, None);
                    let ttl_secs = grant.ttl_secs.max(1);
                    ProxyLease {
                        url: grant.url,
                        egress_id: grant.egress,
                        expires_at: self.now() + Duration::from_secs(ttl_secs),
                        ttl_secs,
                        surplus: None,
                        lease_id: Some(grant.lease_id),
                        arm: grant.arm,
                        ceiling_interval_ms: grant.ceiling_interval_ms,
                        supported_sources: grant.supported_sources,
                    }
                }
                Err(BrokerClientError::BudgetExhausted) => {
                    return Err(ProxyError::BudgetExhausted);
                }
                Err(BrokerClientError::Other(err)) if err.contains("no distinct egress") => {
                    return Err(ProxyError::NoExclusiveEgress(err));
                }
                Err(BrokerClientError::Other(err)) => {
                    tracing::warn!(error = %err, "exclusive broker acquire failed; using local pool");
                    self.fetch_exclusive_local(worker_id, source, context.task_type)
                        .await?
                }
            }
        } else {
            self.fetch_exclusive_local(worker_id, source, context.task_type)
                .await?
        };

        // Guard against the provider/pool handing back an egress another worker holds.
        let mut guard = self.worker_leases.lock().unwrap_or_else(|e| e.into_inner());
        if guard.iter().any(|(other, held)| {
            other != &key && other.1 == source && held.egress_id == lease.egress_id
        }) {
            return Err(ProxyError::NoExclusiveEgress(format!(
                "egress {} already held by another worker",
                lease.egress_id
            )));
        }
        guard.insert(key, lease.clone());
        Ok(Some(lease))
    }

    /// Fetches one egress for an exclusive lease from the local provider pool.
    async fn fetch_exclusive_local(
        &self,
        _worker_id: &WorkerId,
        source: Source,
        task_type: &str,
    ) -> Result<ProxyLease, ProxyError> {
        let pools: Vec<ProxyPoolEndpoint> = self
            .pools
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|pool| pool.enabled)
            .cloned()
            .collect();
        let mut last_error = None;
        for pool in pools {
            match self.fetch_pool_lease(pool.url.trim()).await {
                Ok(lease) => {
                    self.mark_pool_healthy(&pool.id);
                    self.record_fetch(source, task_type, lease.surplus);
                    return Ok(lease);
                }
                Err(err) => {
                    self.mark_pool_failed(&pool.id);
                    tracing::warn!(pool = %pool.name, error = %err, "exclusive pool fetch failed");
                    last_error = Some(err);
                }
            }
        }
        if let Some(lease) = self.static_lease() {
            return Ok(lease);
        }
        Err(last_error
            .unwrap_or_else(|| ProxyError::NoExclusiveEgress("no proxy pool configured".into())))
    }

    fn static_lease(&self) -> Option<ProxyLease> {
        let static_url = self.config.url.trim();
        if static_url.is_empty() {
            return None;
        }
        let egress_id = Url::parse(static_url)
            .ok()
            .and_then(|u| match (u.host_str(), u.port_or_known_default()) {
                (Some(h), Some(p)) => Some(format!("{h}:{p}")),
                (Some(h), None) => Some(h.to_owned()),
                _ => None,
            })
            .unwrap_or_else(|| "static".to_owned());
        Some(ProxyLease {
            url: static_url.to_owned(),
            egress_id,
            expires_at: self.now() + Duration::from_secs(3600),
            ttl_secs: 3600,
            surplus: None,
            lease_id: None,
            arm: None,
            ceiling_interval_ms: None,
            supported_sources: Source::ALL.to_vec(),
        })
    }

    fn handle_pool_failure(&self, error: ProxyError) -> Result<Option<ProxyLease>, ProxyError> {
        // Never fall back to a direct connection: a task without a proxy must
        // pause instead of exposing the host's real IP.
        Err(error)
    }

    /// Quarantines the shared lease for one blocked source until the lease expires,
    /// keeping it usable for the host's other sources. An exclusive lease is scoped
    /// to `(worker, source)` already, so a block drops just that worker's lease.
    pub fn block_source(&self, worker_id: &WorkerId, source: Source) {
        let removed = self
            .worker_leases
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(worker_id.as_str().to_owned(), source));
        if removed.is_some() {
            return;
        }
        let mut guard = self.leases.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(shared) = guard.as_mut() {
            shared.blocked.insert(source, shared.lease.expires_at);
        }
    }

    /// Drops this worker's exclusive lease for `source`, or the host-wide shared
    /// lease when the egress itself is dead.
    pub fn invalidate(&self, worker_id: &WorkerId, source: Source) {
        let removed = self
            .worker_leases
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(worker_id.as_str().to_owned(), source));
        if removed.is_some() {
            return;
        }
        let mut guard = self.leases.lock().unwrap_or_else(|e| e.into_inner());
        *guard = None;
    }

    /// Drops the cached lease when it currently uses `egress` (manual ops invalidation).
    pub fn invalidate_egress(&self, egress: &str) -> usize {
        let mut removed = 0;
        self.worker_leases
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, lease| {
                let keep = lease.egress_id != egress;
                if !keep {
                    removed += 1;
                }
                keep
            });
        let mut guard = self.leases.lock().unwrap_or_else(|e| e.into_inner());
        if guard
            .as_ref()
            .is_some_and(|shared| shared.lease.egress_id == egress)
        {
            *guard = None;
            removed += 1;
        }
        removed
    }

    /// Snapshots live leases for master ops telemetry: shared rows per source that
    /// acquired the host lease, plus every per-worker exclusive lease.
    #[must_use]
    pub fn snapshot(&self) -> Vec<ProxyLeaseInfo> {
        let now = self.now();
        let mut rows: Vec<ProxyLeaseInfo> = Vec::new();
        if let Some(shared) = self
            .leases
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            let lease = &shared.lease;
            rows.extend(
                shared
                    .sources
                    .iter()
                    .map(|(source, worker)| ProxyLeaseInfo {
                        worker_id: worker.clone(),
                        source: source.as_str().to_owned(),
                        egress: lease.egress_id.clone(),
                        remaining_secs: lease.expires_at.saturating_duration_since(now).as_secs(),
                        ttl_secs: lease.ttl_secs,
                        surplus: lease.surplus,
                        exclusive: false,
                    }),
            );
        }
        rows.extend(
            self.worker_leases
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .map(|((worker, source), lease)| ProxyLeaseInfo {
                    worker_id: worker.clone(),
                    source: source.as_str().to_owned(),
                    egress: lease.egress_id.clone(),
                    remaining_secs: lease.expires_at.saturating_duration_since(now).as_secs(),
                    ttl_secs: lease.ttl_secs,
                    surplus: lease.surplus,
                    exclusive: true,
                }),
        );
        rows.sort_by(|a, b| a.source.cmp(&b.source).then(a.worker_id.cmp(&b.worker_id)));
        rows
    }

    /// Reports a broker lease outcome to the leader (no-op for local provider leases).
    pub async fn report_proxy(
        &self,
        lease_id: Option<&str>,
        source: Source,
        outcome: ProxyReportOutcome,
    ) {
        let (Some(broker), Some(lease_id)) = (self.broker.as_ref(), lease_id) else {
            return;
        };
        broker.report(lease_id, source, outcome).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_proxy_credentials() {
        assert_eq!(
            redact_proxy_url("http://alice:s3cr3t@10.0.0.1:8080"),
            "http://***:***@10.0.0.1:8080/"
        );
        assert_eq!(
            redact_proxy_url("socks5://127.0.0.1:1080"),
            "socks5://127.0.0.1:1080"
        );
    }

    #[test]
    fn parses_provider_json_and_plain_formats() {
        let json_body = r#"{"code":200,"data":{"proxy_list":["1.2.3.4:8888,120:u1:p@1"],"surplus_quantity":50}}"#;
        let (url, egress, ttl, surplus) = parse_proxy_offer(json_body, 60).expect("provider json");
        assert_eq!(url, "http://u1:p%401@1.2.3.4:8888");
        assert_eq!(egress, "1.2.3.4:8888");
        assert_eq!(ttl, 120);
        assert_eq!(surplus, Some(50));

        let (plain_url, plain_egress, plain_ttl, plain_surplus) =
            parse_proxy_offer("5.6.7.8:9000:user:pass\n", 45).expect("plain auth");
        assert_eq!(plain_url, "http://user:pass@5.6.7.8:9000");
        assert_eq!(plain_egress, "5.6.7.8:9000");
        assert_eq!(plain_ttl, 45);
        assert_eq!(plain_surplus, None);

        let (bare_url, bare_egress, _, _) =
            parse_proxy_offer("9.9.9.9:3128", 30).expect("bare host:port");
        assert_eq!(bare_url, "http://9.9.9.9:3128");
        assert_eq!(bare_egress, "9.9.9.9:3128");
    }

    #[tokio::test]
    async fn static_proxy_and_lease_invalidation() {
        let worker = WorkerId::try_new("host-w0").expect("worker id");
        let empty_mgr = ProxyManager::new(ProxyConfig::default());
        assert!(
            empty_mgr
                .acquire(&worker, Source::DemoMarket)
                .await
                .unwrap()
                .is_none()
        );

        let static_mgr = ProxyManager::new(ProxyConfig {
            url: "http://u:p@127.0.0.1:8888".into(),
        });
        let lease = static_mgr
            .acquire(&worker, Source::DemoExchange)
            .await
            .expect("acquire")
            .expect("some lease");
        assert_eq!(lease.egress_id, "127.0.0.1:8888");
        let dbg = format!("{lease:?}");
        assert!(!dbg.contains("u:p@"));
        static_mgr.invalidate(&worker, Source::DemoExchange);
    }

    #[tokio::test]
    async fn block_quarantines_only_the_blocked_source() {
        use std::sync::Arc;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        // The provider hands out a fresh egress per call.
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let n = hits_srv.fetch_add(1, Ordering::SeqCst) + 1;
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = sock.read(&mut buf).await;
                    let body = format!(
                        r#"{{"code":200,"data":{{"proxy_list":["10.0.1.{n}:9000,60"],"surplus_quantity":10}}}}"#
                    );
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });

        let mgr = ProxyManager::new(ProxyConfig::default());
        mgr.set_pools(vec![ProxyPoolEndpoint {
            id: "pool".into(),
            name: "pool".into(),
            url: format!("http://{addr}/get"),
            enabled: true,
        }]);
        let w1 = WorkerId::try_new("host-block-w1").expect("w1");

        let market = mgr
            .acquire(&w1, Source::DemoMarket)
            .await
            .expect("market lease")
            .expect("lease");
        let exchange = mgr
            .acquire(&w1, Source::DemoExchange)
            .await
            .expect("exchange lease")
            .expect("lease");
        assert_eq!(
            exchange.egress_id, market.egress_id,
            "one shared lease per host"
        );
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // An exchange block must not rotate the egress for demo-market.
        mgr.block_source(&w1, Source::DemoExchange);
        let market_again = mgr
            .acquire(&w1, Source::DemoMarket)
            .await
            .expect("market reuse")
            .expect("lease");
        assert_eq!(market_again.egress_id, market.egress_id);
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "demo-market must not refetch"
        );

        // The blocked source itself gets a fresh egress.
        let exchange_fresh = mgr
            .acquire(&w1, Source::DemoExchange)
            .await
            .expect("exchange refetch")
            .expect("lease");
        assert_ne!(exchange_fresh.egress_id, market.egress_id);
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        server.abort();
    }

    #[tokio::test]
    async fn shared_lease_reuses_more_than_five_remaining_seconds() {
        let mgr = ProxyManager::new(ProxyConfig::default());
        let w1 = WorkerId::try_new("host-margin-w1").expect("w1");
        let lease = ProxyLease {
            url: "http://10.0.2.9:9000".into(),
            egress_id: "10.0.2.9:9000".into(),
            expires_at: Instant::now() + Duration::from_secs(10),
            ttl_secs: 60,
            surplus: None,
            lease_id: None,
            arm: None,
            ceiling_interval_ms: None,
            supported_sources: Source::ALL.to_vec(),
        };
        *mgr.leases.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(SharedLease::new(lease, &w1, Source::DemoMarket));

        // 10s remaining is inside the old 15s margin but a valid lease now.
        let reused = mgr
            .acquire(&w1, Source::DemoMarket)
            .await
            .expect("acquire")
            .expect("lease");
        assert_eq!(reused.egress_id, "10.0.2.9:9000");
    }

    #[tokio::test]
    async fn snapshot_reports_only_sources_that_acquired_the_lease() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("local_addr");
        let server = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = sock.read(&mut buf).await;
                    let body = r#"{"code":200,"data":{"proxy_list":["1.2.3.4:8888,120:u1:p1"],"surplus_quantity":50}}"#;
                    let _ = sock
                        .write_all(
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                body.len(),
                                body
                            )
                            .as_bytes(),
                        )
                        .await;
                    let _ = sock.shutdown().await;
                });
            }
        });

        let worker = WorkerId::try_new("host-snap-w0").expect("worker id");
        let mgr = ProxyManager::new(ProxyConfig::default());
        mgr.set_pools(vec![ProxyPoolEndpoint {
            id: "pool".to_owned(),
            name: "pool".to_owned(),
            url: format!("http://{addr}/get"),
            enabled: true,
        }]);
        // The lease can serve every source, but only demo-market asked for it.
        mgr.acquire(&worker, Source::DemoMarket)
            .await
            .expect("acquire");
        let sources: Vec<String> = mgr
            .snapshot()
            .into_iter()
            .map(|lease| lease.source)
            .collect();
        assert_eq!(sources, vec!["demo-market".to_owned()]);

        // A later cache hit records its own source; an idle one stays invisible.
        mgr.acquire(&worker, Source::DemoExchange)
            .await
            .expect("acquire");
        let sources: Vec<String> = mgr
            .snapshot()
            .into_iter()
            .map(|lease| lease.source)
            .collect();
        assert_eq!(
            sources,
            vec!["demo-exchange".to_owned(), "demo-market".to_owned()]
        );

        server.abort();
    }

    #[tokio::test]
    async fn pool_failure_never_falls_back_to_direct() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("local_addr");
        let server = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 512];
                    let _ = sock.read(&mut buf).await;
                    let _ = sock
                        .write_all(
                            b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n",
                        )
                        .await;
                });
            }
        });

        let worker = WorkerId::try_new("host-nofb-w0").expect("worker id");
        let mgr = ProxyManager::new(ProxyConfig::default());
        mgr.set_pools(vec![ProxyPoolEndpoint {
            id: "dead".to_owned(),
            name: "dead".to_owned(),
            url: format!("http://{addr}/get"),
            enabled: true,
        }]);
        // A failing pool must surface an error: a task without a proxy pauses
        // instead of exposing the host's real IP.
        assert!(mgr.acquire(&worker, Source::DemoMarket).await.is_err());

        server.abort();
    }

    #[tokio::test]
    async fn pool_health_cooldown_skips_recently_failed_pool() {
        use std::sync::Arc;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let bad_hits = Arc::new(AtomicUsize::new(0));
        let bad_hits_srv = Arc::clone(&bad_hits);
        let bad_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind bad");
        let bad_addr = bad_listener.local_addr().expect("bad addr");
        let bad_srv = tokio::spawn(async move {
            while let Ok((mut sock, _)) = bad_listener.accept().await {
                bad_hits_srv.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = sock.read(&mut buf).await;
                    let _ = sock
                        .write_all(b"HTTP/1.1 500 Internal Server Error\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
                        .await;
                    let _ = sock.shutdown().await;
                });
            }
        });

        let good_hits = Arc::new(AtomicUsize::new(0));
        let good_hits_srv = Arc::clone(&good_hits);
        let good_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind good");
        let good_addr = good_listener.local_addr().expect("good addr");
        let good_srv = tokio::spawn(async move {
            while let Ok((mut sock, _)) = good_listener.accept().await {
                good_hits_srv.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = sock.read(&mut buf).await;
                    let body = r#"{"code":200,"data":{"proxy_list":["2.2.2.2:8080,60"],"surplus_quantity":10}}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });

        let mgr = ProxyManager::new(ProxyConfig::default());
        mgr.set_pools(vec![
            ProxyPoolEndpoint {
                id: "bad-pool".into(),
                name: "bad".into(),
                url: format!("http://{bad_addr}/get"),
                enabled: true,
            },
            ProxyPoolEndpoint {
                id: "good-pool".into(),
                name: "good".into(),
                url: format!("http://{good_addr}/get"),
                enabled: true,
            },
        ]);

        let w1 = WorkerId::try_new("host-cd-w1").expect("w1");
        let w2 = WorkerId::try_new("host-cd-w2").expect("w2");
        let w3 = WorkerId::try_new("host-cd-w3").expect("w3");

        let l1 = mgr
            .acquire(&w1, Source::DemoExchange)
            .await
            .expect("ok1")
            .expect("lease1");
        let l2 = mgr
            .acquire(&w2, Source::DemoExchange)
            .await
            .expect("ok2")
            .expect("lease2");
        let l3 = mgr
            .acquire(&w3, Source::DemoExchange)
            .await
            .expect("ok3")
            .expect("lease3");
        assert_eq!(l1.egress_id, "2.2.2.2:8080");
        assert_eq!(l2.egress_id, "2.2.2.2:8080");
        assert_eq!(l3.egress_id, "2.2.2.2:8080");
        // Workers and sources on one host share one lease: only the first acquire fetches.
        assert!(bad_hits.load(Ordering::SeqCst) <= 1);
        assert_eq!(good_hits.load(Ordering::SeqCst), 1);
        let other = mgr
            .acquire(&w2, Source::DemoMarket)
            .await
            .expect("ok other")
            .expect("other lease");
        assert_eq!(other.egress_id, "2.2.2.2:8080");
        assert_eq!(good_hits.load(Ordering::SeqCst), 1);

        bad_srv.abort();
        good_srv.abort();
    }

    #[tokio::test]
    async fn near_expiry_lease_is_not_reused_for_a_long_batch() {
        use std::sync::Arc;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let n = hits_srv.fetch_add(1, Ordering::SeqCst) + 1;
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = sock.read(&mut buf).await;
                    let body = format!(
                        r#"{{"code":200,"data":{{"proxy_list":["10.0.1.{n}:9000,10"],"surplus_quantity":10}}}}"#
                    );
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });

        let mgr = ProxyManager::new(ProxyConfig::default());
        mgr.set_pools(vec![ProxyPoolEndpoint {
            id: "pool".into(),
            name: "pool".into(),
            url: format!("http://{addr}/get"),
            enabled: true,
        }]);
        let worker = WorkerId::try_new("host-near-w1").expect("worker");

        let first = mgr
            .acquire_for(&worker, Source::DemoExchange, "detail_batch", false)
            .await
            .expect("first lease")
            .expect("some lease");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let second = mgr
            .acquire_for_task(
                &worker,
                Source::DemoExchange,
                LeaseContext {
                    task_type: "detail_batch",
                    ..LeaseContext::default()
                },
                false,
                20,
            )
            .await
            .expect("second lease")
            .expect("some lease");
        assert_eq!(
            hits.load(Ordering::SeqCst),
            2,
            "a lease with ~10s left must not serve a batch that needs 20s"
        );
        assert_ne!(first.egress_id, second.egress_id);

        server.abort();
    }

    #[tokio::test]
    async fn exclusive_leases_are_per_worker_and_never_shared() {
        use std::sync::Arc;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        // Provider hands out a new IP per call, so two workers get two egresses.
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let n = hits_srv.fetch_add(1, Ordering::SeqCst) + 1;
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = sock.read(&mut buf).await;
                    let body = format!(
                        r#"{{"code":200,"data":{{"proxy_list":["10.0.0.{n}:9000,60"],"surplus_quantity":10}}}}"#
                    );
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });

        let mgr = ProxyManager::new(ProxyConfig::default());
        mgr.set_pools(vec![ProxyPoolEndpoint {
            id: "pool".into(),
            name: "pool".into(),
            url: format!("http://{addr}/get"),
            enabled: true,
        }]);
        let w1 = WorkerId::try_new("host-ex-w1").expect("w1");
        let w2 = WorkerId::try_new("host-ex-w2").expect("w2");

        let a = mgr
            .acquire_for(&w1, Source::DemoExchange, "detail_batch", true)
            .await
            .expect("w1 lease")
            .expect("some lease");
        let b = mgr
            .acquire_for(&w2, Source::DemoExchange, "detail_batch", true)
            .await
            .expect("w2 lease")
            .expect("some lease");
        assert_ne!(a.egress_id, b.egress_id, "workers must not share an IP");
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        // Same worker reuses its own exclusive lease without another provider fetch.
        let again = mgr
            .acquire_for(&w1, Source::DemoExchange, "detail_batch", true)
            .await
            .expect("reuse")
            .expect("some lease");
        assert_eq!(again.egress_id, a.egress_id);
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        let snapshot = mgr.snapshot();
        assert!(snapshot.iter().all(|lease| lease.exclusive));
        assert_eq!(snapshot.len(), 2);

        // Invalidating one worker drops only that worker's lease.
        mgr.invalidate(&w1, Source::DemoExchange);
        let snapshot = mgr.snapshot();
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].worker_id, "host-ex-w2");

        server.abort();
    }

    #[tokio::test]
    async fn exclusive_lease_rejects_duplicate_egress_from_provider() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        // A provider that always returns the same IP cannot serve two workers.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = sock.read(&mut buf).await;
                    let body = r#"{"code":200,"data":{"proxy_list":["9.9.9.9:3128,60"]}}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });

        let mgr = ProxyManager::new(ProxyConfig::default());
        mgr.set_pools(vec![ProxyPoolEndpoint {
            id: "pool".into(),
            name: "pool".into(),
            url: format!("http://{addr}/get"),
            enabled: true,
        }]);
        let w1 = WorkerId::try_new("host-dup-w1").expect("w1");
        let w2 = WorkerId::try_new("host-dup-w2").expect("w2");

        mgr.acquire_for(&w1, Source::DemoExchange, "detail_batch", true)
            .await
            .expect("w1 lease")
            .expect("some lease");
        let second = mgr
            .acquire_for(&w2, Source::DemoExchange, "detail_batch", true)
            .await;
        assert!(
            matches!(second, Err(ProxyError::NoExclusiveEgress(_))),
            "a duplicate egress must not be handed to a second worker: {second:?}"
        );

        server.abort();
    }
}
