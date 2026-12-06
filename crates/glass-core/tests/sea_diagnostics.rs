#![cfg(feature = "db-sea")]

//! Diagnostics builder smoke test: attribution, queues, and anomaly flags.

use glass_core::db_sea::{BudgetReport, SeaCatalog, SeaRuntime, crawl_diagnostics};
use glass_core::runtime_models::{NewTask, ProxyFetchEvent};
use glass_proto::TaskType;

fn new_task(dedupe_key: &str, require_proxy: bool) -> NewTask {
    NewTask {
        task_type: TaskType::DetailBatch,
        dedupe_key: Some(dedupe_key.to_owned()),
        source: "demo-exchange".to_owned(),
        target_key: "demo-exchange:demo:".to_owned(),
        payload_json: "{}".to_owned(),
        priority: 5,
        credential_id: None,
        max_attempts: 3,
        not_before: None,
        require_proxy,
    }
}

#[tokio::test]
async fn diagnostics_report_attribution_queues_and_flags() {
    let catalog = SeaCatalog::open_in_memory().await.expect("open catalog");
    catalog.migrate().await.expect("migrate catalog");
    let runtime = SeaRuntime::open("sqlite::memory:")
        .await
        .expect("open runtime");
    runtime.migrate().await.expect("migrate runtime");

    for i in 0..25 {
        runtime
            .enqueue_task(&new_task(
                &format!("deferred:r1:demo-exchange:demo:{i}"),
                true,
            ))
            .await
            .expect("enqueue deferred");
    }
    for i in 0..5 {
        runtime
            .enqueue_task(&new_task(
                &format!("small-sweep:demo-exchange:demo:{i}"),
                true,
            ))
            .await
            .expect("enqueue small-sweep");
    }

    let mut events = Vec::new();
    for _ in 0..5 {
        events.push(ProxyFetchEvent {
            kind: "extract",
            origin: "broker",
            count: 1,
            source: Some("demo-exchange".to_owned()),
            lane: Some("small-sweep".to_owned()),
            task_type: Some("detail_batch".to_owned()),
            game_id: Some("demo".to_owned()),
            ttl_secs: Some(5),
            ..ProxyFetchEvent::default()
        });
    }
    for _ in 0..25 {
        events.push(ProxyFetchEvent {
            kind: "reuse",
            origin: "broker",
            count: 1,
            source: Some("demo-exchange".to_owned()),
            lane: Some("small-sweep".to_owned()),
            task_type: Some("detail_batch".to_owned()),
            game_id: Some("demo".to_owned()),
            ttl_secs: Some(60),
            ..ProxyFetchEvent::default()
        });
    }
    runtime
        .flush_telemetry_batch(&[], &[], &[], &events)
        .await
        .expect("flush events");

    let now = chrono::Utc::now();
    let budget = BudgetReport::new(
        2000,
        100,
        0,
        1900,
        1013,
        83,
        13,
        false,
        false,
        "2026-12-06 16:00:00".to_owned(),
    );
    let diag = crawl_diagnostics(&catalog, &runtime, 60, budget, now)
        .await
        .expect("diagnostics");

    assert_eq!(diag.usage.extractions, 5);
    assert_eq!(diag.usage.reuses, 25);
    assert_eq!(diag.usage.by_source[0].key, "demo-exchange");
    assert_eq!(diag.usage.by_source[0].extractions, 5);
    assert_eq!(diag.usage.by_lane[0].key, "small-sweep");
    assert_eq!(diag.usage.by_task_type[0].key, "detail_batch");
    assert_eq!(diag.queues.pending_total, 30);
    assert_eq!(diag.queues.deferred_pending, 25);
    assert!(
        diag.flags
            .iter()
            .any(|flag| flag.code == "deferred_rate_high"),
        "25/30 deferred tasks must flag: {:?}",
        diag.flags
    );
    assert!(
        diag.flags.iter().any(|flag| flag.code == "lease_ttl_short"),
        "5/30 short-TTL grants must flag: {:?}",
        diag.flags
    );
    assert_eq!(diag.budget.last_hour_extractions, 5);
}
