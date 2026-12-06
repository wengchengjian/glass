#![cfg(feature = "db-sea")]

//! Phase 4 runtime smoke: the same queue/session/host scenario on SQLite and PostgreSQL.

use glass_core::db_sea::SeaRuntime;
use glass_core::runtime_models::{
    CrawlEventRow, NewAuditEvent, NewTask, ProxyFetchEvent, SourceHealthSignal, SourceHealthState,
};
use glass_proto::{
    CapacitySnapshot, HostHeartbeat, HostId, HostRegistration, NodeStatus, ProxyLeaseInfo, Source,
    TaskStatus, TaskType, WorkerHeartbeat, WorkerId, WorkerRegistration,
};
use sea_orm::{ConnectionTrait, Database, Statement};

fn new_task(
    task_type: TaskType,
    dedupe_key: Option<&str>,
    source: &str,
    priority: i32,
    max_attempts: u32,
    not_before: Option<&str>,
) -> NewTask {
    NewTask {
        task_type,
        dedupe_key: dedupe_key.map(str::to_owned),
        source: source.to_owned(),
        target_key: format!("{source}:demo:"),
        payload_json: "{}".to_owned(),
        priority,
        credential_id: None,
        max_attempts,
        not_before: not_before.map(str::to_owned),
        require_proxy: false,
    }
}

fn capacity(active_tasks: u32) -> CapacitySnapshot {
    CapacitySnapshot {
        capacity: 1,
        max_capacity: 2,
        active_tasks,
        cpu_percent: Some(10.0),
        mem_used_mb: Some(100.0),
        mem_total_mb: Some(200.0),
        mem_avail_mb: Some(100.0),
        proc_cpu: Some(5.0),
        proc_mem_mb: Some(50.0),
    }
}

async fn assert_runtime(runtime: &SeaRuntime) {
    let now = "2027-01-01 12:00:00";
    let later = "2027-01-01 12:10:00";
    let health_later = "2027-01-01 12:20:00";

    let host_id = HostId::try_new("h1").expect("host id");
    let worker_id = WorkerId::try_new("w1").expect("worker id");
    runtime
        .upsert_host(&HostRegistration {
            host_id: host_id.clone(),
            name: "host one".to_owned(),
            platform: "linux-x86_64".to_owned(),
            version: "1.2.3".to_owned(),
            min_workers: 1,
            max_workers: 2,
            machine_id: "machine-1".to_owned(),
        })
        .await
        .expect("upsert host");
    runtime
        .upsert_worker(&WorkerRegistration {
            worker_id: worker_id.clone(),
            host_id: host_id.clone(),
            name: "worker one".to_owned(),
            platform: "linux-x86_64".to_owned(),
            version: "1.2.3".to_owned(),
            supported_sources: vec![Source::DemoExchange, Source::DemoMarket],
            capacity: 1,
            max_capacity: 2,
            ephemeral: false,
        })
        .await
        .expect("upsert worker");
    assert_eq!(runtime.list_hosts().await.expect("hosts").len(), 1);
    assert_eq!(runtime.list_workers().await.expect("workers").len(), 1);
    assert_eq!(
        runtime.worker_node_type("w1").await.expect("node type"),
        Some("worker".to_owned())
    );
    runtime
        .set_worker_status("w1", NodeStatus::Draining)
        .await
        .expect("worker status");
    assert!(
        !runtime
            .set_worker_status_if_conn("w1", NodeStatus::Offline, "wrong")
            .await
            .expect("status if conn")
    );
    let worker = runtime
        .list_workers()
        .await
        .expect("workers")
        .into_iter()
        .find(|row| row.worker_id == "w1")
        .expect("worker row");
    assert_ne!(
        worker.last_heartbeat, "0",
        "registration must write a real heartbeat timestamp"
    );
    runtime
        .upsert_worker_with_conn(
            &WorkerRegistration {
                worker_id: worker_id.clone(),
                host_id: host_id.clone(),
                name: "worker one".to_owned(),
                platform: "linux-x86_64".to_owned(),
                version: "1.2.3".to_owned(),
                supported_sources: vec![Source::DemoExchange, Source::DemoMarket],
                capacity: 1,
                max_capacity: 2,
                ephemeral: false,
            },
            "conn-1",
        )
        .await
        .expect("upsert worker conn");
    assert!(
        runtime
            .set_worker_status_if_conn("w1", NodeStatus::Offline, "conn-1")
            .await
            .expect("status if conn"),
        "the owning connection must mark the worker offline"
    );
    runtime
        .set_worker_status(worker_id.as_str(), NodeStatus::Online)
        .await
        .expect("worker online");
    runtime
        .update_host_heartbeat(&HostHeartbeat {
            host_id: host_id.clone(),
            active_workers: 1,
            metrics: capacity(1),
            battery_level: Some(80),
            battery_charging: Some(true),
            disk_percent: Some(50.0),
            proxy_stats: None,
        })
        .await
        .expect("host heartbeat");
    runtime
        .update_worker_heartbeat(&WorkerHeartbeat {
            worker_id: worker_id.clone(),
            host_id: host_id.clone(),
            metrics: capacity(1),
            browser_awake: true,
            proxy_leases: vec![ProxyLeaseInfo {
                worker_id: "w1".to_owned(),
                source: "demo-exchange".to_owned(),
                egress: "1.2.3.4:8080".to_owned(),
                remaining_secs: 60,
                ttl_secs: 120,
                surplus: None,
                exclusive: true,
            }],
        })
        .await
        .expect("worker heartbeat");
    assert_eq!(
        runtime
            .list_proxy_leases()
            .await
            .expect("proxy leases")
            .len(),
        1
    );

    let t1 = runtime
        .enqueue_task(&new_task(
            TaskType::List,
            Some("d1"),
            "demo-exchange",
            0,
            2,
            None,
        ))
        .await
        .expect("enqueue t1")
        .expect("t1 inserted");
    assert!(
        runtime
            .enqueue_task(&new_task(
                TaskType::List,
                Some("d1"),
                "demo-exchange",
                0,
                2,
                None,
            ))
            .await
            .expect("duplicate enqueue")
            .is_none()
    );
    let t2 = runtime
        .enqueue_task(&new_task(
            TaskType::DetailBatch,
            Some("hot-detail:1"),
            "demo-exchange",
            150,
            1,
            None,
        ))
        .await
        .expect("enqueue t2")
        .expect("t2 inserted");
    let _t3 = runtime
        .enqueue_task(&new_task(
            TaskType::List,
            None,
            "demo-market",
            5,
            3,
            Some("2099-01-01 00:00:00"),
        ))
        .await
        .expect("enqueue t3")
        .expect("t3 inserted");
    let batch = runtime
        .batch_enqueue_tasks(&[
            new_task(TaskType::List, Some("d1"), "demo-exchange", 0, 2, None),
            new_task(
                TaskType::Warmup,
                Some("d2"),
                "demo-market",
                0,
                1,
                Some("2099-01-01 00:00:00"),
            ),
        ])
        .await
        .expect("batch enqueue");
    assert_eq!(batch.len(), 1);
    let summary = runtime.queue_summary().await.expect("summary");
    assert_eq!(summary.pending, 4);

    let leased = runtime
        .lease_next_task("w1", &[Source::DemoExchange], 60, now)
        .await
        .expect("lease priority")
        .expect("priority task leased");
    assert_eq!(leased.id, t2);
    assert_eq!(leased.attempts, 1);
    assert!(
        runtime
            .task_is_leased_by(t2, "w1")
            .await
            .expect("leased by")
    );
    assert!(
        runtime
            .complete_task(t2, "w1", 123, "{\"ok\":1}")
            .await
            .expect("complete")
    );
    assert!(
        !runtime
            .complete_task(t2, "w1", 123, "{}")
            .await
            .expect("double complete")
    );
    assert!(
        runtime
            .lease_next_task("w1", &[Source::DemoMarket], 60, now)
            .await
            .expect("lease demo-market")
            .is_none(),
        "not_before in 2099 must not be leased"
    );

    let leased = runtime
        .lease_next_task("w1", &[Source::DemoExchange], 60, now)
        .await
        .expect("lease t1")
        .expect("t1 leased");
    assert_eq!(leased.id, t1);
    assert_eq!(
        runtime
            .fail_or_requeue_task(t1, "w1", "boom", None)
            .await
            .expect("fail requeue"),
        TaskStatus::Pending
    );
    let leased = runtime
        .lease_next_task("w1", &[Source::DemoExchange], 60, now)
        .await
        .expect("lease t1 again")
        .expect("t1 re-leased");
    assert_eq!(leased.attempts, 2);
    assert_eq!(
        runtime
            .requeue_blocked_task(t1, "w1", "blocked", Some("2027-01-01 12:05:00"))
            .await
            .expect("blocked requeue"),
        TaskStatus::Pending
    );
    let leased = runtime
        .lease_next_task("w1", &[Source::DemoExchange], 60, later)
        .await
        .expect("lease after block")
        .expect("t1 leased after block");
    assert_eq!(leased.id, t1);
    assert_eq!(
        runtime
            .fail_or_requeue_task(t1, "w1", "fatal", None)
            .await
            .expect("final failure"),
        TaskStatus::Failed
    );

    let cooldown = runtime
        .record_block_cooldown("demo-exchange", 0, now)
        .await
        .expect("block cooldown");
    assert!(cooldown.as_str() > now);
    assert!(
        runtime
            .is_source_in_cooldown("demo-exchange", now)
            .await
            .expect("in cooldown")
    );
    assert_eq!(
        runtime
            .list_block_cooldowns()
            .await
            .expect("cooldowns")
            .len(),
        1
    );
    runtime
        .record_egress_block("demo-market", 30, now)
        .await
        .expect("egress block");
    assert_eq!(
        runtime
            .list_block_cooldowns()
            .await
            .expect("cooldowns")
            .len(),
        2
    );
    runtime
        .clear_block_cooldown("demo-exchange")
        .await
        .expect("clear cooldown");
    assert!(
        !runtime
            .is_source_in_cooldown("demo-exchange", now)
            .await
            .expect("not in cooldown")
    );

    let reclaim = runtime
        .enqueue_task(&new_task(
            TaskType::List,
            Some("reclaim"),
            "demo-exchange",
            0,
            2,
            None,
        ))
        .await
        .expect("enqueue reclaim")
        .expect("reclaim inserted");
    let leased = runtime
        .lease_next_task("w1", &[Source::DemoExchange], 1, later)
        .await
        .expect("lease reclaim")
        .expect("reclaim leased");
    assert_eq!(leased.id, reclaim);
    assert_eq!(
        runtime
            .reclaim_expired_leases("2027-01-01 12:10:10")
            .await
            .expect("reclaim"),
        1
    );
    assert!(
        runtime
            .task_detail(reclaim)
            .await
            .expect("detail")
            .expect("detail exists")
            .status
            == "pending"
    );

    let release = runtime
        .enqueue_task(&new_task(
            TaskType::Warmup,
            Some("release"),
            "demo-exchange",
            0,
            2,
            None,
        ))
        .await
        .expect("enqueue release")
        .expect("release inserted");
    let leased = runtime
        .lease_next_task("w1", &[Source::DemoExchange], 60, later)
        .await
        .expect("lease release")
        .expect("release leased");
    assert_eq!(leased.id, release);
    assert!(
        !runtime
            .release_lease(release, "other")
            .await
            .expect("wrong owner")
    );
    assert!(
        runtime
            .release_lease(release, "w1")
            .await
            .expect("release lease")
    );

    runtime
        .enqueue_task(&new_task(
            TaskType::CheckActive,
            Some("worker-release"),
            "demo-exchange",
            0,
            2,
            None,
        ))
        .await
        .expect("enqueue worker release")
        .expect("worker release inserted");
    runtime
        .lease_next_task("w1", &[Source::DemoExchange], 60, later)
        .await
        .expect("lease worker release")
        .expect("leased");
    assert!(
        runtime
            .release_worker_leases("w1")
            .await
            .expect("release worker leases")
            >= 1
    );
    let credential_task = NewTask {
        credential_id: Some("cred-1".to_owned()),
        ..new_task(TaskType::List, Some("cred"), "demo-exchange", 10, 2, None)
    };
    let cred_id = runtime
        .enqueue_task(&credential_task)
        .await
        .expect("enqueue credential")
        .expect("credential inserted");
    let leased = runtime
        .lease_next_task("w1", &[Source::DemoExchange], 60, later)
        .await
        .expect("lease credential")
        .expect("credential leased");
    assert_eq!(leased.id, cred_id);
    assert!(
        runtime
            .worker_holds_credential("w1", "cred-1")
            .await
            .expect("holds credential")
    );
    assert_eq!(
        runtime.task_binding(cred_id).await.expect("task binding"),
        Some((Some("cred-1".to_owned()), false))
    );

    assert_eq!(
        runtime
            .list_recent_tasks_filtered(10, Some("dead"), None)
            .await
            .expect("recent dead")
            .len(),
        1
    );
    assert!(
        !runtime
            .list_recent_tasks(10)
            .await
            .expect("recent tasks")
            .is_empty()
    );

    let metrics = runtime
        .scheduler_metrics(60)
        .await
        .expect("scheduler metrics");
    assert!(metrics.get("totals").is_some());
    assert!(metrics.get("timeline").is_some());
    assert!(metrics.get("by_lane").is_some());

    let prune = runtime
        .prune_history(
            "2100-01-01 00:00:00",
            "2100-01-01 00:00:00",
            "2100-01-01 00:00:00",
        )
        .await
        .expect("prune");
    assert!(prune.tasks >= 1);

    let real_now = chrono::Utc::now();
    let real_now_str = real_now.format("%Y-%m-%d %H:%M:%S").to_string();
    let session_expires = (real_now + chrono::Duration::hours(1))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    runtime
        .create_session(
            "token-hash",
            7,
            &session_expires,
            Some("127.0.0.1"),
            Some("test agent"),
        )
        .await
        .expect("create session");
    let session = runtime
        .resolve_session_at("token-hash", 3_600, &real_now_str)
        .await
        .expect("resolve session")
        .expect("session live");
    assert_eq!(session.user_id, 7);
    runtime
        .connection()
        .execute_unprepared(
            "UPDATE user_sessions SET last_seen_at = '2000-01-01 00:00:00'              WHERE token_hash = 'token-hash'",
        )
        .await
        .expect("backdate session");
    assert!(
        runtime
            .touch_session("token-hash", 3_600)
            .await
            .expect("touch session")
    );
    assert!(
        runtime
            .bind_session_fingerprint("token-hash", "fp-1")
            .await
            .expect("bind fingerprint")
    );
    assert!(
        !runtime
            .bind_session_fingerprint("token-hash", "fp-2")
            .await
            .expect("bind again")
    );
    assert_eq!(
        runtime
            .update_session_fingerprint("token-hash", "fp-3")
            .await
            .expect("update fingerprint"),
        1
    );
    assert!(
        !runtime
            .active_session_counts(&real_now_str, 86_400)
            .await
            .expect("active sessions")
            .is_empty()
    );

    let audit_id = runtime
        .insert_audit_event(&NewAuditEvent {
            actor_id: Some(7),
            actor: "alice",
            role: "tenant",
            action: "login",
            target: "web",
            ip: "127.0.0.1",
            device_record: Some(1),
            result: "ok",
            meta: "{\"ok\":true}",
        })
        .await
        .expect("audit insert");
    runtime
        .insert_audit_event(&NewAuditEvent {
            actor_id: None,
            actor: "bob",
            role: "admin",
            action: "quota-limit",
            target: "api/accounts",
            ip: "127.0.0.1",
            device_record: None,
            result: "denied",
            meta: "{}",
        })
        .await
        .expect("audit insert second");
    assert_eq!(
        runtime
            .list_audit_events(10, None, None, None)
            .await
            .expect("audit list")
            .len(),
        2
    );
    assert_eq!(
        runtime
            .list_audit_events(10, Some(audit_id + 1), Some("login"), Some("alice"))
            .await
            .expect("audit filtered")
            .len(),
        1
    );
    let (page, total) = runtime
        .list_audit_events_page(
            10,
            0,
            &["login".to_owned()],
            None,
            Some("tenant"),
            Some("ali"),
            Some(1),
        )
        .await
        .expect("audit page");
    assert_eq!(total, 1);
    assert_eq!(page.len(), 1);
    assert_eq!(
        runtime
            .tenant_activity(1)
            .await
            .expect("tenant activity")
            .len(),
        1
    );
    assert_eq!(
        runtime
            .latest_login_times(&["alice".to_owned()])
            .await
            .expect("login times")
            .len(),
        1
    );

    assert!(
        runtime
            .add_tenant_rows(9, "2026-12-05", 40, 100)
            .await
            .expect("rows one")
    );
    assert!(
        runtime
            .add_tenant_rows(9, "2026-12-05", 40, 100)
            .await
            .expect("rows two")
    );
    assert!(
        !runtime
            .add_tenant_rows(9, "2026-12-05", 30, 100)
            .await
            .expect("rows over budget")
    );
    let first = runtime
        .record_tenant_scan(9, "2026-12-05", 0, 10, 10, 2, 60)
        .await
        .expect("scan first");
    assert!(!first.flagged);
    let second = runtime
        .record_tenant_scan(9, "2026-12-05", 10, 10, 10, 2, 60)
        .await
        .expect("scan second");
    assert!(second.flagged);
    assert!(
        runtime
            .tenant_scan_cooldown(9, "2026-12-05")
            .await
            .expect("scan cooldown")
            .is_some()
    );

    let first_failure = runtime
        .record_source_health(
            "demo-exchange",
            &SourceHealthSignal::Failure {
                reason: "blocked".to_owned(),
            },
            now,
        )
        .await
        .expect("first failure");
    assert_eq!(first_failure.state, SourceHealthState::Degraded);
    for _ in 1..5 {
        runtime
            .record_source_health(
                "demo-exchange",
                &SourceHealthSignal::Failure {
                    reason: "blocked".to_owned(),
                },
                health_later,
            )
            .await
            .expect("failure");
    }
    let broken = runtime
        .source_health("demo-exchange")
        .await
        .expect("source health")
        .expect("row exists");
    assert_eq!(broken.state, SourceHealthState::Broken);
    assert_eq!(runtime.list_source_health().await.expect("list").len(), 1);
    let resumed = runtime
        .resume_source_health("demo-exchange", health_later)
        .await
        .expect("resume");
    assert_eq!(resumed.state, SourceHealthState::Unknown);
    assert_eq!(
        runtime
            .record_source_health("demo-exchange", &SourceHealthSignal::Success, health_later)
            .await
            .expect("success")
            .state,
        SourceHealthState::Healthy
    );

    let events = [
        CrawlEventRow {
            source: "demo-exchange".to_owned(),
            task_type: "list".to_owned(),
            game_id: "demo".to_owned(),
            worker_id: "w1".to_owned(),
            outcome: "ok".to_owned(),
            duration_ms: 100,
            items_count: 20,
            retry_after_secs: 0,
            lease_id: Some("l1".to_owned()),
            egress: Some("1.1.1.1".to_owned()),
            experiment_arm: Some("adaptive".to_owned()),
            ceiling_interval_ms: Some(800),
            raw_pages: 20,
            valid_pages: 16,
        },
        CrawlEventRow {
            source: "demo-exchange".to_owned(),
            task_type: "detail".to_owned(),
            game_id: "demo".to_owned(),
            worker_id: "w1".to_owned(),
            outcome: "blocked".to_owned(),
            duration_ms: 80,
            items_count: 0,
            retry_after_secs: 60,
            lease_id: Some("l2".to_owned()),
            egress: Some("2.2.2.2".to_owned()),
            experiment_arm: Some("fixed".to_owned()),
            ceiling_interval_ms: None,
            raw_pages: 5,
            valid_pages: 0,
        },
        CrawlEventRow {
            source: "demo-exchange".to_owned(),
            task_type: "detail".to_owned(),
            game_id: "demo".to_owned(),
            worker_id: "w1".to_owned(),
            outcome: "blocked".to_owned(),
            duration_ms: 90,
            items_count: 0,
            retry_after_secs: 60,
            lease_id: Some("l1".to_owned()),
            egress: Some("1.1.1.1".to_owned()),
            experiment_arm: Some("adaptive".to_owned()),
            ceiling_interval_ms: Some(800),
            raw_pages: 3,
            valid_pages: 0,
        },
    ];
    let proxy_events = [
        ProxyFetchEvent::host_delta("extract", 3),
        ProxyFetchEvent::host_delta("fail", 1),
    ];
    assert!(
        runtime
            .flush_telemetry_batch(&[], &[], &events, &proxy_events)
            .await
            .expect("telemetry")
            >= 1
    );
    let risk = runtime.source_risk_stats_1h().await.expect("risk stats");
    assert_eq!(risk.get("demo-exchange").map(|stats| stats.ok), Some(1));

    // Adaptive pacing aggregates attempts, raw/valid pages, blocks, distinct
    // blocked egresses, and leases over the rolling window.
    let stats = runtime
        .adaptive_window_stats("demo-exchange", "2000-01-01 00:00:00")
        .await
        .expect("adaptive window");
    assert_eq!(stats.attempts, 3);
    assert_eq!(stats.requests, 28);
    assert_eq!(stats.valid_pages, 16);
    assert_eq!(stats.blocked, 2);
    assert_eq!(stats.blocked_egress, 2);
    assert_eq!(stats.leases, 2);
    let arms = runtime
        .adaptive_arm_stats("demo-exchange", "2000-01-01 00:00:00")
        .await
        .expect("adaptive arms");
    let adaptive = arms
        .iter()
        .find(|arm| arm.arm == "adaptive")
        .expect("adaptive arm");
    assert_eq!(adaptive.attempts, 2);
    assert_eq!(adaptive.requests, 23);
    assert_eq!(adaptive.valid_pages, 16);
    assert_eq!(adaptive.blocked, 1);
    assert_eq!(adaptive.leases, 1);
    let fixed = arms
        .iter()
        .find(|arm| arm.arm == "fixed")
        .expect("fixed arm");
    assert_eq!(fixed.attempts, 1);
    assert_eq!(fixed.requests, 5);
    assert_eq!(fixed.blocked, 1);
    assert_eq!(fixed.leases, 1);

    // Durable burn telemetry aggregates the persisted extraction/failure deltas.
    let (extractions, failures) = runtime
        .proxy_burn_window(1_440)
        .await
        .expect("proxy burn window");
    assert_eq!((extractions, failures), (3, 1));

    assert!(runtime.delete_worker("w1").await.expect("delete worker"));
    assert!(!runtime.delete_worker("w1").await.expect("delete again"));
    assert!(runtime.delete_host("h1").await.expect("delete host"));
}

#[tokio::test]
async fn gated_lease_skips_proxy_required_tasks() {
    let runtime = SeaRuntime::open("sqlite::memory:")
        .await
        .expect("open sqlite runtime");
    runtime.migrate().await.expect("migrate sqlite runtime");
    let now = "2026-12-05 12:00:00";

    let mut proxy_task = new_task(
        TaskType::DetailBatch,
        Some("detail:demo-exchange:demo:1"),
        "demo-exchange",
        10,
        1,
        None,
    );
    proxy_task.require_proxy = true;
    let proxy_id = runtime
        .enqueue_task(&proxy_task)
        .await
        .expect("enqueue proxy task")
        .expect("proxy task inserted");
    let direct_id = runtime
        .enqueue_task(&new_task(
            TaskType::DetailBatch,
            Some("check:demo-exchange:demo:1"),
            "demo-exchange",
            5,
            1,
            None,
        ))
        .await
        .expect("enqueue direct task")
        .expect("direct task inserted");

    let leased = runtime
        .lease_next_task_with_policy("w1", &[Source::DemoExchange], 60, now, false)
        .await
        .expect("gated lease")
        .expect("direct task leased");
    assert_eq!(leased.id, direct_id);
    assert_eq!(
        leased.dedupe_key.as_deref(),
        Some("check:demo-exchange:demo:1")
    );
    assert!(!leased.require_proxy);

    runtime
        .complete_task(direct_id, "w1", 1, "{}")
        .await
        .expect("complete direct task");
    let leased = runtime
        .lease_next_task_with_policy("w1", &[Source::DemoExchange], 60, now, true)
        .await
        .expect("open lease")
        .expect("proxy task leased");
    assert_eq!(leased.id, proxy_id);
    assert!(leased.require_proxy);
}

#[tokio::test]
async fn adaptive_arm_extractions_group_by_arm() {
    let runtime = SeaRuntime::open("sqlite::memory:")
        .await
        .expect("open sqlite runtime");
    runtime.migrate().await.expect("migrate sqlite runtime");
    let events = [
        ProxyFetchEvent {
            kind: "extract",
            origin: "broker",
            count: 2,
            source: Some("demo-exchange".to_owned()),
            arm: Some("adaptive".to_owned()),
            ..ProxyFetchEvent::default()
        },
        ProxyFetchEvent {
            kind: "extract",
            origin: "broker",
            count: 1,
            source: Some("demo-exchange".to_owned()),
            arm: Some("fixed".to_owned()),
            ..ProxyFetchEvent::default()
        },
        // Host-local fallback rows carry no arm and stay out of the A/B cost.
        ProxyFetchEvent {
            kind: "extract",
            origin: "broker",
            count: 7,
            source: Some("demo-exchange".to_owned()),
            ..ProxyFetchEvent::default()
        },
    ];
    runtime
        .flush_telemetry_batch(&[], &[], &[], &events)
        .await
        .expect("telemetry");
    let counts = runtime
        .adaptive_arm_extractions("demo-exchange", "2000-01-01 00:00:00")
        .await
        .expect("arm extractions");
    assert_eq!(counts.get("adaptive"), Some(&2));
    assert_eq!(counts.get("fixed"), Some(&1));
    assert_eq!(counts.len(), 2);
}

#[tokio::test]
async fn sqlite_runtime_roundtrip() {
    let runtime = SeaRuntime::open("sqlite::memory:")
        .await
        .expect("open sqlite runtime");
    runtime.migrate().await.expect("migrate sqlite runtime");
    assert_runtime(&runtime).await;
}

#[tokio::test]
async fn postgres_runtime_roundtrip() {
    let Ok(base) = std::env::var("GLASS_TEST_PG_URL") else {
        eprintln!("GLASS_TEST_PG_URL not set; skipping PostgreSQL runtime roundtrip");
        return;
    };
    let mut url = url::Url::parse(&base).expect("valid GLASS_TEST_PG_URL");
    let suffix = format!(
        "{}_{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    );
    let database = format!("glass_sea_rt_{suffix}");
    let mut admin_url = url.clone();
    admin_url.set_path("/postgres");
    let admin = Database::connect(admin_url.to_string())
        .await
        .expect("connect postgres admin");
    admin
        .execute_unprepared(&format!("CREATE DATABASE \"{database}\""))
        .await
        .expect("create runtime database");
    url.set_path(&format!("/{database}"));
    let runtime = SeaRuntime::open(url.as_str())
        .await
        .expect("open postgres runtime");
    runtime.migrate().await.expect("migrate postgres runtime");
    assert_runtime(&runtime).await;
    runtime
        .connection()
        .query_all_raw(Statement::from_string(
            sea_orm::DbBackend::Postgres,
            "SELECT 1 FROM tasks LIMIT 0",
        ))
        .await
        .expect("tasks table exists");
    drop(runtime);
    admin
        .execute_unprepared(&format!(
            "DROP DATABASE IF EXISTS \"{database}\" WITH (FORCE)"
        ))
        .await
        .expect("drop runtime database");
}
