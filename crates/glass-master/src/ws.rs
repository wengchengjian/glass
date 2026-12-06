//! Multiplexed `glass-host` WebSocket gateway and task result ingestion.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use glass_core::db::{add_seconds_utc, utc_now_str};
use glass_core::db_sea::{
    SeaAccountUpsert as AccountUpsert, SeaDetailRawUpsert, SeaDetailUpsert as DetailUpsert,
};
use glass_core::parser::DetailParser;
use glass_core::runtime_models::{CrawlEventRow, NewTask, SourceHealthSignal};
use glass_proto::{
    CredentialPayload, CredentialSecret, HostId, HostMessage, MasterMessage, NodeStatus, Source,
    TaskAssignment, TaskId, TaskOutcome, TaskPayload, TaskResult, TaskStatus, TaskType, WorkerId,
    decode_frame, encode_frame,
};
use serde_json::Value;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use crate::auth::{ApiError, authorize_machine};
use crate::state::{HostConnection, MasterEvent, MasterState};

/// Axum WebSocket upgrade handler (`GET /ws/host`).
pub async fn ws_host_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let principal = authorize_machine(&state, &headers, "host:self").await?;
    let bound_host = principal.bound_host_id().map(str::to_owned);
    Ok(ws
        .on_upgrade(move |socket| handle_host_socket(state, socket, bound_host))
        .into_response())
}

async fn handle_host_socket(
    state: Arc<MasterState>,
    socket: WebSocket,
    bound_host: Option<String>,
) {
    let (mut ws_write, mut ws_read) = socket.split();
    let (out_tx, mut out_rx) = mpsc::channel::<MasterMessage>(256);

    let writer_handle = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            let Ok(frame) = encode_frame(&msg) else {
                break;
            };
            if ws_write.send(Message::Binary(frame.into())).await.is_err() {
                break;
            }
        }
        let _ = ws_write.close().await;
    });

    let conn_id = state.next_conn_id.fetch_add(1, Ordering::Relaxed);
    let read_timeout = Duration::from_secs(state.config.effective_ws_read_timeout_secs());
    let mut registered_host: Option<HostId> = None;
    let mut owned_workers: Vec<WorkerId> = Vec::new();

    loop {
        let msg_res = match tokio::time::timeout(read_timeout, ws_read.next()).await {
            Ok(Some(res)) => res,
            Ok(None) => break,
            Err(_) => {
                warn!(
                    conn_id,
                    host_id = ?registered_host,
                    timeout_secs = read_timeout.as_secs(),
                    "host WS read timeout; closing stale connection"
                );
                break;
            }
        };
        let Ok(msg) = msg_res else {
            break;
        };
        let bytes = match msg {
            Message::Binary(b) => b,
            Message::Close(_) => break,
            Message::Ping(_) | Message::Pong(_) | Message::Text(_) => continue,
        };
        let decoded = match decode_frame::<HostMessage>(&bytes) {
            Ok(m) => m,
            Err(err) => {
                warn!(error = %err, "failed to decode HostMessage frame");
                let _ = out_tx
                    .send(MasterMessage::Error {
                        code: 400,
                        message: format!("invalid binary wire frame: {err}"),
                    })
                    .await;
                continue;
            }
        };

        match decoded {
            HostMessage::RegisterHost(reg) => {
                if let Some(bound) = bound_host.as_deref()
                    && bound != reg.host_id.as_str()
                {
                    let _ = out_tx
                        .send(MasterMessage::Error {
                            code: 403,
                            message: "machine token is bound to a different host".to_owned(),
                        })
                        .await;
                    break;
                }
                // One machine may only be supervised by one connected host. The legacy service enforced
                // this via `_enforce_machine_ownership`; a second host process on the same
                // machine would double-register its workers and confuse operator telemetry.
                if !reg.machine_id.trim().is_empty() {
                    let hosts_res = state.runtime.list_hosts().await;
                    let existing: Vec<(String, String)> = match hosts_res {
                        Ok(hosts) => hosts
                            .into_iter()
                            .map(|h| (h.host_id, h.machine_id))
                            .collect(),
                        Err(err) => {
                            warn!(host_id = %reg.host_id, error = %err, "duplicate-machine check failed");
                            let _ = out_tx
                                .send(MasterMessage::Error {
                                    code: 500,
                                    message: err.to_string(),
                                })
                                .await;
                            continue;
                        }
                    };
                    let connected: HashSet<String> = {
                        let hosts = state.hosts.read().await;
                        hosts.keys().map(|id| id.as_str().to_owned()).collect()
                    };
                    if let Some(owner) = machine_owner_conflict(
                        &existing,
                        &connected,
                        reg.host_id.as_str(),
                        &reg.machine_id,
                    ) {
                        warn!(
                            conn_id,
                            host_id = %reg.host_id,
                            %owner,
                            machine_id = %reg.machine_id,
                            "rejected duplicate machine host registration"
                        );
                        let _ = out_tx
                            .send(MasterMessage::Error {
                                code: 409,
                                message: format!(
                                    "machine {} is already registered as host {} (duplicate_machine)",
                                    reg.machine_id, owner
                                ),
                            })
                            .await;
                        break;
                    }
                }
                let conn_id_str = conn_id.to_string();
                let res = state
                    .runtime
                    .upsert_host_with_conn(&reg, &conn_id_str)
                    .await;
                if let Err(err) = res.map_err(|e| e.to_string()) {
                    warn!(host_id = %reg.host_id, error = %err, "upsert_host failed");
                    let _ = out_tx
                        .send(MasterMessage::Error {
                            code: 500,
                            message: err,
                        })
                        .await;
                    continue;
                }
                let hid = reg.host_id.clone();
                state.hosts.write().await.insert(
                    hid.clone(),
                    HostConnection {
                        conn_id,
                        tx: out_tx.clone(),
                    },
                );
                registered_host = Some(hid.clone());
                let _ = out_tx
                    .send(MasterMessage::Welcome {
                        host_id: hid.clone(),
                        server_time: utc_now_str(),
                    })
                    .await;
                let pools = state
                    .proxy_pools
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if !pools.is_empty() {
                    let _ = out_tx.send(MasterMessage::ProxyPools { pools }).await;
                }
                if let Some(notice) = state
                    .release_notice_for_host(reg.platform.as_str(), reg.host_id.as_str())
                    .await
                    && !notice.version.trim().is_empty()
                    && notice.version.trim() != reg.version.trim()
                {
                    let _ = out_tx.send(MasterMessage::UpdateAvailable(notice)).await;
                }
                state.emit_event(MasterEvent::HostStatus {
                    host_id: hid.as_str().to_owned(),
                    status: "online".to_owned(),
                });
                info!(conn_id, host_id = %hid, platform = %reg.platform, "host registered");
            }
            HostMessage::RegisterWorker(wreg) => {
                if let Some(ref hid) = registered_host
                    && hid != &wreg.host_id
                {
                    let _ = out_tx
                        .send(MasterMessage::Error {
                            code: 403,
                            message: "worker host_id does not match registered host".to_owned(),
                        })
                        .await;
                    continue;
                }
                let conflict = {
                    let wmap = state.worker_to_host.read().await;
                    let hmap = state.hosts.read().await;
                    matches!(
                        wmap.get(&wreg.worker_id),
                        Some((owner_conn, owner_host))
                            if *owner_conn != conn_id
                                && owner_host != &wreg.host_id
                                && hmap.contains_key(owner_host)
                    )
                };
                if conflict {
                    warn!(worker_id = %wreg.worker_id, host_id = %wreg.host_id, "rejected RegisterWorker hijack attempt");
                    let _ = out_tx
                        .send(MasterMessage::Error {
                            code: 409,
                            message: format!(
                                "worker {} is already active on another online host",
                                wreg.worker_id
                            ),
                        })
                        .await;
                    continue;
                }
                let conn_id_str = conn_id.to_string();
                if let Err(err) = state
                    .runtime
                    .upsert_worker_with_conn(&wreg, &conn_id_str)
                    .await
                    .map_err(|e| e.to_string())
                {
                    warn!(worker_id = %wreg.worker_id, error = %err, "upsert_worker failed");
                    continue;
                }
                state
                    .worker_to_host
                    .write()
                    .await
                    .insert(wreg.worker_id.clone(), (conn_id, wreg.host_id.clone()));
                if !owned_workers.contains(&wreg.worker_id) {
                    owned_workers.push(wreg.worker_id.clone());
                }
                debug!(worker_id = %wreg.worker_id, host_id = %wreg.host_id, "worker registered");
            }
            HostMessage::WorkerStopped { worker_id } => {
                if !owned_workers.contains(&worker_id) {
                    debug!(worker_id = %worker_id, "ignoring WorkerStopped for unowned worker");
                    continue;
                }
                owned_workers.retain(|w| w != &worker_id);
                state.worker_to_host.write().await.remove(&worker_id);
                let runtime = Arc::clone(&state.runtime);
                let wid = worker_id.as_str().to_owned();
                // A stopping worker must not keep its leased tasks pinned until the TTL
                // expires: return them to `pending` so another worker can pick them up.
                let res: Result<usize, glass_core::db_sea::SeaDbError> = async {
                    let released = runtime.release_worker_leases(&wid).await?;
                    runtime.set_worker_status(&wid, NodeStatus::Offline).await?;
                    Ok(released)
                }
                .await;
                match res {
                    Ok(released) if released > 0 => {
                        debug!(worker_id = %worker_id, released, "released leases of stopped worker");
                    }
                    Ok(_) => {}
                    Err(err) => {
                        warn!(worker_id = %worker_id, error = %err, "failed to release stopped worker leases");
                    }
                }
                debug!(worker_id = %worker_id, "worker stopped after drain");
            }
            HostMessage::ExecResult {
                request_id,
                exit_code,
                stdout,
                stderr,
            } => {
                let waiter = state
                    .exec_waiters
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&request_id);
                if let Some(tx) = waiter {
                    let _ = tx.send((exit_code, stdout, stderr));
                } else {
                    debug!(request_id = %request_id, "exec result for unknown request");
                }
            }
            HostMessage::AnalyzeUrlResult {
                request_id,
                ok,
                raw,
                error,
            } => {
                let waiter = state
                    .analyze_waiters
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&request_id);
                if let Some(tx) = waiter {
                    let outcome = crate::state::AnalyzeOutcome {
                        raw: if ok { raw } else { None },
                        error: if ok { None } else { error },
                    };
                    let _ = tx.send(outcome);
                } else {
                    debug!(request_id = %request_id, "analyze result for unknown request");
                }
            }
            HostMessage::HostHeartbeat(hb) => {
                if let Some(stats) = &hb.proxy_stats {
                    state
                        .proxy_stats
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(hb.host_id.as_str().to_owned(), stats.clone());
                }
                if let Some(ref hid) = registered_host
                    && hid != &hb.host_id
                {
                    let _ = out_tx
                        .send(MasterMessage::Error {
                            code: 403,
                            message: "host_id does not match registered host".to_owned(),
                        })
                        .await;
                    continue;
                }
                state.telemetry_batcher.push_host_heartbeat(hb);
            }
            HostMessage::WorkerHeartbeat(hb) => {
                for lease in &hb.proxy_leases {
                    if let Some(surplus) = lease.surplus {
                        state.report_proxy_surplus(surplus);
                    }
                }
                if !ensure_owned_worker(&owned_workers, &out_tx, &hb.worker_id).await {
                    continue;
                }
                state.telemetry_batcher.push_worker_heartbeat(hb);
            }
            HostMessage::ClaimTask {
                worker_id,
                free_slots,
                supported_sources,
            } => {
                if !ensure_owned_worker(&owned_workers, &out_tx, &worker_id).await {
                    continue;
                }
                handle_claim_task(&state, &out_tx, &worker_id, free_slots, &supported_sources)
                    .await;
            }
            HostMessage::RequestCredential {
                worker_id,
                credential_id,
            } => {
                if !ensure_owned_worker(&owned_workers, &out_tx, &worker_id).await {
                    let _ = out_tx
                        .send(MasterMessage::CredentialResponse {
                            worker_id,
                            credential: None,
                        })
                        .await;
                    continue;
                }
                let st_bg = Arc::clone(&state);
                let wid_str = worker_id.as_str().to_owned();
                let cid_bg = credential_id.clone();
                let authorized = st_bg
                    .runtime
                    .worker_holds_credential(&wid_str, cid_bg.as_str())
                    .await
                    .unwrap_or(false);
                let cred_payload = if authorized {
                    load_decrypted_credential(&st_bg, &cid_bg).await
                } else {
                    None
                };
                if !authorized {
                    warn!(worker_id = %worker_id, credential_id = %credential_id, "denied unbound RequestCredential");
                    let _ = out_tx
                        .send(MasterMessage::Error {
                            code: 403,
                            message: format!(
                                "worker {worker_id} does not hold an active lease or binding for credential {credential_id}"
                            ),
                        })
                        .await;
                    let _ = out_tx
                        .send(MasterMessage::CredentialResponse {
                            worker_id,
                            credential: None,
                        })
                        .await;
                    continue;
                }
                let _ = out_tx
                    .send(MasterMessage::CredentialResponse {
                        worker_id,
                        credential: cred_payload,
                    })
                    .await;
            }
            HostMessage::ReportCredentialRefresh {
                worker_id,
                credential_id,
                expected_version,
                secret,
            } => {
                if !ensure_owned_worker(&owned_workers, &out_tx, &worker_id).await {
                    continue;
                }
                let st_bg = Arc::clone(&state);
                let wid_str = worker_id.as_str().to_owned();
                let cid_bg = credential_id.clone();
                let authorized = st_bg
                    .runtime
                    .worker_holds_credential(&wid_str, cid_bg.as_str())
                    .await
                    .unwrap_or(false);
                if authorized {
                    let source = st_bg
                        .catalog
                        .get_credential(cid_bg.as_str())
                        .await
                        .ok()
                        .flatten()
                        .map(|c| c.source)
                        .unwrap_or_else(|| Source::DemoMarket.as_str().to_owned());
                    if let Ok(json_bytes) = serde_json::to_vec(&secret)
                        && let Ok(ct) = st_bg.cipher.encrypt(&json_bytes)
                        && let Err(err) = st_bg
                            .catalog
                            .put_credential_cas(
                                cid_bg.as_str(),
                                &source,
                                &ct,
                                Some(expected_version),
                            )
                            .await
                    {
                        warn!(credential_id = %cid_bg, error = %err, "CAS credential refresh failed");
                    }
                }
                if !authorized {
                    warn!(worker_id = %worker_id, credential_id = %credential_id, "denied unbound ReportCredentialRefresh");
                    let _ = out_tx
                        .send(MasterMessage::Error {
                            code: 403,
                            message: format!(
                                "worker {worker_id} does not hold an active lease or binding for credential {credential_id}"
                            ),
                        })
                        .await;
                    continue;
                }
            }
            HostMessage::SubmitResult(result) => {
                if !ensure_owned_worker(&owned_workers, &out_tx, &result.worker_id).await {
                    continue;
                }
                let st_bg = Arc::clone(&state);
                let tid = result.task_id;
                match apply_task_result(&st_bg, &result).await {
                    Ok(()) => {}
                    Err(err) => warn!(task_id = %tid, error = %err, "apply_task_result failed"),
                }
            }
            HostMessage::Ping { seq } => {
                let _ = out_tx.send(MasterMessage::Pong { seq }).await;
            }
        }
    }

    // Cleanup host and owned workers upon WebSocket disconnection (ABA-safe via conn_id).
    let mut offline_host: Option<String> = None;
    if let Some(hid) = registered_host {
        let removed = {
            let mut hmap = state.hosts.write().await;
            if hmap.get(&hid).is_some_and(|c| c.conn_id == conn_id) {
                hmap.remove(&hid);
                true
            } else {
                false
            }
        };
        if removed {
            offline_host = Some(hid.as_str().to_owned());
            state.emit_event(MasterEvent::HostStatus {
                host_id: hid.as_str().to_owned(),
                status: "offline".to_owned(),
            });
        }
    }
    let mut offline_workers: Vec<String> = Vec::new();
    {
        let mut wmap = state.worker_to_host.write().await;
        for wid in &owned_workers {
            if wmap.get(wid).is_some_and(|(owner, _)| *owner == conn_id) {
                wmap.remove(wid);
                offline_workers.push(wid.as_str().to_owned());
            }
        }
    }
    if offline_host.is_some() || !offline_workers.is_empty() {
        let runtime = Arc::clone(&state.runtime);
        let conn_id_str = conn_id.to_string();
        // Guard every offline write with the connection epoch: a reconnecting host
        // may already have written `online` for the same host/worker, and a stale
        // cleanup from this old socket must never clobber it.
        if let Some(hid) = offline_host {
            let _ = runtime
                .set_host_status_if_conn(&hid, NodeStatus::Offline, &conn_id_str)
                .await;
        }
        for wid in offline_workers {
            let _ = runtime
                .set_worker_status_if_conn(&wid, NodeStatus::Offline, &conn_id_str)
                .await;
        }
    }
    drop(out_tx);
    writer_handle.abort();
}

async fn handle_claim_task(
    state: &Arc<MasterState>,
    out_tx: &mpsc::Sender<MasterMessage>,
    worker_id: &WorkerId,
    free_slots: u32,
    supported_sources: &[Source],
) {
    let slots = free_slots.clamp(1, 8);
    let ttl = state.config.master.lease_ttl_secs.max(1);
    let now = utc_now_str();
    let mut leased_any = false;

    // The proxy pool has no quota: park every crawl worker instead of handing out tasks
    // that can only fail at the proxy-acquire step.
    if let Some(remaining) = state.proxy_pause_remaining() {
        let retry_after_ms = u64::try_from(remaining.as_millis())
            .unwrap_or(5_000)
            .clamp(1_000, 10_000);
        let _ = out_tx
            .send(MasterMessage::NoTaskAvailable {
                worker_id: worker_id.clone(),
                retry_after_ms,
            })
            .await;
        return;
    }

    // Storage-role workers are reserved for operator storage duties; never lease to them.
    let st_bg = Arc::clone(state);
    let wid_str = worker_id.as_str().to_owned();
    let node_type = st_bg
        .runtime
        .worker_node_type(&wid_str)
        .await
        .ok()
        .flatten();
    let storage_role = node_type.as_deref() == Some("storage");
    if storage_role {
        let _ = out_tx
            .send(MasterMessage::NoTaskAvailable {
                worker_id: worker_id.clone(),
                retry_after_ms: 2_000,
            })
            .await;
        return;
    }

    let (shard_width, shard_rot, shard_gen) = {
        let cfg = state.live_config.read().unwrap_or_else(|e| e.into_inner());
        (
            cfg.crawl.shard_width as usize,
            cfg.crawl.shard_rotation_minutes,
            cfg.crawl.shard_generation,
        )
    };
    let claim_sources: Vec<Source> = if shard_width > 0 {
        let st_bg = Arc::clone(state);
        let wid_own = worker_id.as_str().to_owned();
        let orig_sources = supported_sources.to_vec();
        filter_sources_by_shard(
            &st_bg.runtime,
            &wid_own,
            &orig_sources,
            shard_width,
            shard_rot,
            shard_gen,
        )
        .await
    } else {
        supported_sources.to_vec()
    };
    // Operator pause: drop disabled sources before leasing. Keeping an empty list would
    // make `lease_next_task` treat it as "no source filter", so the empty guard below matters.
    // The same scan carries the operator's per-source request interval to the host.
    let (claim_sources, rate_limits, exclusive_proxy_sources) = {
        let catalog = Arc::clone(&state.catalog);
        match catalog.list_crawl_sources().await.map(|rows| {
            let disabled: HashSet<&str> = rows
                .iter()
                .filter(|row| !row.enabled)
                .map(|row| row.source.as_str())
                .collect();
            let rates: HashMap<String, u64> = rows
                .iter()
                .filter(|row| row.rate_ms > 0)
                .map(|row| (row.source.clone(), row.rate_ms))
                .collect();
            let exclusive: HashSet<String> = rows
                .iter()
                .filter(|row| row.lease_per_worker)
                .map(|row| row.source.clone())
                .collect();
            let candidates = if claim_sources.is_empty() {
                // Empty historically means "all sources"; expand it so pauses still apply.
                Source::ALL.to_vec()
            } else {
                claim_sources
            };
            let sources = candidates
                .into_iter()
                .filter(|source| !disabled.contains(source.as_str()))
                .collect::<Vec<_>>();
            (sources, rates, exclusive)
        }) {
            Ok(result) => result,
            Err(err) => {
                // Fail closed: without the pause/rate/exclusive-proxy view we would lease
                // tasks from operator-paused sources and silently drop their constraints.
                warn!(error = %err, "crawl source pause filter failed; withholding tasks");
                let _ = out_tx
                    .send(MasterMessage::NoTaskAvailable {
                        worker_id: worker_id.clone(),
                        retry_after_ms: 2_000,
                    })
                    .await;
                return;
            }
        }
    };
    if claim_sources.is_empty() {
        let _ = out_tx
            .send(MasterMessage::NoTaskAvailable {
                worker_id: worker_id.clone(),
                retry_after_ms: 2_000,
            })
            .await;
        return;
    }

    // Pacing gate: when the daily proxy budget is out of tokens, keep proxy-required
    // tasks pending instead of leasing them for a guaranteed deferral. The broker is
    // still the authoritative check; this only avoids pointless leases.
    let allow_proxy = state
        .daily_budget
        .allow_claim(crate::budget::now_from_clock(state.clock.as_ref()));

    for _ in 0..slots {
        let st_bg = Arc::clone(state);
        let wid_str = worker_id.as_str().to_owned();
        let srcs = claim_sources.clone();
        let now_bg = now.clone();
        let Ok(Some(leased)) = st_bg
            .runtime
            .lease_next_task_with_policy(&wid_str, &srcs, ttl, &now_bg, allow_proxy)
            .await
        else {
            break;
        };
        if let (Ok(created), Ok(leased_at)) = (
            glass_core::db::parse_utc_str(&leased.created_at),
            glass_core::db::parse_utc_str(&now),
        ) {
            let wait_secs = (leased_at - created).num_milliseconds().max(0) as f64 / 1000.0;
            state.metrics.record_queue_wait(wait_secs);
        }
        let Ok(payload) = serde_json::from_str::<TaskPayload>(&leased.payload_json) else {
            warn!(task_id = leased.id, "invalid stored TaskPayload JSON");
            let runtime = Arc::clone(&state.runtime);
            let wid_str = worker_id.as_str().to_owned();
            let tid = leased.id;
            let _ = runtime
                .fail_or_requeue_task(tid, &wid_str, "malformed task payload JSON", None)
                .await;
            continue;
        };
        let task_type = match leased.task_type.as_str() {
            "detail_batch" => TaskType::DetailBatch,
            "warmup" => TaskType::Warmup,
            "check_active" => TaskType::CheckActive,
            _ => TaskType::List,
        };
        let credential_id = leased
            .credential_id
            .as_deref()
            .and_then(|s| glass_proto::CredentialId::try_new(s.to_owned()).ok());
        let rate_ms = rate_limits.get(&leased.source).copied();
        let lease_per_worker = exclusive_proxy_sources.contains(&leased.source);
        let lane = leased
            .dedupe_key
            .as_deref()
            .and_then(|key| key.split(':').next())
            .filter(|lane| !lane.is_empty())
            .map(str::to_owned);

        let assign = MasterMessage::AssignTask(TaskAssignment {
            task_id: TaskId(u64::try_from(leased.id).unwrap_or(0)),
            worker_id: worker_id.clone(),
            task_type,
            payload,
            credential_id,
            lease_expires_at: leased.lease_expires_at,
            require_proxy: leased.require_proxy,
            rate_ms,
            lease_per_worker,
            lane,
        });
        if out_tx.send(assign).await.is_err() {
            // The host connection is gone before the assignment reached it; return the
            // lease so another worker can take the task instead of waiting for the TTL.
            let runtime = Arc::clone(&state.runtime);
            let wid = worker_id.as_str().to_owned();
            let tid = leased.id;
            let _ = runtime.release_lease(tid, &wid).await;
            return;
        }
        leased_any = true;
    }

    if !leased_any {
        let _ = out_tx
            .send(MasterMessage::NoTaskAvailable {
                worker_id: worker_id.clone(),
                retry_after_ms: 1500,
            })
            .await;
    }
}

pub(crate) async fn load_decrypted_credential(
    state: &MasterState,
    credential_id: &glass_proto::CredentialId,
) -> Option<CredentialPayload> {
    let row = state
        .catalog
        .get_credential(credential_id.as_str())
        .await
        .ok()
        .flatten()?;
    let plaintext = state.cipher.decrypt(&row.ciphertext).ok()?;
    let secret: CredentialSecret = serde_json::from_slice(&plaintext).ok()?;
    Some(CredentialPayload {
        credential_id: credential_id.clone(),
        version: row.version,
        secret,
    })
}

async fn record_task_metric(
    state: &MasterState,
    task_id: i64,
    source: &str,
    status: &str,
    duration_ms: u64,
) {
    let task_type = state
        .runtime
        .task_info(task_id)
        .await
        .ok()
        .flatten()
        .map(|(task_type, _, _)| task_type)
        .unwrap_or_else(|| "unknown".to_owned());
    state
        .metrics
        .record_task(source, &task_type, status, duration_ms);
}

async fn record_source_health_signal(
    state: &MasterState,
    source: &str,
    signal: SourceHealthSignal,
    now: &str,
) {
    if let Err(err) = state
        .runtime
        .record_source_health(source, &signal, now)
        .await
    {
        warn!(source, error = %err, "record source health failed");
    }
}

/// Results at or above this wall time are labelled slow in the master log.
const SLOW_TASK_LOG_MS: u64 = 10_000;
/// Results at or above this wall time are logged at WARN.
const SLOW_TASK_WARN_MS: u64 = 30_000;
/// Short source pause after an egress-scoped block while the host rotates its proxy lease.
const EGRESS_BLOCK_COOLDOWN_SECS: u64 = 60;
/// Deferred batch items are retried this many seconds later on a fresh task/lease.
///
/// Long enough to leave the egress that deferred them and to avoid racing back onto
/// the same saturated lease, short enough to still beat the next hourly sweep.
const DEFERRED_RETRY_SECS: i64 = 120;
/// Catalog-level deferral for deferred items. The retry task starts after
/// [`DEFERRED_RETRY_SECS`]; until it finishes the staleness lanes must not re-enqueue
/// the same rows (they would never mark `last_detail_check` and loop every 15s).
const DEFERRED_RETRY_DEFER_SECS: i64 = 600;
/// Cap on deferred-retry generations: one quick retry, then the 10-minute catalog
/// deferral and the next scheduled sweep take over. Deeper ladders mostly re-fetch
/// the same slow items with a new proxy IP and then drop them at the cap.
const DEFERRED_RETRY_MAX_DEPTH: u8 = 1;

/// Applies a completed/failed `TaskResult` to `catalog.db` and `runtime.db`.
///
/// # Errors
///
/// Returns an error string if storage persistence fails.
pub async fn apply_task_result(state: &MasterState, result: &TaskResult) -> Result<(), String> {
    apply_task_result_at(state, result, &utc_now_str()).await
}

/// Applies a task result at an explicit UTC timestamp.
///
/// The clock is a parameter so tests can drive the source-health window without sleeping.
///
/// # Errors
///
/// Returns an error string if storage persistence fails.
pub async fn apply_task_result_at(
    state: &MasterState,
    result: &TaskResult,
    now: &str,
) -> Result<(), String> {
    let task_id_i64 = i64::try_from(result.task_id.0).unwrap_or(i64::MAX);
    if result.duration_ms >= SLOW_TASK_LOG_MS {
        let outcome = match &result.outcome {
            TaskOutcome::Ok => "ok",
            TaskOutcome::Blocked { .. } => "blocked",
            TaskOutcome::AuthExpired => "auth_expired",
            TaskOutcome::Error { .. } => "error",
        };
        if result.duration_ms >= SLOW_TASK_WARN_MS {
            warn!(
                task_id = task_id_i64,
                worker_id = %result.worker_id,
                duration_ms = result.duration_ms,
                items_count = result.items_count,
                outcome,
                "slow crawl task reported"
            );
        } else {
            info!(
                task_id = task_id_i64,
                worker_id = %result.worker_id,
                duration_ms = result.duration_ms,
                items_count = result.items_count,
                outcome,
                "slow crawl task reported"
            );
        }
    }

    match &result.outcome {
        TaskOutcome::Ok => {
            let batch = task_batch(state, task_id_i64).await;

            // The task must still be leased by the reporting worker: a stale or duplicate
            // SubmitResult must not write into `catalog.db` before `complete_task` rejects it.
            let owned = state
                .runtime
                .task_is_leased_by(task_id_i64, result.worker_id.as_str())
                .await
                .map_err(|e| e.to_string())?;
            if !owned {
                warn!(
                    task_id = task_id_i64,
                    worker_id = %result.worker_id,
                    "ignoring stale SubmitResult for unowned or already-finished task"
                );
                return Ok(());
            }
            // Clear the previous attempt's batch backoff before ingesting. Deferred ids
            // are re-deferred below (requeue_deferred_items); clearing afterwards would
            // erase that deferral and let the staleness lanes loop on the same rows.
            if let Some(batch) = batch.as_ref() {
                clear_batch_retry(state, batch).await;
            }

            // Persist crawl output before completing the task. Completing first and then
            // failing the catalog write would permanently mark the task done while its
            // records are silently lost; reordering makes the catalog write retryable.
            let backfill_info = crate::backfill::list_task_info(state, task_id_i64).await;
            let mut backfill_new = 0usize;
            let mut valid_pages = 0u32;
            let mut list_records: Option<Vec<Value>> = None;
            let mut ev_source = String::new();
            let mut ev_game = String::new();
            if !result.payload_json.trim().is_empty()
                && let Ok(val) = serde_json::from_str::<Value>(&result.payload_json)
            {
                let source_str = val
                    .get("source")
                    .and_then(Value::as_str)
                    .unwrap_or_else(|| Source::DemoMarket.as_str())
                    .to_owned();
                let game_id = val
                    .get("game_id")
                    .and_then(Value::as_str)
                    .unwrap_or("demo")
                    .to_owned();
                ev_source = source_str.clone();
                ev_game = game_id.clone();

                let ingested: Result<IngestStats, String> = async {
                    let mut stats = IngestStats::default();
                    if let Some(records) = val.get("records").and_then(Value::as_array) {
                        if let Some(info) = backfill_info.as_ref() {
                            let ids = crate::backfill::record_product_ids(records);
                            backfill_new = crate::backfill::count_new(state, info, &ids).await;
                        }
                        stats
                            .add(ingest_list_records(state, &source_str, &game_id, records).await?);
                        list_records = Some(records.clone());
                    }
                    if let Some(details) = val.get("details").and_then(Value::as_array) {
                        stats.add(ingest_details(state, &source_str, &game_id, details).await?);
                    }
                    if let Some(inactive) = val.get("inactive_ids").and_then(Value::as_array) {
                        let ids: Vec<String> = inactive
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect();
                        stats.inactive = stats
                            .inactive
                            .saturating_add(u32::try_from(ids.len()).unwrap_or(u32::MAX));
                        state
                            .catalog
                            .mark_accounts_inactive(&source_str, &ids)
                            .await
                            .map_err(|e| e.to_string())?;
                    }
                    if val
                        .get("check_only")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                        && let Some(active) = val.get("active_ids").and_then(Value::as_array)
                    {
                        let ids: Vec<String> = active
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect();
                        stats.accepted = stats
                            .accepted
                            .saturating_add(u32::try_from(ids.len()).unwrap_or(u32::MAX));
                        state
                            .catalog
                            .mark_accounts_checked(&source_str, &ids)
                            .await
                            .map_err(|e| e.to_string())?;
                    }
                    if let Some(deferred) = val.get("deferred_ids").and_then(Value::as_array) {
                        let ids: Vec<String> = deferred
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect();
                        requeue_deferred_items(state, task_id_i64, &source_str, &game_id, &ids)
                            .await;
                    }
                    Ok(stats)
                }
                .await;
                if let Err(err) = &ingested {
                    // Keep the task retryable: requeue with the catalog error instead of
                    // completing a task whose records never reached `catalog.db`.
                    warn!(
                        task_id = task_id_i64,
                        worker_id = %result.worker_id,
                        error = %err,
                        "catalog ingest failed; requeueing task"
                    );
                    state
                        .runtime
                        .fail_or_requeue_task(
                            task_id_i64,
                            result.worker_id.as_str(),
                            &format!("catalog ingest failed: {err}"),
                            None,
                        )
                        .await
                        .map_err(|e| e.to_string())?;
                    record_source_health_signal(
                        state,
                        &source_str,
                        SourceHealthSignal::Failure {
                            reason: "fatal".to_owned(),
                        },
                        now,
                    )
                    .await;
                    return Ok(());
                }
                let ingest_stats = ingested.unwrap_or_default();
                valid_pages = ingest_stats.valid_pages();
                tracing::debug!(
                    accepted = ingest_stats.accepted,
                    rejected = ingest_stats.rejected,
                    inactive = ingest_stats.inactive,
                    "crawl ingest stats"
                );
                let _ = state.runtime.clear_block_cooldown(&source_str).await;
            }

            let accepted = state
                .runtime
                .complete_task(
                    task_id_i64,
                    result.worker_id.as_str(),
                    result.duration_ms,
                    &result.payload_json,
                )
                .await
                .map_err(|e| e.to_string())?;
            if !accepted {
                warn!(
                    task_id = task_id_i64,
                    worker_id = %result.worker_id,
                    "ignoring stale SubmitResult for unowned or already-finished task"
                );
                return Ok(());
            }
            match backfill_info.as_ref() {
                Some(info) => {
                    let records = list_records.unwrap_or_default();
                    crate::backfill::on_list_result(state, info, &records, backfill_new).await;
                }
                None => enqueue_next_list_page(state, task_id_i64, &result.payload_json).await,
            }

            // The payload is only needed for ingestion; keep a compact summary in the queue so
            // runtime.db does not carry hundreds of kilobytes per finished task for a week.
            if let Err(err) = state
                .runtime
                .set_task_result_summary(task_id_i64, &result_summary(&result.payload_json))
                .await
            {
                warn!(task_id = task_id_i64, error = %err, "compact task result failed");
            }

            // Record the successful attempt's phase timing so the task detail view has
            // the same breakdown as failures.
            let ok_entry = build_error_attempt_entry(result, "ok", "", now);
            if let Err(err) = state
                .runtime
                .append_task_attempt(task_id_i64, &ok_entry)
                .await
            {
                warn!(task_id = task_id_i64, error = %err, "record task attempt timing failed");
            }

            if ev_source.is_empty() {
                ev_source = task_source_or_empty(state, task_id_i64).await;
            }
            if !ev_source.is_empty() {
                record_source_health_signal(state, &ev_source, SourceHealthSignal::Success, now)
                    .await;
            }
            record_task_completion(
                state,
                task_id_i64,
                result,
                ev_source,
                ev_game,
                "ok",
                result.items_count,
                valid_pages,
                0,
            )
            .await;
        }
        outcome => {
            struct FailureTransition {
                label: &'static str,
                message: String,
                delay_secs: i64,
                preserve_attempts: bool,
                retry_after_secs: u64,
                record_block: Option<bool>,
            }
            let tr = match outcome {
                TaskOutcome::Blocked {
                    retry_after_secs,
                    egress_scoped,
                } => FailureTransition {
                    label: "blocked",
                    message: "blocked by upstream".to_owned(),
                    delay_secs: i64::try_from((*retry_after_secs).max(30)).unwrap_or(120),
                    preserve_attempts: true,
                    retry_after_secs: *retry_after_secs,
                    record_block: Some(*egress_scoped),
                },
                TaskOutcome::AuthExpired => FailureTransition {
                    label: "auth_expired",
                    message: "credential expired".to_owned(),
                    delay_secs: 60,
                    preserve_attempts: false,
                    retry_after_secs: 0,
                    record_block: None,
                },
                TaskOutcome::Error { message } => {
                    let policy = error_policy(message);
                    if policy.pause_pool {
                        // Stop scheduling entirely for 10 minutes; after the pause expires the
                        // next proxy failure will pause again until the quota is restored.
                        state.pause_proxy_pool(600);
                    }
                    FailureTransition {
                        label: "error",
                        message: glass_core::redact::redact_proxy(message),
                        delay_secs: policy.delay_secs,
                        preserve_attempts: policy.preserve_attempts,
                        retry_after_secs: 0,
                        record_block: None,
                    }
                }
                TaskOutcome::Ok => unreachable!(),
            };
            let batch = task_batch(state, task_id_i64).await;
            let nb = add_seconds_utc(now, tr.delay_secs).ok();
            let err_entry = build_error_attempt_entry(result, tr.label, &tr.message, now);
            let status = if tr.preserve_attempts {
                state
                    .runtime
                    .requeue_blocked_task_with_context(
                        task_id_i64,
                        result.worker_id.as_str(),
                        &tr.message,
                        nb.as_deref(),
                        Some(&err_entry),
                    )
                    .await
            } else {
                state
                    .runtime
                    .fail_or_requeue_task_with_context(
                        task_id_i64,
                        result.worker_id.as_str(),
                        &tr.message,
                        nb.as_deref(),
                        Some(&err_entry),
                    )
                    .await
            }
            .map_err(|e| e.to_string())?;
            if status == TaskStatus::Cancelled {
                if tr.record_block.is_some() {
                    warn!(
                        task_id = task_id_i64,
                        worker_id = %result.worker_id,
                        "ignoring stale Blocked SubmitResult"
                    );
                }
                return Ok(());
            }
            if let Some(batch) = batch.as_ref() {
                defer_batch_retry(state, batch).await;
            }
            let src = task_source_or_empty(state, task_id_i64).await;
            // Arm-tagged blocks belong to the adaptive experiment: isolate the
            // egress and let the controller lower the site ceiling after multi-IP
            // confirmation. A single arm's block must not cool down both arms.
            let arm_tagged = result
                .timing
                .as_ref()
                .or(result.error_context.as_ref())
                .and_then(|ctx| ctx.experiment_arm.as_deref())
                .is_some();
            if !src.is_empty() {
                let health_signal = match &result.outcome {
                    TaskOutcome::Blocked {
                        egress_scoped: false,
                        ..
                    } if !arm_tagged => Some(SourceHealthSignal::Failure {
                        reason: "blocked".to_owned(),
                    }),
                    TaskOutcome::AuthExpired => Some(SourceHealthSignal::AuthExpired),
                    TaskOutcome::Error { .. } => match result
                        .error_context
                        .as_ref()
                        .and_then(|ctx| ctx.error_kind.as_deref())
                    {
                        Some("fatal") => Some(SourceHealthSignal::Failure {
                            reason: "fatal".to_owned(),
                        }),
                        Some("blocked") if !arm_tagged => Some(SourceHealthSignal::Failure {
                            reason: "blocked".to_owned(),
                        }),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(signal) = health_signal {
                    record_source_health_signal(state, &src, signal, now).await;
                }
            }
            if let Some(egress_scoped) = tr.record_block
                && !src.is_empty()
            {
                if arm_tagged {
                    // Adaptive experiment blocks pause the source briefly while the
                    // host rotates its lease, but stay below the source cooldown.
                    let _ = state
                        .runtime
                        .record_egress_block(&src, EGRESS_BLOCK_COOLDOWN_SECS, now)
                        .await;
                } else if !egress_scoped {
                    let cooldown = state
                        .live_config
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .clamp_block_cooldown(tr.retry_after_secs);
                    let _ = state
                        .runtime
                        .record_block_cooldown(&src, cooldown, now)
                        .await;
                }
                // A plain egress-scoped block is handled by the host: it
                // quarantines the lease and fetches a fresh IP. Pausing the whole
                // source here would idle healthy egresses.
            }
            record_task_completion(
                state,
                task_id_i64,
                result,
                src,
                String::new(),
                tr.label,
                0,
                0,
                tr.retry_after_secs,
            )
            .await;
        }
    }
    Ok(())
}

async fn ensure_owned_worker(
    owned_workers: &[WorkerId],
    out_tx: &mpsc::Sender<MasterMessage>,
    worker_id: &WorkerId,
) -> bool {
    if owned_workers.contains(worker_id) {
        return true;
    }
    let _ = out_tx
        .send(MasterMessage::Error {
            code: 403,
            message: format!("worker {worker_id} is not registered on this connection"),
        })
        .await;
    false
}

#[inline]
async fn task_source_or_empty(state: &MasterState, task_id: i64) -> String {
    state
        .runtime
        .task_source(task_id)
        .await
        .ok()
        .flatten()
        .unwrap_or_default()
}

#[allow(clippy::too_many_arguments)]
async fn record_task_completion(
    state: &MasterState,
    task_id: i64,
    result: &TaskResult,
    source: String,
    game_id: String,
    outcome: &str,
    items_count: u32,
    valid_pages: u32,
    retry_after_secs: u64,
) {
    record_task_metric(state, task_id, &source, outcome, result.duration_ms).await;
    // `crawl_events.task_type` feeds the diagnostics lane/task-type breakdown; the
    // completion path only carries the id, so read the type from the task row.
    let task_type = state
        .runtime
        .task_type(task_id)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| "task".to_owned());
    let context = result.timing.as_ref().or(result.error_context.as_ref());
    state.telemetry_batcher.push_crawl_event(CrawlEventRow {
        source,
        task_type,
        game_id,
        worker_id: result.worker_id.as_str().to_owned(),
        outcome: outcome.to_owned(),
        duration_ms: result.duration_ms,
        items_count,
        retry_after_secs,
        lease_id: context.and_then(|ctx| ctx.lease_id.clone()),
        egress: context.and_then(|ctx| ctx.egress.clone()),
        experiment_arm: context.and_then(|ctx| ctx.experiment_arm.clone()),
        ceiling_interval_ms: context.and_then(|ctx| ctx.ceiling_interval_ms),
        raw_pages: context.map_or(0, |ctx| ctx.raw_pages),
        valid_pages,
    });
    state.emit_event(MasterEvent::TaskCompleted {
        task_id,
        worker_id: result.worker_id.as_str().to_owned(),
        outcome: outcome.to_owned(),
        items_count,
    });
}

fn build_error_attempt_entry(
    result: &TaskResult,
    outcome: &str,
    message: &str,
    now: &str,
) -> Value {
    use serde_json::json;

    let mut map = serde_json::Map::new();
    map.insert("outcome".to_owned(), json!(outcome));
    map.insert("at".to_owned(), json!(now));
    map.insert("worker_id".to_owned(), json!(result.worker_id.as_str()));
    map.insert("duration_ms".to_owned(), json!(result.duration_ms));
    map.insert(
        "message".to_owned(),
        json!(glass_core::redact::redact_proxy(message)),
    );
    if let Some(ctx) = result.timing.as_ref().or(result.error_context.as_ref()) {
        if let Some(kind) = ctx.error_kind.as_deref() {
            map.insert("error_kind".to_owned(), json!(kind));
        }
        if let Some(phase) = ctx.phase.as_deref() {
            map.insert("phase".to_owned(), json!(phase));
        }
        map.insert("proxy_used".to_owned(), json!(ctx.proxy_used));
        if let Some(egress) = ctx.egress.as_deref() {
            map.insert(
                "egress".to_owned(),
                json!(glass_core::redact::redact_proxy(egress)),
            );
        }
        if let Some(lease_id) = ctx.lease_id.as_deref() {
            map.insert("lease_id".to_owned(), json!(lease_id));
        }
        if let Some(item_id) = ctx.failed_item_id.as_deref() {
            map.insert("failed_item_id".to_owned(), json!(item_id));
        }
        if let Some(signal) = ctx.signal.as_deref() {
            map.insert("signal".to_owned(), json!(signal));
        }
        map.insert("proxy_wait_ms".to_owned(), json!(ctx.proxy_wait_ms));
        map.insert("rate_wait_ms".to_owned(), json!(ctx.rate_wait_ms));
        map.insert("warm_ms".to_owned(), json!(ctx.warm_ms));
        map.insert("fetch_ms".to_owned(), json!(ctx.fetch_ms));
    }
    Value::Object(map)
}

/// Follows a non-empty list page with the next page (deduped per page), bounded by
/// `crawl.max_pages` from the live config so deep catalogs cannot produce unbounded
/// crawl chains.
async fn enqueue_next_list_page(state: &MasterState, task_id: i64, result_json: &str) {
    let Some((task_type, payload_json, _attempts)) =
        state.runtime.task_info(task_id).await.ok().flatten()
    else {
        return;
    };
    if task_type != "list" {
        return;
    }
    let Ok(TaskPayload::List {
        source,
        game_id,
        platform,
        page,
        mode,
    }) = serde_json::from_str::<TaskPayload>(&payload_json)
    else {
        return;
    };
    let max_pages = state
        .live_config
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .crawl
        .max_pages
        .clamp(1, 100);
    // Backfill jobs advance their own page cursor; do not race them.
    if mode == "backfill" || page >= max_pages {
        return;
    }
    let records_empty = serde_json::from_str::<Value>(result_json)
        .ok()
        .and_then(|value| {
            value
                .get("records")
                .and_then(Value::as_array)
                .map(Vec::is_empty)
        })
        .unwrap_or(true);
    if records_empty {
        return;
    }

    let source_slug = source.as_str().to_owned();
    let next_page = page + 1;
    let payload = TaskPayload::List {
        source,
        game_id: game_id.clone(),
        platform: platform.clone(),
        page: next_page,
        mode,
    };
    let Ok(payload_json) = serde_json::to_string(&payload) else {
        return;
    };
    let (credential_id, require_proxy) = state
        .runtime
        .task_binding(task_id)
        .await
        .ok()
        .flatten()
        .unwrap_or((None, false));
    let task = NewTask {
        task_type: TaskType::List,
        dedupe_key: Some(format!(
            "list:{source_slug}:{game_id}:{platform}:p{next_page}"
        )),
        source: source_slug,
        target_key: format!("{game_id}:{platform}"),
        payload_json,
        priority: 10,
        credential_id,
        max_attempts: 3,
        not_before: None,
        require_proxy,
    };
    if let Err(err) = state.runtime.enqueue_task(&task).await {
        warn!(error = %err, "failed enqueueing next list page");
    }
}

/// Detail/check batch bound to a task row, used for per-account retry backoff.
struct TaskBatch {
    task_type: String,
    source: String,
    product_ids: Vec<String>,
    attempts: i64,
}

async fn task_batch(state: &MasterState, task_id: i64) -> Option<TaskBatch> {
    let (task_type, payload_json, attempts) =
        state.runtime.task_info(task_id).await.ok().flatten()?;
    let TaskPayload::DetailBatch {
        source,
        product_ids,
        ..
    } = serde_json::from_str::<TaskPayload>(&payload_json).ok()?
    else {
        return None;
    };
    Some(TaskBatch {
        task_type,
        source: source.as_str().to_owned(),
        product_ids,
        attempts,
    })
}

/// Re-enqueues batch items the host deferred because its proxy lease was about to expire.
///
/// A deferred item was never fetched, so it keeps its stale/missing state. For
/// `check_active` tasks the 6-hour lane only covers favorites and the weekly sweep is
/// up to seven days away, so without this retry the item would silently escape
/// revalidation. A fresh task gets a fresh lease; `not_before` avoids immediately
/// racing back onto the same expiring egress.
async fn requeue_deferred_items(
    state: &MasterState,
    task_id: i64,
    source: &str,
    game_id: &str,
    product_ids: &[String],
) {
    let Some(first) = product_ids.first() else {
        return;
    };
    let Ok(Some((task_type, _, _))) = state.runtime.task_info(task_id).await else {
        return;
    };
    let task_type_enum = match task_type.as_str() {
        "check_active" => TaskType::CheckActive,
        "detail_batch" => TaskType::DetailBatch,
        _ => return,
    };
    let depth = state
        .runtime
        .task_dedupe_key(task_id)
        .await
        .ok()
        .flatten()
        .and_then(|key| deferred_retry_depth(&key))
        .unwrap_or(0);
    if depth >= DEFERRED_RETRY_MAX_DEPTH {
        warn!(
            task_id,
            source,
            game_id,
            product_ids = product_ids.len(),
            "deferred batch retry depth exhausted"
        );
        return;
    }
    let Ok(parsed_source) = Source::parse_str(source) else {
        return;
    };
    let payload = TaskPayload::DetailBatch {
        source: parsed_source,
        game_id: game_id.to_owned(),
        product_ids: product_ids.to_vec(),
    };
    let Ok(payload_json) = serde_json::to_string(&payload) else {
        return;
    };
    let Ok(not_before) = add_seconds_utc(&utc_now_str(), DEFERRED_RETRY_SECS) else {
        return;
    };
    let binding = state.runtime.task_binding(task_id).await.ok().flatten();
    let credential_id = binding.as_ref().and_then(|(cred, _)| cred.clone());
    let require_proxy = binding.is_some_and(|(_, require_proxy)| require_proxy);
    let task = NewTask {
        task_type: task_type_enum,
        dedupe_key: Some(format!(
            "deferred:r{}:{task_type}:{source}:{game_id}:{first}",
            depth + 1
        )),
        source: source.to_owned(),
        target_key: format!("{source}:{game_id}"),
        payload_json,
        priority: if task_type_enum == TaskType::CheckActive {
            5
        } else {
            20
        },
        credential_id,
        max_attempts: 3,
        not_before: Some(not_before),
        require_proxy,
    };
    if let Err(err) = state.runtime.batch_enqueue_tasks(&[task]).await {
        warn!(task_id, source, error = %err, "enqueue deferred retry failed");
    }
    // Deferred items never update `last_detail_check` / the detail row, so the
    // missing-detail and hourly small-pool lanes would select them again on the very
    // next pass — duplicating the batch while the retry is still in flight. Defer the
    // catalog rows until the retry task has had time to run.
    let retry_after = add_seconds_utc(&utc_now_str(), DEFERRED_RETRY_DEFER_SECS).ok();
    let deferred = match task_type_enum {
        TaskType::CheckActive => {
            state
                .catalog
                .defer_check_retry(source, product_ids, retry_after.as_deref())
                .await
        }
        TaskType::DetailBatch => {
            state
                .catalog
                .defer_detail_retry(source, product_ids, retry_after.as_deref())
                .await
        }
        _ => return,
    };
    if let Err(err) = deferred {
        warn!(task_id, source, error = %err, "defer deferred batch items failed");
    }
}

/// Returns the retry generation encoded in a `deferred:rN:...` dedupe key.
fn deferred_retry_depth(key: &str) -> Option<u8> {
    key.strip_prefix("deferred:r")
        .and_then(|rest| rest.split(':').next())
        .and_then(|depth| depth.parse().ok())
}

/// Exponentially defers failed batch products (10 min doubling, capped at 6h) so the
/// same first rows cannot starve the queue pass after pass.
async fn defer_batch_retry(state: &MasterState, batch: &TaskBatch) {
    let exp = batch.attempts.saturating_sub(1).clamp(0, 6);
    let delay_secs = (600_i64 << exp).min(6 * 3600);
    let Ok(retry_after) = add_seconds_utc(&utc_now_str(), delay_secs) else {
        return;
    };
    let result = match batch.task_type.as_str() {
        "detail_batch" => {
            state
                .catalog
                .defer_detail_retry(&batch.source, &batch.product_ids, Some(&retry_after))
                .await
        }
        "check_active" => {
            state
                .catalog
                .defer_check_retry(&batch.source, &batch.product_ids, Some(&retry_after))
                .await
        }
        _ => return,
    };
    if let Err(err) = result {
        warn!(error = %err, task_type = %batch.task_type, "failed to defer batch retry");
    }
}

async fn clear_batch_retry(state: &MasterState, batch: &TaskBatch) {
    let result = match batch.task_type.as_str() {
        "detail_batch" => {
            state
                .catalog
                .defer_detail_retry(&batch.source, &batch.product_ids, None)
                .await
        }
        "check_active" => {
            state
                .catalog
                .defer_check_retry(&batch.source, &batch.product_ids, None)
                .await
        }
        _ => return,
    };
    if let Err(err) = result {
        warn!(error = %err, task_type = %batch.task_type, "failed to clear batch retry");
    }
}

/// Compacts a task result payload into `{"records": 20, "details": 3, ...}`.
fn result_summary(raw: &str) -> String {
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return "{}".to_owned();
    };
    let Some(object) = value.as_object() else {
        return "{}".to_owned();
    };
    let mut summary = serde_json::Map::new();
    for (key, value) in object {
        let shaped = match value {
            Value::Array(items) => serde_json::json!(items.len()),
            Value::Object(map) => serde_json::json!(map.len()),
            other => other.clone(),
        };
        summary.insert(key.clone(), shaped);
    }
    Value::Object(summary).to_string()
}

/// Records accepted, rejected, or retired by catalog ingest for one task.
#[derive(Debug, Default, Clone, Copy)]
struct IngestStats {
    accepted: u32,
    rejected: u32,
    inactive: u32,
}

impl IngestStats {
    fn add(&mut self, other: Self) {
        self.accepted = self.accepted.saturating_add(other.accepted);
        self.rejected = self.rejected.saturating_add(other.rejected);
        self.inactive = self.inactive.saturating_add(other.inactive);
    }

    fn valid_pages(self) -> u32 {
        self.accepted.saturating_add(self.inactive)
    }
}

async fn ingest_list_records(
    state: &MasterState,
    source: &str,
    game_id: &str,
    records: &[Value],
) -> Result<IngestStats, String> {
    let parser = glass_core::parser::default_parser();
    let mut upserts = Vec::with_capacity(records.len());
    let mut implausible_ids: Vec<String> = Vec::new();
    let mut accepted = 0u32;
    for rec in records {
        let Some(item) = parser.parse_list_record(rec) else {
            continue;
        };
        // Sentinel asks are not inventory; they must not poison price aggregates.
        if item
            .price
            .is_some_and(|price| !glass_core::price::is_sane_listing_price(price))
        {
            implausible_ids.push(item.product_id);
            continue;
        }
        accepted = accepted.saturating_add(1);
        upserts.push(AccountUpsert {
            source: source.to_owned(),
            game_id: game_id.to_owned(),
            product_id: item.product_id,
            title: item.title,
            price: item.price,
            raw_data: serde_json::to_string(rec).unwrap_or_else(|_| "{}".to_owned()),
            tags: (!item.tags.is_empty()).then(|| {
                item.tags.join(
                    "
",
                )
            }),
        });
    }
    state
        .catalog
        .batch_upsert_accounts(&upserts)
        .await
        .map_err(|e| e.to_string())?;
    // A sentinel price on an already-stored row means the listing is no longer real
    // inventory: retire it instead of refreshing it.
    if !implausible_ids.is_empty() {
        state
            .catalog
            .mark_accounts_inactive(source, &implausible_ids)
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(IngestStats {
        accepted,
        rejected: u32::try_from(implausible_ids.len()).unwrap_or(u32::MAX),
        inactive: 0,
    })
}

async fn ingest_details(
    state: &MasterState,
    source_str: &str,
    game_id: &str,
    details: &[Value],
) -> Result<IngestStats, String> {
    let source = Source::parse_str(source_str).unwrap_or(Source::DemoMarket);
    let parser = glass_core::parser::default_parser();
    let mut entries = Vec::with_capacity(details.len());
    let mut product_ids = Vec::with_capacity(details.len());
    for entry in details {
        let Some(product_id) = entry.get("product_id").and_then(Value::as_str) else {
            continue;
        };
        let Some(detail_val) = entry.get("detail") else {
            continue;
        };
        entries.push((product_id, detail_val));
        product_ids.push(product_id);
    }
    if entries.is_empty() {
        return Ok(IngestStats {
            accepted: 0,
            rejected: u32::try_from(details.len()).unwrap_or(u32::MAX),
            inactive: 0,
        });
    }

    let account_ids = state
        .catalog
        .get_account_ids_by_product_ids(source_str, &product_ids)
        .await
        .map_err(|e| e.to_string())?;

    let mut detail_upserts = Vec::with_capacity(entries.len());
    let mut raw_upserts = Vec::with_capacity(entries.len());
    for (product_id, detail_val) in entries {
        let Some(&account_id) = account_ids.get(product_id) else {
            continue;
        };
        let parsed = parser.parse(source, game_id, detail_val);
        let storage_val = parsed.to_storage_json();
        let parsed_json = if storage_val.is_object() {
            storage_val.to_string()
        } else {
            "{}".to_owned()
        };
        detail_upserts.push(DetailUpsert {
            account_id,
            parsed_data: parsed_json,
            tags: parsed.detail_tags(),
        });
        // Persist a compressed copy of the raw detail so future parser fixes can
        // re-parse offline. Compression failures never block the live write.
        if let Ok(bytes) = serde_json::to_vec(detail_val)
            && let Ok(payload) = glass_core::db_sea::compress_detail_payload(&bytes)
        {
            raw_upserts.push(SeaDetailRawUpsert {
                account_id,
                payload,
                raw_len: i64::try_from(bytes.len()).unwrap_or(i64::MAX),
            });
        }
    }
    state
        .catalog
        .batch_upsert_details(&detail_upserts)
        .await
        .map_err(|e| e.to_string())?;
    state
        .catalog
        .batch_upsert_detail_raw(&raw_upserts)
        .await
        .map_err(|e| e.to_string())?;
    Ok(IngestStats {
        accepted: u32::try_from(detail_upserts.len()).unwrap_or(u32::MAX),
        rejected: u32::try_from(details.len().saturating_sub(detail_upserts.len()))
            .unwrap_or(u32::MAX),
        inactive: 0,
    })
}

/// Filters a claiming worker's `supported_sources` according to the active Rendezvous Hashing shard plan.
async fn filter_sources_by_shard(
    runtime: &glass_core::db_sea::SeaRuntime,
    worker_id: &str,
    supported_sources: &[Source],
    width: usize,
    rotation_minutes: u64,
    generation: u64,
) -> Vec<Source> {
    if width == 0 {
        return supported_sources.to_vec();
    }
    let Ok(workers) = runtime.list_workers().await else {
        return supported_sources.to_vec();
    };

    let mut eligible: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    let mut exempt = HashSet::new();
    let mut active_non_exempt = HashSet::new();

    for w in &workers {
        if w.status != "online" || w.node_type == "storage" {
            continue;
        }
        if w.ephemeral {
            exempt.insert(w.worker_id.clone());
            continue;
        }
        active_non_exempt.insert(w.worker_id.clone());
        let srcs: Vec<String> = serde_json::from_str(&w.supported_sources_json).unwrap_or_default();
        for src in srcs {
            eligible.entry(src).or_default().push(w.worker_id.clone());
        }
    }

    if !crate::shard::sharding_enabled(width, eligible.len(), active_non_exempt.len()) {
        return supported_sources.to_vec();
    }

    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let epoch = crate::shard::shard_epoch(now_secs, rotation_minutes);
    let plan = crate::shard::ShardPlan {
        shards: crate::shard::build_shards(&eligible, width, epoch, generation),
        exempt,
    };
    supported_sources
        .iter()
        .copied()
        .filter(|src| plan.allows(src.as_str(), worker_id))
        .collect()
}

/// Returns the connected host that already owns `machine_id`, if any.
fn machine_owner_conflict(
    existing: &[(String, String)],
    connected: &HashSet<String>,
    self_host: &str,
    machine_id: &str,
) -> Option<String> {
    existing
        .iter()
        .find(|(host_id, machine)| {
            machine == machine_id && host_id != self_host && connected.contains(host_id)
        })
        .map(|(host_id, _)| host_id.clone())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ErrorPolicy {
    pause_pool: bool,
    preserve_attempts: bool,
    delay_secs: i64,
}

/// Decides how a generic task error affects attempts and proxy scheduling.
fn error_policy(message: &str) -> ErrorPolicy {
    // A per-worker exclusive source that could not get a free egress is not a
    // pool outage: park just this task so other workers keep crawling.
    let exclusive_wait = message.contains("exclusive proxy unavailable");
    // The daily budget pacing out is expected, not an outage: park the task without
    // pausing the pool or burning its attempts.
    let budget_wait = message.contains("proxy budget exhausted");
    // Proxy-pool exhaustion (provider 408 / no remaining quota) is a transient
    // infrastructure outage, not a task failure: park the task without consuming
    // attempts so a dead provider cannot mass-produce dead letters.
    let proxy_unavailable = !exclusive_wait
        && !budget_wait
        && (message.contains("proxy acquire failed")
            || message.contains("无可用余量")
            || message.contains("code=408"));
    // A dead egress is also infrastructure, not task logic: the host already
    // invalidated the lease and the next attempt gets a fresh IP. Preserve the
    // task's attempts so a bad provider batch cannot mass-produce dead letters.
    let proxy_egress =
        !proxy_unavailable && !budget_wait && message.contains("proxy egress failed");
    ErrorPolicy {
        pause_pool: proxy_unavailable,
        preserve_attempts: proxy_unavailable || exclusive_wait || proxy_egress || budget_wait,
        delay_secs: if proxy_unavailable { 300 } else { 30 },
    }
}
