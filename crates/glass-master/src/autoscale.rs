//! Autoscale controller: spawns logical workers when the queue outgrows the fleet
//! and stops workers that stayed idle, following the live config
//! (`/api/config/live`). Runs after every scheduler pass.

use std::sync::Arc;
use std::time::{Duration, Instant};

use glass_proto::{HostId, MasterMessage, ScaleAction, WorkerId};
use tracing::{debug, warn};

use crate::state::MasterState;

/// Runs one autoscale pass; no-op unless `autoscale.enabled`.
pub async fn run(state: &Arc<MasterState>) {
    let config = state
        .live_config
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if !config.autoscale.enabled {
        return;
    }

    let (Ok(queue), Ok(workers), Ok(hosts)) = (
        state.runtime.queue_summary().await,
        state.runtime.list_workers().await,
        state.runtime.list_hosts().await,
    ) else {
        warn!("autoscale could not read runtime state");
        return;
    };

    let now = Instant::now();
    let online: Vec<&glass_core::runtime_models::WorkerRow> = workers
        .iter()
        .filter(|worker| worker.status == "online" && worker.node_type != "storage")
        .collect();
    track_idle(state, &online, now);

    let host_conns = state.hosts.read().await;
    stop_idle(state, &host_conns, &hosts, &online, &config, now).await;
    scale_up(
        state,
        &host_conns,
        &hosts,
        &queue,
        online.len(),
        &config,
        now,
    )
    .await;
}

fn track_idle(
    state: &MasterState,
    online: &[&glass_core::runtime_models::WorkerRow],
    now: Instant,
) {
    let mut idle = state
        .worker_idle_since
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    idle.retain(|worker_id, _| online.iter().any(|worker| &worker.worker_id == worker_id));
    for worker in online {
        if worker.active_tasks == 0 {
            idle.entry(worker.worker_id.clone()).or_insert(now);
        } else {
            idle.remove(&worker.worker_id);
        }
    }
}

async fn stop_idle(
    state: &MasterState,
    host_conns: &std::collections::HashMap<HostId, crate::state::HostConnection>,
    hosts: &[glass_core::runtime_models::HostRow],
    online: &[&glass_core::runtime_models::WorkerRow],
    config: &crate::live_config::LiveConfig,
    now: Instant,
) {
    // Never shrink below the sum of each online host's own `min_workers`: those are
    // physical machines and their minimum worker count is a host-level guarantee.
    let host_floor: usize = hosts
        .iter()
        .filter(|host| host.status == "online")
        .map(|host| usize::try_from(host.min_workers).unwrap_or(0))
        .sum();
    let floor = host_floor.max(usize::try_from(config.autoscale.min_workers).unwrap_or(1));
    if online.len() <= floor {
        return;
    }
    let grace = Duration::from_secs(
        config
            .autoscale
            .idle_down_seconds
            .max(config.elastic.browser_idle_sleep_seconds),
    );
    let mut pending_stops: Vec<(HostId, WorkerId)> = Vec::new();
    let mut remaining_by_host: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    for worker in online {
        *remaining_by_host.entry(worker.host_id.clone()).or_default() += 1;
    }
    {
        let idle = state
            .worker_idle_since
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // Stop elastic (`ephemeral`) workers before touching pinned/fallback ones.
        let mut candidates: Vec<&glass_core::runtime_models::WorkerRow> = online.to_vec();
        candidates.sort_by_key(|worker| !worker.ephemeral);
        for worker in candidates {
            if online.len() - pending_stops.len() <= floor {
                break;
            }
            // Respect each physical host's own minimum; never strand a host below it.
            let host_min = hosts
                .iter()
                .find(|host| host.host_id == worker.host_id)
                .map_or(1, |host| usize::try_from(host.min_workers).unwrap_or(1));
            if remaining_by_host.get(&worker.host_id).copied().unwrap_or(0) <= host_min {
                continue;
            }
            let Some(since) = idle.get(&worker.worker_id) else {
                continue;
            };
            if now.duration_since(*since) < grace {
                continue;
            }
            let (Ok(host_id), Ok(worker_id)) = (
                HostId::try_new(worker.host_id.clone()),
                WorkerId::try_new(worker.worker_id.clone()),
            ) else {
                continue;
            };
            if !host_conns.contains_key(&host_id) {
                continue;
            }
            if let Some(count) = remaining_by_host.get_mut(&worker.host_id) {
                *count = count.saturating_sub(1);
            }
            pending_stops.push((host_id, worker_id));
        }
    }
    for (host_id, worker_id) in pending_stops {
        let Some(connection) = host_conns.get(&host_id) else {
            continue;
        };
        if connection
            .tx
            .send(MasterMessage::ScaleWorker {
                host_id: host_id.clone(),
                worker_id: worker_id.clone(),
                action: ScaleAction::Stop,
            })
            .await
            .is_ok()
        {
            debug!(%host_id, %worker_id, "autoscale stopping idle worker");
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn scale_up(
    state: &MasterState,
    host_conns: &std::collections::HashMap<HostId, crate::state::HostConnection>,
    hosts: &[glass_core::runtime_models::HostRow],
    queue: &glass_core::runtime_models::QueueSummary,
    online_workers: usize,
    config: &crate::live_config::LiveConfig,
    now: Instant,
) {
    let threshold = (online_workers.max(1) as f64) * config.autoscale.scale_up_ratio;
    let max_workers = usize::try_from(config.autoscale.max_workers).unwrap_or(1);
    if (queue.pending as f64) <= threshold || online_workers >= max_workers {
        return;
    }
    if let Some(last) = *state
        .last_scale_up
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        && now.duration_since(last) < Duration::from_secs(config.autoscale.scale_up_cooldown)
    {
        return;
    }

    for host in hosts.iter().filter(|host| host.status == "online") {
        let Ok(host_id) = HostId::try_new(host.host_id.clone()) else {
            continue;
        };
        let Some(connection) = host_conns.get(&host_id) else {
            continue;
        };
        if host.active_workers >= config.elastic.capacity_max
            || host.active_workers >= host.max_workers
        {
            continue;
        }
        if host
            .battery_level
            .is_some_and(|battery| battery < config.elastic.low_battery_sleep_pct)
        {
            continue;
        }
        if host
            .cpu_percent
            .is_some_and(|cpu| cpu > config.elastic.cpu_high_pct)
        {
            continue;
        }
        if let (Some(total), Some(used)) = (host.mem_total_mb, host.mem_used_mb) {
            let available = total - used;
            let needed = config.elastic.mem_reserve_mb + config.elastic.mem_per_slot_mb;
            if available < config.autoscale.min_host_avail_mb || available < needed {
                continue;
            }
        }
        let next_slot = host.active_workers.saturating_add(1);
        let Ok(worker_id) = WorkerId::try_new(format!("{}-auto-{next_slot}", host.host_id)) else {
            continue;
        };
        if connection
            .tx
            .send(MasterMessage::ScaleWorker {
                host_id: host_id.clone(),
                worker_id: worker_id.clone(),
                action: ScaleAction::Spawn,
            })
            .await
            .is_ok()
        {
            *state
                .last_scale_up
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(now);
            debug!(%host_id, %worker_id, pending = queue.pending, "autoscale spawning a worker");
        }
        return;
    }
}
