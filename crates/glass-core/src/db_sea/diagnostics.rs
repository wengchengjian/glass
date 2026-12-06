//! Read-only crawl/proxy diagnostics shared by the HTTP endpoint and the CLI.

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, Utc};
use sea_orm::{ConnectionTrait, Statement};
use serde::Serialize;
use serde_json::json;

use super::{SeaCatalog, SeaDbError, SeaRuntime, placeholders};

const SHORT_LEASE_SECS: i64 = 15;
const MIN_SAMPLES: u64 = 20;
/// Controller sample floor before an adaptive flag is meaningful.
const ADAPTIVE_MIN_ATTEMPTS: u64 = 50;

/// Full diagnostic snapshot for one time window.
#[derive(Debug, Clone, Serialize)]
pub struct CrawlDiagnostics {
    /// When the snapshot was produced (`YYYY-MM-DD HH:MM:SS` UTC).
    pub generated_at: String,
    /// Human window label (`1h`, `6h`, `24h`).
    pub window: String,
    /// Window length in minutes.
    pub window_minutes: u32,
    /// Budget state (live tracker when served by the master, reconstructed by the CLI).
    pub budget: BudgetReport,
    /// Queue depth by lane.
    pub queues: QueueReport,
    /// Proxy usage attribution for the window.
    pub usage: UsageReport,
    /// Per-source configuration and health.
    pub sources: Vec<SourceReport>,
    /// Adaptive pacing state and A/B outcomes per source.
    pub adaptive: Vec<AdaptiveReport>,
    /// Active proxy leases.
    pub leases: LeaseReport,
    /// Rule-based anomaly markers.
    pub flags: Vec<DiagFlag>,
}

/// Adaptive pacing state and A/B outcomes for one source.
#[derive(Debug, Clone, Serialize)]
pub struct AdaptiveReport {
    /// Source slug.
    pub source: String,
    /// `off`, `observe`, or `auto`.
    pub mode: String,
    /// Operator/default base interval (ms).
    pub base_interval_ms: u64,
    /// Block rate the controller balances against.
    pub target_block_rate: f64,
    /// Persisted learned interval (ms).
    pub ceiling_interval_ms: Option<u64>,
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
}

/// One A/B arm's outcomes for a source.
#[derive(Debug, Clone, Serialize)]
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

/// Budget snapshot embedded in diagnostics.
#[derive(Debug, Clone, Serialize)]
pub struct BudgetReport {
    /// Configured daily limit (`0` = disabled).
    pub limit: u64,
    /// Confirmed extractions today.
    pub used: u64,
    /// Reservations in flight.
    pub reserved: u64,
    /// `limit - used`.
    pub remaining_today: u64,
    /// Cumulative extractions allowed by the pacing schedule now.
    pub allowed_now: u64,
    /// Tokens added per hour.
    pub refill_per_hour: u64,
    /// Ten-minute burst allowance.
    pub burst: u64,
    /// Pacing says wait, but the day still has budget.
    pub paced_out: bool,
    /// The whole day's budget is spent.
    pub exhausted: bool,
    /// Next Shanghai-midnight reset (UTC).
    pub resets_at: String,
    /// Broker extractions in the last hour.
    pub last_hour_extractions: u64,
    /// Projected time the remaining budget is exhausted at the last-hour rate.
    pub projected_exhaustion_at: Option<String>,
}

impl BudgetReport {
    /// Builds a report from a `DailyBudget::status` snapshot.
    #[must_use]
    #[expect(clippy::too_many_arguments)]
    pub fn new(
        limit: u64,
        used: u64,
        reserved: u64,
        remaining_today: u64,
        allowed_now: u64,
        refill_per_hour: u64,
        burst: u64,
        paced_out: bool,
        exhausted: bool,
        resets_at: String,
    ) -> Self {
        Self {
            limit,
            used,
            reserved,
            remaining_today,
            allowed_now,
            refill_per_hour,
            burst,
            paced_out,
            exhausted,
            resets_at,
            last_hour_extractions: 0,
            projected_exhaustion_at: None,
        }
    }
}

/// Queue depth grouped by scheduler lane.
#[derive(Debug, Clone, Default, Serialize)]
pub struct QueueReport {
    /// Tasks in `pending`.
    pub pending_total: u64,
    /// Tasks in `leased`.
    pub leased_total: u64,
    /// Pending tasks whose lane is `deferred`.
    pub deferred_pending: u64,
    /// Per-lane queue depth, sorted by lane.
    pub by_lane: Vec<LaneQueue>,
}

/// One lane's queue depth.
#[derive(Debug, Clone, Serialize)]
pub struct LaneQueue {
    /// Lane prefix from `tasks.dedupe_key`.
    pub lane: String,
    /// Pending tasks.
    pub pending: u64,
    /// Leased tasks.
    pub leased: u64,
}

/// Proxy usage attribution for the window.
#[derive(Debug, Clone, Default, Serialize)]
pub struct UsageReport {
    /// Successful provider extractions.
    pub extractions: u64,
    /// Broker grants served from an existing lease.
    pub reuses: u64,
    /// Failed extraction attempts.
    pub failures: u64,
    /// Per-source totals.
    pub by_source: Vec<UsageBucket>,
    /// Per-lane totals.
    pub by_lane: Vec<UsageBucket>,
    /// Per-task-type totals.
    pub by_task_type: Vec<UsageBucket>,
}

/// One attribution bucket.
#[derive(Debug, Clone, Serialize)]
pub struct UsageBucket {
    /// Source / lane / task type.
    pub key: String,
    /// Successful extractions.
    pub extractions: u64,
    /// Cached lease grants.
    pub reuses: u64,
    /// Failed extractions.
    pub failures: u64,
}

/// Per-source configuration and health.
#[derive(Debug, Clone, Serialize)]
pub struct SourceReport {
    /// Source slug.
    pub source: String,
    /// Whether the source participates in scheduling.
    pub enabled: bool,
    /// Whether list tasks require a proxy.
    pub require_proxy: bool,
    /// Operator-configured request interval (`0` = host default).
    pub rate_ms: u64,
    /// `healthy` / `degraded` / `broken` / `unknown`.
    pub health: String,
    /// Consecutive structural failures.
    pub consecutive_failures: u32,
    /// Active cooldown end (UTC), if any.
    pub cooldown_until: Option<String>,
}

/// Active lease summary.
#[derive(Debug, Clone, Default, Serialize)]
pub struct LeaseReport {
    /// Number of live leases.
    pub active: u64,
    /// Leases with less than [`SHORT_LEASE_SECS`] left.
    pub short_ttl: u64,
    /// Lease rows.
    pub rows: Vec<LeaseRowReport>,
}

/// One live lease.
#[derive(Debug, Clone, Serialize)]
pub struct LeaseRowReport {
    /// Source slug.
    pub source: String,
    /// Public egress (`host:port`).
    pub egress: String,
    /// Worker holding the lease.
    pub worker_id: String,
    /// Original TTL.
    pub ttl_secs: u64,
    /// Seconds left.
    pub remaining_secs: i64,
}

/// One rule-based diagnostic marker.
#[derive(Debug, Clone, Serialize)]
pub struct DiagFlag {
    /// Stable code (`budget_exhausted`, `deferred_rate_high`, ...).
    pub code: &'static str,
    /// `error` / `warn` / `info`.
    pub severity: &'static str,
    /// `global`, `source:<slug>`, or `lane:<name>`.
    pub scope: String,
    /// Human-readable summary.
    pub message: String,
    /// Raw values backing the verdict.
    pub evidence: serde_json::Value,
}

/// One `proxy_fetch_events` row grouped by source/lane/task_type/kind.
#[derive(Debug, Clone, Default)]
pub struct UsageRow {
    /// Source slug (empty when unattributed).
    pub source: String,
    /// Lane (empty when unattributed).
    pub lane: String,
    /// Task type (empty when unattributed).
    pub task_type: String,
    /// `extract` / `reuse` / `fail`.
    pub kind: String,
    /// Summed count.
    pub count: u64,
}

/// One `(dedupe_key, status)` queue group.
#[derive(Debug, Clone)]
pub struct LaneStatusRow {
    /// Full dedupe key; the lane is its first segment.
    pub dedupe_key: Option<String>,
    /// `pending` or `leased`.
    pub status: String,
    /// Task count.
    pub count: u64,
}

impl SeaRuntime {
    /// Returns broker usage grouped by source, lane, task type, and kind.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn proxy_usage_since(&self, cutoff: &str) -> Result<Vec<UsageRow>, SeaDbError> {
        let db = self.connection();
        let backend = db.get_database_backend();
        let p = placeholders(backend, 1);
        let rows = db
            .query_all_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT COALESCE(source, '') AS source, COALESCE(lane, '') AS lane, \
                            COALESCE(task_type, '') AS task_type, kind, \
                            CAST(SUM(count) AS BIGINT) AS total \
                     FROM proxy_fetch_events \
                     WHERE origin = 'broker' AND created_at >= {}\
                     GROUP BY COALESCE(source, ''), COALESCE(lane, ''), \
                              COALESCE(task_type, ''), kind",
                    p[0]
                ),
                vec![cutoff.to_owned().into()],
            ))
            .await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            out.push(UsageRow {
                source: row.try_get("", "source")?,
                lane: row.try_get("", "lane")?,
                task_type: row.try_get("", "task_type")?,
                kind: row.try_get("", "kind")?,
                count: u64::try_from(row.try_get::<i64>("", "total")?.max(0)).unwrap_or(0),
            });
        }
        Ok(out)
    }

    /// Returns pending/leased task counts grouped by full dedupe key and status.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn tasks_by_lane_status(&self) -> Result<Vec<LaneStatusRow>, SeaDbError> {
        let db = self.connection();
        let backend = db.get_database_backend();
        let rows = db
            .query_all_raw(Statement::from_string(
                backend,
                "SELECT dedupe_key, status, CAST(COUNT(*) AS BIGINT) AS total \
                 FROM tasks WHERE status IN ('pending', 'leased') \
                 GROUP BY dedupe_key, status"
                    .to_owned(),
            ))
            .await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            out.push(LaneStatusRow {
                dedupe_key: row.try_get("", "dedupe_key")?,
                status: row.try_get("", "status")?,
                count: u64::try_from(row.try_get::<i64>("", "total")?.max(0)).unwrap_or(0),
            });
        }
        Ok(out)
    }

    /// Returns `(deferred_tasks, all_tasks)` created since `cutoff`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn deferred_task_ratio(&self, cutoff: &str) -> Result<(u64, u64), SeaDbError> {
        let db = self.connection();
        let backend = db.get_database_backend();
        let p = placeholders(backend, 1);
        let row = db
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT CAST(SUM(CASE WHEN dedupe_key LIKE 'deferred:%' THEN 1 ELSE 0 END) \
                                  AS BIGINT) AS deferred, \
                            CAST(COUNT(*) AS BIGINT) AS total \
                     FROM tasks WHERE created_at >= {}",
                    p[0]
                ),
                vec![cutoff.to_owned().into()],
            ))
            .await?;
        let Some(row) = row else {
            return Ok((0, 0));
        };
        let deferred = u64::try_from(row.try_get::<i64>("", "deferred")?.max(0)).unwrap_or(0);
        let total = u64::try_from(row.try_get::<i64>("", "total")?.max(0)).unwrap_or(0);
        Ok((deferred, total))
    }

    /// Returns `(short_ttl, total)` broker grants since `cutoff`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn short_lease_grants_since(
        &self,
        cutoff: &str,
        short_ttl_secs: i64,
    ) -> Result<(u64, u64), SeaDbError> {
        let db = self.connection();
        let backend = db.get_database_backend();
        let p = placeholders(backend, 2);
        let row = db
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT CAST(SUM(CASE WHEN ttl_secs < {} THEN 1 ELSE 0 END) AS BIGINT) AS short, \
                            CAST(COUNT(*) AS BIGINT) AS total \
                     FROM proxy_fetch_events \
                     WHERE origin = 'broker' AND kind IN ('extract', 'reuse') \
                       AND created_at >= {} AND ttl_secs IS NOT NULL",
                    p[0], p[1]
                ),
                vec![short_ttl_secs.into(), cutoff.to_owned().into()],
            ))
            .await?;
        let Some(row) = row else {
            return Ok((0, 0));
        };
        let short = u64::try_from(row.try_get::<i64>("", "short")?.max(0)).unwrap_or(0);
        let total = u64::try_from(row.try_get::<i64>("", "total")?.max(0)).unwrap_or(0);
        Ok((short, total))
    }

    /// Returns `(task_type, items_count)` for crawl events since `cutoff`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn recent_crawl_events(
        &self,
        cutoff: &str,
    ) -> Result<Vec<(String, i64)>, SeaDbError> {
        let db = self.connection();
        let backend = db.get_database_backend();
        let p = placeholders(backend, 1);
        let rows = db
            .query_all_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT task_type, items_count FROM crawl_events WHERE created_at >= {}",
                    p[0]
                ),
                vec![cutoff.to_owned().into()],
            ))
            .await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            out.push((
                row.try_get("", "task_type")?,
                row.try_get("", "items_count")?,
            ));
        }
        Ok(out)
    }
}

/// Builds the full diagnostics snapshot.
///
/// `budget` is supplied by the caller because the live reserved/paced state only
/// exists in the master process; the CLI reconstructs it from the event table.
///
/// # Errors
///
/// Returns [`SeaDbError`] on query failure.
pub async fn crawl_diagnostics(
    catalog: &SeaCatalog,
    runtime: &SeaRuntime,
    window_minutes: u32,
    mut budget: BudgetReport,
    now: DateTime<Utc>,
) -> Result<CrawlDiagnostics, SeaDbError> {
    let window_minutes = window_minutes.clamp(5, 24 * 60);
    let cutoff = (now - Duration::minutes(i64::from(window_minutes)))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let hour_cutoff = (now - Duration::hours(1))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();

    let usage_rows = runtime.proxy_usage_since(&cutoff).await?;
    let usage = fold_usage(usage_rows);
    budget.last_hour_extractions = runtime.proxy_extractions_since(&hour_cutoff).await?;
    budget.projected_exhaustion_at = projected_exhaustion(&budget, now);

    let lanes = runtime.tasks_by_lane_status().await?;
    let queues = fold_queues(lanes);

    let (deferred, total_tasks) = runtime.deferred_task_ratio(&cutoff).await?;
    let (short_ttl, grants) = runtime
        .short_lease_grants_since(&cutoff, SHORT_LEASE_SECS)
        .await?;
    let crawl_events = runtime.recent_crawl_events(&cutoff).await?;

    let sources = build_sources(catalog, runtime).await?;
    let valid_details = catalog.valid_detail_counts_since(&cutoff).await?;
    let adaptive = build_adaptive(catalog, runtime, &cutoff, &valid_details).await?;
    let leases = build_leases(runtime).await?;
    let flags = build_flags(
        &budget,
        &usage,
        &sources,
        deferred,
        total_tasks,
        short_ttl,
        grants,
        &adaptive,
        &crawl_events,
    );

    Ok(CrawlDiagnostics {
        generated_at: now.format("%Y-%m-%d %H:%M:%S").to_string(),
        window: window_label(window_minutes),
        window_minutes,
        budget,
        queues,
        usage,
        sources,
        adaptive,
        leases,
        flags,
    })
}

async fn build_adaptive(
    catalog: &SeaCatalog,
    runtime: &SeaRuntime,
    cutoff: &str,
    valid_details: &BTreeMap<String, u64>,
) -> Result<Vec<AdaptiveReport>, SeaDbError> {
    let rows = catalog.list_adaptive_sources().await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let stats = runtime.adaptive_window_stats(&row.source, cutoff).await?;
        let mut arms = runtime.adaptive_arm_stats(&row.source, cutoff).await?;
        let extractions = runtime
            .adaptive_arm_extractions(&row.source, cutoff)
            .await?;
        for arm in &mut arms {
            arm.extractions = extractions.get(arm.arm).copied().unwrap_or(0);
        }
        let valid_details = valid_details.get(&row.source).copied().unwrap_or(0);
        out.push(AdaptiveReport {
            source: row.source,
            mode: row.mode,
            base_interval_ms: row.rate_ms,
            target_block_rate: row.target_block_rate,
            ceiling_interval_ms: row.ceiling_interval_ms,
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
                .into_iter()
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
        });
    }
    Ok(out)
}

fn fold_usage(rows: Vec<UsageRow>) -> UsageReport {
    let mut report = UsageReport::default();
    let mut by_source: BTreeMap<String, UsageBucket> = BTreeMap::new();
    let mut by_lane: BTreeMap<String, UsageBucket> = BTreeMap::new();
    let mut by_task_type: BTreeMap<String, UsageBucket> = BTreeMap::new();
    for row in rows {
        let key = |value: &str| {
            if value.is_empty() {
                "unknown".to_owned()
            } else {
                value.to_owned()
            }
        };
        match row.kind.as_str() {
            "extract" => report.extractions = report.extractions.saturating_add(row.count),
            "reuse" => report.reuses = report.reuses.saturating_add(row.count),
            "fail" => report.failures = report.failures.saturating_add(row.count),
            _ => {}
        }
        add_bucket(&mut by_source, key(&row.source), &row.kind, row.count);
        add_bucket(&mut by_lane, key(&row.lane), &row.kind, row.count);
        add_bucket(&mut by_task_type, key(&row.task_type), &row.kind, row.count);
    }
    report.by_source = by_source.into_values().collect();
    report.by_lane = by_lane.into_values().collect();
    report.by_task_type = by_task_type.into_values().collect();
    report
}

fn add_bucket(buckets: &mut BTreeMap<String, UsageBucket>, key: String, kind: &str, count: u64) {
    let bucket = buckets.entry(key.clone()).or_insert_with(|| UsageBucket {
        key,
        extractions: 0,
        reuses: 0,
        failures: 0,
    });
    match kind {
        "extract" => bucket.extractions = bucket.extractions.saturating_add(count),
        "reuse" => bucket.reuses = bucket.reuses.saturating_add(count),
        "fail" => bucket.failures = bucket.failures.saturating_add(count),
        _ => {}
    }
}

fn fold_queues(rows: Vec<LaneStatusRow>) -> QueueReport {
    let mut by_lane: BTreeMap<String, LaneQueue> = BTreeMap::new();
    for row in rows {
        let lane = row
            .dedupe_key
            .as_deref()
            .and_then(|key| key.split(':').next())
            .filter(|lane| !lane.is_empty())
            .unwrap_or("(none)")
            .to_owned();
        let entry = by_lane.entry(lane.clone()).or_insert_with(|| LaneQueue {
            lane,
            pending: 0,
            leased: 0,
        });
        match row.status.as_str() {
            "pending" => entry.pending = entry.pending.saturating_add(row.count),
            "leased" => entry.leased = entry.leased.saturating_add(row.count),
            _ => {}
        }
    }
    let mut report = QueueReport::default();
    for lane in by_lane.values() {
        report.pending_total = report.pending_total.saturating_add(lane.pending);
        report.leased_total = report.leased_total.saturating_add(lane.leased);
        if lane.lane == "deferred" {
            report.deferred_pending = lane.pending;
        }
    }
    report.by_lane = by_lane.into_values().collect();
    report
}

async fn build_sources(
    catalog: &SeaCatalog,
    runtime: &SeaRuntime,
) -> Result<Vec<SourceReport>, SeaDbError> {
    let configured = catalog.list_crawl_sources().await?;
    let health = runtime.list_source_health().await?;
    let cooldowns = runtime.list_block_cooldowns().await?;
    let health_by: BTreeMap<&str, &crate::runtime_models::SourceHealthRow> = health
        .iter()
        .map(|row| (row.source.as_str(), row))
        .collect();
    let cooldown_by: BTreeMap<&str, &crate::runtime_models::BlockCooldownRow> = cooldowns
        .iter()
        .map(|row| (row.source.as_str(), row))
        .collect();
    Ok(configured
        .into_iter()
        .map(|row| {
            let state = health_by.get(row.source.as_str());
            let cooldown = cooldown_by.get(row.source.as_str());
            SourceReport {
                source: row.source,
                enabled: row.enabled,
                require_proxy: row.require_proxy,
                rate_ms: row.rate_ms,
                health: state.map_or("unknown", |row| row.state.as_str()).to_owned(),
                consecutive_failures: state.map_or(0, |row| row.consecutive_failures),
                cooldown_until: cooldown.map(|row| row.cooldown_until.clone()),
            }
        })
        .collect())
}

async fn build_leases(runtime: &SeaRuntime) -> Result<LeaseReport, SeaDbError> {
    let leases = runtime.list_proxy_leases().await?;
    let mut report = LeaseReport::default();
    for row in leases {
        if row.remaining_secs < SHORT_LEASE_SECS {
            report.short_ttl = report.short_ttl.saturating_add(1);
        }
        let egress = row
            .proxy_key
            .split_once(':')
            .map_or_else(|| row.proxy_key.clone(), |(_, egress)| egress.to_owned());
        report.rows.push(LeaseRowReport {
            source: row.source,
            egress,
            worker_id: row.worker_id,
            ttl_secs: u64::from(row.ttl_secs),
            remaining_secs: row.remaining_secs,
        });
    }
    report
        .rows
        .sort_by(|a, b| a.source.cmp(&b.source).then(a.egress.cmp(&b.egress)));
    report.active = u64::try_from(report.rows.len()).unwrap_or(u64::MAX);
    Ok(report)
}

fn projected_exhaustion(budget: &BudgetReport, now: DateTime<Utc>) -> Option<String> {
    if budget.exhausted || budget.last_hour_extractions == 0 || budget.remaining_today == 0 {
        return None;
    }
    let per_minute = budget.last_hour_extractions as f64 / 60.0;
    if per_minute <= 0.0 {
        return None;
    }
    let minutes = budget.remaining_today as f64 / per_minute;
    if !minutes.is_finite() || minutes > 24.0 * 60.0 {
        return None;
    }
    let at = now + Duration::minutes(minutes.round() as i64);
    Some(at.format("%Y-%m-%d %H:%M:%S").to_string())
}

fn window_label(minutes: u32) -> String {
    match minutes {
        60 => "1h".to_owned(),
        360 => "6h".to_owned(),
        1440 => "24h".to_owned(),
        other => format!("{other}m"),
    }
}

#[expect(clippy::too_many_arguments)]
fn build_flags(
    budget: &BudgetReport,
    usage: &UsageReport,
    sources: &[SourceReport],
    deferred: u64,
    total_tasks: u64,
    short_ttl: u64,
    grants: u64,
    adaptive: &[AdaptiveReport],
    crawl_events: &[(String, i64)],
) -> Vec<DiagFlag> {
    let mut flags = Vec::new();
    if budget.limit > 0 && budget.used >= budget.limit {
        flags.push(DiagFlag {
            code: "budget_exhausted",
            severity: "error",
            scope: "global".to_owned(),
            message: format!(
                "daily proxy budget exhausted ({}/{}); proxy-required work is parked",
                budget.used, budget.limit
            ),
            evidence: json!({"used": budget.used, "limit": budget.limit}),
        });
    } else if budget.limit > 0 && budget.used.saturating_add(budget.reserved) >= budget.allowed_now
    {
        flags.push(DiagFlag {
            code: "budget_paced_out",
            severity: "warn",
            scope: "global".to_owned(),
            message: format!(
                "budget pacing is waiting for the next token ({} used, {} allowed now, refill {}/h)",
                budget.used, budget.allowed_now, budget.refill_per_hour
            ),
            evidence: json!({
                "used": budget.used,
                "reserved": budget.reserved,
                "allowed_now": budget.allowed_now,
                "refill_per_hour": budget.refill_per_hour,
            }),
        });
    }
    if let Some(at) = &budget.projected_exhaustion_at {
        flags.push(DiagFlag {
            code: "budget_projected_exhaustion",
            severity: "warn",
            scope: "global".to_owned(),
            message: format!(
                "at the last-hour rate the remaining {} IPs run out at {at}",
                budget.remaining_today
            ),
            evidence: json!({
                "remaining_today": budget.remaining_today,
                "last_hour_extractions": budget.last_hour_extractions,
                "projected_exhaustion_at": at,
            }),
        });
    }
    if total_tasks >= MIN_SAMPLES && deferred * 5 > total_tasks {
        flags.push(DiagFlag {
            code: "deferred_rate_high",
            severity: "warn",
            scope: "lane:deferred".to_owned(),
            message: format!(
                "{deferred}/{total_tasks} new tasks in the window are deferred retries"
            ),
            evidence: json!({"deferred": deferred, "total": total_tasks}),
        });
    }
    if grants >= MIN_SAMPLES && short_ttl * 20 > grants {
        flags.push(DiagFlag {
            code: "lease_ttl_short",
            severity: "warn",
            scope: "global".to_owned(),
            message: format!(
                "{short_ttl}/{grants} broker grants in the window had under {SHORT_LEASE_SECS}s of TTL"
            ),
            evidence: json!({"short_ttl": short_ttl, "grants": grants}),
        });
    }
    let (starved, detail_events) = crawl_events
        .iter()
        .filter(|(task_type, _)| matches!(task_type.as_str(), "detail_batch" | "check_active"))
        .fold((0_u64, 0_u64), |(starved, total), (_, items)| {
            (
                if *items <= 1 { starved + 1 } else { starved },
                total.saturating_add(1),
            )
        });
    if detail_events >= MIN_SAMPLES && starved * 4 > detail_events {
        flags.push(DiagFlag {
            code: "batch_starved",
            severity: "warn",
            scope: "global".to_owned(),
            message: format!(
                "{starved}/{detail_events} detail/check events in the window returned at most one item"
            ),
            evidence: json!({"starved": starved, "events": detail_events}),
        });
    }
    let attempts = usage.extractions.saturating_add(usage.failures);
    if attempts >= MIN_SAMPLES && usage.failures * 5 > attempts {
        flags.push(DiagFlag {
            code: "extraction_fail_rate",
            severity: "warn",
            scope: "global".to_owned(),
            message: format!(
                "{}/{} broker extraction attempts failed in the window",
                usage.failures, attempts
            ),
            evidence: json!({"failures": usage.failures, "attempts": attempts}),
        });
    }
    for source in sources {
        if let Some(until) = &source.cooldown_until {
            flags.push(DiagFlag {
                code: "source_cooldown",
                severity: "info",
                scope: format!("source:{}", source.source),
                message: format!("{} is cooling down until {until}", source.source),
                evidence: json!({
                    "source": source.source,
                    "cooldown_until": until,
                    "health": source.health,
                }),
            });
        }
    }
    for source in adaptive {
        if source.mode != "off"
            && source.attempts >= ADAPTIVE_MIN_ATTEMPTS
            && source.block_rate > source.target_block_rate * 2.0
        {
            flags.push(DiagFlag {
                code: "adaptive_block_rate_high",
                severity: "warn",
                scope: format!("source:{}", source.source),
                message: format!(
                    "{} blocks {:.2}% of attempts, over 2x the {:.2}% target",
                    source.source,
                    source.block_rate * 100.0,
                    source.target_block_rate * 100.0
                ),
                evidence: json!({
                    "mode": source.mode,
                    "block_rate": source.block_rate,
                    "target_block_rate": source.target_block_rate,
                    "blocked": source.blocked,
                    "blocked_egress": source.blocked_egress,
                    "attempts": source.attempts,
                    "ceiling_interval_ms": source.ceiling_interval_ms,
                }),
            });
        }
        let adaptive_arm = source.arms.iter().find(|arm| arm.arm == "adaptive");
        let fixed_arm = source.arms.iter().find(|arm| arm.arm == "fixed");
        if let (Some(adaptive_arm), Some(fixed_arm)) = (adaptive_arm, fixed_arm)
            && adaptive_arm.attempts >= ADAPTIVE_MIN_ATTEMPTS
            && fixed_arm.attempts >= ADAPTIVE_MIN_ATTEMPTS
            && adaptive_arm.pages_per_lease * 5.0 < fixed_arm.pages_per_lease * 4.0
        {
            flags.push(DiagFlag {
                code: "adaptive_ab_regression",
                severity: "warn",
                scope: format!("source:{}", source.source),
                message: format!(
                    "{} adaptive arm yields {:.2} pages/lease vs fixed {:.2} (>20% worse)",
                    source.source, adaptive_arm.pages_per_lease, fixed_arm.pages_per_lease
                ),
                evidence: json!({
                    "adaptive_pages_per_lease": adaptive_arm.pages_per_lease,
                    "fixed_pages_per_lease": fixed_arm.pages_per_lease,
                    "adaptive_attempts": adaptive_arm.attempts,
                    "fixed_attempts": fixed_arm.attempts,
                    "ceiling_interval_ms": source.ceiling_interval_ms,
                }),
            });
        }
    }
    flags
}
