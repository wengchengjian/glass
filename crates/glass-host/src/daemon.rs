//! Multiplexed single-process host daemon (`ADR-0005`).
//!
//! Runs multiple isolated logical workers over a single MessagePack + zstd
//! WebSocket connection to `glass-master`, handling task leasing, credential
//! lookup, heartbeats, cooperative cancellation, and signed self-updates.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use glass_core::config::GlassConfig;
use glass_proto::{
    CapacitySnapshot, CredentialId, CredentialPayload, HostHeartbeat, HostId, HostMessage,
    HostRegistration, MasterMessage, ReleaseNotice, ScaleAction, Source, TaskAssignment, TaskId,
    TaskPayload, WorkerHeartbeat, WorkerId, WorkerRegistration, decode_frame, encode_frame,
};
use thiserror::Error;
use tokio::sync::{Mutex, Semaphore, mpsc, oneshot, watch};
use tokio::task::{AbortHandle, JoinHandle};
use tokio::time::{interval, sleep, timeout};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tracing::{debug, info, warn};

use crate::crawler::CrawlExecutor;
use crate::telemetry::{HostMonitor, host_platform, machine_id};
use crate::updater::{SelfUpdater, UpdateOutcome};

/// Errors returned by [`HostDaemon`].
#[derive(Debug, Error)]
pub enum DaemonError {
    /// Invalid WebSocket endpoint URL or request header.
    #[error("invalid master WebSocket URL `{url}`: {reason}")]
    InvalidMasterUrl {
        /// Master URL string.
        url: String,
        /// Header or URL parse diagnostic.
        reason: String,
    },
    /// Invalid host or worker identifier in configuration.
    #[error("invalid node identifier: {0}")]
    InvalidId(#[from] glass_proto::InvalidIdError),
    /// Binary wire framing failure.
    #[error("wire codec error: {0}")]
    Wire(#[from] glass_proto::WireError),
    /// WebSocket transport failure.
    #[error("WebSocket error: {0}")]
    WebSocket(#[source] Box<tokio_tungstenite::tungstenite::Error>),
    /// `wss://` client setup failure (CA bundle unreadable or invalid).
    #[error("master TLS setup failed: {0}")]
    Tls(String),
    /// Handshake with `glass-master` timed out or returned unexpected message.
    #[error("master handshake failed: {0}")]
    Handshake(String),
    /// `glass-master` rejected the host session (`401`/`403` etc.).
    #[error("master rejected session ({code}): {message}")]
    Rejected {
        /// Numeric error code.
        code: u16,
        /// Rejection message.
        message: String,
    },
}

impl From<tokio_tungstenite::tungstenite::Error> for DaemonError {
    fn from(err: tokio_tungstenite::tungstenite::Error) -> Self {
        Self::WebSocket(Box::new(err))
    }
}

/// Runtime options for [`HostDaemon`].
#[derive(Debug, Clone)]
pub struct HostDaemonOptions {
    /// Loaded `GlassConfig`.
    pub config: GlassConfig,
    /// Effective software version reported on WebSocket registration.
    pub host_version: String,
    /// Fixed concurrency slots per logical worker (`0` = derive from `host.capacity*`).
    pub worker_capacity: u32,
    /// Marketplace sources supported by logical workers.
    pub supported_sources: Vec<Source>,
    /// Initial reconnect backoff in milliseconds.
    pub reconnect_base_ms: u64,
    /// Maximum reconnect backoff ceiling in milliseconds.
    pub reconnect_max_ms: u64,
    /// Idle sleep between empty queue claim polls in milliseconds.
    pub claim_idle_ms: u64,
}

impl HostDaemonOptions {
    /// Builds default daemon options wrapping `config`.
    #[must_use]
    pub fn from_config(config: GlassConfig) -> Self {
        Self {
            config,
            host_version: env!("CARGO_PKG_VERSION").to_owned(),
            worker_capacity: 0,
            supported_sources: Source::ALL.to_vec(),
            reconnect_base_ms: 1_000,
            reconnect_max_ms: 30_000,
            claim_idle_ms: 200,
        }
    }

    /// Resolves the per-worker concurrency bounds: CLI override > fixed config > dynamic range.
    fn capacity_bounds(&self) -> (u32, u32) {
        let host = &self.config.host;
        if self.worker_capacity > 0 {
            let fixed = self.worker_capacity;
            return (fixed, fixed);
        }
        if host.capacity > 0 {
            return (host.capacity, host.capacity);
        }
        let low = host.capacity_min.max(1);
        let high = host.capacity_max.max(low);
        (low, high)
    }
}

/// Computes the next dynamic slot count from available host memory.
///
/// Capacity shrinks immediately when RAM drops, grows by at most one slot per
/// heartbeat, and never leaves `min_capacity..=max_capacity`.
fn effective_capacity(
    min_capacity: u32,
    max_capacity: u32,
    current_capacity: u32,
    mem_avail_mb: Option<f32>,
    mem_per_slot_mb: u32,
    mem_reserve_mb: u32,
) -> u32 {
    let low = min_capacity.max(1);
    let high = max_capacity.max(low);
    let current = current_capacity.clamp(low, high);
    let ram_cap = match mem_avail_mb {
        Some(avail) => {
            let per_slot = mem_per_slot_mb.max(1) as f32;
            let slots = ((avail - mem_reserve_mb as f32).max(0.0) / per_slot).floor();
            (slots as u32).clamp(low, high)
        }
        None => high,
    };
    if ram_cap < current {
        ram_cap
    } else if ram_cap > current {
        (current + 1).min(ram_cap)
    } else {
        current
    }
}

/// Outcomes returned when [`HostDaemon::run`] finishes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonExit {
    /// Shutdown signal was observed.
    Shutdown,
    /// A signed update bundle was verified and written to disk; caller should restart process.
    RestartForUpdate(std::path::PathBuf),
}

enum WorkerEvent {
    Assign(TaskAssignment),
    NoTask {
        retry_after_ms: u64,
    },
    Cancel(TaskId),
    /// Drain and exit once in-flight tasks finish (elastic scale-down).
    Stop,
}

/// Logical workers currently alive on this connection, shared with the heartbeat task.
type WorkerRegistry = Arc<StdMutex<HashMap<WorkerId, Arc<WorkerState>>>>;

struct WorkerState {
    id: WorkerId,
    /// Currently advertised slot count (dynamic unless capacity is fixed).
    capacity: AtomicU32,
    /// Configured slot ceiling.
    max_capacity: u32,
    /// Slot permits; always sized to `max_capacity` and gated by `capacity`.
    sem: Arc<Semaphore>,
    active_tasks: Arc<AtomicU32>,
    event_tx: mpsc::UnboundedSender<WorkerEvent>,
    cred_waiters: Arc<Mutex<VecDeque<oneshot::Sender<Option<CredentialPayload>>>>>,
    /// Set before an update restart so workers stop sending `ClaimTask` and ignore new assigns.
    draining: Arc<AtomicBool>,
}

struct ActiveTaskGuard {
    active_tasks: Arc<AtomicU32>,
    in_flight: Arc<Mutex<HashMap<TaskId, JoinHandle<()>>>>,
    task_id: TaskId,
}

impl Drop for ActiveTaskGuard {
    fn drop(&mut self) {
        self.active_tasks.fetch_sub(1, Ordering::Relaxed);
        if let Ok(mut guard) = self.in_flight.try_lock() {
            guard.remove(&self.task_id);
        }
    }
}

/// Update bookkeeping shared across WS reconnects.
///
/// A master restart tears the session down while a signed bundle may still be
/// downloading; the applied result and the notify channel must outlive that session.
struct UpdateState {
    applied: Arc<Mutex<Option<std::path::PathBuf>>>,
    in_flight: Arc<AtomicBool>,
    notify_tx: mpsc::Sender<std::path::PathBuf>,
    notify_rx: mpsc::Receiver<std::path::PathBuf>,
}

/// Multiplexed host supervisor daemon connecting logical workers to `glass-master`.
pub struct HostDaemon {
    options: HostDaemonOptions,
    executor: Arc<dyn CrawlExecutor>,
    updater: Option<SelfUpdater>,
}

impl HostDaemon {
    /// Creates a daemon instance with the given options, task executor, and optional self-updater.
    #[must_use]
    pub fn new(
        options: HostDaemonOptions,
        executor: Arc<dyn CrawlExecutor>,
        updater: Option<SelfUpdater>,
    ) -> Self {
        Self {
            options,
            executor,
            updater,
        }
    }

    /// Connects to `glass-master` and maintains logical workers until `shutdown` fires or an update applies.
    ///
    /// # Errors
    ///
    /// Returns [`DaemonError`] if static host ID configuration is invalid.
    pub async fn run(
        &self,
        mut shutdown: watch::Receiver<bool>,
    ) -> Result<DaemonExit, DaemonError> {
        let host_id = HostId::try_new(self.options.config.host.host_id.clone())?;
        let mut backoff_ms = self.options.reconnect_base_ms.max(100);
        let max_backoff_ms = self.options.reconnect_max_ms.max(backoff_ms);
        let (notify_tx, notify_rx) = mpsc::channel::<std::path::PathBuf>(1);
        let mut update = UpdateState {
            applied: Arc::new(Mutex::new(None)),
            in_flight: Arc::new(AtomicBool::new(false)),
            notify_tx,
            notify_rx,
        };

        loop {
            if *shutdown.borrow() {
                return Ok(DaemonExit::Shutdown);
            }
            if let Some(path) = update.applied.lock().await.clone() {
                return Ok(DaemonExit::RestartForUpdate(path));
            }

            match self
                .run_session(&host_id, shutdown.clone(), &mut update)
                .await
            {
                Ok(DaemonExit::Shutdown) => return Ok(DaemonExit::Shutdown),
                Ok(DaemonExit::RestartForUpdate(path)) => {
                    return Ok(DaemonExit::RestartForUpdate(path));
                }
                Err(err) => {
                    if *shutdown.borrow() {
                        return Ok(DaemonExit::Shutdown);
                    }
                    // The apply task can finish after the session that spawned it died.
                    if let Some(path) = update.applied.lock().await.clone() {
                        return Ok(DaemonExit::RestartForUpdate(path));
                    }
                    warn!(error = %err, backoff_ms, "host WS session ended; reconnecting");
                    tokio::select! {
                        () = sleep(Duration::from_millis(backoff_ms)) => {}
                        _ = shutdown.changed() => {
                            if *shutdown.borrow() {
                                return Ok(DaemonExit::Shutdown);
                            }
                        }
                    }
                    backoff_ms = (backoff_ms * 2).min(max_backoff_ms);
                }
            }
        }
    }

    async fn run_session(
        &self,
        host_id: &HostId,
        mut shutdown: watch::Receiver<bool>,
        update: &mut UpdateState,
    ) -> Result<DaemonExit, DaemonError> {
        let url = self.options.config.host.master_url.trim();
        let mut req = url
            .into_client_request()
            .map_err(|e| DaemonError::InvalidMasterUrl {
                url: url.to_owned(),
                reason: e.to_string(),
            })?;
        let token = self.options.config.host.cluster_token.trim();
        if !token.is_empty() {
            let header_val =
                format!("Bearer {token}")
                    .parse()
                    .map_err(|e| DaemonError::InvalidMasterUrl {
                        url: url.to_owned(),
                        reason: format!("invalid token header: {e}"),
                    })?;
            req.headers_mut().insert("Authorization", header_val);
        }

        let (ws_stream, _) = if url.starts_with("wss://") {
            let connector =
                crate::tls::master_tls_connector(&self.options.config.host.master_ca_pem_path)
                    .map_err(|err| DaemonError::Tls(format!("{err:#}")))?;
            tokio_tungstenite::connect_async_tls_with_config(req, None, false, Some(connector))
                .await?
        } else {
            tokio_tungstenite::connect_async(req).await?
        };
        if let tokio_tungstenite::MaybeTlsStream::Rustls(tls) = ws_stream.get_ref() {
            let group = tls
                .get_ref()
                .1
                .negotiated_key_exchange_group()
                .map(|group| format!("{:?}", group.name()))
                .unwrap_or_else(|| "unknown".to_owned());
            info!(group, "master WebSocket TLS established");
        }
        let (mut ws_write, mut ws_read) = ws_stream.split();

        let num_workers = self.options.config.host.min_workers.max(1);
        let max_workers = self.options.config.host.max_workers.max(num_workers);
        let reg = HostMessage::RegisterHost(HostRegistration {
            host_id: host_id.clone(),
            name: self.options.config.host.name.clone(),
            platform: host_platform().to_owned(),
            version: self.options.host_version.clone(),
            min_workers: num_workers,
            max_workers,
            machine_id: machine_id(),
        });
        ws_write
            .send(Message::Binary(encode_frame(&reg)?.into()))
            .await?;

        // Wait for Welcome handshake from master.
        let welcome = timeout(Duration::from_secs(15), async {
            while let Some(frame_res) = ws_read.next().await {
                let msg = frame_res?;
                match msg {
                    Message::Binary(bytes) => {
                        return decode_frame::<MasterMessage>(&bytes).map_err(DaemonError::Wire);
                    }
                    Message::Close(_) => {
                        return Err(DaemonError::Handshake(
                            "server closed before Welcome".into(),
                        ));
                    }
                    Message::Ping(_) | Message::Pong(_) => continue,
                    Message::Text(_) | Message::Frame(_) => continue,
                }
            }
            Err(DaemonError::Handshake("stream ended before Welcome".into()))
        })
        .await
        .map_err(|_| DaemonError::Handshake("timed out waiting for Welcome".into()))??;

        match welcome {
            MasterMessage::Welcome {
                host_id: confirmed,
                server_time,
            } => {
                info!(host_id = %confirmed, %server_time, "registered host with master");
            }
            MasterMessage::Error { code, message } => {
                return Err(DaemonError::Rejected { code, message });
            }
            other => {
                return Err(DaemonError::Handshake(format!(
                    "expected Welcome frame, got {other:?}"
                )));
            }
        }

        let (out_tx, mut out_rx) = mpsc::channel::<HostMessage>(256);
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

        // Spawn logical workers and register each with master.
        let (capacity_min, capacity_max) = self.options.capacity_bounds();
        let workers: WorkerRegistry = Arc::new(StdMutex::new(HashMap::new()));
        let mut worker_handles: Vec<AbortHandle> = Vec::with_capacity(num_workers as usize);

        for idx in 0..num_workers {
            let worker_id = WorkerId::try_new(format!("{}-w{idx}", host_id.as_str()))?;
            let name = format!("{}-worker-{idx}", self.options.config.host.name);
            match start_worker(
                &workers,
                &out_tx,
                Arc::clone(&self.executor),
                self.options.supported_sources.clone(),
                self.options.claim_idle_ms,
                host_id,
                worker_id,
                name,
                capacity_max,
                capacity_max,
                false,
                self.options.host_version.clone(),
            )
            .await
            {
                Ok(h) => worker_handles.push(h),
                Err(()) => {
                    writer_handle.abort();
                    return Err(DaemonError::Handshake(
                        "writer closed during worker register".into(),
                    ));
                }
            }
        }

        // Heartbeat & Ping loop.
        let hb_secs = self.options.config.host.heartbeat_interval_secs.max(1);
        let hb_mem_per_slot = self.options.config.host.mem_per_slot_mb;
        let hb_mem_reserve = self.options.config.host.mem_reserve_mb;
        let hb_host_id = host_id.clone();
        let hb_out = out_tx.clone();
        let hb_registry = Arc::clone(&workers);
        let hb_executor = Arc::clone(&self.executor);
        let hb_handle = tokio::spawn(async move {
            let mut monitor = HostMonitor::new();
            sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL).await;
            let mut ticker = interval(Duration::from_secs(hb_secs));
            let ping_seq = AtomicU64::new(1);
            loop {
                ticker.tick().await;
                let hb_workers: Vec<Arc<WorkerState>> = hb_registry
                    .lock()
                    .map(|map| map.values().cloned().collect())
                    .unwrap_or_default();
                let total_active: u32 = hb_workers
                    .iter()
                    .map(|w| w.active_tasks.load(Ordering::Relaxed))
                    .sum();
                let mut sys = monitor.sample(total_active, 0, 0);
                for w in &hb_workers {
                    let current = w.capacity.load(Ordering::Relaxed);
                    let next = effective_capacity(
                        capacity_min,
                        capacity_max,
                        current,
                        sys.capacity.mem_avail_mb,
                        hb_mem_per_slot,
                        hb_mem_reserve,
                    );
                    if next != current {
                        debug!(
                            worker_id = %w.id,
                            from = current,
                            to = next,
                            "dynamic worker capacity adjusted"
                        );
                        w.capacity.store(next, Ordering::Relaxed);
                    }
                }
                let total_cap: u32 = hb_workers
                    .iter()
                    .map(|w| w.capacity.load(Ordering::Relaxed))
                    .sum();
                let total_max: u32 = hb_workers.iter().map(|w| w.max_capacity).sum();
                sys.capacity.capacity = total_cap;
                sys.capacity.max_capacity = total_max;
                sys.capacity.active_tasks = total_active;
                let host_hb = HostMessage::HostHeartbeat(HostHeartbeat {
                    host_id: hb_host_id.clone(),
                    active_workers: u32::try_from(hb_workers.len()).unwrap_or(1),
                    metrics: sys.capacity.clone(),
                    battery_level: sys.battery_level,
                    battery_charging: sys.battery_charging,
                    disk_percent: sys.disk_percent,
                    proxy_stats: Some(hb_executor.proxy_stats()),
                });
                if hb_out.send(host_hb).await.is_err() {
                    break;
                }
                let leases = hb_executor.proxy_leases();
                let browser_awake = false;
                for w in &hb_workers {
                    let active = w.active_tasks.load(Ordering::Relaxed);
                    let worker_leases = leases
                        .iter()
                        .filter(|lease| lease.worker_id == w.id.as_str())
                        .cloned()
                        .collect();
                    let whb = HostMessage::WorkerHeartbeat(WorkerHeartbeat {
                        worker_id: w.id.clone(),
                        host_id: hb_host_id.clone(),
                        metrics: CapacitySnapshot {
                            capacity: w.capacity.load(Ordering::Relaxed),
                            max_capacity: w.max_capacity,
                            active_tasks: active,
                            cpu_percent: sys.capacity.cpu_percent,
                            mem_used_mb: sys.capacity.mem_used_mb,
                            mem_total_mb: sys.capacity.mem_total_mb,
                            mem_avail_mb: sys.capacity.mem_avail_mb,
                            proc_cpu: sys.capacity.proc_cpu,
                            proc_mem_mb: sys.capacity.proc_mem_mb,
                        },
                        browser_awake,
                        proxy_leases: worker_leases,
                    });
                    if hb_out.send(whb).await.is_err() {
                        return;
                    }
                }
                let seq = ping_seq.fetch_add(1, Ordering::Relaxed);
                if hb_out.send(HostMessage::Ping { seq }).await.is_err() {
                    break;
                }
            }
        });

        let applied_slot = Arc::clone(&update.applied);
        let update_in_flight = Arc::clone(&update.in_flight);
        let update_notify_tx = update.notify_tx.clone();
        let update_notify_rx = &mut update.notify_rx;
        let proxy_opt = (!self.options.config.proxy.url.trim().is_empty())
            .then(|| self.options.config.proxy.url.clone());

        let exit_result = loop {
            tokio::select! {
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        break Ok(DaemonExit::Shutdown);
                    }
                }
                Some(path) = update_notify_rx.recv() => {
                    break Ok(DaemonExit::RestartForUpdate(path));
                }
                maybe_msg = ws_read.next() => {
                    match maybe_msg {
                        Some(Ok(Message::Binary(bytes))) => {
                            let decoded = decode_frame::<MasterMessage>(&bytes)?;
                            match decoded {
                                MasterMessage::AssignTask(assign) => {
                                    let target = workers
                                        .lock()
                                        .ok()
                                        .and_then(|map| map.get(&assign.worker_id).cloned());
                                    if let Some(w) = target {
                                        let _ = w.event_tx.send(WorkerEvent::Assign(assign));
                                    } else {
                                        warn!(worker_id = %assign.worker_id, "AssignTask for unknown worker");
                                    }
                                }
                                MasterMessage::NoTaskAvailable { worker_id, retry_after_ms } => {
                                    let target = workers
                                        .lock()
                                        .ok()
                                        .and_then(|map| map.get(&worker_id).cloned());
                                    if let Some(w) = target {
                                        let _ = w.event_tx.send(WorkerEvent::NoTask { retry_after_ms });
                                    }
                                }
                                MasterMessage::CredentialResponse { worker_id, credential } => {
                                    let target = workers
                                        .lock()
                                        .ok()
                                        .and_then(|map| map.get(&worker_id).cloned());
                                    if let Some(w) = target {
                                        let mut q = w.cred_waiters.lock().await;
                                        if let Some(waiter) = q.pop_front() {
                                            let _ = waiter.send(credential);
                                        }
                                    }
                                }
                                MasterMessage::CancelTask { task_id, worker_id } => {
                                    let target = workers
                                        .lock()
                                        .ok()
                                        .and_then(|map| map.get(&worker_id).cloned());
                                    if let Some(w) = target {
                                        let _ = w.event_tx.send(WorkerEvent::Cancel(task_id));
                                    }
                                }
                                MasterMessage::InvalidateProxy { egress } => {
                                    let removed = self.executor.invalidate_proxy_egress(&egress);
                                    info!(egress = %egress, removed, "invalidated proxy leases");
                                }
                                MasterMessage::ProxyPools { pools } => {
                                    let count = pools.len();
                                    self.executor.set_proxy_pools(pools);
                                    info!(count, "received proxy pool endpoints");
                                }
                                MasterMessage::ScaleWorker {
                                    host_id: scale_host,
                                    worker_id: scale_worker,
                                    action,
                                } => {
                                    if &scale_host != host_id {
                                        warn!(
                                            expected = %host_id,
                                            got = %scale_host,
                                            "ScaleWorker for a different host; ignoring"
                                        );
                                        continue;
                                    }
                                    match action {
                                        ScaleAction::Spawn => {
                                            let already = workers
                                                .lock()
                                                .is_ok_and(|map| map.contains_key(&scale_worker));
                                            let count = workers.lock().map(|map| map.len()).unwrap_or(0);
                                            if already {
                                                debug!(worker_id = %scale_worker, "ScaleWorker spawn for a running worker");
                                            } else if u32::try_from(count).unwrap_or(u32::MAX) >= max_workers {
                                                warn!(
                                                    worker_id = %scale_worker,
                                                    max_workers,
                                                    "ScaleWorker spawn rejected: max_workers reached"
                                                );
                                            } else {
                                                let name = scale_worker.as_str().to_owned();
                                                match start_worker(
                                                    &workers,
                                                    &out_tx,
                                                    Arc::clone(&self.executor),
                                                    self.options.supported_sources.clone(),
                                                    self.options.claim_idle_ms,
                                                    host_id,
                                                    scale_worker.clone(),
                                                    name,
                                                    capacity_max,
                                                    capacity_max,
                                                    true,
                                                    self.options.host_version.clone(),
                                                )
                                                .await
                                                {
                                                    Ok(h) => {
                                                        worker_handles.push(h);
                                                        info!(worker_id = %scale_worker, "spawned logical worker on master request");
                                                    }
                                                    Err(()) => warn!(
                                                        worker_id = %scale_worker,
                                                        "failed to spawn logical worker"
                                                    ),
                                                }
                                            }
                                        }
                                        ScaleAction::Stop => {
                                            let target = workers
                                                .lock()
                                                .ok()
                                                .and_then(|map| map.get(&scale_worker).cloned());
                                            match target {
                                                Some(w) => {
                                                    w.draining.store(true, Ordering::SeqCst);
                                                    let _ = w.event_tx.send(WorkerEvent::Stop);
                                                    info!(worker_id = %scale_worker, "draining logical worker on master request");
                                                }
                                                None => {
                                                    let _ = out_tx
                                                        .send(HostMessage::WorkerStopped {
                                                            worker_id: scale_worker,
                                                        })
                                                        .await;
                                                }
                                            }
                                        }
                                    }
                                }
                                MasterMessage::Exec {
                                    request_id,
                                    command,
                                    timeout_secs,
                                } => {
                                    let out = out_tx.clone();
                                    tokio::spawn(async move {
                                        let (exit_code, stdout, stderr) =
                                            run_maintenance_command(&command, timeout_secs).await;
                                        let _ = out
                                            .send(HostMessage::ExecResult {
                                                request_id,
                                                exit_code,
                                                stdout,
                                                stderr,
                                            })
                                            .await;
                                    });
                                }
                                MasterMessage::AnalyzeUrl {
                                    request_id,
                                    source,
                                    product_id,
                                    game_id,
                                    platform,
                                    credential,
                                } => {
                                    let executor = Arc::clone(&self.executor);
                                    let out = out_tx.clone();
                                    tokio::spawn(async move {
                                        let result = executor
                                            .fetch_detail_once(
                                                source,
                                                &game_id,
                                                &product_id,
                                                &platform,
                                                credential.as_ref(),
                                            )
                                            .await;
                                        let (ok, raw, error) = match result {
                                            Ok(Some(raw)) => (true, Some(raw), None),
                                            Ok(None) => (
                                                false,
                                                None,
                                                Some(
                                                    "listing not found or inactive".to_owned(),
                                                ),
                                            ),
                                            Err(err) => (false, None, Some(err.to_string())),
                                        };
                                        let _ = out
                                            .send(HostMessage::AnalyzeUrlResult {
                                                request_id,
                                                ok,
                                                raw,
                                                error,
                                            })
                                            .await;
                                    });
                                }
                                MasterMessage::UpdateAvailable(notice) => {
                                    if let Some(updater) = self.updater.clone()
                                        && !update_in_flight.swap(true, Ordering::SeqCst)
                                    {
                                        let notify = update_notify_tx.clone();
                                        let flag = Arc::clone(&update_in_flight);
                                        let applied_slot = Arc::clone(&applied_slot);
                                        let px = proxy_opt.clone();
                                        tokio::spawn(async move {
                                            handle_update_notice(
                                                updater,
                                                notice,
                                                px.as_deref(),
                                                notify,
                                                applied_slot,
                                            ).await;
                                            flag.store(false, Ordering::SeqCst);
                                        });
                                    }
                                }
                                MasterMessage::Pong { seq } => {
                                    debug!(seq, "received pong from master");
                                }
                                MasterMessage::Error { code, message } => {
                                    warn!(code, %message, "master protocol error");
                                    if code == 401 || code == 403 {
                                        break Err(DaemonError::Rejected { code, message });
                                    }
                                }
                                MasterMessage::Welcome { .. } => {}
                            }
                        }
                        Some(Ok(Message::Close(_))) | None => {
                            break Err(DaemonError::Handshake("master WebSocket closed".into()));
                        }
                        Some(Ok(_)) => {}
                        Some(Err(e)) => {
                            break Err(DaemonError::WebSocket(Box::new(e)));
                        }
                    }
                }
            }
        };

        // Every graceful exit (SIGTERM/Ctrl-C/self-update) must quiesce cleanly: stop new
        // claims, let in-flight tasks submit their results, then reap browser children.
        let mut drain_timed_out = false;
        let drain_secs = self.options.config.host.shutdown_drain_secs;
        if drain_secs > 0 && exit_result.is_ok() {
            let snapshot: Vec<Arc<WorkerState>> = workers
                .lock()
                .map(|map| map.values().cloned().collect())
                .unwrap_or_default();
            for worker in &snapshot {
                worker.draining.store(true, Ordering::SeqCst);
            }
            let drained = timeout(Duration::from_secs(drain_secs), async {
                loop {
                    let active: u32 = snapshot
                        .iter()
                        .map(|w| w.active_tasks.load(Ordering::Relaxed))
                        .sum();
                    if active == 0 {
                        break;
                    }
                    sleep(Duration::from_millis(50)).await;
                }
            })
            .await;
            if drained.is_err() {
                drain_timed_out = true;
                let active: u32 = snapshot
                    .iter()
                    .map(|w| w.active_tasks.load(Ordering::Relaxed))
                    .sum();
                warn!(
                    active,
                    drain_secs, "graceful shutdown drain timed out; terminating remaining tasks"
                );
            }
        }

        hb_handle.abort();
        for h in worker_handles {
            h.abort();
        }

        drop(out_tx);
        let flush_secs = if drain_timed_out { 2 } else { 5 };
        let _ = timeout(Duration::from_secs(flush_secs), writer_handle).await;
        exit_result
    }
}

async fn handle_update_notice(
    updater: SelfUpdater,
    notice: ReleaseNotice,
    proxy: Option<&str>,
    notify: mpsc::Sender<std::path::PathBuf>,
    applied_slot: Arc<Mutex<Option<std::path::PathBuf>>>,
) {
    match updater.download_and_apply(&notice, proxy).await {
        Ok(UpdateOutcome::Applied {
            version,
            binary_path,
        }) => {
            info!(%version, path = %binary_path.display(), "applied signed update bundle");
            *applied_slot.lock().await = Some(binary_path.clone());
            let _ = notify.send(binary_path).await;
        }
        Ok(UpdateOutcome::SkippedSameVersion) => {
            debug!(version = %notice.version, "skipping same-version update notice");
        }
        Ok(UpdateOutcome::Disabled) => {
            debug!("update notice ignored because update.public_key_hex is empty");
        }
        Err(e) => {
            warn!(version = %notice.version, error = %e, "self-update failed");
        }
    }
}

/// Emit a progress warning when a crawl task has been running for this long.
const TASK_PROGRESS_LOG_SECS: u64 = 60;

/// Upper bound on captured stdout/stderr bytes per maintenance command.
const EXEC_MAX_OUTPUT_BYTES: usize = 256 * 1024;

/// Runs one admin maintenance command through the platform shell with a timeout.
async fn run_maintenance_command(command: &str, timeout_secs: u64) -> (i32, String, String) {
    let secs = timeout_secs.clamp(1, 120);
    #[cfg(windows)]
    let mut cmd = {
        let mut cmd = tokio::process::Command::new("cmd");
        cmd.arg("/C").arg(command);
        cmd
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut cmd = tokio::process::Command::new("sh");
        cmd.arg("-c").arg(command);
        cmd
    };
    cmd.stdin(std::process::Stdio::null());
    cmd.kill_on_drop(true);
    match timeout(Duration::from_secs(secs), cmd.output()).await {
        Ok(Ok(output)) => (
            output.status.code().unwrap_or(-1),
            capture_output(&output.stdout),
            capture_output(&output.stderr),
        ),
        Ok(Err(err)) => (-1, String::new(), err.to_string()),
        Err(_) => (
            -1,
            String::new(),
            format!("command timed out after {secs}s"),
        ),
    }
}

fn capture_output(bytes: &[u8]) -> String {
    let capped = &bytes[..bytes.len().min(EXEC_MAX_OUTPUT_BYTES)];
    String::from_utf8_lossy(capped).into_owned()
}

/// Creates and registers one logical worker, returning an abort handle for daemon teardown.
#[allow(clippy::too_many_arguments)]
async fn start_worker(
    workers: &WorkerRegistry,
    out_tx: &mpsc::Sender<HostMessage>,
    executor: Arc<dyn CrawlExecutor>,
    supported_sources: Vec<Source>,
    claim_idle_ms: u64,
    host_id: &HostId,
    worker_id: WorkerId,
    name: String,
    capacity: u32,
    max_capacity: u32,
    ephemeral: bool,
    host_version: String,
) -> Result<AbortHandle, ()> {
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let state = Arc::new(WorkerState {
        id: worker_id.clone(),
        capacity: AtomicU32::new(capacity),
        max_capacity,
        sem: Arc::new(Semaphore::new(max_capacity as usize)),
        active_tasks: Arc::new(AtomicU32::new(0)),
        event_tx: ev_tx,
        cred_waiters: Arc::new(Mutex::new(VecDeque::new())),
        draining: Arc::new(AtomicBool::new(false)),
    });
    let reg_worker = HostMessage::RegisterWorker(WorkerRegistration {
        worker_id: worker_id.clone(),
        host_id: host_id.clone(),
        name,
        platform: host_platform().to_owned(),
        version: host_version,
        supported_sources: supported_sources.clone(),
        capacity,
        max_capacity,
        ephemeral,
    });
    out_tx.send(reg_worker).await.map_err(|_| ())?;
    if let Ok(mut map) = workers.lock() {
        map.insert(worker_id.clone(), Arc::clone(&state));
    }
    Ok(spawn_supervised_worker(
        workers,
        state,
        ev_rx,
        out_tx.clone(),
        executor,
        supported_sources,
        claim_idle_ms,
    ))
}

/// Runs a worker and drops it from the shared registry once its task ends.
fn spawn_supervised_worker(
    workers: &WorkerRegistry,
    state: Arc<WorkerState>,
    event_rx: mpsc::UnboundedReceiver<WorkerEvent>,
    out_tx: mpsc::Sender<HostMessage>,
    executor: Arc<dyn CrawlExecutor>,
    supported_sources: Vec<Source>,
    claim_idle_ms: u64,
) -> AbortHandle {
    let worker_id = state.id.clone();
    let inner = spawn_logical_worker(
        state,
        event_rx,
        out_tx,
        executor,
        supported_sources,
        claim_idle_ms,
    );
    let abort = inner.abort_handle();
    let registry = Arc::clone(workers);
    tokio::spawn(async move {
        let _ = inner.await;
        if let Ok(mut map) = registry.lock() {
            map.remove(&worker_id);
        }
    });
    abort
}

fn spawn_logical_worker(
    state: Arc<WorkerState>,
    mut event_rx: mpsc::UnboundedReceiver<WorkerEvent>,
    out_tx: mpsc::Sender<HostMessage>,
    executor: Arc<dyn CrawlExecutor>,
    supported_sources: Vec<Source>,
    claim_idle_ms: u64,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let sem = Arc::clone(&state.sem);
        let in_flight: Arc<Mutex<HashMap<TaskId, JoinHandle<()>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let (slot_done_tx, mut slot_done_rx) = mpsc::unbounded_channel::<()>();

        let mut claim_pending = false;
        let mut backoff_until: Option<tokio::time::Instant> = None;
        let mut stopping = false;

        loop {
            if stopping && state.active_tasks.load(Ordering::Relaxed) == 0 {
                break;
            }
            let now = tokio::time::Instant::now();
            let capacity_now = state.capacity.load(Ordering::Relaxed).max(1);
            let active_now = state.active_tasks.load(Ordering::Relaxed);
            let free = u32::try_from(sem.available_permits())
                .unwrap_or(0)
                .min(capacity_now.saturating_sub(active_now));
            if !state.draining.load(Ordering::Relaxed)
                && !claim_pending
                && free > 0
                && backoff_until.is_none_or(|t| now >= t)
            {
                backoff_until = None;
                let claim = HostMessage::ClaimTask {
                    worker_id: state.id.clone(),
                    free_slots: free,
                    supported_sources: supported_sources.clone(),
                };
                if out_tx.send(claim).await.is_err() {
                    break;
                }
                claim_pending = true;
            }

            let sleep_fut = async {
                if let Some(deadline) = backoff_until {
                    tokio::time::sleep_until(deadline).await;
                } else {
                    std::future::pending::<()>().await;
                }
            };

            tokio::select! {
                () = sleep_fut => {
                    backoff_until = None;
                }
                Some(()) = slot_done_rx.recv() => {
                    // A slot only frees up when a task finishes, so this is the one
                    // moment a new claim cannot overlap the previous one's assignments.
                    claim_pending = false;
                }
                maybe_ev = event_rx.recv() => {
                    let Some(ev) = maybe_ev else { break; };
                    match ev {
                        WorkerEvent::NoTask { retry_after_ms } => {
                            claim_pending = false;
                            let wait = retry_after_ms.max(claim_idle_ms).max(10);
                            backoff_until = Some(tokio::time::Instant::now() + Duration::from_millis(wait));
                        }
                        WorkerEvent::Cancel(task_id) => {
                            if let Some(handle) = in_flight.lock().await.remove(&task_id) {
                                handle.abort();
                            }
                        }
                        WorkerEvent::Stop => {
                            state.draining.store(true, Ordering::Relaxed);
                            stopping = true;
                        }
                        WorkerEvent::Assign(task) => {
                            if state.draining.load(Ordering::Relaxed) {
                                debug!(
                                    worker_id = %state.id,
                                    task_id = %task.task_id,
                                    "ignoring task assignment while draining for update restart"
                                );
                                continue;
                            }
                            let capacity_now = state.capacity.load(Ordering::Relaxed).max(1);
                            if state.active_tasks.load(Ordering::Relaxed) >= capacity_now {
                                warn!(
                                    worker_id = %state.id,
                                    task_id = %task.task_id,
                                    "worker received task while already at capacity"
                                );
                                continue;
                            }
                            let Ok(permit) = Arc::clone(&sem).try_acquire_owned() else {
                                warn!(worker_id = %state.id, task_id = %task.task_id, "worker received task with zero free slots");
                                continue;
                            };
                            let task_id = task.task_id;
                            let worker_state = Arc::clone(&state);
                            let exec = Arc::clone(&executor);
                            let tx = out_tx.clone();
                            let map_ref = Arc::clone(&in_flight);
                            let done_tx = slot_done_tx.clone();

                            // Count the slot before spawning so the claim arithmetic in
                            // the loop below never sees a task that already holds a permit.
                            state.active_tasks.fetch_add(1, Ordering::Relaxed);
                            let handle = tokio::spawn(async move {
                                let guard = ActiveTaskGuard {
                                    active_tasks: Arc::clone(&worker_state.active_tasks),
                                    in_flight: Arc::clone(&map_ref),
                                    task_id,
                                };

                                let cred = if let Some(cred_id) = task.credential_id.clone() {
                                    fetch_credential(&worker_state, &tx, cred_id).await
                                } else {
                                    None
                                };
                                let started = std::time::Instant::now();
                                let task_id = task.task_id;
                                let task_type = task.task_type.as_str();
                                let source = match &task.payload {
                                    TaskPayload::List { source, .. }
                                    | TaskPayload::DetailBatch { source, .. }
                                    | TaskPayload::Warmup { source } => source.as_str(),
                                };
                                let exec_fut = exec.execute(&task, cred.as_ref());
                                tokio::pin!(exec_fut);
                                let mut progress = tokio::time::interval_at(
                                    tokio::time::Instant::now()
                                        + Duration::from_secs(TASK_PROGRESS_LOG_SECS),
                                    Duration::from_secs(TASK_PROGRESS_LOG_SECS),
                                );
                                let result = loop {
                                    tokio::select! {
                                        result = &mut exec_fut => break result,
                                        _ = progress.tick() => {
                                            warn!(
                                                worker_id = %worker_state.id,
                                                %task_id,
                                                task_type,
                                                source,
                                                elapsed_ms = u64::try_from(
                                                    started.elapsed().as_millis()
                                                ).unwrap_or(u64::MAX),
                                                "crawl task still running"
                                            );
                                        }
                                    }
                                };
                                let _ = tx.send(HostMessage::SubmitResult(result)).await;
                                // Release the slot before signalling, otherwise the claim
                                // that `slot_done` triggers recomputes zero free slots.
                                drop(guard);
                                drop(permit);
                                let _ = done_tx.send(());
                            });
                            in_flight.lock().await.insert(task_id, handle);
                        }
                    }
                }
            }
        }
        if stopping {
            let _ = out_tx
                .send(HostMessage::WorkerStopped {
                    worker_id: state.id.clone(),
                })
                .await;
            info!(worker_id = %state.id, "worker drained and stopped");
        }
    })
}

async fn fetch_credential(
    state: &WorkerState,
    out_tx: &mpsc::Sender<HostMessage>,
    credential_id: CredentialId,
) -> Option<CredentialPayload> {
    let (tx, rx) = oneshot::channel();
    {
        let mut q = state.cred_waiters.lock().await;
        q.push_back(tx);
    }
    if out_tx
        .send(HostMessage::RequestCredential {
            worker_id: state.id.clone(),
            credential_id,
        })
        .await
        .is_err()
    {
        return None;
    }
    timeout(Duration::from_secs(10), rx)
        .await
        .ok()
        .and_then(Result::ok)
        .flatten()
}

#[cfg(test)]
mod tests {
    use glass_proto::{CredentialSecret, TaskOutcome, TaskPayload, TaskResult, TaskType};
    use tokio::net::TcpListener;

    use super::*;

    #[test]
    fn effective_capacity_grows_by_one_and_shrinks_immediately() {
        // Plenty of memory: one extra slot per heartbeat until the ceiling.
        assert_eq!(effective_capacity(4, 8, 4, Some(4096.0), 64, 512), 5);
        assert_eq!(effective_capacity(4, 8, 8, Some(4096.0), 64, 512), 8);
        // (1000 - 512) / 64 = 7 slots, so the ceiling drops to 7 at once.
        assert_eq!(effective_capacity(4, 8, 8, Some(1000.0), 64, 512), 7);
        // Too little memory still floors at capacity_min.
        assert_eq!(effective_capacity(4, 8, 8, Some(100.0), 64, 512), 4);
        // Missing telemetry falls back to the ceiling.
        assert_eq!(effective_capacity(4, 8, 6, None, 64, 512), 7);
        // Fixed capacity ignores memory entirely.
        assert_eq!(effective_capacity(2, 2, 2, Some(100.0), 64, 512), 2);
    }

    struct MockExecutor {
        saw_cred: Arc<Mutex<Vec<String>>>,
        started_slow: Arc<AtomicU32>,
    }

    impl CrawlExecutor for MockExecutor {
        fn execute<'a>(
            &'a self,
            task: &'a TaskAssignment,
            cred: Option<&'a CredentialPayload>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = TaskResult> + Send + 'a>> {
            Box::pin(async move {
                if let Some(c) = cred {
                    self.saw_cred.lock().await.push(c.secret.cookie.clone());
                }
                if task.task_id == TaskId(2) {
                    self.started_slow.fetch_add(1, Ordering::Relaxed);
                    sleep(Duration::from_secs(10)).await;
                }
                TaskResult {
                    task_id: task.task_id,
                    worker_id: task.worker_id.clone(),
                    outcome: TaskOutcome::Ok,
                    duration_ms: 5,
                    items_count: 3,
                    payload_json: r#"{"ok":true}"#.to_owned(),
                    error_context: None,
                    timing: None,
                }
            })
        }
    }

    #[tokio::test]
    async fn multiplexed_ws_round_trip_with_credentials_heartbeats_and_cancel() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");

        let server_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let ws = tokio_tungstenite::accept_async(stream)
                .await
                .expect("ws accept");
            let (mut write, mut read) = ws.split();

            // 1. RegisterHost -> Welcome
            let first = read.next().await.expect("reg host").expect("frame");
            let Message::Binary(bytes) = first else {
                panic!("expected binary host registration");
            };
            let HostMessage::RegisterHost(host_reg) =
                decode_frame(&bytes).expect("decode host reg")
            else {
                panic!("expected RegisterHost");
            };
            assert_eq!(host_reg.host_id.as_str(), "test-host");
            assert_eq!(host_reg.min_workers, 2);

            let welcome = MasterMessage::Welcome {
                host_id: host_reg.host_id,
                server_time: "2026-11-27T00:00:00Z".to_owned(),
            };
            write
                .send(Message::Binary(encode_frame(&welcome).unwrap().into()))
                .await
                .unwrap();

            let mut registered_workers = Vec::new();
            let mut assigned_first = false;
            let mut assigned_second = false;
            let mut got_result_1 = false;
            let mut got_heartbeat = false;

            while let Some(Ok(Message::Binary(raw))) = read.next().await {
                match decode_frame::<HostMessage>(&raw).expect("decode host msg") {
                    HostMessage::RegisterWorker(w) => {
                        registered_workers.push(w.worker_id);
                    }
                    HostMessage::ClaimTask { worker_id, .. } => {
                        if !assigned_first {
                            assigned_first = true;
                            let assign = MasterMessage::AssignTask(TaskAssignment {
                                task_id: TaskId(1),
                                worker_id,
                                task_type: TaskType::List,
                                payload: TaskPayload::List {
                                    source: Source::DemoMarket,
                                    game_id: "303".into(),
                                    platform: "6".into(),
                                    page: 1,
                                    mode: "forward".into(),
                                },
                                credential_id: Some(CredentialId::try_new("cred-1").unwrap()),
                                lease_expires_at: "2026-11-27 01:00:00".into(),
                                require_proxy: false,
                                rate_ms: None,
                                lease_per_worker: false,
                                lane: None,
                            });
                            write
                                .send(Message::Binary(encode_frame(&assign).unwrap().into()))
                                .await
                                .unwrap();
                        } else if !assigned_second {
                            assigned_second = true;
                            let w_cancel = worker_id.clone();
                            let assign = MasterMessage::AssignTask(TaskAssignment {
                                task_id: TaskId(2),
                                worker_id,
                                task_type: TaskType::List,
                                payload: TaskPayload::List {
                                    source: Source::DemoExchange,
                                    game_id: "10312".into(),
                                    platform: String::new(),
                                    page: 1,
                                    mode: "forward".into(),
                                },
                                credential_id: None,
                                lease_expires_at: "2026-11-27 01:00:00".into(),
                                require_proxy: false,
                                rate_ms: None,
                                lease_per_worker: false,
                                lane: None,
                            });
                            write
                                .send(Message::Binary(encode_frame(&assign).unwrap().into()))
                                .await
                                .unwrap();
                            sleep(Duration::from_millis(40)).await;
                            let cancel = MasterMessage::CancelTask {
                                task_id: TaskId(2),
                                worker_id: w_cancel,
                            };
                            write
                                .send(Message::Binary(encode_frame(&cancel).unwrap().into()))
                                .await
                                .unwrap();
                        } else {
                            let no_task = MasterMessage::NoTaskAvailable {
                                worker_id,
                                retry_after_ms: 80,
                            };
                            write
                                .send(Message::Binary(encode_frame(&no_task).unwrap().into()))
                                .await
                                .unwrap();
                        }
                    }
                    HostMessage::RequestCredential {
                        worker_id,
                        credential_id,
                    } => {
                        let resp = MasterMessage::CredentialResponse {
                            worker_id,
                            credential: Some(CredentialPayload {
                                credential_id,
                                version: 4,
                                secret: CredentialSecret {
                                    cookie: "sid=secret_cookie".into(),
                                    refresh_token: "rt_1".into(),
                                },
                            }),
                        };
                        write
                            .send(Message::Binary(encode_frame(&resp).unwrap().into()))
                            .await
                            .unwrap();
                    }
                    HostMessage::SubmitResult(res) => {
                        assert_eq!(res.task_id, TaskId(1));
                        assert_eq!(res.outcome, TaskOutcome::Ok);
                        assert_eq!(res.items_count, 3);
                        got_result_1 = true;
                    }
                    HostMessage::HostHeartbeat(_) => {
                        got_heartbeat = true;
                    }
                    HostMessage::Ping { seq } => {
                        let pong = MasterMessage::Pong { seq };
                        let _ = write
                            .send(Message::Binary(encode_frame(&pong).unwrap().into()))
                            .await;
                    }
                    _ => {}
                }
                if registered_workers.len() == 2 && got_result_1 && got_heartbeat {
                    break;
                }
            }
            (registered_workers, got_result_1, got_heartbeat)
        });

        let mut cfg = GlassConfig::default();
        cfg.host.host_id = "test-host".into();
        cfg.host.name = "Test Host".into();
        cfg.host.master_url = format!("ws://{addr}/ws/host");
        cfg.host.min_workers = 2;
        cfg.host.max_workers = 2;
        cfg.host.heartbeat_interval_secs = 1;

        let mut opts = HostDaemonOptions::from_config(cfg);
        opts.claim_idle_ms = 20;

        let saw_cred = Arc::new(Mutex::new(Vec::new()));
        let started_slow = Arc::new(AtomicU32::new(0));
        let exec = Arc::new(MockExecutor {
            saw_cred: Arc::clone(&saw_cred),
            started_slow: Arc::clone(&started_slow),
        });
        let daemon = HostDaemon::new(opts, exec, None);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let daemon_handle = tokio::spawn(async move { daemon.run(shutdown_rx).await });
        let (workers, got_res, got_hb) = timeout(Duration::from_secs(5), server_task)
            .await
            .expect("server timeout")
            .expect("server join");
        assert_eq!(workers.len(), 2);
        assert!(got_res);
        assert!(got_hb);
        assert_eq!(*saw_cred.lock().await, vec!["sid=secret_cookie".to_owned()]);
        assert_eq!(started_slow.load(Ordering::Relaxed), 1);

        let _ = shutdown_tx.send(true);
        let exit = timeout(Duration::from_secs(3), daemon_handle)
            .await
            .expect("daemon shutdown timeout")
            .expect("daemon join")
            .expect("daemon ok");
        assert_eq!(exit, DaemonExit::Shutdown);
    }

    #[tokio::test]
    async fn elastic_scale_spawns_and_stops_a_worker() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let host_id = HostId::try_new("scale-host").unwrap();

        let server_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let ws = tokio_tungstenite::accept_async(stream)
                .await
                .expect("ws accept");
            let (mut write, mut read) = ws.split();

            let first = read.next().await.expect("reg host").expect("frame");
            let Message::Binary(bytes) = first else {
                panic!("expected binary host registration");
            };
            let HostMessage::RegisterHost(host_reg) =
                decode_frame(&bytes).expect("decode host reg")
            else {
                panic!("expected RegisterHost");
            };
            let welcome = MasterMessage::Welcome {
                host_id: host_reg.host_id,
                server_time: "2026-11-27T00:00:00Z".to_owned(),
            };
            write
                .send(Message::Binary(encode_frame(&welcome).unwrap().into()))
                .await
                .unwrap();

            let spawned = WorkerId::try_new("scale-host-w1").unwrap();
            let mut saw_initial = false;
            let mut spawn_sent = false;
            let mut saw_spawned = false;
            let mut saw_stopped = false;
            while !(saw_initial && saw_spawned && saw_stopped) {
                let Ok(Some(Ok(Message::Binary(raw)))) =
                    timeout(Duration::from_secs(5), read.next()).await
                else {
                    break;
                };
                match decode_frame::<HostMessage>(&raw).expect("decode host msg") {
                    HostMessage::RegisterWorker(w) => {
                        if w.worker_id.as_str() == "scale-host-w0" {
                            assert!(!w.ephemeral, "startup worker must not be ephemeral");
                            saw_initial = true;
                        }
                        if w.worker_id == spawned {
                            assert!(w.ephemeral, "spawned worker must be ephemeral");
                            saw_spawned = true;
                            let stop = MasterMessage::ScaleWorker {
                                host_id: host_id.clone(),
                                worker_id: spawned.clone(),
                                action: ScaleAction::Stop,
                            };
                            write
                                .send(Message::Binary(encode_frame(&stop).unwrap().into()))
                                .await
                                .unwrap();
                        }
                    }
                    HostMessage::WorkerStopped { worker_id } if worker_id == spawned => {
                        saw_stopped = true;
                    }
                    HostMessage::Ping { seq } => {
                        let pong = MasterMessage::Pong { seq };
                        let _ = write
                            .send(Message::Binary(encode_frame(&pong).unwrap().into()))
                            .await;
                    }
                    _ => {}
                }
                if saw_initial && !spawn_sent && !saw_spawned {
                    spawn_sent = true;
                    let spawn = MasterMessage::ScaleWorker {
                        host_id: host_id.clone(),
                        worker_id: spawned.clone(),
                        action: ScaleAction::Spawn,
                    };
                    write
                        .send(Message::Binary(encode_frame(&spawn).unwrap().into()))
                        .await
                        .unwrap();
                }
            }
            (saw_initial, saw_spawned, saw_stopped)
        });

        let mut cfg = GlassConfig::default();
        cfg.host.host_id = "scale-host".into();
        cfg.host.name = "Scale Host".into();
        cfg.host.master_url = format!("ws://{addr}/ws/host");
        cfg.host.min_workers = 1;
        cfg.host.max_workers = 2;
        cfg.host.heartbeat_interval_secs = 1;
        let mut opts = HostDaemonOptions::from_config(cfg);
        opts.claim_idle_ms = 20;
        let exec = Arc::new(MockExecutor {
            saw_cred: Arc::new(Mutex::new(Vec::new())),
            started_slow: Arc::new(AtomicU32::new(0)),
        });
        let daemon = HostDaemon::new(opts, exec, None);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let daemon_handle = tokio::spawn(async move { daemon.run(shutdown_rx).await });

        let (saw_initial, saw_spawned, saw_stopped) = timeout(Duration::from_secs(8), server_task)
            .await
            .expect("server timeout")
            .expect("server join");
        assert!(saw_initial, "initial worker should register");
        assert!(
            saw_spawned,
            "ScaleWorker spawn should register a new worker"
        );
        assert!(saw_stopped, "drained worker should report WorkerStopped");

        let _ = shutdown_tx.send(true);
        let exit = timeout(Duration::from_secs(3), daemon_handle)
            .await
            .expect("daemon shutdown timeout")
            .expect("daemon join")
            .expect("daemon ok");
        assert_eq!(exit, DaemonExit::Shutdown);
    }

    #[tokio::test]
    async fn exec_command_round_trips_over_ws() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");

        let server_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let ws = tokio_tungstenite::accept_async(stream)
                .await
                .expect("ws accept");
            let (mut write, mut read) = ws.split();

            let first = read.next().await.expect("reg host").expect("frame");
            let Message::Binary(bytes) = first else {
                panic!("expected binary host registration");
            };
            let HostMessage::RegisterHost(host_reg) =
                decode_frame(&bytes).expect("decode host reg")
            else {
                panic!("expected RegisterHost");
            };
            let welcome = MasterMessage::Welcome {
                host_id: host_reg.host_id,
                server_time: "2026-11-27T00:00:00Z".to_owned(),
            };
            write
                .send(Message::Binary(encode_frame(&welcome).unwrap().into()))
                .await
                .unwrap();

            let mut exec_sent = false;
            let mut exec_result: Option<(i32, String, String)> = None;
            while exec_result.is_none() {
                let Ok(Some(Ok(Message::Binary(raw)))) =
                    timeout(Duration::from_secs(5), read.next()).await
                else {
                    break;
                };
                match decode_frame::<HostMessage>(&raw).expect("decode host msg") {
                    HostMessage::RegisterWorker(_) => {
                        if !exec_sent {
                            exec_sent = true;
                            let exec = MasterMessage::Exec {
                                request_id: "req-exec-1".to_owned(),
                                command: "echo exec-ok".to_owned(),
                                timeout_secs: 5,
                            };
                            write
                                .send(Message::Binary(encode_frame(&exec).unwrap().into()))
                                .await
                                .unwrap();
                        }
                    }
                    HostMessage::ExecResult {
                        request_id,
                        exit_code,
                        stdout,
                        stderr,
                    } if request_id == "req-exec-1" => {
                        exec_result = Some((exit_code, stdout, stderr));
                    }
                    HostMessage::Ping { seq } => {
                        let pong = MasterMessage::Pong { seq };
                        let _ = write
                            .send(Message::Binary(encode_frame(&pong).unwrap().into()))
                            .await;
                    }
                    _ => {}
                }
            }
            exec_result
        });

        let mut cfg = GlassConfig::default();
        cfg.host.host_id = "exec-host".into();
        cfg.host.name = "Exec Host".into();
        cfg.host.master_url = format!("ws://{addr}/ws/host");
        cfg.host.min_workers = 1;
        cfg.host.max_workers = 1;
        cfg.host.heartbeat_interval_secs = 1;
        let mut opts = HostDaemonOptions::from_config(cfg);
        opts.claim_idle_ms = 20;
        let exec = Arc::new(MockExecutor {
            saw_cred: Arc::new(Mutex::new(Vec::new())),
            started_slow: Arc::new(AtomicU32::new(0)),
        });
        let daemon = HostDaemon::new(opts, exec, None);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let daemon_handle = tokio::spawn(async move { daemon.run(shutdown_rx).await });

        let (exit_code, stdout, stderr) = timeout(Duration::from_secs(8), server_task)
            .await
            .expect("server timeout")
            .expect("server join")
            .expect("exec result");
        assert_eq!(exit_code, 0, "stderr: {stderr}");
        assert!(stdout.contains("exec-ok"), "stdout: {stdout}");

        let _ = shutdown_tx.send(true);
        let exit = timeout(Duration::from_secs(3), daemon_handle)
            .await
            .expect("daemon shutdown timeout")
            .expect("daemon join")
            .expect("daemon ok");
        assert_eq!(exit, DaemonExit::Shutdown);
    }

    #[test]
    fn captures_output_limited_to_cap() {
        let big = vec![b'x'; EXEC_MAX_OUTPUT_BYTES + 10];
        assert_eq!(capture_output(&big).len(), EXEC_MAX_OUTPUT_BYTES);
        assert_eq!(capture_output(b"ok"), "ok");
    }

    /// Executor that parks the first task until released, so a drain can be observed mid-flight.
    struct GatedExecutor {
        started: Arc<AtomicU32>,
        release: Arc<tokio::sync::Notify>,
    }

    impl CrawlExecutor for GatedExecutor {
        fn execute<'a>(
            &'a self,
            task: &'a TaskAssignment,
            _cred: Option<&'a CredentialPayload>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = TaskResult> + Send + 'a>> {
            Box::pin(async move {
                self.started.fetch_add(1, Ordering::Relaxed);
                self.release.notified().await;
                TaskResult {
                    task_id: task.task_id,
                    worker_id: task.worker_id.clone(),
                    outcome: TaskOutcome::Ok,
                    duration_ms: 5,
                    items_count: 1,
                    payload_json: "{}".to_owned(),
                    error_context: None,
                    timing: None,
                }
            })
        }
    }

    #[tokio::test]
    async fn draining_worker_stops_claiming_but_finishes_in_flight_submit() {
        let (out_tx, mut out_rx) = mpsc::channel::<HostMessage>(16);
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        let active_tasks = Arc::new(AtomicU32::new(0));
        let draining = Arc::new(AtomicBool::new(false));
        let state = Arc::new(WorkerState {
            id: WorkerId::try_new("drain-w0").unwrap(),
            capacity: AtomicU32::new(1),
            max_capacity: 1,
            sem: Arc::new(Semaphore::new(1)),
            active_tasks: Arc::clone(&active_tasks),
            event_tx: ev_tx.clone(),
            cred_waiters: Arc::new(Mutex::new(VecDeque::new())),
            draining: Arc::clone(&draining),
        });

        let started = Arc::new(AtomicU32::new(0));
        let release = Arc::new(tokio::sync::Notify::new());
        let exec = Arc::new(GatedExecutor {
            started: Arc::clone(&started),
            release: Arc::clone(&release),
        });
        let handle = spawn_logical_worker(
            Arc::clone(&state),
            ev_rx,
            out_tx,
            exec,
            vec![Source::DemoMarket],
            10,
        );

        let assign = |task_id: u64| {
            WorkerEvent::Assign(TaskAssignment {
                task_id: TaskId(task_id),
                worker_id: WorkerId::try_new("drain-w0").unwrap(),
                task_type: TaskType::List,
                payload: TaskPayload::List {
                    source: Source::DemoMarket,
                    game_id: "303".into(),
                    platform: "6".into(),
                    page: 1,
                    mode: "forward".into(),
                },
                credential_id: None,
                lease_expires_at: "2026-11-27 01:00:00".into(),
                require_proxy: false,
                rate_ms: None,
                lease_per_worker: false,
                lane: None,
            })
        };

        ev_tx.send(assign(1)).unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while started.load(Ordering::Relaxed) == 0 {
            assert!(tokio::time::Instant::now() < deadline, "task never started");
            sleep(Duration::from_millis(5)).await;
        }

        // Drain, then discard claims queued before the flag flipped.
        draining.store(true, Ordering::SeqCst);
        while out_rx.try_recv().is_ok() {}

        // New assignments are ignored while draining.
        ev_tx.send(assign(7)).unwrap();
        release.notify_waiters();

        let mut saw_submit = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while !saw_submit {
            assert!(
                tokio::time::Instant::now() < deadline,
                "in-flight task never submitted while draining"
            );
            match timeout(Duration::from_millis(200), out_rx.recv()).await {
                Ok(Some(HostMessage::SubmitResult(res))) => {
                    assert_eq!(res.task_id, TaskId(1));
                    saw_submit = true;
                }
                Ok(Some(HostMessage::ClaimTask { .. })) => {
                    panic!("draining worker must not send ClaimTask");
                }
                Ok(Some(_)) | Ok(None) => {}
                Err(_) => {}
            }
        }
        // Give the worker a moment to (wrongly) pick up the ignored assignment.
        sleep(Duration::from_millis(100)).await;
        assert_eq!(started.load(Ordering::Relaxed), 1);
        assert_eq!(active_tasks.load(Ordering::Relaxed), 0);
        handle.abort();
    }

    #[tokio::test]
    async fn update_applied_after_session_drop_still_restarts() {
        use ed25519_dalek::{Signer, SigningKey};
        use glass_core::crypto::sha256_hex;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        // Release payload served over plain HTTP after a short delay, so the WS session
        // that spawned the update task is already gone when the download finishes.
        let file_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind file");
        let file_addr = file_listener.local_addr().expect("file addr");
        let signing = SigningKey::from_bytes(&[0x5au8; 32]);
        let payload = b"glass-host-binary-v9.9.9".to_vec();
        let public_key_hex = hex::encode(signing.verifying_key().to_bytes());
        let notice = ReleaseNotice {
            version: "9.9.9".to_owned(),
            download_url: format!("http://{file_addr}/glass-host"),
            sha256_hex: sha256_hex(&payload),
            ed25519_sig_hex: hex::encode(signing.sign(&payload).to_bytes()),
            ml_dsa_sig_hex: String::new(),
        };
        let served_payload = payload.clone();
        let file_task = tokio::spawn(async move {
            let (mut stream, _) = file_listener.accept().await.expect("file accept");
            let mut request = Vec::new();
            let mut buf = [0u8; 512];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = stream.read(&mut buf).await.expect("read request");
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..read]);
            }
            sleep(Duration::from_millis(300)).await;
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                served_payload.len()
            );
            stream
                .write_all(header.as_bytes())
                .await
                .expect("write header");
            stream
                .write_all(&served_payload)
                .await
                .expect("write payload");
            stream.shutdown().await.expect("shutdown file");
        });

        // Fake master: RegisterHost -> Welcome -> UpdateAvailable -> close.
        let master_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind master");
        let master_addr = master_listener.local_addr().expect("master addr");
        let master_task = tokio::spawn(async move {
            let (stream, _) = master_listener.accept().await.expect("master accept");
            let ws = tokio_tungstenite::accept_async(stream)
                .await
                .expect("ws accept");
            let (mut write, mut read) = ws.split();
            let first = read.next().await.expect("register").expect("frame");
            let Message::Binary(bytes) = first else {
                panic!("expected host registration");
            };
            let Ok(HostMessage::RegisterHost(reg)) = decode_frame(&bytes) else {
                panic!("expected RegisterHost");
            };
            let welcome = MasterMessage::Welcome {
                host_id: reg.host_id,
                server_time: "2026-12-01T00:00:00Z".to_owned(),
            };
            write
                .send(Message::Binary(encode_frame(&welcome).unwrap().into()))
                .await
                .unwrap();
            write
                .send(Message::Binary(
                    encode_frame(&MasterMessage::UpdateAvailable(notice))
                        .unwrap()
                        .into(),
                ))
                .await
                .unwrap();
            drop(write);
            drop(read);
        });

        let dir = std::env::temp_dir().join(format!("glass-daemon-update-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let target = dir.join("glass-host.bin");
        std::fs::write(&target, b"glass-host-binary-v0.1.0").expect("seed target");
        let updater = SelfUpdater {
            public_key_hex,
            ml_dsa_public_key_hex: String::new(),
            current_version: "0.1.0".to_owned(),
            target_binary: target.clone(),
            master_http_base: String::new(),
            cluster_token: String::new(),
            master_ca_pem_path: String::new(),
        };

        let mut cfg = GlassConfig::default();
        cfg.host.host_id = "update-host".into();
        cfg.host.name = "Update Host".into();
        cfg.host.master_url = format!("ws://{master_addr}/ws/host");
        cfg.host.min_workers = 1;
        cfg.host.max_workers = 1;
        cfg.host.heartbeat_interval_secs = 1;
        let mut opts = HostDaemonOptions::from_config(cfg);
        opts.reconnect_base_ms = 50;
        opts.reconnect_max_ms = 100;
        opts.claim_idle_ms = 20;
        let executor = Arc::new(MockExecutor {
            saw_cred: Arc::new(Mutex::new(Vec::new())),
            started_slow: Arc::new(AtomicU32::new(0)),
        });
        let daemon = HostDaemon::new(opts, executor, Some(updater));
        let (_shutdown_tx, shutdown_rx) = watch::channel(false);

        let exit = timeout(Duration::from_secs(15), daemon.run(shutdown_rx))
            .await
            .expect("update restart timed out")
            .expect("daemon ok");
        assert_eq!(exit, DaemonExit::RestartForUpdate(target.clone()));
        assert_eq!(std::fs::read(&target).expect("read updated"), payload);

        master_task.abort();
        file_task.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
