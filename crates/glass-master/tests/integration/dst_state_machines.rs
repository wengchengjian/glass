//! Wave 2: clock-injected stateful model-comparison tests.
//!
//! Each test drives a real state machine with seeded random operations and compares it
//! against a small hand-written model after every step. The invariants are the ones the
//! audit's historical bug families broke:
//!
//! - a task is leased by exactly one owner at a time (`aba` safety via `task_is_leased_by`)
//! - `requeue_blocked` / `release_lease` never consume an attempt (`3bcbef8` / `aeb05ef`)
//! - the source filter is applied *before* `LIMIT 1`, so a blocked/unsupported source can
//!   never mask an eligible task (`9c5c111`)
//! - `WorkerStopped` release and lease expiry keep `attempts` consistent

use std::collections::HashMap;

use glass_core::clock::{Clock, ManualClock};
use glass_core::db_sea::SeaRuntime;
use glass_core::runtime_models::NewTask;
use glass_proto::{Source, TaskStatus, TaskType};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};

const SOURCES: [&str; 2] = ["demo-market", "demo-exchange"];
const WORKERS: [&str; 3] = ["w1", "w2", "w3"];

fn now_str(clock: &ManualClock) -> String {
    chrono::DateTime::from_timestamp(clock.unix_now(), 0)
        .expect("timestamp in range")
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

fn source_of(slug: &str) -> Source {
    Source::parse_str(slug).expect("known source")
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MStatus {
    Pending,
    Leased,
    Completed,
    Failed,
}

struct MTask {
    source: &'static str,
    max_attempts: u32,
    status: MStatus,
    attempts: u32,
    owner: Option<&'static str>,
    /// Lease expiry in unix seconds while `Leased`.
    expires: Option<i64>,
}

fn db_status(display: &str) -> MStatus {
    match display {
        "pending" => MStatus::Pending,
        "leased" => MStatus::Leased,
        "done" => MStatus::Completed,
        "dead" => MStatus::Failed,
        other => panic!("unexpected display status {other}"),
    }
}

/// Audits one task against the model. `check_owner` is false for terminal rows because
/// `complete_task`/`fail_or_requeue_task` intentionally leave `lease_owner` in place.
async fn audit(db: &SeaRuntime, id: i64, model: &MTask, seed: u64, step: usize) {
    let detail = db
        .task_detail(id)
        .await
        .expect("task detail")
        .unwrap_or_else(|| panic!("task {id} vanished (seed {seed} step {step})"));
    assert_eq!(
        detail.attempts, model.attempts,
        "attempts drift id={id} seed={seed} step={step}"
    );
    assert_eq!(
        db_status(&detail.status),
        model.status,
        "status drift id={id} seed={seed} step={step}"
    );
    if model.status == MStatus::Leased {
        assert_eq!(
            detail.lease_owner.as_deref(),
            model.owner,
            "lease owner drift id={id} seed={seed} step={step}"
        );
    }
    if model.status == MStatus::Pending {
        assert!(
            detail.lease_owner.is_none(),
            "pending task still owned id={id} seed={seed} step={step}"
        );
    }
}

#[tokio::test]
async fn seeded_task_lease_lifecycle_matches_model() {
    let base = chrono::Utc::now().timestamp();
    for seed in 0..64u64 {
        let clock = ManualClock::new(base);
        let db = SeaRuntime::open_in_memory().await.expect("runtime");
        let mut rng = StdRng::seed_from_u64(seed);
        let mut model: HashMap<i64, MTask> = HashMap::new();
        let mut ids: Vec<i64> = Vec::new();

        for step in 0..200 {
            let now = now_str(&clock);
            match rng.gen_range(0..14u32) {
                0..=2 => {
                    let source = SOURCES[rng.gen_range(0..SOURCES.len())];
                    let max_attempts = rng.gen_range(1..4u32);
                    let id = db
                        .enqueue_task(&NewTask {
                            task_type: TaskType::DetailBatch,
                            dedupe_key: None,
                            source: source.to_owned(),
                            target_key: format!("{source}:{step}"),
                            payload_json: "{}".to_owned(),
                            priority: i32::try_from(rng.gen_range(0..5u32)).expect("priority"),
                            credential_id: None,
                            max_attempts,
                            not_before: None,
                            require_proxy: false,
                        })
                        .await
                        .expect("enqueue")
                        .expect("id");
                    model.insert(
                        id,
                        MTask {
                            source,
                            max_attempts,
                            status: MStatus::Pending,
                            attempts: 0,
                            owner: None,
                            expires: None,
                        },
                    );
                    ids.push(id);
                }
                3..=5 => {
                    let worker = WORKERS[rng.gen_range(0..WORKERS.len())];
                    let supported: Vec<Source> = if rng.gen_bool(0.25) {
                        Vec::new()
                    } else {
                        SOURCES
                            .iter()
                            .filter(|_| rng.gen_bool(0.5))
                            .map(|slug| source_of(slug))
                            .collect()
                    };
                    let ttl = 30 + rng.gen_range(0..120u64);
                    let leased = db
                        .lease_next_task(worker, &supported, ttl, &now)
                        .await
                        .expect("lease");
                    if let Some(task) = leased {
                        let m = model.get_mut(&task.id).expect("leased unknown task");
                        assert_eq!(
                            m.status,
                            MStatus::Pending,
                            "leased a non-pending task seed={seed} step={step}"
                        );
                        if !supported.is_empty() {
                            assert!(
                                supported.iter().any(|s| s.as_str() == task.source),
                                "leased a source outside the worker's supported set"
                            );
                        }
                        assert!(
                            !db.is_source_in_cooldown(&task.source, &now)
                                .await
                                .expect("cooldown lookup"),
                            "leased a cooled-down source seed={seed} step={step}"
                        );
                        m.status = MStatus::Leased;
                        m.owner = Some(worker);
                        m.attempts = task.attempts;
                        m.expires = Some(clock.unix_now() + i64::try_from(ttl).expect("ttl"));
                    } else {
                        // The source filter must run before LIMIT: if any pending task is
                        // eligible, withholding a lease means the LIMIT picked an
                        // ineligible row first (the `9c5c111` bug).
                        let mut eligible = false;
                        for m in model.values() {
                            if m.status == MStatus::Pending
                                && (supported.is_empty()
                                    || supported.iter().any(|s| s.as_str() == m.source))
                                && !db
                                    .is_source_in_cooldown(m.source, &now)
                                    .await
                                    .expect("cooldown lookup")
                            {
                                eligible = true;
                                break;
                            }
                        }
                        assert!(
                            !eligible,
                            "lease returned None while an eligible task exists seed={seed} step={step}"
                        );
                    }
                }
                6 => {
                    if let Some(&id) = ids.get(rng.gen_range(0..ids.len().max(1)))
                        && let Some(m) = model.get_mut(&id)
                    {
                        let worker = WORKERS[rng.gen_range(0..WORKERS.len())];
                        let expected = m.status == MStatus::Leased && m.owner == Some(worker);
                        let got = db
                            .complete_task(id, worker, 5, "{}")
                            .await
                            .expect("complete");
                        assert_eq!(got, expected, "complete mismatch id={id} seed={seed}");
                        if expected {
                            m.status = MStatus::Completed;
                            m.owner = None;
                            m.expires = None;
                        }
                        audit(&db, id, m, seed, step).await;
                    }
                }
                7 => {
                    if let Some(&id) = ids.get(rng.gen_range(0..ids.len().max(1)))
                        && let Some(m) = model.get_mut(&id)
                    {
                        let worker = WORKERS[rng.gen_range(0..WORKERS.len())];
                        let leased = m.status == MStatus::Leased && m.owner == Some(worker);
                        let got = db
                            .fail_or_requeue_task(id, worker, "boom", None)
                            .await
                            .expect("fail");
                        if !leased {
                            assert_eq!(got, TaskStatus::Cancelled, "id={id} seed={seed}");
                        } else if m.attempts < m.max_attempts {
                            assert_eq!(got, TaskStatus::Pending, "id={id} seed={seed}");
                            m.status = MStatus::Pending;
                            m.owner = None;
                            m.expires = None;
                        } else {
                            assert_eq!(got, TaskStatus::Failed, "id={id} seed={seed}");
                            m.status = MStatus::Failed;
                            m.owner = None;
                            m.expires = None;
                        }
                        audit(&db, id, m, seed, step).await;
                    }
                }
                8 => {
                    if let Some(&id) = ids.get(rng.gen_range(0..ids.len().max(1)))
                        && let Some(m) = model.get_mut(&id)
                    {
                        let worker = WORKERS[rng.gen_range(0..WORKERS.len())];
                        let leased = m.status == MStatus::Leased && m.owner == Some(worker);
                        let got = db
                            .requeue_blocked_task(id, worker, "blocked", None)
                            .await
                            .expect("requeue blocked");
                        if leased {
                            assert_eq!(got, TaskStatus::Pending, "id={id} seed={seed}");
                            // The lease incremented attempts; the blocked requeue gives it
                            // back, so a block never burns an attempt.
                            m.attempts = m.attempts.saturating_sub(1);
                            m.status = MStatus::Pending;
                            m.owner = None;
                            m.expires = None;
                        } else {
                            assert_eq!(got, TaskStatus::Cancelled, "id={id} seed={seed}");
                        }
                        audit(&db, id, m, seed, step).await;
                    }
                }
                9 => {
                    let worker = WORKERS[rng.gen_range(0..WORKERS.len())];
                    let released = db
                        .release_worker_leases(worker)
                        .await
                        .expect("release worker");
                    let mut expected = 0usize;
                    for m in model.values_mut() {
                        if m.status == MStatus::Leased && m.owner == Some(worker) {
                            // WorkerStopped preserves attempts (it is not a retry).
                            m.status = MStatus::Pending;
                            m.owner = None;
                            m.expires = None;
                            expected += 1;
                        }
                    }
                    assert_eq!(
                        released, expected,
                        "release count mismatch worker={worker} seed={seed} step={step}"
                    );
                }
                10 => {
                    let now_unix = clock.unix_now();
                    let touched = db.reclaim_expired_leases(&now).await.expect("reclaim");
                    let mut expected = 0usize;
                    for m in model.values_mut() {
                        if m.status == MStatus::Leased
                            && m.expires.is_some_and(|expires| expires <= now_unix)
                        {
                            m.status = if m.attempts >= m.max_attempts {
                                MStatus::Failed
                            } else {
                                MStatus::Pending
                            };
                            m.owner = None;
                            m.expires = None;
                            expected += 1;
                        }
                    }
                    assert_eq!(
                        touched, expected,
                        "reclaim count mismatch seed={seed} step={step}"
                    );
                }
                11 => {
                    let source = SOURCES[rng.gen_range(0..SOURCES.len())];
                    db.record_block_cooldown(source, 30, &now)
                        .await
                        .expect("record cooldown");
                }
                12 => {
                    clock.advance(rng.gen_range(0..40));
                }
                _ => {}
            }

            // Cheap per-step audit of the task we just touched is done inline; sample the
            // whole model periodically instead of querying every row on every step.
            if step % 25 == 0 {
                for (id, m) in &model {
                    audit(&db, *id, m, seed, step).await;
                }
            }
        }

        for (id, m) in &model {
            audit(&db, *id, m, seed, 200).await;
        }
    }
}

/// The lease/`task_is_leased_by` pair is the ABA guard used by `apply_task_result`:
/// a worker that lost its lease must never be able to complete the task.
#[tokio::test]
async fn stale_owner_cannot_complete_a_reassigned_task() {
    let db = SeaRuntime::open_in_memory().await.expect("runtime");
    let enqueue = async |source: &str| {
        db.enqueue_task(&NewTask {
            task_type: TaskType::DetailBatch,
            dedupe_key: None,
            source: source.to_owned(),
            target_key: format!("{source}:aba"),
            payload_json: "{}".to_owned(),
            priority: 1,
            credential_id: None,
            max_attempts: 3,
            not_before: None,
            require_proxy: false,
        })
        .await
        .expect("enqueue")
        .expect("id")
    };
    let id = enqueue("demo-market").await;
    let now = "2026-12-02 00:00:00";
    assert!(
        db.lease_next_task("w1", &[], 30, now)
            .await
            .expect("lease")
            .is_some()
    );
    assert!(db.task_is_leased_by(id, "w1").await.expect("owned"));
    assert!(!db.task_is_leased_by(id, "w2").await.expect("not owned"));

    // Lease expires and a different worker picks it up.
    assert_eq!(
        db.reclaim_expired_leases("2026-12-02 00:00:31")
            .await
            .expect("reclaim"),
        1
    );
    assert!(
        db.lease_next_task("w2", &[], 30, "2026-12-02 00:00:31")
            .await
            .expect("lease")
            .is_some()
    );

    assert!(!db.task_is_leased_by(id, "w1").await.expect("stale"));
    assert!(
        !db.complete_task(id, "w1", 1, "{}")
            .await
            .expect("stale complete"),
        "stale owner must not complete a reassigned task"
    );
    assert!(db.task_is_leased_by(id, "w2").await.expect("owned"));
    assert!(
        db.complete_task(id, "w2", 1, "{}")
            .await
            .expect("owner complete")
    );
}
