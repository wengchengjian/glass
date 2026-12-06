//! P-WireProto: property tests for the host <-> master wire protocol.
//!
//! The historical bug family here is "a frame that encodes fine but decodes into a
//! different value" (silent field loss on optional/defaulted fields) and "a frame with
//! unknown fields breaking forward compatibility". Both are round-trip properties.

use proptest::prelude::*;

use crate::domain::{
    CapacitySnapshot, CredentialPayload, CredentialSecret, HostHeartbeat, HostRegistration,
    ProxyLeaseInfo, ProxyPoolStats, ReleaseNotice, TaskAssignment, TaskOutcome, TaskPayload,
    TaskResult, TaskType, WorkerHeartbeat, WorkerRegistration,
};
use crate::ids::{CredentialId, HostId, Source, TaskId, WorkerId};
use crate::wire::{
    FRAME_FLAG_RAW, HostMessage, MasterMessage, ProxyPoolEndpoint, ScaleAction, decode_frame,
    encode_frame,
};

fn arb_source() -> impl Strategy<Value = Source> {
    prop::sample::select(Source::ALL.to_vec())
}

fn arb_host_id() -> impl Strategy<Value = HostId> {
    "[a-zA-Z0-9_-]{1,16}".prop_map(|s| HostId::try_new(s).expect("host id"))
}

fn arb_worker_id() -> impl Strategy<Value = WorkerId> {
    "[a-zA-Z0-9_-]{1,16}".prop_map(|s| WorkerId::try_new(s).expect("worker id"))
}

fn arb_credential_id() -> impl Strategy<Value = CredentialId> {
    "[a-zA-Z0-9_-]{1,16}".prop_map(|s| CredentialId::try_new(s).expect("credential id"))
}

fn arb_opt_f32() -> impl Strategy<Value = Option<f32>> {
    prop::option::of(0.0f32..65_536.0)
}

fn arb_capacity() -> impl Strategy<Value = CapacitySnapshot> {
    (
        0u32..64,
        0u32..64,
        0u32..64,
        arb_opt_f32(),
        arb_opt_f32(),
        arb_opt_f32(),
    )
        .prop_map(
            |(capacity, max_capacity, active_tasks, cpu_percent, mem_used_mb, mem_total_mb)| {
                CapacitySnapshot {
                    capacity,
                    max_capacity,
                    active_tasks,
                    cpu_percent,
                    mem_used_mb,
                    mem_total_mb,
                    mem_avail_mb: mem_total_mb,
                    proc_cpu: cpu_percent,
                    proc_mem_mb: mem_used_mb,
                }
            },
        )
}

fn arb_proxy_stats() -> impl Strategy<Value = ProxyPoolStats> {
    (
        any::<u64>(),
        any::<u64>(),
        any::<u64>(),
        any::<u64>(),
        0.0f64..1_000.0,
    )
        .prop_map(
            |(fetches, cache_hits, failures, fetches_1h, daily_rate)| ProxyPoolStats {
                fetches,
                cache_hits,
                failures,
                fetches_1h,
                fetches_24h: fetches,
                fetches_by_source_1h: Default::default(),
                fetches_by_source_24h: Default::default(),
                fetches_by_task_type_1h: Default::default(),
                fetches_by_task_type_24h: Default::default(),
                surplus: None,
                daily_rate,
                est_days: None,
                last_error: None,
                extractions_delta: 0,
                failures_delta: 0,
            },
        )
}

fn arb_host_registration() -> impl Strategy<Value = HostRegistration> {
    (
        arb_host_id(),
        "[a-zA-Z0-9 ]{0,24}",
        "[a-z0-9-]{1,24}",
        "[0-9.]{1,16}",
        0u32..8,
        0u32..8,
        "[a-zA-Z0-9]{0,16}",
    )
        .prop_map(
            |(host_id, name, platform, version, min_workers, max_workers, machine_id)| {
                HostRegistration {
                    host_id,
                    name,
                    platform,
                    version,
                    min_workers,
                    max_workers,
                    machine_id,
                }
            },
        )
}

fn arb_worker_registration() -> impl Strategy<Value = WorkerRegistration> {
    (
        arb_worker_id(),
        arb_host_id(),
        "[a-zA-Z0-9 ]{0,16}",
        prop::collection::vec(arb_source(), 0..4),
        0u32..16,
    )
        .prop_map(|(worker_id, host_id, name, supported_sources, capacity)| {
            WorkerRegistration {
                worker_id,
                host_id,
                name,
                platform: "linux-x86_64".to_owned(),
                version: "0.1.0".to_owned(),
                supported_sources,
                capacity,
                max_capacity: capacity,
                ephemeral: false,
            }
        })
}

fn arb_task_outcome() -> impl Strategy<Value = TaskOutcome> {
    prop_oneof![
        Just(TaskOutcome::Ok),
        Just(TaskOutcome::AuthExpired),
        (0u64..7_200, any::<bool>()).prop_map(|(retry_after_secs, egress_scoped)| {
            TaskOutcome::Blocked {
                retry_after_secs,
                egress_scoped,
            }
        }),
        "[a-zA-Z0-9 ]{0,32}".prop_map(|message| TaskOutcome::Error { message }),
    ]
}

fn arb_task_payload() -> impl Strategy<Value = TaskPayload> {
    (arb_source(), "[a-zA-Z0-9]{1,12}", 0u32..64).prop_map(|(source, game_id, page)| {
        TaskPayload::List {
            source,
            game_id,
            platform: "6".to_owned(),
            page,
            mode: "forward".to_owned(),
        }
    })
}

fn arb_task_result() -> impl Strategy<Value = TaskResult> {
    (
        any::<u64>(),
        arb_worker_id(),
        arb_task_outcome(),
        any::<u64>(),
        any::<u32>(),
        "[a-zA-Z0-9{}\":, ]{0,64}",
    )
        .prop_map(
            |(task_id, worker_id, outcome, duration_ms, items_count, payload_json)| TaskResult {
                task_id: TaskId(task_id),
                worker_id,
                outcome,
                duration_ms,
                items_count,
                payload_json,
                error_context: None,
                timing: None,
            },
        )
}

fn arb_host_message() -> impl Strategy<Value = HostMessage> {
    prop_oneof![
        arb_host_registration().prop_map(HostMessage::RegisterHost),
        arb_worker_registration().prop_map(HostMessage::RegisterWorker),
        (
            arb_host_id(),
            any::<u32>(),
            arb_capacity(),
            prop::option::of(0u8..100),
            prop::option::of(any::<bool>()),
            prop::option::of(0.0f32..100.0),
            prop::option::of(arb_proxy_stats()),
        )
            .prop_map(
                |(
                    host_id,
                    active_workers,
                    metrics,
                    battery_level,
                    battery_charging,
                    disk,
                    stats,
                )| {
                    HostMessage::HostHeartbeat(HostHeartbeat {
                        host_id,
                        active_workers,
                        metrics,
                        battery_level,
                        battery_charging,
                        disk_percent: disk,
                        proxy_stats: stats,
                    })
                }
            ),
        (
            arb_worker_id(),
            arb_host_id(),
            arb_capacity(),
            any::<bool>(),
            prop::collection::vec(arb_proxy_lease_info(), 0..3),
        )
            .prop_map(
                |(worker_id, host_id, metrics, browser_awake, proxy_leases)| {
                    HostMessage::WorkerHeartbeat(WorkerHeartbeat {
                        worker_id,
                        host_id,
                        metrics,
                        browser_awake,
                        proxy_leases,
                    })
                }
            ),
        (
            arb_worker_id(),
            any::<u32>(),
            prop::collection::vec(arb_source(), 0..4)
        )
            .prop_map(|(worker_id, free_slots, supported_sources)| {
                HostMessage::ClaimTask {
                    worker_id,
                    free_slots,
                    supported_sources,
                }
            }),
        arb_task_result().prop_map(HostMessage::SubmitResult),
        (arb_worker_id(), arb_credential_id()).prop_map(|(worker_id, credential_id)| {
            HostMessage::RequestCredential {
                worker_id,
                credential_id,
            }
        }),
        (
            arb_worker_id(),
            arb_credential_id(),
            any::<u64>(),
            "[a-z=; ]{0,24}"
        )
            .prop_map(|(worker_id, credential_id, expected_version, cookie)| {
                HostMessage::ReportCredentialRefresh {
                    worker_id,
                    credential_id,
                    expected_version,
                    secret: CredentialSecret {
                        cookie,
                        refresh_token: String::new(),
                    },
                }
            }),
        arb_worker_id().prop_map(|worker_id| HostMessage::WorkerStopped { worker_id }),
        (
            "[a-zA-Z0-9-]{0,16}",
            any::<i32>(),
            "[ -~]{0,32}",
            "[ -~]{0,32}"
        )
            .prop_map(
                |(request_id, exit_code, stdout, stderr)| HostMessage::ExecResult {
                    request_id,
                    exit_code,
                    stdout,
                    stderr,
                }
            ),
        any::<u64>().prop_map(|seq| HostMessage::Ping { seq }),
    ]
}

fn arb_proxy_lease_info() -> impl Strategy<Value = ProxyLeaseInfo> {
    (
        arb_worker_id(),
        arb_source(),
        "[a-z0-9.:]{1,24}",
        any::<u64>(),
        any::<u64>(),
        prop::option::of(any::<i64>()),
        any::<bool>(),
    )
        .prop_map(
            |(worker_id, source, egress, remaining_secs, ttl_secs, surplus, exclusive)| {
                ProxyLeaseInfo {
                    worker_id: worker_id.as_str().to_owned(),
                    source: source.as_str().to_owned(),
                    egress,
                    remaining_secs,
                    ttl_secs,
                    surplus,
                    exclusive,
                }
            },
        )
}

fn arb_release_notice() -> impl Strategy<Value = ReleaseNotice> {
    (
        "[0-9.]{1,12}",
        "https://[a-z0-9./-]{1,32}",
        "[a-f0-9]{0,64}",
        "[a-f0-9]{0,128}",
        "[a-f0-9]{0,8192}",
    )
        .prop_map(
            |(version, download_url, sha256_hex, ed25519_sig_hex, ml_dsa_sig_hex)| ReleaseNotice {
                version,
                download_url,
                sha256_hex,
                ed25519_sig_hex,
                ml_dsa_sig_hex,
            },
        )
}

fn arb_master_message() -> impl Strategy<Value = MasterMessage> {
    prop_oneof![
        (arb_host_id(), "[0-9-: ]{0,24}").prop_map(|(host_id, server_time)| {
            MasterMessage::Welcome {
                host_id,
                server_time,
            }
        }),
        (
            any::<u64>(),
            arb_worker_id(),
            arb_task_payload(),
            prop::option::of(arb_credential_id()),
            any::<bool>(),
            prop::option::of(0u64..2_000),
            any::<bool>(),
        )
            .prop_map(
                |(
                    task_id,
                    worker_id,
                    payload,
                    credential_id,
                    require_proxy,
                    rate_ms,
                    lease_per_worker,
                )| MasterMessage::AssignTask(TaskAssignment {
                    task_id: TaskId(task_id),
                    worker_id,
                    task_type: TaskType::List,
                    payload,
                    credential_id,
                    lease_expires_at: "2026-01-01 00:00:00".to_owned(),
                    require_proxy,
                    rate_ms,
                    lease_per_worker,
                    lane: None,
                })
            ),
        (arb_worker_id(), any::<u64>()).prop_map(|(worker_id, retry_after_ms)| {
            MasterMessage::NoTaskAvailable {
                worker_id,
                retry_after_ms,
            }
        }),
        (
            arb_worker_id(),
            prop::option::of((arb_credential_id(), any::<u64>(), "[a-z=;]{0,16}"))
        )
            .prop_map(
                |(worker_id, credential)| MasterMessage::CredentialResponse {
                    worker_id,
                    credential: credential.map(|(credential_id, version, cookie)| {
                        CredentialPayload {
                            credential_id,
                            version,
                            secret: CredentialSecret {
                                cookie,
                                refresh_token: String::new(),
                            },
                        }
                    }),
                }
            ),
        (any::<u64>(), arb_worker_id()).prop_map(|(task_id, worker_id)| {
            MasterMessage::CancelTask {
                task_id: TaskId(task_id),
                worker_id,
            }
        }),
        (
            arb_host_id(),
            arb_worker_id(),
            prop_oneof![Just(ScaleAction::Spawn), Just(ScaleAction::Stop)],
        )
            .prop_map(|(host_id, worker_id, action)| MasterMessage::ScaleWorker {
                host_id,
                worker_id,
                action,
            }),
        ("[a-zA-Z0-9-]{0,16}", "[a-zA-Z0-9 =/_-]{0,32}", 0u64..120,).prop_map(
            |(request_id, command, timeout_secs)| MasterMessage::Exec {
                request_id,
                command,
                timeout_secs,
            }
        ),
        (
            "[a-zA-Z0-9-]{0,16}",
            arb_source(),
            "[a-zA-Z0-9]{0,16}",
            "[a-zA-Z0-9]{0,16}",
            "[a-zA-Z0-9]{0,8}",
        )
            .prop_map(|(request_id, source, product_id, game_id, platform)| {
                MasterMessage::AnalyzeUrl {
                    request_id,
                    source,
                    product_id,
                    game_id,
                    platform,
                    credential: None,
                }
            }),
        "[a-z0-9.:]{1,24}".prop_map(|egress| MasterMessage::InvalidateProxy { egress }),
        prop::collection::vec(arb_proxy_pool_endpoint(), 0..3)
            .prop_map(|pools| MasterMessage::ProxyPools { pools }),
        arb_release_notice().prop_map(MasterMessage::UpdateAvailable),
        any::<u64>().prop_map(|seq| MasterMessage::Pong { seq }),
        ("[a-zA-Z0-9 ]{0,32}", any::<u16>())
            .prop_map(|(message, code)| MasterMessage::Error { code, message }),
    ]
}

fn arb_proxy_pool_endpoint() -> impl Strategy<Value = ProxyPoolEndpoint> {
    (
        "[a-z0-9-]{1,12}",
        "[a-zA-Z0-9 ]{0,16}",
        "https?://[a-z0-9./-]{1,32}",
        any::<bool>(),
    )
        .prop_map(|(id, name, url, enabled)| ProxyPoolEndpoint {
            id,
            name,
            url,
            enabled,
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    /// Every host message survives encode -> decode at the value level, including
    /// optional/defaulted fields (the silent-field-loss family).
    #[test]
    fn host_messages_round_trip(msg in arb_host_message()) {
        let frame = encode_frame(&msg).expect("encode");
        let decoded: HostMessage = decode_frame(&frame).expect("decode");
        prop_assert_eq!(decoded, msg);
    }

    /// Same for master -> host messages.
    #[test]
    fn master_messages_round_trip(msg in arb_master_message()) {
        let frame = encode_frame(&msg).expect("encode");
        let decoded: MasterMessage = decode_frame(&frame).expect("decode");
        prop_assert_eq!(decoded, msg);
    }

    /// A truncated frame must never silently decode into a different valid message:
    /// it either errors or yields exactly the original value.
    #[test]
    fn truncated_frames_error_instead_of_decoding_garbage(
        msg in arb_host_message(),
        cut in 0usize..32,
    ) {
        let frame = encode_frame(&msg).expect("encode");
        if frame.len() <= cut {
            return Ok(());
        }
        let truncated = &frame[..frame.len() - cut];
        if let Ok(decoded) = decode_frame::<HostMessage>(truncated) {
            prop_assert_eq!(decoded, msg);
        }
    }

    /// Encoding is deterministic: the same message always produces identical bytes.
    #[test]
    fn encoding_is_deterministic(msg in arb_host_message()) {
        prop_assert_eq!(
            encode_frame(&msg).expect("encode"),
            encode_frame(&msg).expect("encode")
        );
    }
}

/// Uncompressed frames carry the raw flag byte and decode through the generic entry point.
/// A small fixed message keeps the frame below the zstd threshold, so this asserts the
/// raw flag deterministically instead of depending on the generated payload size.
#[test]
fn raw_flag_frames_round_trip() {
    let msg = MasterMessage::NoTaskAvailable {
        worker_id: WorkerId::try_new("w-raw").expect("worker id"),
        retry_after_ms: 1_000,
    };
    let frame = encode_frame(&msg).expect("encode");
    assert_eq!(frame[0], FRAME_FLAG_RAW);
    let decoded: MasterMessage = decode_frame(&frame).expect("decode");
    assert_eq!(decoded, msg);
}
