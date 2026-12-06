//! cluster HTTP routes and handlers.

use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::stream::{self, Stream};
use glass_core::db::utc_now_str;
use glass_core::runtime_models::{HostRow, WorkerRow};
use glass_proto::{HostId, MasterMessage, NodeStatus, ScaleAction, WorkerId};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tracing::debug;

use crate::auth::{AdminUser, ApiError, authorize_machine, consume_reauth, spawn_db};
use crate::backfill;
use crate::state::{MasterEvent, MasterState};

use super::*;

/// Re-runs the scheduler pass and flushes telemetry now (legacy `/api/runtime/refresh`).
///
/// The Rust master pushes no runtime profile to hosts, so `sent` is always 0; the
/// action is a real immediate scheduling tick instead of waiting for the 15s loop.
pub(super) async fn runtime_refresh_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_cluster_or_admin(&state, &headers).await?;
    let st = Arc::clone(&state);
    crate::scheduler::run_scheduler_pass(&st).await;
    let flushed = crate::state::flush_telemetry_now(&state).await;
    let pending = state
        .runtime_db(async |runtime| runtime.queue_summary().await)
        .await?
        .pending;
    Ok(Json(json!({
        "ok": true,
        "sent": 0,
        "pending": pending,
        "flushed": flushed,
    })))
}

#[derive(Debug, Deserialize, Default)]
pub(super) struct NodeTypeBody {
    #[serde(default)]
    node_type: String,
}

/// Switches a worker between crawling (`worker`) and reserved (`storage`).
///
/// A `storage` worker keeps heartbeating and can run admin commands, but the scheduler
/// never leases crawl tasks to it, leaving the machine free for operator-managed
/// storage/backup agents. The master itself does not replicate storage.
pub(super) async fn set_node_type_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
    AxumPath(worker_id): AxumPath<String>,
    Json(body): Json<NodeTypeBody>,
) -> Result<Json<Value>, ApiError> {
    require_cluster_or_admin(&state, &headers).await?;
    let node_type = body.node_type.trim().to_ascii_lowercase();
    if !matches!(node_type.as_str(), "worker" | "storage") {
        return Err(ApiError::bad_request("node_type must be worker or storage"));
    }
    let wid = worker_id.clone();
    let stored_type = node_type.clone();
    let updated = state
        .runtime_db(async move |runtime| runtime.set_worker_node_type(&wid, &stored_type).await)
        .await?;
    if !updated {
        return Err(ApiError::not_found("worker not found"));
    }
    state.response_cache.invalidate_prefix("overview");
    Ok(Json(json!({
        "ok": true,
        "worker_id": worker_id,
        "node_type": node_type,
    })))
}

#[derive(Serialize)]
pub(super) struct HostView {
    host_id: String,
    name: String,
    platform: String,
    version: String,
    min_workers: u32,
    max_workers: u32,
    active_workers: u32,
    cpu: Option<f64>,
    mem_used_mb: Option<f64>,
    mem_total_mb: Option<f64>,
    mem_avail_mb: Option<f64>,
    disk_percent: Option<f64>,
    battery_level: Option<u8>,
    battery_charging: Option<bool>,
    status: String,
    last_heartbeat: String,
    machine_id: String,
}

impl From<HostRow> for HostView {
    fn from(h: HostRow) -> Self {
        Self {
            host_id: h.host_id,
            name: h.name,
            platform: h.platform,
            version: h.version,
            min_workers: h.min_workers,
            max_workers: h.max_workers,
            active_workers: h.active_workers,
            cpu: h.cpu_percent,
            mem_used_mb: h.mem_used_mb,
            mem_total_mb: h.mem_total_mb,
            mem_avail_mb: h.mem_avail_mb,
            disk_percent: h.disk_percent,
            battery_level: h.battery_level,
            battery_charging: h.battery_charging,
            status: h.status,
            last_heartbeat: h.last_heartbeat,
            machine_id: h.machine_id,
        }
    }
}

#[derive(Serialize)]
pub(super) struct WorkerCapabilitiesView {
    sources: Value,
    has_native: bool,
    role_switch: bool,
}

#[derive(Serialize)]
pub(super) struct WorkerView {
    worker_id: String,
    host_id: String,
    name: String,
    platform: String,
    version: String,
    supported_sources_json: String,
    capabilities: String,
    node_type: String,
    ephemeral: bool,
    capacity: u32,
    max_capacity: u32,
    active_tasks: u32,
    cpu: Option<f64>,
    mem_used_mb: Option<f64>,
    mem_total_mb: Option<f64>,
    mem_avail_mb: Option<f64>,
    proc_cpu: Option<f64>,
    proc_mem_mb: Option<f64>,
    browser_awake: bool,
    status: String,
    last_heartbeat: String,
}

impl From<WorkerRow> for WorkerView {
    fn from(w: WorkerRow) -> Self {
        let sources: Value = serde_json::from_str(&w.supported_sources_json).unwrap_or_default();
        let capabilities = serde_json::to_string(&WorkerCapabilitiesView {
            sources,
            has_native: false,
            role_switch: true,
        })
        .unwrap_or_default();
        Self {
            worker_id: w.worker_id,
            host_id: w.host_id,
            name: w.name,
            platform: w.platform,
            version: w.version,
            supported_sources_json: w.supported_sources_json,
            capabilities,
            node_type: w.node_type,
            ephemeral: w.ephemeral,
            capacity: w.capacity,
            max_capacity: w.max_capacity,
            active_tasks: w.active_tasks,
            cpu: w.cpu_percent,
            mem_used_mb: w.mem_used_mb,
            mem_total_mb: w.mem_total_mb,
            mem_avail_mb: w.mem_avail_mb,
            proc_cpu: w.proc_cpu,
            proc_mem_mb: w.proc_mem_mb,
            browser_awake: w.browser_awake,
            status: w.status,
            last_heartbeat: w.last_heartbeat,
        }
    }
}

pub(super) async fn overview_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_cluster_or_admin(&state, &headers).await?;
    let window_days = state.query_window_days.load(Ordering::Relaxed);
    let cache_key = format!("overview:{window_days}");
    if let Some(cached) = state.response_cache.get(&cache_key) {
        return Ok(Json(cached));
    }
    let stats = state
        .catalog_stats_cached(window_days)
        .await
        .map_err(ApiError::internal)?;
    let catalog = Arc::clone(&state.catalog);
    let runtime = Arc::clone(&state.runtime);

    let (queue, hosts, workers, recent_tasks, targets, crawl_sources, detail_progress) =
        spawn_db(async move || {
            let queue = runtime.queue_summary().await.map_err(|e| e.to_string())?;
            let hosts = runtime.list_hosts().await.map_err(|e| e.to_string())?;
            let workers = runtime.list_workers().await.map_err(|e| e.to_string())?;
            let recent_tasks = runtime
                .list_recent_tasks(50)
                .await
                .map_err(|e| e.to_string())?;
            let targets = catalog
                .list_crawl_targets()
                .await
                .map_err(|e| e.to_string())?;
            let jobs = catalog
                .list_backfill_jobs()
                .await
                .map_err(|e| e.to_string())?;
            let mut sources = build_crawl_sources_from_catalog(&catalog).await;
            let health = runtime
                .list_source_health()
                .await
                .map_err(|e| e.to_string())?;
            super::crawl::overlay_source_health(&mut sources, &health);
            let enabled_sources: HashMap<String, bool> = sources
                .iter()
                .filter_map(|source| {
                    Some((
                        source.get("source")?.as_str()?.to_owned(),
                        source.get("enabled")?.as_bool()?,
                    ))
                })
                .collect();
            let active_counts: HashMap<String, u64> = catalog
                .active_counts()
                .await
                .map_err(|e| e.to_string())?
                .into_iter()
                .map(|(source, game_id, active)| (format!("{source}:{game_id}"), active))
                .collect();
            let targets: Vec<Value> = targets
                .iter()
                .map(|target| {
                    let job = jobs.iter().find(|job| {
                        job.source == target.source
                            && job.game_id == target.game_id
                            && job.platform == target.platform
                    });
                    let active = active_counts
                        .get(&format!("{}:{}", target.source, target.game_id))
                        .copied()
                        .unwrap_or(0);
                    let mut item = backfill::target_json(
                        target,
                        job,
                        enabled_sources.get(&target.source).copied().unwrap_or(true),
                    );
                    item["active_count"] = json!(active);
                    item
                })
                .collect();
            let detail_progress = catalog
                .detail_progress(Some(window_days))
                .await
                .map_err(|e| e.to_string())?;
            Ok::<_, String>((
                queue,
                hosts,
                workers,
                recent_tasks,
                targets,
                sources,
                detail_progress,
            ))
        })
        .await?;

    let connected_hosts = state.hosts.read().await.len();
    let proxy_pause = state.proxy_pause_remaining();
    let worker_count = workers.len();
    let node_items: Vec<WorkerView> = workers.into_iter().map(WorkerView::from).collect();
    let batch = u64::try_from(crate::scheduler::DETAIL_BATCH_SIZE).unwrap_or(1);
    let detail_progress: Vec<Value> = detail_progress
        .into_iter()
        .map(|row| {
            json!({
                "source": row.source,
                "game_id": row.game_id,
                "active_total": row.active_total,
                "detail_done": row.detail_done,
                "detail_missing": row.detail_missing,
                "remaining_tasks": row.detail_missing.div_ceil(batch),
            })
        })
        .collect();

    let body = json!({
        "stats": {
            "total": stats.total,
            "active": stats.active,
            "sold": stats.sold,
            "by_source": stats.by_source,
            "by_game": stats.by_game,
        },
        "trend": stats.trend,
        "trend_by_source": stats.trend_by_source,
        "nodes": node_items,
        "tasks": {
            "summary": QueueSummaryView::from(&queue),
            "items": recent_tasks,
        },
        "crawl_targets": targets,
        "crawl_sources": crawl_sources,
        "detail_progress": detail_progress,
        "leader": {
            "host": state.config.master.bind_addr,
            "machine_id": state.machine_id,
            "instance_id": "rust-master",
            "leader": "rust-master",
            "is_leader": true,
            "mode": "rust-master",
        },
        "storage": {
            "mode": "dual-sqlite-wal",
            "leader": "local",
            "quorum_ok": true,
            "nodes": [
                {
                    "id": "local",
                    "suffrage": "voter",
                    "leader": true,
                    "reachable": true,
                    "mode": "dual-sqlite-wal",
                }
            ],
        },
        "queue": queue,
        "proxy": proxy_pool_json(&state).await?,
        "proxy_pause": {
            "active": proxy_pause.is_some(),
            "seconds_remaining": proxy_pause.map_or(0, |remaining| remaining.as_secs()),
        },
        "connected_hosts": connected_hosts,
        "host_count": hosts.len(),
        "worker_count": worker_count,
        "server_time": utc_now_str(),
    });
    state
        .response_cache
        .insert(cache_key, body.clone(), OVERVIEW_CACHE_TTL);
    Ok(Json(body))
}

pub(super) async fn hosts_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
) -> Result<Json<Vec<HostView>>, ApiError> {
    authorize_machine(&state, &headers, "hosts:read").await?;
    let hosts = state
        .runtime_db(async |runtime| runtime.list_hosts().await)
        .await?;
    Ok(Json(hosts.into_iter().map(HostView::from).collect()))
}

pub(super) async fn nodes_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
) -> Result<Json<Vec<WorkerView>>, ApiError> {
    authorize_machine(&state, &headers, "hosts:read").await?;
    let workers = state
        .runtime_db(async |runtime| runtime.list_workers().await)
        .await?;
    Ok(Json(workers.into_iter().map(WorkerView::from).collect()))
}

pub(super) async fn send_host_command(
    state: &MasterState,
    host_id: &HostId,
    message: MasterMessage,
) -> Result<(), ApiError> {
    let tx = state
        .hosts
        .read()
        .await
        .get(host_id)
        .map(|conn| conn.tx.clone());
    let Some(tx) = tx else {
        return Err(ApiError::not_found(format!(
            "host {} is not connected",
            host_id.as_str()
        )));
    };
    tx.send(message).await.map_err(|_| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "host connection is closing",
        )
    })
}

#[derive(Debug, Deserialize)]
pub(super) struct ScaleHostBody {
    action: String,
    worker_id: Option<String>,
}

pub(super) async fn scale_host_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
    AxumPath(host_id): AxumPath<String>,
    Json(body): Json<ScaleHostBody>,
) -> Result<Json<Value>, ApiError> {
    require_cluster_or_admin(&state, &headers).await?;
    let host = HostId::try_new(host_id.clone()).map_err(ApiError::bad_request)?;
    let action = match body.action.as_str() {
        "spawn" => ScaleAction::Spawn,
        "stop" => ScaleAction::Stop,
        other => {
            return Err(ApiError::bad_request(format!(
                "action must be spawn or stop, got {other}"
            )));
        }
    };
    if action == ScaleAction::Spawn {
        if !state.hosts.read().await.contains_key(&host) {
            return Err(ApiError::not_found(format!(
                "host {} is not connected",
                host.as_str()
            )));
        }
        let host_key = host.as_str().to_owned();
        let row = state
            .runtime_db(async |runtime| runtime.list_hosts().await)
            .await?
            .into_iter()
            .find(|h| h.host_id == host_key)
            .ok_or_else(|| ApiError::not_found("host not found"))?;
        if row.active_workers >= row.max_workers {
            return Err(ApiError::conflict(format!(
                "host {} already has {} active workers (max_workers = {}); raise host.max_workers in its YAML",
                host.as_str(),
                row.active_workers,
                row.max_workers
            )));
        }
    }
    let worker_id = match (action, body.worker_id) {
        (_, Some(raw)) => raw,
        (ScaleAction::Stop, None) => {
            return Err(ApiError::bad_request("worker_id is required for stop"));
        }
        (ScaleAction::Spawn, None) => {
            let workers = state
                .runtime_db(async |runtime| runtime.list_workers().await)
                .await?;
            let mut idx =
                u32::try_from(workers.iter().filter(|w| w.host_id == host_id).count()).unwrap_or(0);
            loop {
                let candidate = format!("{host_id}-w{idx}");
                if !workers.iter().any(|w| w.worker_id == candidate) {
                    break candidate;
                }
                idx = idx.saturating_add(1);
            }
        }
    };
    let worker = WorkerId::try_new(worker_id.clone()).map_err(ApiError::bad_request)?;
    send_host_command(
        &state,
        &host,
        MasterMessage::ScaleWorker {
            host_id: host.clone(),
            worker_id: worker,
            action,
        },
    )
    .await?;
    state.response_cache.invalidate_prefix("overview");
    Ok(Json(json!({
        "ok": true,
        "action": body.action,
        "worker_id": worker_id,
    })))
}

pub(super) async fn drain_node_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
    AxumPath(worker_id): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    require_cluster_or_admin(&state, &headers).await?;
    let worker = WorkerId::try_new(worker_id.clone()).map_err(ApiError::bad_request)?;
    let wid_key = worker_id.clone();
    let row = state
        .runtime_db(async |runtime| runtime.list_workers().await)
        .await?
        .into_iter()
        .find(|w| w.worker_id == wid_key)
        .ok_or_else(|| ApiError::not_found("node not found"))?;
    let host = HostId::try_new(row.host_id).map_err(ApiError::internal_err)?;
    send_host_command(
        &state,
        &host,
        MasterMessage::ScaleWorker {
            host_id: host.clone(),
            worker_id: worker.clone(),
            action: ScaleAction::Stop,
        },
    )
    .await?;
    let wid = worker.as_str().to_owned();
    let _ = state
        .runtime_db(async move |runtime| {
            runtime.set_worker_status(&wid, NodeStatus::Draining).await
        })
        .await;
    state.response_cache.invalidate_prefix("overview");
    Ok(Json(json!({
        "ok": true,
        "action": "stop",
        "worker_id": worker_id,
    })))
}

#[derive(Debug, Deserialize)]
pub(super) struct ExecNodeBody {
    command: String,
    timeout: Option<f64>,
}

pub(super) async fn exec_node_handler(
    admin: AdminUser,
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
    AxumPath(worker_id): AxumPath<String>,
    Json(body): Json<ExecNodeBody>,
) -> Result<Json<Value>, ApiError> {
    consume_reauth(&state, &admin.0, &headers, "exec")?;
    let worker = WorkerId::try_new(worker_id.clone()).map_err(ApiError::bad_request)?;
    let command = body.command.trim().to_owned();
    if command.is_empty() {
        return Err(ApiError::bad_request("command must not be empty"));
    }
    if command.len() > 8000 {
        return Err(ApiError::bad_request("command is too long"));
    }
    let timeout_secs = body.timeout.unwrap_or(30.0).clamp(1.0, 120.0) as u64;
    let host = state
        .worker_to_host
        .read()
        .await
        .get(&worker)
        .map(|(_, host)| host.clone())
        .ok_or_else(|| ApiError::conflict(format!("node {} is not online", worker.as_str())))?;
    let request_id = format!("{:016x}", rand::random::<u64>());
    let (tx, rx) = tokio::sync::oneshot::channel();
    state
        .exec_waiters
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(request_id.clone(), tx);
    if let Err(err) = send_host_command(
        &state,
        &host,
        MasterMessage::Exec {
            request_id: request_id.clone(),
            command,
            timeout_secs,
        },
    )
    .await
    {
        state
            .exec_waiters
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&request_id);
        return Err(err);
    }
    match tokio::time::timeout(Duration::from_secs(timeout_secs + 8), rx).await {
        Ok(Ok((exit_code, stdout, stderr))) => Ok(Json(json!({
            "exit_code": exit_code,
            "stdout": stdout,
            "stderr": stderr,
        }))),
        Ok(Err(_)) => Err(ApiError::internal("exec response channel closed")),
        Err(_) => {
            state
                .exec_waiters
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&request_id);
            Err(ApiError::new(StatusCode::GATEWAY_TIMEOUT, "exec timed out"))
        }
    }
}

pub(super) async fn delete_node_handler(
    _admin: AdminUser,
    State(state): State<Arc<MasterState>>,
    AxumPath(worker_id): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let worker = WorkerId::try_new(worker_id.clone()).map_err(ApiError::bad_request)?;
    let owner = state.worker_to_host.write().await.remove(&worker);
    let online = owner.is_some();
    if let Some((_, host)) = owner
        && let Err(err) = send_host_command(
            &state,
            &host,
            MasterMessage::ScaleWorker {
                host_id: host.clone(),
                worker_id: worker.clone(),
                action: ScaleAction::Stop,
            },
        )
        .await
    {
        debug!(worker_id = %worker, error = ?err, "stop command for deleted node failed");
    }
    let wid = worker.as_str().to_owned();
    let removed = state
        .runtime_db(async move |runtime| runtime.delete_worker(&wid).await)
        .await?;
    state.response_cache.invalidate_prefix("overview");
    Ok(Json(json!({
        "worker_id": worker_id,
        "removed": removed,
        "online": online,
    })))
}

#[derive(Debug, Deserialize)]
pub(super) struct TasksQuery {
    limit: Option<usize>,
    status: Option<String>,
    source: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct CrawlDiagnosticsQuery {
    window: Option<String>,
}

/// Read-only crawl/proxy diagnostics for the dashboard and operators.
pub(super) async fn crawl_diagnostics_handler(
    _admin: AdminUser,
    State(state): State<Arc<MasterState>>,
    Query(query): Query<CrawlDiagnosticsQuery>,
) -> Result<Json<Value>, ApiError> {
    let now = crate::budget::now_from_clock(state.clock.as_ref());
    let report = crate::diagnostics::build(
        &state.catalog,
        &state.runtime,
        crate::diagnostics::parse_window(query.window.as_deref()),
        state.daily_budget.status(now),
        now,
    )
    .await
    .map_err(ApiError::internal_err)?;
    serde_json::to_value(report)
        .map(Json)
        .map_err(ApiError::internal_err)
}

#[derive(Debug, Deserialize)]
pub(super) struct SchedulerMetricsQuery {
    window: Option<String>,
}

pub(super) async fn scheduler_metrics_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
    Query(query): Query<SchedulerMetricsQuery>,
) -> Result<Json<Value>, ApiError> {
    require_cluster_or_admin(&state, &headers).await?;
    let minutes = match query.window.as_deref() {
        Some("6h") => 360,
        Some("24h") => 1440,
        Some("7d") => 7 * 24 * 60,
        Some("30d") => 30 * 24 * 60,
        _ => 60,
    };
    let cache_key = format!("scheduler_metrics:{minutes}");
    if let Some(cached) = state.response_cache.get(&cache_key) {
        return Ok(Json(cached));
    }

    let new_accounts_key = format!("scheduler_new_accounts:{minutes}");
    let new_accounts = if let Some(cached) = state.response_cache.get(&new_accounts_key) {
        cached
    } else {
        let value = state
            .catalog_db(async move |catalog| {
                catalog
                    .new_accounts_timeline(minutes)
                    .await
                    .map(|buckets| json!(buckets))
            })
            .await?;
        state
            .response_cache
            .insert(new_accounts_key, value.clone(), NEW_ACCOUNTS_CACHE_TTL);
        value
    };

    let mut metrics = state
        .runtime_db(async move |runtime| runtime.scheduler_metrics(minutes).await)
        .await?;
    if let Some(obj) = metrics.as_object_mut() {
        obj.insert("new_accounts".to_owned(), new_accounts);
    }
    state
        .response_cache
        .insert(cache_key, metrics.clone(), SCHEDULER_METRICS_CACHE_TTL);
    Ok(Json(metrics))
}

pub(super) async fn tasks_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
    Query(q): Query<TasksQuery>,
) -> Result<Json<Value>, ApiError> {
    require_cluster_or_admin(&state, &headers).await?;
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    let status = q.status;
    let source = q.source;
    let (queue, items) = state
        .runtime_db(async move |runtime| {
            let queue = runtime.queue_summary().await.map_err(|e| e.to_string())?;
            let items = runtime
                .list_recent_tasks_filtered(limit, status.as_deref(), source.as_deref())
                .await
                .map_err(|e| e.to_string())?;
            Ok::<_, String>((queue, items))
        })
        .await?;
    Ok(Json(json!({
        "summary": QueueSummaryView::from(&queue),
        "items": items,
    })))
}

pub(super) async fn task_detail_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
) -> Result<Json<Value>, ApiError> {
    require_cluster_or_admin(&state, &headers).await?;
    let row = state
        .runtime_db(async move |runtime| runtime.task_detail(id).await.map_err(|e| e.to_string()))
        .await?;
    match row {
        Some(detail) => Ok(Json(
            serde_json::to_value(detail).map_err(ApiError::internal_err)?,
        )),
        None => Err(ApiError::not_found("task not found")),
    }
}

/// Autoscaling is manual in the Rust master: report real host/worker counts with
/// autoscaling disabled so the settings panel renders an explicit state.
pub(super) async fn autoscale_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_cluster_or_admin(&state, &headers).await?;
    let (hosts, workers) = state
        .runtime_db(async |runtime| {
            Ok::<_, glass_core::db_sea::SeaDbError>((
                runtime.list_hosts().await?,
                runtime.list_workers().await?,
            ))
        })
        .await?;
    let hosts_online = hosts.iter().filter(|host| host.status == "online").count();
    let pinned_workers = workers
        .iter()
        .filter(|worker| worker.status == "online" && !worker.ephemeral)
        .count();
    let ephemeral_workers = workers
        .iter()
        .filter(|worker| worker.status == "online" && worker.ephemeral)
        .count();
    let config = state
        .live_config
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    Ok(Json(json!({
        "enabled": config.autoscale.enabled,
        "mode": if config.autoscale.enabled { "auto" } else { "manual" },
        "scale_up_ratio": config.autoscale.scale_up_ratio,
        "scale_up_cooldown": config.autoscale.scale_up_cooldown,
        "idle_down_seconds": config.autoscale.idle_down_seconds,
        "min_host_avail_mb": config.autoscale.min_host_avail_mb,
        "hosts_total": hosts.len(),
        "hosts_online": hosts_online,
        "pinned_workers": pinned_workers,
        "ephemeral_workers": ephemeral_workers,
        "burst": {
            "enabled": false,
            "provider": config.burst.provider,
            "max_instances": config.burst.max_instances,
            "active_instances": 0,
            "instances": [],
            "available": false,
        },
    })))
}

pub(super) async fn live_config_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_cluster_or_admin(&state, &headers).await?;
    let config = state
        .live_config
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    Ok(Json(serde_json::to_value(config).unwrap_or_default()))
}

pub(super) async fn save_live_config_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
    Json(config): Json<crate::live_config::LiveConfig>,
) -> Result<Json<Value>, ApiError> {
    require_cluster_or_admin(&state, &headers).await?;
    config.validate().map_err(ApiError::conflict)?;
    let stored = config.clone();
    state
        .catalog_db(async move |catalog| stored.save(catalog).await)
        .await?;
    *state.live_config.write().unwrap_or_else(|e| e.into_inner()) = config.clone();
    Ok(Json(json!({
        "ok": true,
        "broadcasted": 0,
        "config": config,
    })))
}

pub(super) async fn patrol_status_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_cluster_or_admin(&state, &headers).await?;
    let (last_entry, history) = crate::patrol::history(&state);
    // `history` 里每项是历史行（含 `report` 子对象），而 API 契约里的
    // `last_report` 是 `PatrolReport` 本体；直接回传历史行会让前端读不到 issues/actions。
    let last_report = last_entry.and_then(|entry| entry.get("report").cloned());
    Ok(Json(json!({
        "enabled": true,
        "interval_seconds": crate::patrol::INTERVAL_SECS,
        "webhook_configured": false,
        "last_report": last_report,
        "history": history,
    })))
}

#[derive(Debug, Deserialize, Default)]
pub(super) struct PatrolRunBody {
    #[serde(default)]
    force_notify: bool,
    #[serde(default)]
    test_alert: bool,
}

pub(super) async fn patrol_run_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
    Json(body): Json<PatrolRunBody>,
) -> Result<Json<Value>, ApiError> {
    require_cluster_or_admin(&state, &headers).await?;
    let report = crate::patrol::run(&state).await;
    crate::patrol::record(&state, &report);
    if body.force_notify {
        debug!("patrol force_notify ignored: the Rust master has no alert webhook");
    }
    Ok(Json(json!({
        "ok": true,
        "test_alert": body.test_alert,
        "report": report,
    })))
}

/// Rolling HTTP request statistics collected by the router middleware.
pub(super) async fn performance_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_cluster_or_admin(&state, &headers).await?;
    let (spans, recent_slow, span_count) = state.perf.snapshot();
    let db_spans: Vec<_> = spans
        .iter()
        .filter(|span| span.name.starts_with("db:"))
        .cloned()
        .collect();
    Ok(Json(json!({
        "enabled": true,
        "uptime_seconds": state.started_at.elapsed().as_secs(),
        "slow_threshold_ms": crate::perf::SLOW_THRESHOLD_MS,
        "span_count": span_count,
        "process": crate::perf::process_snapshot(),
        "memory_history": state.perf.memory_history(),
        "spans": spans,
        "db_spans": db_spans,
        "recent_slow": recent_slow,
    })))
}

pub(super) async fn cluster_leader_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_cluster_or_admin(&state, &headers).await?;
    Ok(Json(json!({
        "host": state.config.master.bind_addr,
        "instance_id": "rust-master",
        "leader": "rust-master",
        "is_leader": true,
        "mode": "rust-master",
    })))
}

/// Prometheus text exposition for dashboards/alerts (cluster token or admin cookie).
pub(super) async fn metrics_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    authorize_machine(&state, &headers, "metrics:read").await?;
    let catalog = Arc::clone(&state.catalog);
    let runtime = Arc::clone(&state.runtime);
    let window_days = state.query_window_days.load(Ordering::Relaxed);
    let (stats, queue, hosts, workers) = spawn_db(async move || {
        let stats = catalog
            .catalog_stats(window_days)
            .await
            .map_err(|e| e.to_string())?;
        let queue = runtime.queue_summary().await.map_err(|e| e.to_string())?;
        let hosts = runtime.list_hosts().await.map_err(|e| e.to_string())?;
        let workers = runtime.list_workers().await.map_err(|e| e.to_string())?;
        Ok::<_, String>((stats, queue, hosts, workers))
    })
    .await?;

    let hosts_online = hosts.iter().filter(|host| host.status == "online").count();
    let workers_online = workers
        .iter()
        .filter(|worker| worker.status == "online")
        .count();
    let mut out = String::with_capacity(1024);
    out.push_str("# HELP glass_accounts_total Accounts stored in catalog.db.\n");
    out.push_str("# TYPE glass_accounts_total gauge\n");
    out.push_str(&format!("glass_accounts_total {}\n", stats.total));
    out.push_str("# TYPE glass_accounts_active gauge\n");
    out.push_str(&format!("glass_accounts_active {}\n", stats.active));
    out.push_str("# TYPE glass_accounts_sold gauge\n");
    out.push_str(&format!("glass_accounts_sold {}\n", stats.sold));
    out.push_str("# TYPE glass_tasks_pending gauge\n");
    out.push_str(&format!("glass_tasks_pending {}\n", queue.pending));
    out.push_str("# TYPE glass_tasks_leased gauge\n");
    out.push_str(&format!("glass_tasks_leased {}\n", queue.leased));
    out.push_str("# TYPE glass_tasks_completed counter\n");
    out.push_str(&format!("glass_tasks_completed {}\n", queue.completed));
    out.push_str("# TYPE glass_tasks_failed counter\n");
    out.push_str(&format!("glass_tasks_failed {}\n", queue.failed));
    out.push_str("# TYPE glass_hosts_online gauge\n");
    out.push_str(&format!("glass_hosts_online {hosts_online}\n"));
    out.push_str("# TYPE glass_hosts_total gauge\n");
    out.push_str(&format!("glass_hosts_total {}\n", hosts.len()));
    out.push_str("# TYPE glass_workers_online gauge\n");
    out.push_str(&format!("glass_workers_online {workers_online}\n"));

    out.push_str(&state.metrics.render());
    let ws_connections = state.hosts.read().await.len();
    out.push_str("# HELP glass_ws_connections Host WebSocket connections.\n");
    out.push_str("# TYPE glass_ws_connections gauge\n");
    out.push_str(&format!("glass_ws_connections {ws_connections}\n"));
    out.push_str("# HELP glass_host_cpu_percent Reported host CPU usage.\n");
    out.push_str("# TYPE glass_host_cpu_percent gauge\n");
    out.push_str("# HELP glass_host_mem_used_mb Reported host used memory.\n");
    out.push_str("# TYPE glass_host_mem_used_mb gauge\n");
    out.push_str("# HELP glass_host_mem_total_mb Reported host total memory.\n");
    out.push_str("# TYPE glass_host_mem_total_mb gauge\n");
    out.push_str("# HELP glass_host_battery_level Reported host battery percentage.\n");
    out.push_str("# TYPE glass_host_battery_level gauge\n");
    for host in &hosts {
        if let Some(cpu) = host.cpu_percent {
            out.push_str(&format!(
                "glass_host_cpu_percent{{host=\"{}\"}} {cpu}\n",
                host.host_id
            ));
        }
        if let Some(used) = host.mem_used_mb {
            out.push_str(&format!(
                "glass_host_mem_used_mb{{host=\"{}\"}} {used}\n",
                host.host_id
            ));
        }
        if let Some(total) = host.mem_total_mb {
            out.push_str(&format!(
                "glass_host_mem_total_mb{{host=\"{}\"}} {total}\n",
                host.host_id
            ));
        }
        if let Some(battery) = host.battery_level {
            out.push_str(&format!(
                "glass_host_battery_level{{host=\"{}\"}} {battery}\n",
                host.host_id
            ));
        }
    }
    Ok((
        [(CONTENT_TYPE, "text/plain; version=0.0.4; charset=utf-8")],
        out,
    )
        .into_response())
}

pub(super) async fn risk_snapshot_handler(
    _admin: AdminUser,
    State(state): State<Arc<MasterState>>,
) -> Result<Json<Value>, ApiError> {
    let (cooldowns, sources) = state
        .runtime_db(async |runtime| {
            Ok::<_, glass_core::db_sea::SeaDbError>((
                runtime.list_block_cooldowns().await?,
                runtime.source_risk_stats_1h().await?,
            ))
        })
        .await?;
    Ok(Json(json!({
        "cooldowns": cooldowns,
        "sources": sources,
        "server_time": utc_now_str(),
    })))
}

pub(super) async fn delete_host_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
    AxumPath(host_id): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    require_cluster_or_admin(&state, &headers).await?;
    if let Ok(hid) = HostId::try_new(host_id.clone()) {
        state.hosts.write().await.remove(&hid);
        let mut wmap = state.worker_to_host.write().await;
        wmap.retain(|_, (_, owner)| owner != &hid);
    }
    let hid_bg = host_id.clone();
    let removed = state
        .runtime_db(async move |runtime| runtime.delete_host(&hid_bg).await)
        .await?;
    Ok(Json(json!({ "host_id": host_id, "removed": removed })))
}

pub(super) async fn sse_events_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
    Query(query): Query<TicketQuery>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let ticket = query
        .ticket
        .as_deref()
        .map(str::trim)
        .filter(|ticket| !ticket.is_empty())
        .ok_or_else(|| ApiError::unauthorized("SSE ticket required"))?;
    let raw = crate::auth::extract_session_token(&headers)
        .ok_or_else(|| ApiError::unauthorized("missing session cookie"))?;
    let hash = glass_core::crypto::hash_session_token(&raw);
    if !state.signing.consume_ticket(ticket, &hash, "sse") {
        return Err(ApiError::unauthorized("invalid or expired SSE ticket"));
    }
    let last_event_id = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());

    // Subscribe before touching the replay log so an event emitted in between is either
    // replayed or delivered live, never lost (sequence numbers dedupe the overlap).
    let critical_rx = state.critical_events_tx.subscribe();
    let events_rx = state.events_tx.subscribe();
    let mut pending: VecDeque<Event> = VecDeque::new();
    let mut last_critical_seq = last_event_id.unwrap_or(0);
    if let Some(last_id) = last_event_id.filter(|id| *id > 0) {
        let (replay, gap) = state.critical_events_since(last_id);
        if gap {
            pending.push_back(resync_event());
        }
        for (seq, event) in replay {
            last_critical_seq = last_critical_seq.max(seq);
            pending.push_back(render_sse_event(seq, &event));
        }
    }
    let last_advisory_seq = 0u64;

    let stream = stream::unfold(
        (
            critical_rx,
            events_rx,
            pending,
            last_critical_seq,
            last_advisory_seq,
        ),
        |(
            mut critical_rx,
            mut events_rx,
            mut pending,
            mut last_critical_seq,
            mut last_advisory_seq,
        )| async move {
            loop {
                if let Some(event) = pending.pop_front() {
                    return Some((
                        Ok(event),
                        (
                            critical_rx,
                            events_rx,
                            pending,
                            last_critical_seq,
                            last_advisory_seq,
                        ),
                    ));
                }
                tokio::select! {
                    received = critical_rx.recv() => match received {
                        Ok((seq, event)) => {
                            if seq > last_critical_seq {
                                last_critical_seq = seq;
                                return Some((
                                    Ok(render_sse_event(seq, &event)),
                                    (
                                        critical_rx,
                                        events_rx,
                                        pending,
                                        last_critical_seq,
                                        last_advisory_seq,
                                    ),
                                ));
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                            // Close the stream so the client reconnects with Last-Event-ID
                            // and replays from the bounded critical log instead of silently
                            // skipping events.
                            tracing::warn!(skipped, "critical SSE subscriber lagged; closing stream for replay");
                            return None;
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                    },
                    received = events_rx.recv() => match received {
                        Ok((seq, event)) => {
                            if seq > last_advisory_seq {
                                last_advisory_seq = seq;
                                return Some((
                                    Ok(render_advisory_event(&event)),
                                    (
                                        critical_rx,
                                        events_rx,
                                        pending,
                                        last_critical_seq,
                                        last_advisory_seq,
                                    ),
                                ));
                            }
                        }
                        // Advisory events are best-effort by design.
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                    },
                }
            }
        },
    );
    Ok(Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))))
}

pub(super) fn render_sse_event(seq: u64, event: &MasterEvent) -> Event {
    let json = serde_json::to_string(event).unwrap_or_else(|_| "{}".to_owned());
    Event::default().id(seq.to_string()).data(json)
}

pub(super) fn render_advisory_event(event: &MasterEvent) -> Event {
    let json = serde_json::to_string(event).unwrap_or_else(|_| "{}".to_owned());
    Event::default().data(json)
}

pub(super) fn resync_event() -> Event {
    Event::default()
        .event("resync")
        .data(r#"{"reason":"event_gap"}"#)
}
