//! Cluster health patrol: builds a report from queue, host, and cooldown state.
//!
//! Reports are informational: they never scale, drain, or notify (the Rust master
//! has no webhook subsystem). The newest reports are kept in memory for the UI.

use glass_core::db::utc_now_str;
use glass_core::runtime_models::SourceHealthState;
use serde::Serialize;
use serde_json::{Value, json};

use crate::state::MasterState;

/// Maximum reports kept for `/api/patrol/status`.
pub const HISTORY_LIMIT: usize = 20;
/// Patrol cadence advertised to the UI and used by scheduler maintenance.
pub const INTERVAL_SECS: u64 = 300;
/// Pending tasks above this threshold raise a backlog warning.
const MAX_PENDING_TASKS: u64 = 200;
/// Failed tasks above this threshold raise a dead-letter warning.
const MAX_DEAD_TASKS: u64 = 20;
/// Host battery percentage below this value raises a warning.
const MIN_BATTERY_PCT: u8 = 20;
/// Host memory usage fraction above this value raises a warning.
const MAX_MEMORY_FRACTION: f64 = 0.9;

/// One finding in a patrol report.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PatrolIssue {
    /// Stable issue code.
    pub code: String,
    /// `warning` or `critical`.
    pub severity: String,
    /// Host id, source slug, or `cluster`.
    pub target: String,
    /// Human-readable diagnostic.
    pub message: String,
}

/// One recommended operator action.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PatrolAction {
    /// Action verb (`scale`, `review`).
    pub action: String,
    /// Target host or `cluster`.
    pub target: String,
    /// Short rationale.
    pub detail: String,
}

/// Aggregated counters shown in the report header.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct PatrolSummary {
    /// Workers known to the runtime DB.
    pub workers_total: u64,
    /// Workers currently online.
    pub workers_online: u64,
    /// Hosts known to the runtime DB.
    pub hosts_total: u64,
    /// Hosts currently online.
    pub hosts_online: u64,
    /// Schedulable pending tasks.
    pub pending: u64,
    /// Leased tasks.
    pub leased: u64,
    /// Permanently failed tasks.
    pub dead: u64,
    /// Cloud burst instances (always 0 in the Rust master).
    pub burst_active: u64,
}

/// Result of one patrol run.
#[derive(Debug, Clone, Serialize)]
pub struct PatrolReport {
    /// `healthy`, `warning`, or `critical`.
    pub status: String,
    /// UTC timestamp of the check.
    pub checked_at: String,
    /// Aggregated counters.
    pub summary: PatrolSummary,
    /// Findings.
    pub issues: Vec<PatrolIssue>,
    /// Recommendations.
    pub actions: Vec<PatrolAction>,
    /// Whether an alert webhook was called (always `false`).
    pub notified: bool,
}

/// Runs one patrol pass against the current runtime/catalog state.
#[must_use]
pub async fn run(state: &MasterState) -> PatrolReport {
    let now = utc_now_str();
    let queue = state.runtime.queue_summary().await.unwrap_or_default();
    let hosts = state.runtime.list_hosts().await.unwrap_or_default();
    let workers = state.runtime.list_workers().await.unwrap_or_default();

    let summary = PatrolSummary {
        workers_total: u64::try_from(workers.len()).unwrap_or(0),
        workers_online: u64::try_from(
            workers
                .iter()
                .filter(|worker| worker.status == "online")
                .count(),
        )
        .unwrap_or(0),
        hosts_total: u64::try_from(hosts.len()).unwrap_or(0),
        hosts_online: u64::try_from(hosts.iter().filter(|host| host.status == "online").count())
            .unwrap_or(0),
        pending: queue.pending,
        leased: queue.leased,
        dead: queue.failed,
        burst_active: 0,
    };

    let mut issues = Vec::new();
    if summary.workers_online == 0 && summary.pending > 0 {
        issues.push(PatrolIssue {
            code: "no-online-workers".to_owned(),
            severity: "critical".to_owned(),
            target: "cluster".to_owned(),
            message: format!(
                "{} pending task(s) but no worker is online",
                summary.pending
            ),
        });
    }
    if summary.pending > MAX_PENDING_TASKS {
        issues.push(PatrolIssue {
            code: "queue-backlog".to_owned(),
            severity: "warning".to_owned(),
            target: "cluster".to_owned(),
            message: format!(
                "{} pending tasks exceed the {} threshold",
                summary.pending, MAX_PENDING_TASKS
            ),
        });
    }
    if summary.dead > MAX_DEAD_TASKS {
        issues.push(PatrolIssue {
            code: "dead-letters".to_owned(),
            severity: "warning".to_owned(),
            target: "cluster".to_owned(),
            message: format!(
                "{} failed tasks exceed the {} threshold",
                summary.dead, MAX_DEAD_TASKS
            ),
        });
    }
    for host in &hosts {
        if host.status != "online" {
            issues.push(PatrolIssue {
                code: "host-offline".to_owned(),
                severity: "warning".to_owned(),
                target: host.host_id.clone(),
                message: format!("host {} is {}", host.name, host.status),
            });
            continue;
        }
        if let Some(battery) = host.battery_level
            && battery < MIN_BATTERY_PCT
        {
            issues.push(PatrolIssue {
                code: "host-battery".to_owned(),
                severity: "warning".to_owned(),
                target: host.host_id.clone(),
                message: format!("battery at {battery}% (< {MIN_BATTERY_PCT}%)"),
            });
        }
        if let (Some(used), Some(total)) = (host.mem_used_mb, host.mem_total_mb)
            && total > 0.0
            && used / total > MAX_MEMORY_FRACTION
        {
            issues.push(PatrolIssue {
                code: "host-memory".to_owned(),
                severity: "warning".to_owned(),
                target: host.host_id.clone(),
                message: format!("memory usage {:.0}%", used / total * 100.0),
            });
        }
    }
    for source in glass_proto::Source::ALL {
        if state
            .runtime
            .is_source_in_cooldown(source.as_str(), &now)
            .await
            .unwrap_or(false)
        {
            issues.push(PatrolIssue {
                code: "source-cooling".to_owned(),
                severity: "warning".to_owned(),
                target: source.as_str().to_owned(),
                message: format!("{} is in block cooldown", source.as_str()),
            });
        }
    }
    for row in state
        .runtime
        .list_source_health()
        .await
        .unwrap_or_default()
        .iter()
        .filter(|row| row.state == SourceHealthState::Broken)
    {
        issues.push(PatrolIssue {
            code: "source-uncrawlable".to_owned(),
            severity: "critical".to_owned(),
            target: row.source.clone(),
            message: format!(
                "{} is not crawlable ({}); all tasks paused since {}",
                row.source,
                if row.reason.is_empty() {
                    "unknown"
                } else {
                    &row.reason
                },
                row.state_since
            ),
        });
    }

    let mut actions = Vec::new();
    if summary.pending > MAX_PENDING_TASKS && summary.workers_online > 0 {
        actions.push(PatrolAction {
            action: "scale".to_owned(),
            target: "cluster".to_owned(),
            detail: "consider spawning another logical worker from the overview".to_owned(),
        });
    }
    let status = if issues.iter().any(|issue| issue.severity == "critical") {
        "critical"
    } else if issues.is_empty() {
        "healthy"
    } else {
        "warning"
    };
    PatrolReport {
        status: status.to_owned(),
        checked_at: now,
        summary,
        issues,
        actions,
        notified: false,
    }
}

/// Stores the report (newest first) and returns its history entry.
pub fn record(state: &MasterState, report: &PatrolReport) -> Value {
    let id = state
        .patrol_seq
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let entry = json!({
        "id": id,
        "status": report.status,
        "issues_count": report.issues.len(),
        "actions_count": report.actions.len(),
        "notified": 0,
        "created_at": report.checked_at,
        "report": report,
    });
    let mut guard = state
        .patrol_history
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    guard.push_front(entry.clone());
    while guard.len() > HISTORY_LIMIT {
        guard.pop_back();
    }
    entry
}

/// Returns the last and recent reports for `/api/patrol/status`.
#[must_use]
pub fn history(state: &MasterState) -> (Option<Value>, Vec<Value>) {
    let guard = state
        .patrol_history
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let items: Vec<Value> = guard.iter().cloned().collect();
    let last = items.first().cloned();
    (last, items)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::MasterState;
    use glass_core::config::GlassConfig;
    use glass_core::db_sea::{SeaCatalog, SeaRuntime};
    use glass_core::runtime_models::NewTask;
    use glass_proto::Source;
    use std::sync::Arc;

    async fn test_state() -> Arc<MasterState> {
        let mut cfg = GlassConfig::default();
        cfg.master.cluster_token = "t".to_owned();
        cfg.master.credential_key = "k".to_owned();
        let catalog = SeaCatalog::open("sqlite::memory:").await.unwrap();
        catalog.migrate().await.unwrap();
        let runtime = SeaRuntime::open("sqlite::memory:").await.unwrap();
        runtime.migrate().await.unwrap();
        Arc::new(MasterState::new(cfg, Arc::new(catalog), Arc::new(runtime)).await)
    }

    #[tokio::test]
    async fn healthy_without_findings() {
        let state = test_state().await;
        let report = run(&state).await;
        assert_eq!(report.status, "healthy");
        assert!(report.issues.is_empty());
        assert!(!report.notified);
    }

    #[tokio::test]
    async fn flags_backlog_and_offline_hosts_and_keeps_history() {
        let state = test_state().await;
        state
            .runtime
            .upsert_host(&glass_proto::HostRegistration {
                host_id: glass_proto::HostId::try_new("h1").unwrap(),
                name: "H1".to_owned(),
                platform: "linux".to_owned(),
                version: "0.1.0".to_owned(),
                min_workers: 1,
                max_workers: 1,
                machine_id: "m1".to_owned(),
            })
            .await
            .unwrap();
        state
            .runtime
            .set_host_status("h1", glass_proto::NodeStatus::Offline)
            .await
            .unwrap();
        state
            .runtime
            .record_block_cooldown(Source::DemoMarket.as_str(), 60, "2026-11-27 00:00:00")
            .await
            .unwrap();
        for idx in 0..(MAX_PENDING_TASKS + 1) {
            state
                .runtime
                .enqueue_task(&NewTask {
                    task_type: glass_proto::TaskType::List,
                    dedupe_key: Some(format!("p{idx}")),
                    source: "demo-market".to_owned(),
                    target_key: "demo:6".to_owned(),
                    payload_json: "{}".to_owned(),
                    priority: 1,
                    credential_id: None,
                    max_attempts: 1,
                    not_before: None,
                    require_proxy: false,
                })
                .await
                .unwrap();
        }
        let report = run(&state).await;
        assert_eq!(report.status, "critical");
        assert!(
            report
                .issues
                .iter()
                .any(|issue| issue.code == "no-online-workers")
        );
        assert!(
            report
                .issues
                .iter()
                .any(|issue| issue.code == "queue-backlog")
        );
        assert!(
            report
                .issues
                .iter()
                .any(|issue| issue.code == "host-offline")
        );

        assert_eq!(history(&state).1.len(), 0);
        record(&state, &report);
        let (last, items) = history(&state);
        assert_eq!(items.len(), 1);
        assert_eq!(last.unwrap()["status"], json!("critical"));
    }
}
