//! Verification-only fake host for the machine-plane WebSocket.
//!
//! Connects to a running `glass-master`, registers one host and one logical worker,
//! sends heartbeats, claims one queued task, submits an empty successful result, and
//! prints one JSON object per step. The `verify-glass` backend lane runs this against
//! an isolated scratch instance; it is not part of the production binary.

use std::io::Write;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::Parser;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use glass_proto::{
    CapacitySnapshot, HostHeartbeat, HostId, HostMessage, HostRegistration, MasterMessage, Source,
    TaskOutcome, TaskResult, WorkerHeartbeat, WorkerId, WorkerRegistration, decode_frame,
    encode_frame,
};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;
type WsWrite = SplitSink<WsStream, Message>;
type WsRead = SplitStream<WsStream>;

#[derive(Debug, Parser)]
struct Args {
    /// Machine-plane WebSocket URL.
    #[arg(long, default_value = "ws://127.0.0.1:18082/ws/host")]
    url: String,
    /// Shared cluster token (sent as `Authorization: Bearer`).
    #[arg(long, default_value = "verify-cluster-token")]
    token: String,
    /// Host id to register.
    #[arg(long, default_value = "verify-host")]
    host_id: String,
    /// Logical worker id to register.
    #[arg(long, default_value = "verify-worker")]
    worker_id: String,
    /// Stable machine fingerprint (must be unique per live host).
    #[arg(long, default_value = "verify-machine")]
    machine_id: String,
    /// Per-message receive timeout.
    #[arg(long, default_value_t = 15)]
    timeout_secs: u64,
    /// Keep the WebSocket open after the proof so external checks can observe `online`.
    #[arg(long, default_value_t = 0)]
    hold_seconds: u64,
}

fn emit(step: &str, detail: Value) {
    println!("{}", json!({ "step": step, "detail": detail }));
    let _ = std::io::stdout().flush();
}

async fn send(write: &mut WsWrite, msg: &HostMessage) -> Result<()> {
    let frame = encode_frame(msg).context("encode HostMessage")?;
    write
        .send(Message::Binary(frame.into()))
        .await
        .context("send WS frame")
}

async fn recv(read: &mut WsRead, timeout: Duration) -> Result<MasterMessage> {
    loop {
        match tokio::time::timeout(timeout, read.next()).await {
            Err(_) => bail!("timed out waiting for master message"),
            Ok(None) => bail!("master closed the socket"),
            Ok(Some(Err(err))) => return Err(err).context("read WS frame"),
            Ok(Some(Ok(Message::Binary(bytes)))) => {
                return decode_frame::<MasterMessage>(&bytes).context("decode MasterMessage");
            }
            Ok(Some(Ok(Message::Close(_)))) => bail!("master sent a close frame"),
            Ok(Some(Ok(_))) => continue,
        }
    }
}

fn capacity_snapshot() -> CapacitySnapshot {
    CapacitySnapshot {
        capacity: 1,
        max_capacity: 1,
        active_tasks: 0,
        cpu_percent: Some(1.0),
        mem_used_mb: Some(16.0),
        mem_total_mb: Some(1024.0),
        mem_avail_mb: Some(1008.0),
        proc_cpu: None,
        proc_mem_mb: None,
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let host_id = HostId::try_new(args.host_id.clone()).map_err(|err| anyhow::anyhow!("{err}"))?;
    let worker_id =
        WorkerId::try_new(args.worker_id.clone()).map_err(|err| anyhow::anyhow!("{err}"))?;
    let timeout = Duration::from_secs(args.timeout_secs.max(1));

    let mut request = args.url.as_str().into_client_request()?;
    request
        .headers_mut()
        .insert("Authorization", format!("Bearer {}", args.token).parse()?);
    let (stream, _) = tokio_tungstenite::connect_async(request)
        .await
        .context("connect machine WebSocket")?;
    let (mut write, mut read) = stream.split();
    emit("connected", json!({ "url": args.url }));

    send(
        &mut write,
        &HostMessage::RegisterHost(HostRegistration {
            host_id: host_id.clone(),
            name: "verify host".to_owned(),
            platform: "verify-x86_64".to_owned(),
            version: "0.1.0".to_owned(),
            min_workers: 1,
            max_workers: 1,
            machine_id: args.machine_id.clone(),
        }),
    )
    .await?;

    loop {
        match recv(&mut read, timeout).await? {
            MasterMessage::Welcome {
                host_id,
                server_time,
            } => {
                emit(
                    "welcome",
                    json!({ "host_id": host_id.as_str(), "server_time": server_time }),
                );
                break;
            }
            MasterMessage::Error { code, message } => {
                bail!("host registration rejected: {code} {message}");
            }
            other => emit("ignored", serde_json::to_value(&other)?),
        }
    }

    send(
        &mut write,
        &HostMessage::RegisterWorker(WorkerRegistration {
            worker_id: worker_id.clone(),
            host_id: host_id.clone(),
            name: "verify worker".to_owned(),
            platform: "verify-x86_64".to_owned(),
            version: "0.1.0".to_owned(),
            supported_sources: Source::ALL.to_vec(),
            capacity: 1,
            max_capacity: 1,
            ephemeral: false,
        }),
    )
    .await?;
    emit(
        "register_worker",
        json!({ "worker_id": worker_id.as_str() }),
    );

    send(
        &mut write,
        &HostMessage::HostHeartbeat(HostHeartbeat {
            host_id: host_id.clone(),
            active_workers: 1,
            metrics: capacity_snapshot(),
            battery_level: None,
            battery_charging: None,
            disk_percent: None,
            proxy_stats: None,
        }),
    )
    .await?;
    send(
        &mut write,
        &HostMessage::WorkerHeartbeat(WorkerHeartbeat {
            worker_id: worker_id.clone(),
            host_id: host_id.clone(),
            metrics: capacity_snapshot(),
            browser_awake: false,
            proxy_leases: Vec::new(),
        }),
    )
    .await?;
    emit("heartbeat", json!({ "host_id": host_id.as_str() }));

    send(
        &mut write,
        &HostMessage::ClaimTask {
            worker_id: worker_id.clone(),
            free_slots: 1,
            supported_sources: Source::ALL.to_vec(),
        },
    )
    .await?;

    let assignment = loop {
        match recv(&mut read, timeout).await? {
            MasterMessage::AssignTask(assignment) => break assignment,
            MasterMessage::NoTaskAvailable { retry_after_ms, .. } => {
                emit("no_task", json!({ "retry_after_ms": retry_after_ms }));
                emit("done", json!({ "ok": false, "reason": "no_task" }));
                return Ok(());
            }
            MasterMessage::Error { code, message } => {
                bail!("claim rejected: {code} {message}");
            }
            other => emit("ignored", serde_json::to_value(&other)?),
        }
    };
    emit(
        "assigned",
        json!({
            "task_id": assignment.task_id.0,
            "worker_id": assignment.worker_id.as_str(),
            "task_type": assignment.task_type.as_str(),
            "lease_expires_at": assignment.lease_expires_at,
            "payload": serde_json::to_value(&assignment.payload)?,
        }),
    );

    send(
        &mut write,
        &HostMessage::SubmitResult(TaskResult {
            task_id: assignment.task_id,
            worker_id: worker_id.clone(),
            outcome: TaskOutcome::Ok,
            duration_ms: 5,
            items_count: 0,
            payload_json: "{}".to_owned(),
            error_context: None,
            timing: None,
        }),
    )
    .await?;
    emit("submitted", json!({ "task_id": assignment.task_id.0 }));

    send(&mut write, &HostMessage::Ping { seq: 1 }).await?;
    loop {
        match recv(&mut read, timeout).await? {
            MasterMessage::Pong { seq } => {
                emit("pong", json!({ "seq": seq }));
                break;
            }
            other => emit("ignored", serde_json::to_value(&other)?),
        }
    }

    tokio::time::sleep(Duration::from_millis(300)).await;
    if args.hold_seconds > 0 {
        emit("holding", json!({ "seconds": args.hold_seconds }));
        tokio::time::sleep(Duration::from_secs(args.hold_seconds)).await;
    }
    emit("done", json!({ "ok": true }));
    Ok(())
}
