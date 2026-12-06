//! Three-lane background scheduler: List paging, missing-detail capture, and stale activity verification.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use glass_core::db::{add_seconds_utc, utc_now_str};
use glass_core::runtime_models::{NewTask, SourceHealthState};
use glass_proto::{Source, TaskPayload, TaskType};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::{interval, sleep};
use tracing::{debug, info, warn};

use crate::state::MasterState;

/// Detail tasks requested per batch (also drives the overview progress estimate).
pub const DETAIL_BATCH_SIZE: usize = 10;
const CHECK_ACTIVE_BATCH_SIZE: usize = 15;
const STALE_RECHECK_SECS: i64 = 6 * 3600;
/// Non-favorite accounts are swept once a week instead of every few hours.
const WEEKLY_SWEEP_SECS: i64 = 7 * 24 * 3600;
/// Spread the weekly sweep into small batches instead of a burst after restart.
const WEEKLY_SWEEP_INTERVAL_SECS: u64 = 420;
const WEEKLY_SWEEP_BATCH_SIZE: usize = 30;
/// Active `(source, game)` pools at or below this size are status-checked in full
/// every hour instead of waiting for the weekly sweep.
const SMALL_POOL_MAX_ACTIVE: u64 = 1_000;
/// Full activity recheck window for small pools (matches the hot-detail cadence).
const SMALL_POOL_SWEEP_SECS: i64 = 3_600;
/// Items the small-pool sweep may enqueue per pass; in-flight dedupe caps the queue.
const SMALL_POOL_SWEEP_BATCH_SIZE: usize = 120;
/// Finished `tasks` rows are kept 30 days so the 30-day scheduler metrics window stays populated.
const TASK_RETENTION_DAYS: i64 = 30;
/// `crawl_events` / `worker_metrics` rows are dropped after this many days.
const TELEMETRY_RETENTION_DAYS: i64 = 7;
/// Runtime history is pruned at most once per this interval (legacy cadence).
const MAINTENANCE_INTERVAL_SECS: u64 = 300;

/// Spawns the background scheduler loop waking every 15s until `shutdown` becomes `true`.
#[must_use]
pub fn spawn_scheduler(
    state: Arc<MasterState>,
    mut shutdown: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = interval(Duration::from_secs(15));
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    run_scheduler_pass(&state).await;
                    crate::autoscale::run(&state).await;
                }
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        break;
                    }
                }
            }
            sleep(Duration::from_millis(1)).await;
        }
    })
}

fn parse_source(slug: &str) -> Option<Source> {
    Source::parse_str(slug).ok()
}

/// Runs a single synchronous 3-lane scheduling pass (`List`, `DetailBatch`, `CheckActive`).
pub async fn run_scheduler_pass(state: &MasterState) {
    let now = utc_now_str();
    match state.runtime.reclaim_expired_leases(&now).await {
        Ok(n) if n > 0 => warn!(reclaimed = n, "reclaimed expired task leases"),
        Ok(_) => {}
        Err(err) => warn!(error = %err, "reclaim_expired_leases failed"),
    }
    match state.runtime.purge_expired_sessions().await {
        Ok(n) if n > 0 => debug!(purged = n, "purged expired user sessions"),
        Ok(_) => {}
        Err(err) => warn!(error = %err, "purge_expired_sessions failed"),
    }
    match state
        .runtime
        .purge_audit_events(i64::from(state.config.master.audit_retention_days))
        .await
    {
        Ok(n) if n > 0 => debug!(purged = n, "purged expired audit events"),
        Ok(_) => {}
        Err(err) => warn!(error = %err, "purge_audit_events failed"),
    }
    run_maintenance(state, &now).await;
    crate::adaptive::tick(state).await;

    // Proxy pool exhausted: keep maintenance running but stop creating crawl tasks
    // until the pause expires (workers are parked by the WS claim handler as well).
    if state.proxy_pause_remaining().is_some() {
        debug!("proxy pool unavailable; skipping crawl scheduling");
        return;
    }

    let credentials = source_credentials(state).await;
    let proxy_requirements = source_proxy_requirements(state).await;
    let disabled_sources = disabled_sources(state).await;
    let enabled_targets = enabled_targets(state).await;
    // Claim filters disabled sources out, so tasks already queued for one would stay
    // pending forever. Cancel them here; re-enabling the source starts from a clean queue.
    for source in &disabled_sources {
        match state.runtime.cancel_pending_tasks_for_source(source).await {
            Ok(cancelled) if cancelled > 0 => {
                info!(
                    source,
                    cancelled, "cancelled pending tasks for disabled source"
                );
            }
            Ok(_) => {}
            Err(err) => warn!(source, error = %err, "cancel pending tasks for disabled source"),
        }
    }
    enqueue_list_lane(state, &credentials, &proxy_requirements, &disabled_sources).await;
    if detail_lane_due(state) {
        enqueue_detail_lane(
            state,
            &credentials,
            &proxy_requirements,
            &disabled_sources,
            &enabled_targets,
        )
        .await;
    }
    enqueue_check_active_lane(
        state,
        &now,
        &credentials,
        &proxy_requirements,
        &disabled_sources,
        &enabled_targets,
    )
    .await;
    enqueue_small_pool_sweep_lane(
        state,
        &now,
        &credentials,
        &proxy_requirements,
        &disabled_sources,
        &enabled_targets,
    )
    .await;
    enqueue_weekly_sweep_lane(
        state,
        &now,
        &credentials,
        &proxy_requirements,
        &disabled_sources,
        &enabled_targets,
    )
    .await;
    crate::backfill::schedule(state, &credentials, &disabled_sources).await;
}

/// Whether `crawl.detail_interval_seconds` allows another detail-lane enqueue.
fn detail_lane_due(state: &MasterState) -> bool {
    let interval = state
        .live_config
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .crawl
        .detail_interval_seconds;
    if interval == 0 {
        return true;
    }
    let now = std::time::Instant::now();
    let mut last = state
        .last_detail_pass
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if last.is_some_and(|last| now.duration_since(last) < Duration::from_secs(interval)) {
        return false;
    }
    *last = Some(now);
    true
}

/// Whether the weekly sweep may enqueue another small batch.
fn weekly_sweep_due(state: &MasterState) -> bool {
    let now = std::time::Instant::now();
    let mut last = state
        .last_weekly_sweep_pass
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if last.is_some_and(|last| {
        now.duration_since(last) < Duration::from_secs(WEEKLY_SWEEP_INTERVAL_SECS)
    }) {
        return false;
    }
    *last = Some(now);
    true
}

/// `"{source}:{game_id}"` keys that the detail/check lanes may crawl.
///
/// Those lanes work off stored accounts, not the target table, so an account for a
/// source/game that has no valve row (or whose valve is closed) must not produce
/// detail or check tasks. The list lane already reads targets directly.
async fn enabled_targets(state: &MasterState) -> HashSet<String> {
    state
        .catalog
        .list_crawl_targets()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|row| row.enabled)
        .map(|row| format!("{}:{}", row.source, row.game_id))
        .collect()
}

async fn disabled_sources(state: &MasterState) -> HashSet<String> {
    let mut disabled: HashSet<String> = state
        .catalog
        .list_crawl_sources()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|row| !row.enabled)
        .map(|row| row.source)
        .collect();
    disabled.extend(
        state
            .runtime
            .list_source_health()
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|row| row.state == SourceHealthState::Broken)
            .map(|row| row.source),
    );
    disabled
}

/// Per-source requirement that list tasks use the proxy pool.
async fn source_proxy_requirements(state: &MasterState) -> HashMap<String, bool> {
    state
        .catalog
        .list_crawl_sources()
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|row| (row.source, row.require_proxy))
        .collect()
}

/// Maps each source to its credential so tasks inherit identity affinity on lease.
///
/// `{source}-main` (written by `PUT /api/crawl-sources/{source}/credential`) wins
/// over other credential IDs for the same source.
async fn source_credentials(state: &MasterState) -> HashMap<String, String> {
    let Ok(creds) = state.catalog.list_credentials().await else {
        return HashMap::new();
    };
    let mut map: HashMap<String, String> = HashMap::new();
    for cred in creds {
        if cred.credential_id == format!("{}-main", cred.source) {
            map.insert(cred.source.clone(), cred.credential_id);
        } else {
            map.entry(cred.source).or_insert(cred.credential_id);
        }
    }
    map
}

/// Drops finished tasks, telemetry, and expired proxy leases every five minutes.
async fn run_maintenance(state: &MasterState, now: &str) {
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    let last = state.last_maintenance.load(Ordering::Relaxed);
    if now_secs.saturating_sub(last) < MAINTENANCE_INTERVAL_SECS {
        return;
    }
    state.last_maintenance.store(now_secs, Ordering::Relaxed);
    match state
        .catalog
        .mark_implausible_prices_inactive(glass_core::price::MAX_LISTING_PRICE)
        .await
    {
        Ok(0) => {}
        Ok(retired) => info!(retired, "retired listings with implausible prices"),
        Err(err) => warn!(error = %err, "retire implausible prices failed"),
    }
    let report = crate::patrol::run(state).await;
    crate::patrol::record(state, &report);
    let Ok(finished_before) = add_seconds_utc(now, -TASK_RETENTION_DAYS * 86_400) else {
        return;
    };
    let Ok(telemetry_before) = add_seconds_utc(now, -TELEMETRY_RETENTION_DAYS * 86_400) else {
        return;
    };
    match state
        .runtime
        .prune_history(&finished_before, &telemetry_before, now)
        .await
    {
        Ok(stats) => {
            let deleted = stats.tasks
                + stats.crawl_events
                + stats.worker_metrics
                + stats.proxy_leases
                + stats.proxy_fetch_events
                + stats.proxy_usage_minute;
            if deleted > 0 {
                debug!(
                    tasks = stats.tasks,
                    crawl_events = stats.crawl_events,
                    worker_metrics = stats.worker_metrics,
                    proxy_leases = stats.proxy_leases,
                    proxy_fetch_events = stats.proxy_fetch_events,
                    "pruned runtime history"
                );
            }
            if let Err(err) = state.runtime.maintenance_tick(deleted > 0).await {
                warn!(error = %err, "runtime maintenance_tick failed");
            }
        }
        Err(err) => warn!(error = %err, "prune_history failed"),
    }
}

async fn enqueue_list_lane(
    state: &MasterState,
    credentials: &HashMap<String, String>,
    proxy_requirements: &HashMap<String, bool>,
    disabled_sources: &HashSet<String>,
) {
    let Ok(targets) = state.catalog.list_crawl_targets().await else {
        return;
    };
    let interval = state.config.master.list_interval_secs;
    let now = utc_now_str();
    let jitter_seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    let mut batch: Vec<NewTask> = Vec::new();
    for t in targets {
        // Backward targets are driven by the backfill lane only.
        if !t.enabled || t.mode == "backward" || disabled_sources.contains(&t.source) {
            continue;
        }
        let Some(source) = parse_source(&t.source) else {
            continue;
        };
        let dedupe_key = format!("list:{}:{}:{}:p1", t.source, t.game_id, t.platform);
        let cutoff = if interval == 0 {
            None
        } else {
            let effective = if interval >= 60 {
                jittered_list_interval(interval, &dedupe_key, jitter_seed)
            } else {
                interval
            };
            add_seconds_utc(&now, -i64::try_from(effective).unwrap_or(i64::MAX)).ok()
        };
        // Re-crawl a forward target only after its previous list page finished.
        if let Some(cutoff) = cutoff.as_deref() {
            match state.runtime.last_completed_at(&dedupe_key).await {
                Ok(Some(finished)) if finished.as_str() >= cutoff => continue,
                Ok(_) => {}
                Err(err) => warn!(error = %err, "last_completed_at failed"),
            }
        }
        let payload = TaskPayload::List {
            source,
            game_id: t.game_id.clone(),
            platform: t.platform.clone(),
            page: 1,
            mode: t.mode.clone(),
        };
        let Ok(payload_json) = serde_json::to_string(&payload) else {
            continue;
        };
        let dedupe_key = Some(dedupe_key);
        let credential_id = credentials.get(&t.source).cloned();
        let require_proxy = proxy_requirements.get(&t.source).copied().unwrap_or(false);
        let task = NewTask {
            task_type: TaskType::List,
            dedupe_key,
            source: t.source,
            target_key: format!("{}:{}", t.game_id, t.platform),
            payload_json,
            priority: 10,
            credential_id,
            max_attempts: 3,
            not_before: None,
            require_proxy,
        };
        batch.push(task);
    }
    if let Err(err) = state.runtime.batch_enqueue_tasks(&batch).await {
        warn!(error = %err, "enqueue list tasks failed");
    }
}

fn jittered_list_interval(base_secs: u64, key: &str, seed: u64) -> u64 {
    if base_secs < 60 {
        return base_secs;
    }
    let mut h = seed ^ 0x9e37_79b9_7f4a_7c15;
    for b in key.as_bytes() {
        h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9) ^ u64::from(*b);
        h ^= h >> 30;
    }
    // Map to [0.80, 1.20] (80..=120 percent) to desynchronize periodic list crawls.
    let pct = 80 + (h % 41);
    base_secs.saturating_mul(pct).saturating_add(50) / 100
}

fn active_target_pairs(
    disabled_sources: &HashSet<String>,
    enabled_targets: &HashSet<String>,
) -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = enabled_targets
        .iter()
        .filter_map(|key| key.split_once(':'))
        .filter(|(src, _)| !disabled_sources.contains(*src))
        .map(|(src, gid)| (src.to_owned(), gid.to_owned()))
        .collect();
    pairs.sort();
    pairs
}

async fn enqueue_detail_lane(
    state: &MasterState,
    credentials: &HashMap<String, String>,
    proxy_requirements: &HashMap<String, bool>,
    disabled_sources: &HashSet<String>,
    enabled_targets: &HashSet<String>,
) {
    let allowed = active_target_pairs(disabled_sources, enabled_targets);
    if allowed.is_empty() {
        return;
    }
    let window_days = state.query_window_days.load(Ordering::Relaxed);
    let Ok(missing) = state
        .catalog
        .list_missing_detail_products(window_days, 60, Some(&allowed))
        .await
    else {
        return;
    };
    enqueue_product_batches(
        state,
        missing,
        TaskType::DetailBatch,
        DETAIL_BATCH_SIZE,
        20,
        "detail",
        credentials,
        proxy_requirements,
        disabled_sources,
        enabled_targets,
    )
    .await;
}

async fn enqueue_check_active_lane(
    state: &MasterState,
    now: &str,
    credentials: &HashMap<String, String>,
    proxy_requirements: &HashMap<String, bool>,
    disabled_sources: &HashSet<String>,
    enabled_targets: &HashSet<String>,
) {
    let allowed = active_target_pairs(disabled_sources, enabled_targets);
    if allowed.is_empty() {
        return;
    }
    let Ok(stale_before) = add_seconds_utc(now, -STALE_RECHECK_SECS) else {
        return;
    };
    let window_days = state.query_window_days.load(Ordering::Relaxed);
    let Ok(stale) = state
        .catalog
        .list_stale_active_products(&stale_before, window_days, 60, Some(&allowed))
        .await
    else {
        return;
    };
    enqueue_product_batches(
        state,
        stale,
        TaskType::CheckActive,
        CHECK_ACTIVE_BATCH_SIZE,
        5,
        "check",
        credentials,
        proxy_requirements,
        disabled_sources,
        enabled_targets,
    )
    .await;
}

/// Status-checks every active listing in small `(source, game)` pools on a short cycle.
///
/// The hot-detail lane only refreshes the composite top-40 of a whole game, and the
/// weekly sweep leaves non-favorites unchecked for up to seven days. A pool small
/// enough to verify in full every hour (e.g. demo-exchange's ~1k listings) should not wait a
/// week for a delisted listing to leave the board, so this lane sweeps those pools
/// at maintenance priority.
async fn enqueue_small_pool_sweep_lane(
    state: &MasterState,
    now: &str,
    credentials: &HashMap<String, String>,
    proxy_requirements: &HashMap<String, bool>,
    disabled_sources: &HashSet<String>,
    enabled_targets: &HashSet<String>,
) {
    let allowed = active_target_pairs(disabled_sources, enabled_targets);
    if allowed.is_empty() {
        return;
    }
    let Ok(counts) = state.catalog.active_counts().await else {
        return;
    };
    let counts: HashMap<(String, String), u64> = counts
        .into_iter()
        .map(|(source, game, active)| ((source, game), active))
        .collect();
    let small: Vec<(String, String)> = allowed
        .into_iter()
        .filter(|pair| {
            counts
                .get(pair)
                .is_some_and(|&active| active <= SMALL_POOL_MAX_ACTIVE)
        })
        .collect();
    if small.is_empty() {
        return;
    }
    let Ok(stale_before) = add_seconds_utc(now, -SMALL_POOL_SWEEP_SECS) else {
        return;
    };
    let window_days = state.query_window_days.load(Ordering::Relaxed);
    let Ok(stale) = state
        .catalog
        .list_stale_active_products(
            &stale_before,
            window_days,
            SMALL_POOL_SWEEP_BATCH_SIZE,
            Some(&small),
        )
        .await
    else {
        return;
    };
    enqueue_product_batches(
        state,
        stale,
        TaskType::CheckActive,
        CHECK_ACTIVE_BATCH_SIZE,
        4,
        "small-sweep",
        credentials,
        proxy_requirements,
        disabled_sources,
        enabled_targets,
    )
    .await;
}

/// Weekly low-rate sweep of every active account (the hot board is covered by the
/// hourly hot-detail lane, favorites by the 6-hour check lane).
async fn enqueue_weekly_sweep_lane(
    state: &MasterState,
    now: &str,
    credentials: &HashMap<String, String>,
    proxy_requirements: &HashMap<String, bool>,
    disabled_sources: &HashSet<String>,
    enabled_targets: &HashSet<String>,
) {
    if !weekly_sweep_due(state) {
        return;
    }
    let allowed = active_target_pairs(disabled_sources, enabled_targets);
    if allowed.is_empty() {
        return;
    }
    let Ok(stale_before) = add_seconds_utc(now, -WEEKLY_SWEEP_SECS) else {
        return;
    };
    let window_days = state.query_window_days.load(Ordering::Relaxed);
    let Ok(stale) = state
        .catalog
        .list_stale_active_products(
            &stale_before,
            window_days,
            WEEKLY_SWEEP_BATCH_SIZE,
            Some(&allowed),
        )
        .await
    else {
        return;
    };
    enqueue_product_batches(
        state,
        stale,
        TaskType::CheckActive,
        CHECK_ACTIVE_BATCH_SIZE,
        3,
        "sweep",
        credentials,
        proxy_requirements,
        disabled_sources,
        enabled_targets,
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn enqueue_product_batches(
    state: &MasterState,
    triples: Vec<(String, String, String)>,
    task_type: TaskType,
    batch_size: usize,
    priority: i32,
    dedupe_prefix: &str,
    credentials: &HashMap<String, String>,
    proxy_requirements: &HashMap<String, bool>,
    disabled_sources: &HashSet<String>,
    enabled_targets: &HashSet<String>,
) {
    let mut grouped: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    for (src, gid, pid) in triples {
        grouped.entry((src, gid)).or_default().push(pid);
    }

    let mut batch: Vec<NewTask> = Vec::new();
    for ((src, gid), pids) in grouped {
        // Positive allow-list: only sources/games that still have an open valve may
        // produce detail/check tasks, even when their accounts predate the valve.
        if disabled_sources.contains(&src) || !enabled_targets.contains(&format!("{src}:{gid}")) {
            continue;
        }
        let Some(source) = parse_source(&src) else {
            continue;
        };
        for chunk in pids.chunks(batch_size.max(1)) {
            let Some(first_pid) = chunk.first() else {
                continue;
            };
            let payload = TaskPayload::DetailBatch {
                source,
                game_id: gid.clone(),
                product_ids: chunk.to_vec(),
            };
            let Ok(payload_json) = serde_json::to_string(&payload) else {
                continue;
            };
            let task = NewTask {
                task_type,
                dedupe_key: Some(format!("{dedupe_prefix}:{src}:{gid}:{first_pid}")),
                source: src.clone(),
                target_key: format!("{src}:{gid}"),
                payload_json,
                priority,
                credential_id: credentials.get(&src).cloned(),
                max_attempts: 3,
                not_before: None,
                require_proxy: proxy_requirements.get(&src).copied().unwrap_or(false),
            };
            batch.push(task);
        }
    }
    if let Err(err) = state.runtime.batch_enqueue_tasks(&batch).await {
        warn!(error = %err, "enqueue batch tasks failed");
    }
}
