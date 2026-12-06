//! Deterministic simulation tests for the auth/signature/quota state machines.
//!
//! These tests install a manual clock, so challenge TTLs, nonce replay windows,
//! session expiry, signature skew, and quota cooldowns are exercised without
//! sleeping. Seeded randomized scenarios use the same invariant names as
//! `formal/tla/SessionAuth.tla`.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::{Body, to_bytes};
use axum::http::header::{COOKIE, SET_COOKIE};
use axum::http::{Request, StatusCode};
use glass_core::config::GlassConfig;
use glass_core::db_sea::{SeaCatalog, SeaRuntime};
use glass_master::clock::Clock;
use glass_master::routes::build_test_router;
use glass_master::signing::{self, SignatureState};
use glass_master::state::{AccountQuota, MasterState, QuotaDecision};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde_json::{Value, json};
use tower::ServiceExt;

/// Virtual clock shared by every state machine under test.
#[derive(Debug)]
struct ManualClock {
    instant: Mutex<Instant>,
    unix: AtomicI64,
}

impl ManualClock {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            instant: Mutex::new(Instant::now()),
            unix: AtomicI64::new(1_700_000_000),
        })
    }

    fn advance(&self, secs: i64) {
        let secs_u64 = u64::try_from(secs.max(0)).expect("non-negative");
        *self.instant.lock().unwrap() += Duration::from_secs(secs_u64);
        self.unix.fetch_add(secs.max(0), Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Instant {
        *self.instant.lock().unwrap()
    }

    fn unix_now(&self) -> i64 {
        self.unix.load(Ordering::SeqCst)
    }
}

const DEVICE_ID: &str = "0123456789abcdef0123456789abcdef";

fn test_config() -> GlassConfig {
    let mut cfg = GlassConfig::default();
    cfg.master.cluster_token = "dst-cluster-secret".to_owned();
    cfg.master.credential_key = "dst-credential-passphrase".to_owned();
    cfg.master.require_signature = true;
    cfg.master.fingerprint_enforce = false;
    cfg.master.require_totp_for_admin = false;
    cfg.master.require_totp_for_tenant = false;
    cfg.master.allow_registration = false;
    cfg.master.tenant_max_page_size = 50;
    cfg.master.tenant_daily_rows = 100;
    cfg.master.tenant_scan_sequential_limit = 0;
    cfg
}

async fn build_state(
    cfg: GlassConfig,
    catalog: Arc<SeaCatalog>,
    runtime: Arc<SeaRuntime>,
    clock: Arc<ManualClock>,
) -> Arc<MasterState> {
    Arc::new(MasterState::new_with_clock(cfg, catalog, runtime, clock).await)
}

async fn fresh_state(clock: Arc<ManualClock>) -> Arc<MasterState> {
    build_state(
        test_config(),
        Arc::new(SeaCatalog::open_in_memory().await.expect("catalog")),
        Arc::new(SeaRuntime::open_in_memory().await.expect("runtime")),
        clock,
    )
    .await
}

async fn body_json(response: axum::response::Response) -> Value {
    let bytes = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("read body");
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

async fn raw_call(
    app: &axum::Router,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> (StatusCode, axum::http::HeaderMap, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(cookie) = cookie {
        builder = builder.header(COOKIE, cookie);
    }
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    let request = builder
        .body(body.map_or_else(Body::empty, |value| Body::from(value.to_owned())))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    (status, headers, body_json(response).await)
}

async fn call(
    app: &axum::Router,
    method: &str,
    uri: &str,
    cookie: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let payload = body.map(|value| value.to_string());
    let (status, _, body) = raw_call(app, method, uri, Some(cookie), &[], payload.as_deref()).await;
    (status, body)
}

fn session_cookie(headers: &axum::http::HeaderMap) -> String {
    headers
        .get(SET_COOKIE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(str::to_owned)
        .expect("session cookie")
}

async fn bootstrap_admin(app: &axum::Router) -> String {
    let (status, headers, body) = raw_call(
        app,
        "POST",
        "/api/auth/bootstrap",
        None,
        &[],
        Some(r#"{"username":"admin","password":"password123"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "bootstrap: {body}");
    session_cookie(&headers)
}

async fn issue_challenge(app: &axum::Router, cookie: &str) -> (String, String) {
    let (status, init) = call(app, "POST", "/api/challenge/init", cookie, None).await;
    assert_eq!(status, StatusCode::OK, "challenge init: {init}");
    (
        init["challenge_id"]
            .as_str()
            .expect("challenge id")
            .to_owned(),
        init["server_random"]
            .as_str()
            .expect("server random")
            .to_owned(),
    )
}

async fn redeem_challenge(
    app: &axum::Router,
    cookie: &str,
    challenge_id: &str,
    server_random: &str,
) -> (StatusCode, Value) {
    let proof = signing::challenge_proof(challenge_id, server_random, DEVICE_ID);
    call(
        app,
        "POST",
        "/api/challenge/redeem",
        cookie,
        Some(json!({
            "challenge_id": challenge_id,
            "proof": proof,
            "device_id": DEVICE_ID,
        })),
    )
    .await
}

async fn redeem(app: &axum::Router, cookie: &str) -> (String, String) {
    let (challenge_id, server_random) = issue_challenge(app, cookie).await;
    let (status, body) = redeem_challenge(app, cookie, &challenge_id, &server_random).await;
    assert_eq!(status, StatusCode::OK, "redeem: {body}");
    (
        body["device_key"].as_str().expect("device key").to_owned(),
        body["kid"].as_str().expect("kid").to_owned(),
    )
}

#[allow(clippy::too_many_arguments)]
async fn signed_call_at(
    app: &axum::Router,
    method: &str,
    uri: &str,
    cookie: &str,
    key_hex: &str,
    kid: &str,
    ts: i64,
    nonce: &str,
) -> StatusCode {
    let mac = signing::sign_request(key_hex, method, uri, b"", &ts.to_string(), nonce);
    let signature = format!("v1.{kid}.{ts}.{nonce}.{mac}");
    let (status, _, _) = raw_call(
        app,
        method,
        uri,
        Some(cookie),
        &[("x-glass-sig", signature.as_str())],
        None,
    )
    .await;
    status
}

async fn signed_call(
    app: &axum::Router,
    cookie: &str,
    key_hex: &str,
    kid: &str,
    ts: i64,
    nonce: &str,
) -> StatusCode {
    signed_call_at(app, "GET", "/api/stats", cookie, key_hex, kid, ts, nonce).await
}

fn nonce(seed: u64) -> String {
    format!("{seed:016x}{seed:016x}")
}

#[tokio::test]
async fn challenge_expiry_and_single_use_follow_virtual_clock() {
    let clock = ManualClock::new();
    let state = fresh_state(Arc::clone(&clock)).await;
    let app = build_test_router(Arc::clone(&state));
    let cookie = bootstrap_admin(&app).await;

    let (challenge_id, server_random) = issue_challenge(&app, &cookie).await;
    clock.advance(31);
    let (status, body) = redeem_challenge(&app, &cookie, &challenge_id, &server_random).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "expired challenge: {body}"
    );
    assert_eq!(body["detail"], "challenge expired or already used");

    let (challenge_id, server_random) = issue_challenge(&app, &cookie).await;
    let (status, body) = redeem_challenge(&app, &cookie, &challenge_id, &server_random).await;
    assert_eq!(status, StatusCode::OK, "fresh challenge: {body}");
    let (status, body) = redeem_challenge(&app, &cookie, &challenge_id, &server_random).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "replayed challenge: {body}"
    );
}

#[tokio::test]
async fn concurrent_redeem_grants_exactly_one_device_key() {
    let clock = ManualClock::new();
    let state = fresh_state(Arc::clone(&clock)).await;
    let app = build_test_router(Arc::clone(&state));
    let cookie = bootstrap_admin(&app).await;
    let (challenge_id, server_random) = issue_challenge(&app, &cookie).await;

    let mut tasks = Vec::new();
    for _ in 0..8 {
        let app = app.clone();
        let cookie = cookie.clone();
        let challenge_id = challenge_id.clone();
        let server_random = server_random.clone();
        tasks.push(tokio::spawn(async move {
            let proof = signing::challenge_proof(&challenge_id, &server_random, DEVICE_ID);
            let request = Request::builder()
                .method("POST")
                .uri("/api/challenge/redeem")
                .header(COOKIE, cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "challenge_id": challenge_id,
                        "proof": proof,
                        "device_id": DEVICE_ID,
                    })
                    .to_string(),
                ))
                .unwrap();
            app.oneshot(request).await.unwrap().status()
        }));
    }
    let mut winners = 0;
    for task in tasks {
        if task.await.unwrap() == StatusCode::OK {
            winners += 1;
        }
    }
    assert_eq!(winners, 1, "exactly one redeem may consume the challenge");
}

#[tokio::test]
async fn signature_nonce_replay_and_clock_skew() {
    let clock = ManualClock::new();
    let state = fresh_state(Arc::clone(&clock)).await;
    let app = build_test_router(Arc::clone(&state));
    let cookie = bootstrap_admin(&app).await;
    let (key, kid) = redeem(&app, &cookie).await;

    let now = clock.unix_now();
    let first_nonce = nonce(1);
    assert_eq!(
        signed_call(&app, &cookie, &key, &kid, now, &first_nonce).await,
        StatusCode::OK
    );
    assert_eq!(
        signed_call(&app, &cookie, &key, &kid, now, &first_nonce).await,
        StatusCode::UNAUTHORIZED,
        "nonce must be single-use"
    );

    assert_eq!(
        signed_call(&app, &cookie, &key, &kid, now - 61, &nonce(2)).await,
        StatusCode::UNAUTHORIZED,
        "stale timestamp must be rejected"
    );
    assert_eq!(
        signed_call(&app, &cookie, &key, &kid, now + 61, &nonce(3)).await,
        StatusCode::UNAUTHORIZED,
        "future timestamp must be rejected"
    );
    assert_eq!(
        signed_call(&app, &cookie, &key, &kid, now - 60, &nonce(4)).await,
        StatusCode::OK,
        "timestamp exactly at the skew boundary is accepted"
    );
}

#[tokio::test]
async fn session_expiry_follows_virtual_clock() {
    let clock = ManualClock::new();
    let mut cfg = test_config();
    cfg.master.session_ttl_days = 1;
    let state = build_state(
        cfg,
        Arc::new(SeaCatalog::open_in_memory().await.expect("catalog")),
        Arc::new(SeaRuntime::open_in_memory().await.expect("runtime")),
        Arc::clone(&clock),
    )
    .await;
    let app = build_test_router(Arc::clone(&state));
    let cookie = bootstrap_admin(&app).await;

    let (status, _) = call(&app, "GET", "/api/auth/me", &cookie, None).await;
    assert_eq!(status, StatusCode::OK);
    clock.advance(2 * 86_400);
    let (status, _) = call(&app, "GET", "/api/auth/me", &cookie, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "session must expire");
}

#[test]
fn quota_escalates_and_kicks_on_virtual_clock() {
    let clock = ManualClock::new();
    let quota = AccountQuota::with_clock(60, 1, 60, 1, Arc::clone(&clock) as Arc<dyn Clock>);
    assert_eq!(quota.check(7, "tenant"), QuotaDecision::Allowed);
    assert_eq!(
        quota.check(7, "tenant"),
        QuotaDecision::Limited {
            retry_after_secs: 30
        }
    );
    assert_eq!(
        quota.check(7, "tenant"),
        QuotaDecision::Limited {
            retry_after_secs: 60
        }
    );
    assert_eq!(
        quota.check(7, "tenant"),
        QuotaDecision::Limited {
            retry_after_secs: 120
        }
    );
    assert_eq!(
        quota.check(7, "tenant"),
        QuotaDecision::Kick {
            retry_after_secs: 300
        }
    );

    clock.advance(301);
    assert_eq!(quota.check(7, "tenant"), QuotaDecision::Allowed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn tenant_row_budget_is_never_exceeded_under_concurrency() {
    let db = Arc::new(SeaRuntime::open_in_memory().await.expect("runtime"));
    let budget = 1000i64;
    let rows_per_request = 7i64;
    let mut workers = Vec::new();
    for _ in 0..8 {
        let db = Arc::clone(&db);
        workers.push(tokio::spawn(async move {
            let mut accepted = 0i64;
            for _ in 0..80 {
                if db
                    .add_tenant_rows(1, "2026-12-02", rows_per_request, budget)
                    .await
                    .expect("add rows")
                {
                    accepted += 1;
                }
            }
            accepted
        }));
    }
    let accepted: i64 = futures_util::future::join_all(workers)
        .await
        .into_iter()
        .map(|worker| worker.unwrap())
        .sum();
    assert_eq!(
        accepted * rows_per_request,
        budget / rows_per_request * rows_per_request,
        "guarded upsert must stop exactly at the budget boundary"
    );
    assert!(accepted * rows_per_request <= budget);
}

#[tokio::test]
async fn restart_drops_signing_state_but_keeps_the_session() {
    let clock = ManualClock::new();
    let cfg = test_config();
    let catalog = Arc::new(SeaCatalog::open_in_memory().await.expect("catalog"));
    let runtime = Arc::new(SeaRuntime::open_in_memory().await.expect("runtime"));
    let before = build_state(
        cfg.clone(),
        Arc::clone(&catalog),
        Arc::clone(&runtime),
        Arc::clone(&clock),
    )
    .await;
    let app_before = build_test_router(Arc::clone(&before));
    let cookie = bootstrap_admin(&app_before).await;
    let (key, kid) = redeem(&app_before, &cookie).await;
    assert_eq!(
        signed_call(
            &app_before,
            &cookie,
            &key,
            &kid,
            clock.unix_now(),
            &nonce(10)
        )
        .await,
        StatusCode::OK
    );

    // New process, same SQLite files: the session survives, in-memory device keys do not.
    let after = build_state(cfg, catalog, runtime, Arc::clone(&clock)).await;
    let app_after = build_test_router(Arc::clone(&after));
    assert_eq!(
        signed_call(
            &app_after,
            &cookie,
            &key,
            &kid,
            clock.unix_now(),
            &nonce(11)
        )
        .await,
        StatusCode::UNAUTHORIZED,
        "device key must not survive a master restart"
    );
    let (new_key, new_kid) = redeem(&app_after, &cookie).await;
    assert_eq!(
        signed_call(
            &app_after,
            &cookie,
            &new_key,
            &new_kid,
            clock.unix_now(),
            &nonce(12)
        )
        .await,
        StatusCode::OK
    );
}

#[tokio::test]
async fn fingerprint_binds_on_first_use_and_rejects_mutation() {
    let clock = ManualClock::new();
    let mut cfg = test_config();
    cfg.master.fingerprint_enforce = true;
    let state = build_state(
        cfg,
        Arc::new(SeaCatalog::open_in_memory().await.expect("catalog")),
        Arc::new(SeaRuntime::open_in_memory().await.expect("runtime")),
        Arc::clone(&clock),
    )
    .await;
    let app = build_test_router(Arc::clone(&state));
    let cookie = bootstrap_admin(&app).await;
    let first = "a".repeat(64);
    let second = "b".repeat(64);

    let (status, _, body) = raw_call(
        &app,
        "POST",
        "/api/challenge/init",
        Some(&cookie),
        &[("x-glass-fp", first.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "first fingerprint binds: {body}");

    let (status, _, body) = raw_call(
        &app,
        "POST",
        "/api/challenge/init",
        Some(&cookie),
        &[("x-glass-fp", second.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "mutated fingerprint: {body}");
    assert_eq!(body["detail"], "fingerprint_mismatch");

    let (status, _, body) = raw_call(
        &app,
        "POST",
        "/api/challenge/init",
        Some(&cookie),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "missing fingerprint: {body}");
    assert_eq!(body["detail"], "fingerprint_required");
}

#[test]
fn seeded_challenge_and_nonce_simulation_matches_model() {
    for seed in 0..32 {
        let clock = ManualClock::new();
        let store = SignatureState::with_clock(Arc::clone(&clock) as Arc<dyn Clock>);
        let mut rng = StdRng::seed_from_u64(seed);
        let session = format!("session-{seed}");
        // (challenge id, issued_at, redeemed)
        let mut challenges: Vec<(String, i64, bool)> = Vec::new();
        // (nonce, expires_at)
        let mut nonces: Vec<(String, i64)> = Vec::new();
        let mut live_key: Option<String> = None;
        let mut key_registered_at: Option<i64> = None;

        for step in 0..120 {
            match rng.gen_range(0..5) {
                0 => {
                    let (id, _, _) = store.issue_challenge(&session);
                    challenges.push((id, clock.unix_now(), false));
                }
                1 if !challenges.is_empty() => {
                    let index = rng.gen_range(0..challenges.len());
                    let (id, issued_at, redeemed) = challenges[index].clone();
                    let result = store.consume_challenge(&id, &session);
                    if result.is_some() {
                        assert!(!redeemed, "challenge redeemed twice: {id}");
                        assert!(
                            clock.unix_now() < issued_at + 30,
                            "expired challenge accepted: {id}"
                        );
                        challenges[index].2 = true;
                    } else {
                        assert!(
                            redeemed || clock.unix_now() >= issued_at + 30,
                            "valid challenge rejected: {id}"
                        );
                    }
                }
                2 => {
                    let n = format!("{seed:08x}{step:08x}");
                    let expected = !nonces
                        .iter()
                        .any(|(used, expires)| used == &n && *expires > clock.unix_now());
                    assert_eq!(
                        store.record_nonce(&session, &n),
                        expected,
                        "nonce decision diverged at seed {seed} step {step}"
                    );
                    if expected {
                        nonces.push((n, clock.unix_now() + 180));
                    }
                }
                3 => {
                    let kid = store.register_key(&session, 1, "0011223344556677".to_owned());
                    assert!(store.lookup_key(&session, &kid).is_some());
                    live_key = Some(kid);
                    key_registered_at = Some(clock.unix_now());
                }
                4 => {
                    if let (Some(kid), Some(registered_at)) =
                        (live_key.as_deref(), key_registered_at)
                    {
                        let found = store.lookup_key(&session, kid);
                        if clock.unix_now() >= registered_at + 24 * 3600 {
                            assert!(found.is_none(), "device key outlived its TTL");
                        } else {
                            assert!(found.is_some(), "live device key disappeared");
                        }
                    }
                }
                _ => {}
            }
            clock.advance(rng.gen_range(0..5));
        }
    }
}
