//! Site-level adaptive pacing: learns a safe request interval per source.
//!
//! The master is the slow loop: it aggregates `crawl_events` over a rolling
//! window and persists one learned ceiling per source. Hosts keep their fast
//! per-egress AIMD and receive the ceiling on the proxy lease grant.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use glass_core::db_sea::{AdaptiveArmStats, AdaptiveWindowStats, SeaAdaptiveSourceRow};
use glass_proto::Source;
use serde::{Deserialize, Serialize};

use crate::state::MasterState;

/// Rolling controller window.
const WINDOW_MINUTES: i64 = 15;
/// Attempts needed before a quiet window may probe faster. Low-traffic sources
/// must still be able to start learning; site-level blocks are handled below.
const MIN_PROBE_ATTEMPTS: u64 = 20;
/// Attempts needed before a sustained block-rate excess rolls a source back to
/// observe. Kept high so one unlucky block does not end the experiment.
const MIN_ROLLBACK_ATTEMPTS: u64 = 50;
/// Distinct egresses required before a block is treated as site-level.
const MULTI_IP_BLOCKS: u64 = 3;
/// Smallest allowed interval (fastest request rate).
const MIN_INTERVAL_MS: u64 = 100;
/// Largest allowed interval (slowest request rate).
const MAX_INTERVAL_MS: u64 = 30_000;
/// Controller run cadence.
const TICK_INTERVAL: Duration = Duration::from_secs(30);
/// Minimum time between ceiling changes for one source.
const CHANGE_INTERVAL: Duration = Duration::from_secs(300);

/// Per-source adaptive mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AdaptiveMode {
    /// Fixed pacing; no controller changes.
    Off,
    /// Record suggestions but do not apply them.
    Observe,
    /// Apply the learned ceiling.
    Auto,
}

impl AdaptiveMode {
    /// Parses the stored `adaptive_mode` value.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" => Some(Self::Off),
            "observe" => Some(Self::Observe),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }

    /// Stored `adaptive_mode` value.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Observe => "observe",
            Self::Auto => "auto",
        }
    }
}

/// Policy handed to the lease broker for one request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdaptivePolicy {
    /// Current mode.
    pub mode: AdaptiveMode,
    /// Learned interval when the mode is `auto`.
    pub ceiling_interval_ms: Option<u64>,
}

/// A/B arm summary for the diagnostics/API surface.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AdaptiveArmReport {
    /// `adaptive` or `fixed`.
    pub arm: String,
    /// Attempts in this arm.
    pub attempts: u64,
    /// Raw pages fetched.
    pub requests: u64,
    /// Valid pages produced.
    pub valid_pages: u64,
    /// Provider IPs extracted for this arm.
    pub extractions: u64,
    /// Blocked attempts.
    pub blocked: u64,
    /// Distinct leases used.
    pub leases: u64,
    /// Blocked attempts divided by attempts.
    pub block_rate: f64,
    /// Valid pages divided by distinct leases.
    pub pages_per_lease: f64,
    /// Provider IPs spent per 1,000 valid pages.
    pub cost_per_1k_valid_pages: f64,
}

/// In-memory controller state for one source.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AdaptiveSnapshot {
    /// Source slug.
    pub source: String,
    /// Active mode.
    pub mode: String,
    /// Operator/default base interval (ms).
    pub base_interval_ms: u64,
    /// Applied learned interval (ms).
    pub ceiling_interval_ms: Option<u64>,
    /// Latest suggestion from the window (ms).
    pub suggested_interval_ms: Option<u64>,
    /// Block rate the controller balances against.
    pub target_block_rate: f64,
    /// Attempts in the window.
    pub attempts: u64,
    /// Raw pages in the window.
    pub requests: u64,
    /// Valid pages in the window.
    pub valid_pages: u64,
    /// Active listings whose detail was captured in the window.
    pub valid_details: u64,
    /// Blocked attempts in the window.
    pub blocked: u64,
    /// Distinct blocked egresses.
    pub blocked_egress: u64,
    /// Distinct leases used.
    pub leases: u64,
    /// Blocked attempts divided by attempts.
    pub block_rate: f64,
    /// Valid pages divided by distinct leases.
    pub pages_per_lease: f64,
    /// Per-arm A/B outcomes.
    pub arms: Vec<AdaptiveArmReport>,
    /// Snapshot time (UTC).
    pub updated_at: String,
}

struct SourceState {
    mode: AdaptiveMode,
    base_interval_ms: u64,
    ceiling_interval_ms: Option<u64>,
    suggested_interval_ms: Option<u64>,
    target_block_rate: f64,
    last_change: Option<Instant>,
    snapshot: Option<AdaptiveSnapshot>,
}

/// Shared adaptive controller (master process).
pub struct AdaptiveController {
    inner: Mutex<HashMap<String, SourceState>>,
    enabled: AtomicBool,
    last_tick: Mutex<Option<Instant>>,
}

impl AdaptiveController {
    /// Builds the controller from persisted source policies.
    #[must_use]
    pub fn new(rows: Vec<SeaAdaptiveSourceRow>, enabled: bool) -> Self {
        let mut inner = HashMap::with_capacity(rows.len());
        for row in rows {
            let mode = AdaptiveMode::parse(&row.mode).unwrap_or(AdaptiveMode::Observe);
            inner.insert(
                row.source,
                SourceState {
                    mode,
                    base_interval_ms: row.rate_ms,
                    ceiling_interval_ms: row.ceiling_interval_ms,
                    suggested_interval_ms: row.ceiling_interval_ms,
                    target_block_rate: row.target_block_rate,
                    last_change: None,
                    snapshot: None,
                },
            );
        }
        Self {
            inner: Mutex::new(inner),
            enabled: AtomicBool::new(enabled),
            last_tick: Mutex::new(None),
        }
    }

    /// Whether the global kill switch allows adaptive behavior.
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// Enables or disables adaptive behavior process-wide.
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    /// Returns the pacing policy for one source.
    #[must_use]
    pub fn policy(&self, source: &str) -> AdaptivePolicy {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(state) = guard.get(source) else {
            return AdaptivePolicy {
                mode: AdaptiveMode::Observe,
                ceiling_interval_ms: None,
            };
        };
        let mode = if self.enabled() {
            state.mode
        } else {
            AdaptiveMode::Off
        };
        AdaptivePolicy {
            mode,
            ceiling_interval_ms: match mode {
                // Observe holds the last learned ceiling while recording new
                // suggestions; only `off` returns the source to its base rate.
                AdaptiveMode::Auto | AdaptiveMode::Observe => state.ceiling_interval_ms,
                AdaptiveMode::Off => None,
            },
        }
    }

    /// Returns the latest snapshot for every configured source.
    #[must_use]
    pub fn snapshots(&self) -> Vec<AdaptiveSnapshot> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<AdaptiveSnapshot> = guard
            .values()
            .filter_map(|state| state.snapshot.clone())
            .collect();
        out.sort_by(|left, right| left.source.cmp(&right.source));
        out
    }

    /// Updates a source policy after an admin write.
    pub fn set_policy(
        &self,
        source: &str,
        mode: AdaptiveMode,
        target_block_rate: f64,
        ceiling_interval_ms: Option<u64>,
    ) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let state = guard.entry(source.to_owned()).or_insert(SourceState {
            mode,
            base_interval_ms: 0,
            ceiling_interval_ms,
            suggested_interval_ms: ceiling_interval_ms,
            target_block_rate,
            last_change: Some(Instant::now()),
            snapshot: None,
        });
        state.mode = mode;
        state.target_block_rate = target_block_rate;
        state.ceiling_interval_ms =
            ceiling_interval_ms.map(|ms| ms.clamp(MIN_INTERVAL_MS, MAX_INTERVAL_MS));
        state.suggested_interval_ms = state.ceiling_interval_ms;
        state.last_change = Some(Instant::now());
    }

    fn due(&self) -> bool {
        let mut last = self.last_tick.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|at| at.elapsed() < TICK_INTERVAL) {
            return false;
        }
        *last = Some(Instant::now());
        true
    }

    fn can_change(&self, source: &str) -> bool {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.get(source).is_none_or(|state| {
            state
                .last_change
                .is_none_or(|at| at.elapsed() >= CHANGE_INTERVAL)
        })
    }

    fn mark_changed(&self, source: &str) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(state) = guard.get_mut(source) {
            state.last_change = Some(Instant::now());
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn record(
        &self,
        source: &str,
        mode: AdaptiveMode,
        base_interval_ms: u64,
        ceiling_interval_ms: Option<u64>,
        suggested_interval_ms: Option<u64>,
        target_block_rate: f64,
        valid_details: u64,
        stats: &AdaptiveWindowStats,
        arms: &[AdaptiveArmStats],
        updated_at: &str,
    ) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let state = guard.entry(source.to_owned()).or_insert(SourceState {
            mode,
            base_interval_ms,
            ceiling_interval_ms,
            suggested_interval_ms,
            target_block_rate,
            last_change: None,
            snapshot: None,
        });
        state.mode = mode;
        state.base_interval_ms = base_interval_ms;
        state.ceiling_interval_ms = ceiling_interval_ms;
        state.suggested_interval_ms = suggested_interval_ms;
        state.target_block_rate = target_block_rate;
        state.snapshot = Some(AdaptiveSnapshot {
            source: source.to_owned(),
            mode: mode.as_str().to_owned(),
            base_interval_ms,
            ceiling_interval_ms,
            suggested_interval_ms,
            target_block_rate,
            attempts: stats.attempts,
            requests: stats.requests,
            valid_pages: stats.valid_pages,
            valid_details,
            blocked: stats.blocked,
            blocked_egress: stats.blocked_egress,
            leases: stats.leases,
            block_rate: stats.block_rate(),
            pages_per_lease: stats.pages_per_lease(),
            arms: arms
                .iter()
                .map(|arm| AdaptiveArmReport {
                    arm: arm.arm.to_owned(),
                    attempts: arm.attempts,
                    requests: arm.requests,
                    valid_pages: arm.valid_pages,
                    extractions: arm.extractions,
                    blocked: arm.blocked,
                    leases: arm.leases,
                    block_rate: arm.block_rate(),
                    pages_per_lease: arm.pages_per_lease(),
                    cost_per_1k_valid_pages: arm.cost_per_1k_valid_pages(),
                })
                .collect(),
            updated_at: updated_at.to_owned(),
        });
    }
}

/// One controller decision for a source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CeilingDecision {
    /// Interval to persist (or show as a suggestion).
    pub suggested_interval_ms: Option<u64>,
    /// Whether the caller may persist it.
    pub apply: bool,
}

/// Computes the next ceiling from the rolling window.
///
/// A block is site-level only after [`MULTI_IP_BLOCKS`] distinct egresses were
/// blocked in the window. A single blocked IP is handled by the host/broker
/// quarantine and does not slow the whole site. Upward probes use
/// [`MIN_PROBE_ATTEMPTS`] so a low-traffic source can still start learning;
/// auto-rollback is gated separately by [`MIN_ROLLBACK_ATTEMPTS`]. `stats`
/// covers all crawl outcomes for site safety; `adaptive_stats` only the
/// adaptive arm, so the control arm cannot suppress an upward probe.
#[must_use]
pub fn decide(
    mode: AdaptiveMode,
    base_interval_ms: u64,
    current_ceiling_ms: Option<u64>,
    target_block_rate: f64,
    stats: &AdaptiveWindowStats,
    adaptive_stats: &AdaptiveWindowStats,
) -> CeilingDecision {
    if mode == AdaptiveMode::Off {
        return CeilingDecision {
            suggested_interval_ms: current_ceiling_ms,
            apply: false,
        };
    }
    let current = current_ceiling_ms.unwrap_or(base_interval_ms);
    // Three distinct blocked egresses are site-level evidence on their own, so
    // do not gate this on the probe sample: a low-traffic source must still
    // slow down when several IPs get blocked.
    if stats.blocked_egress >= MULTI_IP_BLOCKS {
        let next = current
            .saturating_mul(3)
            .saturating_div(2)
            .clamp(MIN_INTERVAL_MS, MAX_INTERVAL_MS);
        return CeilingDecision {
            suggested_interval_ms: Some(next),
            apply: mode == AdaptiveMode::Auto,
        };
    }
    // Before the first A/B lease exists there is no adaptive-arm sample; fall
    // back to the site window so `observe` can still propose an initial ceiling
    // and `auto` can bootstrap itself. Once arms exist, only the adaptive arm
    // may justify speeding up.
    let probe = if adaptive_stats.attempts == 0 {
        stats
    } else {
        adaptive_stats
    };
    if probe.attempts >= MIN_PROBE_ATTEMPTS
        && probe.blocked == 0
        && probe.block_rate() < target_block_rate
    {
        let floor = (base_interval_ms / 6).max(MIN_INTERVAL_MS);
        let next = current
            .saturating_mul(9)
            .saturating_div(10)
            .max(floor)
            .min(MAX_INTERVAL_MS);
        return CeilingDecision {
            suggested_interval_ms: Some(next),
            apply: mode == AdaptiveMode::Auto,
        };
    }
    CeilingDecision {
        suggested_interval_ms: Some(current),
        apply: false,
    }
}

fn base_interval_ms(source: &str, rate_ms: u64) -> u64 {
    if rate_ms > 0 {
        rate_ms
    } else {
        Source::parse_str(source).map_or(800, Source::default_rate_ms)
    }
}

/// Deterministically assigns one lease request to the adaptive or fixed arm.
///
/// The task id is the experiment unit's stable input; a reused lease keeps the
/// arm it was first granted under.
#[must_use]
pub fn arm_for(source: &str, task_id: u64) -> &'static str {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    source.hash(&mut hasher);
    task_id.hash(&mut hasher);
    if hasher.finish().is_multiple_of(2) {
        "adaptive"
    } else {
        "fixed"
    }
}

/// Runs one controller pass; cheap enough to call from the scheduler loop.
pub async fn tick(state: &MasterState) {
    if !state.adaptive.due() {
        return;
    }
    let now = crate::budget::now_from_clock(state.clock.as_ref());
    let cutoff = (now - chrono::Duration::minutes(WINDOW_MINUTES))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let now_str = now.format("%Y-%m-%d %H:%M:%S").to_string();
    let Ok(rows) = state.catalog.list_adaptive_sources().await else {
        return;
    };
    let valid_details = state
        .catalog
        .valid_detail_counts_since(&cutoff)
        .await
        .unwrap_or_default();
    for row in rows {
        let mode = AdaptiveMode::parse(&row.mode).unwrap_or(AdaptiveMode::Observe);
        if mode == AdaptiveMode::Off {
            continue;
        }
        let stats = state
            .runtime
            .adaptive_window_stats(&row.source, &cutoff)
            .await
            .unwrap_or_default();
        let mut arms = state
            .runtime
            .adaptive_arm_stats(&row.source, &cutoff)
            .await
            .unwrap_or_default();
        let extractions = state
            .runtime
            .adaptive_arm_extractions(&row.source, &cutoff)
            .await
            .unwrap_or_default();
        for arm in &mut arms {
            arm.extractions = extractions.get(arm.arm).copied().unwrap_or(0);
        }
        let adaptive_stats = arms.iter().find(|arm| arm.arm == "adaptive").map_or_else(
            AdaptiveWindowStats::default,
            |arm| AdaptiveWindowStats {
                attempts: arm.attempts,
                requests: arm.requests,
                valid_pages: arm.valid_pages,
                blocked: arm.blocked,
                blocked_egress: 0,
                leases: arm.leases,
            },
        );
        let base = base_interval_ms(&row.source, row.rate_ms);
        let decision = decide(
            mode,
            base,
            row.ceiling_interval_ms,
            row.target_block_rate,
            &stats,
            &adaptive_stats,
        );
        let mut final_mode = mode;
        // Automatic rollback: a sustained excess over the target returns the
        // source to observe instead of continuing to probe.
        if mode == AdaptiveMode::Auto
            && stats.attempts >= MIN_ROLLBACK_ATTEMPTS
            && stats.block_rate() > row.target_block_rate * 2.0
        {
            final_mode = AdaptiveMode::Observe;
        }
        let mut ceiling = row.ceiling_interval_ms;
        if final_mode != mode {
            ceiling = decision.suggested_interval_ms;
            let _ = state
                .catalog
                .set_adaptive_policy(
                    &row.source,
                    "observe",
                    row.target_block_rate,
                    decision.suggested_interval_ms,
                )
                .await;
            state.adaptive.mark_changed(&row.source);
        } else if mode == AdaptiveMode::Auto
            && decision.apply
            && state.adaptive.can_change(&row.source)
        {
            // Only publish the new ceiling when the change interval allows it;
            // otherwise the host would apply a value the DB has not accepted yet.
            ceiling = decision.suggested_interval_ms;
            let _ = state
                .catalog
                .set_adaptive_ceiling(&row.source, decision.suggested_interval_ms)
                .await;
            state.adaptive.mark_changed(&row.source);
        }
        state.adaptive.record(
            &row.source,
            final_mode,
            base,
            ceiling,
            decision.suggested_interval_ms,
            row.target_block_rate,
            valid_details.get(&row.source).copied().unwrap_or(0),
            &stats,
            &arms,
            &now_str,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats(attempts: u64, blocked: u64, blocked_egress: u64) -> AdaptiveWindowStats {
        AdaptiveWindowStats {
            attempts,
            requests: attempts.saturating_mul(10),
            valid_pages: attempts.saturating_mul(8),
            blocked,
            blocked_egress,
            leases: attempts / 5,
        }
    }

    #[test]
    fn single_block_does_not_lower_the_site() {
        let decision = decide(
            AdaptiveMode::Auto,
            800,
            Some(800),
            0.01,
            &stats(100, 1, 1),
            &stats(100, 1, 1),
        );
        assert!(!decision.apply);
        assert_eq!(decision.suggested_interval_ms, Some(800));
    }

    #[test]
    fn three_distinct_blocks_slow_the_site() {
        let decision = decide(
            AdaptiveMode::Auto,
            800,
            Some(800),
            0.01,
            &stats(100, 3, 3),
            &stats(100, 3, 3),
        );
        assert!(decision.apply);
        assert_eq!(decision.suggested_interval_ms, Some(1200));
    }

    #[test]
    fn quiet_window_probes_faster_but_not_past_the_floor() {
        let decision = decide(
            AdaptiveMode::Auto,
            800,
            Some(800),
            0.01,
            &stats(100, 0, 0),
            &stats(100, 0, 0),
        );
        assert!(decision.apply);
        assert_eq!(decision.suggested_interval_ms, Some(720));
        let floor = decide(
            AdaptiveMode::Auto,
            600,
            Some(100),
            0.01,
            &stats(100, 0, 0),
            &stats(100, 0, 0),
        );
        assert_eq!(floor.suggested_interval_ms, Some(100));
    }

    #[test]
    fn small_quiet_window_probes_faster() {
        let decision = decide(
            AdaptiveMode::Auto,
            800,
            Some(800),
            0.01,
            &stats(MIN_PROBE_ATTEMPTS, 0, 0),
            &stats(MIN_PROBE_ATTEMPTS, 0, 0),
        );
        assert!(decision.apply);
        assert_eq!(decision.suggested_interval_ms, Some(720));
    }

    #[test]
    fn below_the_probe_sample_does_not_move_the_ceiling() {
        let decision = decide(
            AdaptiveMode::Auto,
            800,
            Some(800),
            0.01,
            &stats(MIN_PROBE_ATTEMPTS - 1, 0, 0),
            &stats(MIN_PROBE_ATTEMPTS - 1, 0, 0),
        );
        assert!(!decision.apply);
        assert_eq!(decision.suggested_interval_ms, Some(800));
    }

    #[test]
    fn small_sample_still_slows_after_three_distinct_blocks() {
        let decision = decide(
            AdaptiveMode::Auto,
            800,
            Some(800),
            0.01,
            &stats(MIN_PROBE_ATTEMPTS, 3, 3),
            &stats(MIN_PROBE_ATTEMPTS, 3, 3),
        );
        assert!(decision.apply);
        assert_eq!(decision.suggested_interval_ms, Some(1200));
    }

    #[test]
    fn fixed_arm_blocks_do_not_suppress_the_upward_probe() {
        // Two blocked egresses stay below the multi-IP site threshold, and the
        // adaptive arm itself is clean, so the controller may still probe.
        let decision = decide(
            AdaptiveMode::Auto,
            800,
            Some(800),
            0.01,
            &stats(100, 2, 2),
            &stats(60, 0, 0),
        );
        assert!(decision.apply);
        assert_eq!(decision.suggested_interval_ms, Some(720));
    }

    #[test]
    fn observe_bootstraps_the_first_ceiling_before_arms_exist() {
        let decision = decide(
            AdaptiveMode::Observe,
            800,
            None,
            0.01,
            &stats(100, 0, 0),
            &AdaptiveWindowStats::default(),
        );
        assert!(!decision.apply);
        assert_eq!(decision.suggested_interval_ms, Some(720));
    }

    #[test]
    fn upward_probe_needs_adaptive_arm_samples() {
        let decision = decide(
            AdaptiveMode::Auto,
            800,
            Some(800),
            0.01,
            &stats(100, 0, 0),
            &stats(10, 0, 0),
        );
        assert!(!decision.apply);
        assert_eq!(decision.suggested_interval_ms, Some(800));
    }

    #[test]
    fn observe_mode_never_applies() {
        let decision = decide(
            AdaptiveMode::Observe,
            800,
            Some(800),
            0.01,
            &stats(100, 3, 3),
            &stats(100, 3, 3),
        );
        assert!(!decision.apply);
        assert_eq!(decision.suggested_interval_ms, Some(1200));
    }

    #[test]
    fn arm_assignment_is_deterministic_and_balanced() {
        assert_eq!(arm_for("demo-market", 42), arm_for("demo-market", 42));
        let adaptive = (0..100)
            .filter(|id| arm_for("demo-market", *id) == "adaptive")
            .count();
        assert!(
            (20..80).contains(&adaptive),
            "adaptive arm count {adaptive}"
        );
    }

    use glass_core::config::GlassConfig;
    use glass_core::db_sea::{SeaCatalog, SeaCrawlSourceRow, SeaRuntime};
    use glass_core::runtime_models::CrawlEventRow;
    use std::sync::Arc;

    async fn tick_state() -> MasterState {
        let catalog = SeaCatalog::open_in_memory().await.expect("catalog");
        catalog
            .upsert_crawl_source(&SeaCrawlSourceRow {
                source: "demo-exchange".to_owned(),
                name: "demo-exchange".to_owned(),
                enabled: true,
                platform: String::new(),
                credential_id: String::new(),
                require_proxy: false,
                rate_ms: 800,
                lease_per_worker: false,
                updated_at: None,
            })
            .await
            .expect("source");
        assert!(
            catalog
                .set_adaptive_policy("demo-exchange", "auto", 0.01, Some(1000))
                .await
                .expect("policy")
        );
        MasterState::new(
            GlassConfig::default(),
            Arc::new(catalog),
            Arc::new(SeaRuntime::open_in_memory().await.expect("runtime")),
        )
        .await
    }

    fn crawl_event(
        outcome: &str,
        egress: &str,
        lease: &str,
        raw: u32,
        valid: u32,
    ) -> CrawlEventRow {
        CrawlEventRow {
            source: "demo-exchange".to_owned(),
            task_type: "detail_batch".to_owned(),
            game_id: "demo".to_owned(),
            worker_id: "w1".to_owned(),
            outcome: outcome.to_owned(),
            duration_ms: 100,
            items_count: valid,
            retry_after_secs: 0,
            lease_id: Some(lease.to_owned()),
            egress: Some(egress.to_owned()),
            experiment_arm: Some("adaptive".to_owned()),
            ceiling_interval_ms: Some(1000),
            raw_pages: raw,
            valid_pages: valid,
        }
    }

    #[tokio::test]
    async fn tick_lowers_the_ceiling_after_a_quiet_window() {
        let state = tick_state().await;
        let events: Vec<_> = (0..50)
            .map(|idx| crawl_event("ok", "1.1.1.1", &format!("l{idx}"), 10, 8))
            .collect();
        state
            .runtime
            .flush_telemetry_batch(&[], &[], &events, &[])
            .await
            .expect("events");
        tick(&state).await;
        let row = state
            .catalog
            .adaptive_source("demo-exchange")
            .await
            .expect("read policy")
            .expect("source row");
        assert_eq!(row.mode, "auto");
        assert_eq!(row.ceiling_interval_ms, Some(900));
    }

    #[tokio::test]
    async fn tick_rolls_back_to_observe_after_multi_ip_blocks() {
        let state = tick_state().await;
        let mut events: Vec<_> = (0..47)
            .map(|idx| crawl_event("ok", "1.1.1.1", &format!("l{idx}"), 10, 8))
            .collect();
        for (idx, egress) in ["2.2.2.2", "3.3.3.3", "4.4.4.4"].iter().enumerate() {
            events.push(crawl_event("blocked", egress, &format!("b{idx}"), 2, 0));
        }
        state
            .runtime
            .flush_telemetry_batch(&[], &[], &events, &[])
            .await
            .expect("events");
        tick(&state).await;
        let row = state
            .catalog
            .adaptive_source("demo-exchange")
            .await
            .expect("read policy")
            .expect("source row");
        assert_eq!(row.mode, "observe");
        assert_eq!(row.ceiling_interval_ms, Some(1500));
    }

    #[tokio::test]
    async fn tick_keeps_auto_below_the_rollback_sample() {
        let state = tick_state().await;
        let mut events: Vec<_> = (0..47)
            .map(|idx| crawl_event("ok", "1.1.1.1", &format!("l{idx}"), 10, 8))
            .collect();
        events.push(crawl_event("blocked", "2.2.2.2", "b0", 2, 0));
        events.push(crawl_event("blocked", "3.3.3.3", "b1", 2, 0));
        // 49 attempts and 4.1% blocked: above 2x the 1% target, but below the
        // rollback sample. One or two blocks must not end the experiment.
        state
            .runtime
            .flush_telemetry_batch(&[], &[], &events, &[])
            .await
            .expect("events");
        tick(&state).await;
        let row = state
            .catalog
            .adaptive_source("demo-exchange")
            .await
            .expect("read policy")
            .expect("source row");
        assert_eq!(row.mode, "auto");
        assert_eq!(row.ceiling_interval_ms, Some(1000));
    }

    #[tokio::test]
    async fn tick_rolls_back_when_the_block_rate_sample_is_reached() {
        let state = tick_state().await;
        let mut events: Vec<_> = (0..48)
            .map(|idx| crawl_event("ok", "1.1.1.1", &format!("l{idx}"), 10, 8))
            .collect();
        events.push(crawl_event("blocked", "2.2.2.2", "b0", 2, 0));
        events.push(crawl_event("blocked", "3.3.3.3", "b1", 2, 0));
        // 50 attempts and 4% blocked: the sustained-excess gate is reached.
        state
            .runtime
            .flush_telemetry_batch(&[], &[], &events, &[])
            .await
            .expect("events");
        tick(&state).await;
        let row = state
            .catalog
            .adaptive_source("demo-exchange")
            .await
            .expect("read policy")
            .expect("source row");
        assert_eq!(row.mode, "observe");
        assert_eq!(row.ceiling_interval_ms, Some(1000));
    }
}
