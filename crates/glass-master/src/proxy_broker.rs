//! Leader-side proxy lease broker.
//!
//! The broker extracts short-lived proxies from the configured provider APIs,
//! hands one lease to up to [`MAX_HOSTS_PER_LEASE`] hosts, and tracks which
//! marketplace sources each egress may still serve. A block or proxy failure
//! quarantines only that `(lease, source)` pair; a later success clears it.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::Value;
use tokio::sync::Mutex;
use tracing::warn;
use url::Url;
use wreq::Client;

use glass_core::clock::{Clock, SystemClock};
use glass_proto::{
    ProxyLeaseGrant, ProxyLeaseReport, ProxyPoolEndpoint, ProxyReportOutcome, Source,
};

const DEFAULT_LEASE_TTL_SECS: u64 = 900;
const MAX_HOSTS_PER_LEASE: usize = 2;
const SOURCE_QUARANTINE_SECS: u64 = 600;
/// Maximum share of a provider TTL we are willing to shave off to spread expiries.
const TTL_JITTER_PCT: u64 = 15;

/// Why a broker lease request failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrokerError {
    /// The daily budget is paced out and no live lease could be reused.
    BudgetExhausted,
    /// Provider, transport, or broker-side failure.
    Provider(String),
}

impl std::fmt::Display for BrokerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BudgetExhausted => f.write_str("proxy budget exhausted"),
            Self::Provider(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for BrokerError {}

/// Result of one broker acquisition attempt.
///
/// `extracted` is true even when the provider returned an egress that the broker
/// refused to hand out: the IP was still consumed and must count against the budget.
pub struct AcquireOutcome {
    /// The granted lease, when the request succeeded.
    pub grant: Option<ProxyLeaseGrant>,
    /// Whether a provider extraction happened during this request.
    pub extracted: bool,
    /// Failure reason when `grant` is `None`.
    pub error: Option<BrokerError>,
}

impl AcquireOutcome {
    fn grant_or_error(self) -> Result<ProxyLeaseGrant, BrokerError> {
        match self.grant {
            Some(grant) => Ok(grant),
            None => Err(self
                .error
                .unwrap_or_else(|| BrokerError::Provider("proxy lease unavailable".to_owned()))),
        }
    }
}

struct Lease {
    id: String,
    url: String,
    egress: String,
    expires_at: Instant,
    supported: HashSet<Source>,
    quarantined: HashMap<Source, Instant>,
    /// Occupant identity -> lease expiry. Shared leases key on `host_id`; exclusive
    /// leases key on `"{host_id}/{worker_id}"` so they never serve a second worker.
    hosts: HashMap<String, Instant>,
    /// When true this lease is held by exactly one worker identity.
    exclusive: bool,
    /// A/B arm assigned when the lease was first granted (`adaptive` or `fixed`).
    arm: Option<String>,
    /// Site ceiling interval (ms) attached to the adaptive arm.
    ceiling_interval_ms: Option<u64>,
}

impl Lease {
    fn grant(&self, now: Instant, extracted: bool) -> ProxyLeaseGrant {
        ProxyLeaseGrant {
            lease_id: self.id.clone(),
            url: self.url.clone(),
            egress: self.egress.clone(),
            ttl_secs: self.expires_at.saturating_duration_since(now).as_secs(),
            supported_sources: self.supported.iter().copied().collect(),
            extracted,
            arm: self.arm.clone(),
            ceiling_interval_ms: self.ceiling_interval_ms,
        }
    }
}

/// Leader-owned pool of proxy leases and per-site quarantine state.
pub struct ProxyBroker {
    leases: Mutex<HashMap<String, Lease>>,
    next_id: AtomicU64,
    /// Latest `surplus_quantity` seen from any provider call.
    surplus: std::sync::atomic::AtomicI64,
    /// Extraction timestamps, used to report the real IP burn rate.
    extractions: std::sync::Mutex<VecDeque<Instant>>,
    /// Per-(source, egress) outcomes used as a reuse tiebreaker.
    scores: Mutex<HashMap<(Source, String), EgressScore>>,
    client: Option<Client>,
    /// Time source; simulation tests install a manual clock.
    clock: Arc<dyn Clock>,
}

#[derive(Debug, Clone, Copy, Default)]
struct EgressScore {
    successes: u32,
    blocks: u32,
}

impl EgressScore {
    /// Lower is better: fewer blocks first, then more successes.
    fn rank(self) -> (u32, std::cmp::Reverse<u32>) {
        (self.blocks, std::cmp::Reverse(self.successes))
    }
}

impl ProxyBroker {
    /// Builds the broker and its provider HTTP client.
    #[must_use]
    pub fn new() -> Self {
        Self::with_clock(Arc::new(SystemClock))
    }

    /// Builds the broker with an injected clock (deterministic lease/quarantine tests).
    #[must_use]
    pub fn with_clock(clock: Arc<dyn Clock>) -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .ok();
        Self {
            leases: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            surplus: std::sync::atomic::AtomicI64::new(-1),
            extractions: std::sync::Mutex::new(VecDeque::new()),
            scores: Mutex::new(HashMap::new()),
            client,
            clock,
        }
    }

    fn now(&self) -> Instant {
        self.clock.now()
    }

    /// Returns a live lease for `source`, extracting a new provider IP when needed.
    ///
    /// When `exclusive` is set the lease is bound to `worker_id` and never handed to
    /// another worker; a provider that keeps returning an egress already held by a
    /// different worker for this source yields an error instead of a shared IP.
    ///
    /// # Errors
    ///
    /// Returns a provider/transport error string when no lease can be obtained.
    pub async fn acquire(
        &self,
        pools: &[ProxyPoolEndpoint],
        fallback_url: &str,
        host_id: &str,
        worker_id: &str,
        source: Source,
        exclusive: bool,
    ) -> Result<ProxyLeaseGrant, BrokerError> {
        self.acquire_with_policy(
            pools,
            fallback_url,
            host_id,
            worker_id,
            source,
            exclusive,
            0,
            true,
            None,
            None,
        )
        .await
        .grant_or_error()
    }

    /// Like [`Self::acquire`], but only reuses a lease with at least `min_ttl_secs`
    /// left. A caller about to run a batch must not receive a lease that expires
    /// mid-batch; a fresh provider IP is extracted instead.
    ///
    /// # Errors
    ///
    /// Returns a provider/transport error when no lease can be obtained.
    #[expect(clippy::too_many_arguments)]
    pub async fn acquire_with_min_ttl(
        &self,
        pools: &[ProxyPoolEndpoint],
        fallback_url: &str,
        host_id: &str,
        worker_id: &str,
        source: Source,
        exclusive: bool,
        min_ttl_secs: u64,
    ) -> Result<ProxyLeaseGrant, BrokerError> {
        self.acquire_with_policy(
            pools,
            fallback_url,
            host_id,
            worker_id,
            source,
            exclusive,
            min_ttl_secs,
            true,
            None,
            None,
        )
        .await
        .grant_or_error()
    }

    /// Acquires a lease under the daily-budget policy.
    ///
    /// A reusable lease is always returned: cache reuse costs no provider IP. When no
    /// lease is reusable and `allow_extract` is false, the outcome carries
    /// [`BrokerError::BudgetExhausted`] without calling the provider.
    ///
    /// The returned [`AcquireOutcome`] carries the grant, whether a provider IP was
    /// consumed, and the failure reason when no lease was produced.
    #[expect(clippy::too_many_arguments)]
    pub async fn acquire_with_policy(
        &self,
        pools: &[ProxyPoolEndpoint],
        fallback_url: &str,
        host_id: &str,
        worker_id: &str,
        source: Source,
        exclusive: bool,
        min_ttl_secs: u64,
        allow_extract: bool,
        arm: Option<&str>,
        ceiling_interval_ms: Option<u64>,
    ) -> AcquireOutcome {
        let identity = lease_identity(host_id, worker_id, exclusive);
        let now = self.now();
        let scores = self.scores.lock().await.clone();
        {
            let mut guard = self.leases.lock().await;
            prune_leases(&mut guard, now);
            if let Some(lease_id) = select_lease_with_ttl(
                &guard,
                &scores,
                &identity,
                source,
                exclusive,
                now,
                min_ttl_secs,
            ) {
                let Some(lease) = guard.get_mut(&lease_id) else {
                    return AcquireOutcome {
                        grant: None,
                        extracted: false,
                        error: Some(BrokerError::Provider(
                            "selected proxy lease disappeared".to_owned(),
                        )),
                    };
                };
                lease.hosts.insert(identity.clone(), lease.expires_at);
                return AcquireOutcome {
                    grant: Some(lease.grant(now, false)),
                    extracted: false,
                    error: None,
                };
            }
        }

        if !allow_extract {
            return AcquireOutcome {
                grant: None,
                extracted: false,
                error: Some(BrokerError::BudgetExhausted),
            };
        }

        let (url, egress, ttl_secs, surplus) = match self.fetch_provider(pools, fallback_url).await
        {
            Ok(value) => value,
            Err(err) => {
                return AcquireOutcome {
                    grant: None,
                    extracted: false,
                    error: Some(BrokerError::Provider(err)),
                };
            }
        };
        if let Some(value) = surplus {
            self.surplus.store(value, Ordering::Relaxed);
        }
        self.record_extraction();
        let ttl_secs = jittered_ttl(ttl_secs.max(1));
        let id = format!("proxy-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let issued_at = self.now();
        let lease = Lease {
            id: id.clone(),
            url,
            egress: egress.clone(),
            expires_at: issued_at + Duration::from_secs(ttl_secs),
            supported: Source::ALL.into_iter().collect(),
            quarantined: HashMap::new(),
            hosts: HashMap::from([(identity, issued_at + Duration::from_secs(ttl_secs))]),
            exclusive,
            arm: arm.map(str::to_owned),
            ceiling_interval_ms,
        };
        let grant = lease.grant(issued_at, true);
        let mut guard = self.leases.lock().await;
        // The provider may hand back an IP another worker already holds for this
        // source; an exclusive lease must never share an egress. The extraction still
        // counts against the budget, hence `extracted: true`.
        if exclusive
            && guard
                .values()
                .any(|other| other.exclusive && other.egress == egress)
        {
            return AcquireOutcome {
                grant: None,
                extracted: true,
                error: Some(BrokerError::Provider(
                    "no distinct egress available for exclusive lease".to_owned(),
                )),
            };
        }
        guard.insert(id, lease);
        AcquireOutcome {
            grant: Some(grant),
            extracted: true,
            error: None,
        }
    }

    /// Applies a host outcome to the broker's `(lease, source)` capability matrix.
    pub async fn report(&self, report: &ProxyLeaseReport) {
        let now = self.now();
        let mut guard = self.leases.lock().await;
        let Some(lease) = guard.get_mut(&report.lease_id) else {
            return;
        };
        let egress = lease.egress.clone();
        match report.outcome {
            ProxyReportOutcome::Dead => {
                guard.remove(&report.lease_id);
            }
            ProxyReportOutcome::Blocked | ProxyReportOutcome::ProxyError => {
                lease.quarantined.insert(
                    report.source,
                    now + Duration::from_secs(SOURCE_QUARANTINE_SECS),
                );
            }
            ProxyReportOutcome::Success => {
                lease.quarantined.remove(&report.source);
            }
        }
        drop(guard);
        let mut scores = self.scores.lock().await;
        let entry = scores.entry((report.source, egress)).or_default();
        match report.outcome {
            ProxyReportOutcome::Success => {
                entry.successes = entry.successes.saturating_add(1);
            }
            ProxyReportOutcome::Blocked
            | ProxyReportOutcome::ProxyError
            | ProxyReportOutcome::Dead => {
                entry.blocks = entry.blocks.saturating_add(1);
            }
        }
    }

    /// Returns broker leases for the ops page.
    #[must_use]
    pub fn snapshot(&self) -> Vec<Value> {
        let now = self.now();
        let guard = self.leases.try_lock().ok();
        let Some(guard) = guard else {
            return Vec::new();
        };
        let mut rows: Vec<Value> = guard
            .values()
            .filter(|lease| lease.expires_at > now)
            .map(|lease| {
                let mut supported: Vec<&str> = lease
                    .supported
                    .iter()
                    .map(|source| source.as_str())
                    .collect();
                supported.sort_unstable();
                let mut quarantined: Vec<&str> = lease
                    .quarantined
                    .iter()
                    .filter(|(_, until)| **until > now)
                    .map(|(source, _)| source.as_str())
                    .collect();
                quarantined.sort_unstable();
                serde_json::json!({
                    "lease_id": lease.id,
                    "egress": lease.egress,
                    "exclusive": lease.exclusive,
                    "ttl_secs": lease.expires_at.saturating_duration_since(now).as_secs(),
                    "supported_sources": supported,
                    "quarantined_sources": quarantined,
                    "hosts": lease.hosts.keys().collect::<Vec<_>>(),
                })
            })
            .collect();
        rows.sort_by(|a, b| {
            a["egress"]
                .as_str()
                .unwrap_or_default()
                .cmp(b["egress"].as_str().unwrap_or_default())
        });
        rows
    }

    /// Latest provider surplus reported by the broker's extraction calls.
    #[must_use]
    pub fn surplus(&self) -> Option<i64> {
        let value = self.surplus.load(Ordering::Relaxed);
        (value >= 0).then_some(value)
    }

    /// Provider IPs extracted in the last 1h and 24h.
    ///
    /// A lease grant is not an extraction: reusing a live lease costs no IP.
    #[must_use]
    pub fn extractions(&self) -> (u64, u64) {
        let now = self.now();
        let mut guard = self.extractions.lock().unwrap_or_else(|e| e.into_inner());
        let day = Duration::from_secs(24 * 3600);
        while guard
            .front()
            .is_some_and(|at| now.saturating_duration_since(*at) > day)
        {
            guard.pop_front();
        }
        let hour = Duration::from_secs(3600);
        let last_hour = guard
            .iter()
            .rev()
            .take_while(|at| now.saturating_duration_since(**at) <= hour)
            .count();
        (last_hour as u64, guard.len() as u64)
    }

    fn record_extraction(&self) {
        let now = self.now();
        let mut guard = self.extractions.lock().unwrap_or_else(|e| e.into_inner());
        guard.push_back(now);
        let cutoff = now.checked_sub(Duration::from_secs(24 * 3600));
        if let Some(cutoff) = cutoff {
            while guard.front().is_some_and(|at| *at < cutoff) {
                guard.pop_front();
            }
        }
    }

    async fn fetch_provider(
        &self,
        pools: &[ProxyPoolEndpoint],
        fallback_url: &str,
    ) -> Result<(String, String, u64, Option<i64>), String> {
        let client = self
            .client
            .as_ref()
            .ok_or_else(|| "proxy provider HTTP client unavailable".to_owned())?;
        let mut urls: Vec<&str> = pools
            .iter()
            .filter(|pool| pool.enabled)
            .map(|pool| pool.url.trim())
            .filter(|url| !url.is_empty())
            .collect();
        if urls.is_empty() && !fallback_url.trim().is_empty() {
            urls.push(fallback_url.trim());
        }
        if urls.is_empty() {
            return Err("no enabled proxy provider endpoint".to_owned());
        }

        let mut last_error = String::new();
        for url in urls {
            let response = match client.get(url).send().await {
                Ok(response) => response,
                Err(err) => {
                    last_error = format!("proxy provider transport error: {err}");
                    continue;
                }
            };
            let status = response.status();
            let body = match response.text().await {
                Ok(body) => body,
                Err(err) => {
                    last_error = format!("proxy provider body error: {err}");
                    continue;
                }
            };
            if !status.is_success() {
                last_error = format!("proxy provider HTTP {status}");
                continue;
            }
            match parse_offer(&body) {
                Ok(lease) => return Ok(lease),
                Err(err) => {
                    warn!(error = %err, "proxy broker provider response rejected");
                    last_error = err;
                }
            }
        }
        Err(last_error)
    }
}

impl Default for ProxyBroker {
    fn default() -> Self {
        Self::new()
    }
}

/// Occupant identity for a lease: shared leases belong to the host, exclusive ones
/// to a single logical worker so they can never be handed to another worker.
fn lease_identity(host_id: &str, worker_id: &str, exclusive: bool) -> String {
    if exclusive && !worker_id.is_empty() {
        format!("{host_id}/{worker_id}")
    } else {
        host_id.to_owned()
    }
}

#[cfg(test)]
fn select_lease(
    leases: &HashMap<String, Lease>,
    identity: &str,
    source: Source,
    exclusive: bool,
    now: Instant,
) -> Option<String> {
    let scores = HashMap::new();
    select_lease_with_ttl(leases, &scores, identity, source, exclusive, now, 0)
}

fn select_lease_with_ttl(
    leases: &HashMap<String, Lease>,
    scores: &HashMap<(Source, String), EgressScore>,
    identity: &str,
    source: Source,
    exclusive: bool,
    now: Instant,
    min_ttl_secs: u64,
) -> Option<String> {
    leases
        .values()
        .filter(|lease| lease.exclusive == exclusive)
        .filter(|lease| lease.supported.contains(&source))
        .filter(|lease| lease.expires_at.saturating_duration_since(now).as_secs() >= min_ttl_secs)
        .filter(|lease| {
            !lease
                .quarantined
                .get(&source)
                .is_some_and(|until| *until > now)
        })
        .filter(|lease| {
            if exclusive {
                // Only the owning worker may reuse an exclusive lease.
                lease.hosts.contains_key(identity)
            } else {
                lease.hosts.len() < MAX_HOSTS_PER_LEASE || lease.hosts.contains_key(identity)
            }
        })
        .min_by_key(|lease| {
            let score = scores
                .get(&(source, lease.egress.clone()))
                .copied()
                .unwrap_or_default()
                .rank();
            (score, lease.hosts.len())
        })
        .map(|lease| lease.id.clone())
}

fn prune_leases(leases: &mut HashMap<String, Lease>, now: Instant) {
    leases.retain(|_, lease| lease.expires_at > now);
    for lease in leases.values_mut() {
        lease.quarantined.retain(|_, until| *until > now);
        lease.hosts.retain(|_, until| *until > now);
    }
}

/// Shortens a provider TTL by up to [`TTL_JITTER_PCT`] so leases minted in the same
/// burst do not expire in lockstep and rotate the whole pool at once.
fn jittered_ttl(ttl_secs: u64) -> u64 {
    let span = ttl_secs * TTL_JITTER_PCT / 100;
    if span == 0 {
        return ttl_secs;
    }
    ttl_secs - rand::random::<u64>() % (span + 1)
}

fn parse_offer(body: &str) -> Result<(String, String, u64, Option<i64>), String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err("empty proxy provider response".to_owned());
    }
    if trimmed.starts_with('{') {
        let payload: Value = serde_json::from_str(trimmed)
            .map_err(|err| format!("malformed proxy provider JSON: {err}"))?;
        let code = payload.get("code").and_then(Value::as_i64).unwrap_or(0);
        if code != 200 {
            let message = payload.get("msg").and_then(Value::as_str).unwrap_or("");
            return Err(format!("proxy provider code={code} {message}"));
        }
        let item = payload
            .pointer("/data/proxy_list/0")
            .and_then(Value::as_str)
            .ok_or_else(|| "proxy provider returned empty proxy_list".to_owned())?;
        let (url, egress, ttl) = parse_item(item)?;
        let surplus = payload
            .pointer("/data/surplus_quantity")
            .and_then(Value::as_i64);
        return Ok((url, egress, ttl, surplus));
    }
    let line = trimmed
        .lines()
        .find(|line| !line.trim().is_empty())
        .ok_or_else(|| "proxy provider returned no entries".to_owned())?;
    parse_item(line.trim()).map(|(url, egress, ttl)| (url, egress, ttl, None))
}

fn parse_item(item: &str) -> Result<(String, String, u64), String> {
    if item.contains("://") {
        let parsed = Url::parse(item).map_err(|err| format!("invalid proxy URL: {err}"))?;
        let host = parsed
            .host_str()
            .ok_or_else(|| "proxy URL missing host".to_owned())?;
        let port = parsed
            .port()
            .ok_or_else(|| "proxy URL missing port".to_owned())?;
        return Ok((
            parsed.to_string(),
            format!("{host}:{port}"),
            DEFAULT_LEASE_TTL_SECS,
        ));
    }

    if let Some((host_port, meta)) = item.split_once(',') {
        let (host, port) = split_host_port(host_port)?;
        let (ttl_text, credentials) = meta.split_once(':').unwrap_or((meta, ""));
        let ttl_secs = ttl_text
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|ttl| *ttl > 0)
            .unwrap_or(DEFAULT_LEASE_TTL_SECS);
        let url = build_proxy_url(&host, port, credentials);
        return Ok((url, format!("{host}:{port}"), ttl_secs));
    }

    let parts: Vec<&str> = item.split(':').collect();
    match parts.as_slice() {
        [host, port] => {
            let port = parse_port(port)?;
            let host = host.trim();
            if host.is_empty() {
                return Err("empty proxy host".to_owned());
            }
            Ok((
                format!("http://{host}:{port}"),
                format!("{host}:{port}"),
                DEFAULT_LEASE_TTL_SECS,
            ))
        }
        [host, port, user, pass] => {
            let port = parse_port(port)?;
            let host = host.trim();
            if host.is_empty() {
                return Err("empty proxy host".to_owned());
            }
            Ok((
                build_proxy_url(host, port, &format!("{user}:{pass}")),
                format!("{host}:{port}"),
                DEFAULT_LEASE_TTL_SECS,
            ))
        }
        _ => Err(format!("unrecognized proxy item: {item}")),
    }
}

fn split_host_port(raw: &str) -> Result<(String, u16), String> {
    let parsed = Url::parse(&format!("http://{}", raw.trim()))
        .map_err(|err| format!("invalid host:port: {err}"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| "proxy item missing host".to_owned())?;
    let port = parsed
        .port()
        .ok_or_else(|| "proxy item missing port".to_owned())?;
    Ok((host.to_owned(), port))
}

fn parse_port(raw: &str) -> Result<u16, String> {
    raw.trim()
        .parse::<u16>()
        .map_err(|err| format!("invalid proxy port `{raw}`: {err}"))
}

fn build_proxy_url(host: &str, port: u16, credentials: &str) -> String {
    let Some((user, pass)) = credentials.split_once(':') else {
        return format!("http://{host}:{port}");
    };
    if user.trim().is_empty() {
        return format!("http://{host}:{port}");
    }
    let user = utf8_percent_encode(user.trim(), NON_ALPHANUMERIC);
    let pass = utf8_percent_encode(pass.trim(), NON_ALPHANUMERIC);
    format!("http://{user}:{pass}@{host}:{port}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lease(id: &str, egress: &str, exclusive: bool, host: &str) -> Lease {
        let ttl = Duration::from_secs(600);
        Lease {
            id: id.to_owned(),
            url: format!("http://{egress}"),
            egress: egress.to_owned(),
            expires_at: Instant::now() + ttl,
            supported: Source::ALL.into_iter().collect(),
            quarantined: HashMap::new(),
            hosts: HashMap::from([(host.to_owned(), Instant::now() + ttl)]),
            exclusive,
            arm: None,
            ceiling_interval_ms: None,
        }
    }

    #[tokio::test]
    async fn policy_reuses_without_extraction_and_denies_when_empty() {
        let broker = ProxyBroker::new();
        broker
            .leases
            .lock()
            .await
            .insert("p1".to_owned(), lease("p1", "1.1.1.1:1", false, "h1"));

        let outcome = broker
            .acquire_with_policy(
                &[],
                "",
                "h1",
                "w1",
                Source::DemoMarket,
                false,
                0,
                false,
                None,
                None,
            )
            .await;
        assert!(!outcome.extracted);
        let grant = outcome.grant.expect("cached lease");
        assert_eq!(grant.lease_id, "p1");
        assert!(!grant.extracted);

        // An exclusive request cannot reuse the shared lease; with extraction denied it
        // must return BudgetExhausted without touching a provider.
        let outcome = broker
            .acquire_with_policy(
                &[],
                "",
                "h1",
                "w1",
                Source::DemoMarket,
                true,
                0,
                false,
                None,
                None,
            )
            .await;
        assert!(outcome.grant.is_none());
        assert!(!outcome.extracted);
        assert!(matches!(outcome.error, Some(BrokerError::BudgetExhausted)));

        // An allowed extraction still fails cleanly when no provider is configured.
        let outcome = broker
            .acquire_with_policy(
                &[],
                "",
                "h1",
                "w1",
                Source::DemoMarket,
                true,
                0,
                true,
                None,
                None,
            )
            .await;
        assert!(outcome.grant.is_none());
        assert!(!outcome.extracted);
        assert!(matches!(outcome.error, Some(BrokerError::Provider(_))));
    }

    #[test]
    fn shared_lease_reuses_for_second_host_until_cap() {
        let leases = HashMap::from([("p1".to_owned(), lease("p1", "1.1.1.1:1", false, "h1"))]);
        assert_eq!(
            select_lease(&leases, "h2", Source::DemoMarket, false, Instant::now()),
            Some("p1".to_owned())
        );
        // An exclusive request must never match a shared lease.
        assert_eq!(
            select_lease(&leases, "h1", Source::DemoMarket, true, Instant::now()),
            None
        );
    }

    #[test]
    fn short_lease_is_not_selected_when_the_caller_needs_headroom() {
        let now = Instant::now();
        let mut leases = HashMap::from([("p1".to_owned(), lease("p1", "1.1.1.1:1", false, "h1"))]);
        leases.get_mut("p1").expect("lease").expires_at = now + Duration::from_secs(10);
        let scores = HashMap::new();
        assert_eq!(
            select_lease_with_ttl(&leases, &scores, "h2", Source::DemoMarket, false, now, 20),
            None,
            "a lease with 10s left must not serve a caller that needs 20s"
        );
        assert_eq!(
            select_lease_with_ttl(&leases, &scores, "h2", Source::DemoMarket, false, now, 5),
            Some("p1".to_owned())
        );
    }

    #[test]
    fn exclusive_lease_only_serves_its_own_worker_identity() {
        let identity = lease_identity("h1", "w1", true);
        let leases = HashMap::from([("p1".to_owned(), lease("p1", "1.1.1.1:1", true, &identity))]);
        assert_eq!(
            select_lease(
                &leases,
                &identity,
                Source::DemoExchange,
                true,
                Instant::now()
            ),
            Some("p1".to_owned())
        );
        // Another worker on the same host has a different identity: no reuse.
        let other = lease_identity("h1", "w2", true);
        assert_eq!(
            select_lease(&leases, &other, Source::DemoExchange, true, Instant::now()),
            None
        );
    }

    #[test]
    fn identity_is_host_scoped_for_shared_and_worker_scoped_for_exclusive() {
        assert_eq!(lease_identity("h1", "w1", false), "h1");
        assert_eq!(lease_identity("h1", "w1", true), "h1/w1");
        // Missing worker id degrades to host scoping rather than a shared empty key.
        assert_eq!(lease_identity("h1", "", true), "h1");
    }

    #[test]
    fn quarantine_only_hides_the_blocked_source_until_it_expires() {
        let now = Instant::now();
        let mut leases = HashMap::from([("p1".to_owned(), lease("p1", "1.1.1.1:1", false, "h1"))]);
        leases.get_mut("p1").expect("lease").quarantined.insert(
            Source::DemoExchange,
            now + Duration::from_secs(SOURCE_QUARANTINE_SECS),
        );

        // The blocked source is not selectable, but other sources still see the lease.
        assert_eq!(
            select_lease(&leases, "h2", Source::DemoExchange, false, now),
            None
        );
        assert_eq!(
            select_lease(&leases, "h2", Source::DemoMarket, false, now),
            Some("p1".to_owned())
        );

        // Once the quarantine window passes, the source is selectable again.
        let after = now + Duration::from_secs(SOURCE_QUARANTINE_SECS + 1);
        assert_eq!(
            select_lease(&leases, "h2", Source::DemoExchange, false, after),
            Some("p1".to_owned())
        );
    }

    #[test]
    fn dead_lease_is_evicted_and_expired_leases_are_pruned() {
        let now = Instant::now();
        let mut leases = HashMap::from([
            ("live".to_owned(), lease("live", "1.1.1.1:1", false, "h1")),
            ("stale".to_owned(), lease("stale", "2.2.2.2:2", false, "h1")),
        ]);
        // Make one lease already expired.
        leases.get_mut("stale").expect("lease").expires_at = now - Duration::from_secs(1);

        prune_leases(&mut leases, now);
        assert!(leases.contains_key("live"));
        assert!(
            !leases.contains_key("stale"),
            "expired lease must be pruned"
        );
        assert_eq!(
            select_lease(&leases, "h2", Source::DemoMarket, false, now),
            Some("live".to_owned())
        );
    }

    #[test]
    fn seeded_lease_state_machine_matches_model() {
        use rand::rngs::StdRng;
        use rand::{Rng, SeedableRng};

        let sources = [
            Source::DemoMarket,
            Source::DemoExchange,
            Source::DemoExchange,
            Source::DemoExchange,
        ];
        for seed in 0..32u64 {
            let mut rng = StdRng::seed_from_u64(seed);
            let base = Instant::now();
            let mut leases: HashMap<String, Lease> = HashMap::new();
            // Model: lease id -> expiry.
            let mut model: HashMap<String, Instant> = HashMap::new();
            let mut now = base;

            for step in 0..150 {
                match rng.gen_range(0..5u32) {
                    0..=1 => {
                        let id = format!("p{}", leases.len());
                        let ttl = Duration::from_secs(rng.gen_range(1..120));
                        let mut l = lease(&id, &format!("10.0.0.{}:1", leases.len()), false, "h1");
                        l.expires_at = now + ttl;
                        model.insert(id.clone(), now + ttl);
                        leases.insert(id, l);
                    }
                    2 => {
                        // Quarantine a random source on a random lease; that lease must
                        // then stop being selected for that source (others may still be).
                        let target = leases.keys().next().cloned();
                        if let Some(id) = target {
                            let source = sources[rng.gen_range(0..sources.len())];
                            if let Some(l) = leases.get_mut(&id) {
                                l.quarantined.insert(
                                    source,
                                    now + Duration::from_secs(SOURCE_QUARANTINE_SECS),
                                );
                            }
                            assert_ne!(
                                select_lease(&leases, "h2", source, false, now).as_deref(),
                                Some(id.as_str()),
                                "quarantined lease selected seed={seed} step={step}"
                            );
                        }
                    }
                    3 => {
                        now += Duration::from_secs(rng.gen_range(0..60));
                        prune_leases(&mut leases, now);
                        model.retain(|_, expires| *expires > now);
                    }
                    _ => {}
                }

                // Invariant: every live lease in the broker is also live in the model.
                for (id, l) in &leases {
                    let expires = model
                        .get(id)
                        .unwrap_or_else(|| panic!("lease {id} missing from model seed={seed}"));
                    assert_eq!(
                        l.expires_at, *expires,
                        "expiry drift seed={seed} step={step}"
                    );
                    assert!(
                        l.expires_at > now,
                        "dead lease retained seed={seed} step={step}"
                    );
                }
            }
        }
    }

    #[test]
    fn scorebook_prefers_the_egress_with_fewer_blocks() {
        let now = Instant::now();
        let leases = HashMap::from([
            ("bad".to_owned(), lease("bad", "1.1.1.1:1", false, "h1")),
            ("good".to_owned(), lease("good", "2.2.2.2:1", false, "h1")),
        ]);
        let scores = HashMap::from([
            (
                (Source::DemoMarket, "1.1.1.1:1".to_owned()),
                EgressScore {
                    successes: 9,
                    blocks: 2,
                },
            ),
            (
                (Source::DemoMarket, "2.2.2.2:1".to_owned()),
                EgressScore {
                    successes: 1,
                    blocks: 0,
                },
            ),
        ]);
        assert_eq!(
            select_lease_with_ttl(&leases, &scores, "h1", Source::DemoMarket, false, now, 0)
                .as_deref(),
            Some("good")
        );
    }

    #[test]
    fn scorebook_tiebreaks_equal_blocks_by_successes() {
        let now = Instant::now();
        let leases = HashMap::from([
            ("quiet".to_owned(), lease("quiet", "1.1.1.1:1", false, "h1")),
            (
                "proven".to_owned(),
                lease("proven", "2.2.2.2:1", false, "h1"),
            ),
        ]);
        let scores = HashMap::from([
            (
                (Source::DemoMarket, "1.1.1.1:1".to_owned()),
                EgressScore {
                    successes: 0,
                    blocks: 0,
                },
            ),
            (
                (Source::DemoMarket, "2.2.2.2:1".to_owned()),
                EgressScore {
                    successes: 5,
                    blocks: 0,
                },
            ),
        ]);
        assert_eq!(
            select_lease_with_ttl(&leases, &scores, "h1", Source::DemoMarket, false, now, 0)
                .as_deref(),
            Some("proven")
        );
    }
}
