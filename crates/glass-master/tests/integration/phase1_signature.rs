//! Phase 1 signing tests: challenge lifecycle, device keys, and `X-Glass-Sig` verification.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::{Body, to_bytes};
use axum::http::header::{COOKIE, SET_COOKIE};
use axum::http::{Request, StatusCode};
use glass_core::config::GlassConfig;
use glass_core::db_sea::{SeaCatalog, SeaRuntime};
use rand::RngCore;
use serde_json::{Value, json};
use tower::ServiceExt;

use glass_master::routes::build_test_router;
use glass_master::signing;
use glass_master::state::MasterState;
use glass_master::totp;

async fn test_state() -> Arc<MasterState> {
    let mut cfg = GlassConfig::default();
    cfg.master.cluster_token = "test-cluster-secret".to_owned();
    cfg.master.credential_key = "test-cred-passphrase".to_owned();
    cfg.master.require_signature = true;
    let catalog = Arc::new(SeaCatalog::open_in_memory().await.expect("catalog"));
    let runtime = Arc::new(SeaRuntime::open_in_memory().await.expect("runtime"));
    Arc::new(MasterState::new(cfg, catalog, runtime).await)
}

async fn body_json(resp: axum::response::Response) -> Value {
    let bytes = to_bytes(resp.into_body(), 1024 * 1024)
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
) -> (StatusCode, Value, Option<String>) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(cookie) = cookie {
        builder = builder.header(COOKIE, cookie);
    }
    let mut has_json = false;
    for (name, value) in headers {
        builder = builder.header(*name, *value);
        if name.eq_ignore_ascii_case("content-type") {
            has_json = true;
        }
    }
    if body.is_some() && !has_json {
        builder = builder.header("content-type", "application/json");
    }
    let request = builder
        .body(body.map_or_else(Body::empty, |value| Body::from(value.to_owned())))
        .unwrap();
    let resp = app.clone().oneshot(request).await.unwrap();
    let status = resp.status();
    let cookie = resp
        .headers()
        .get(SET_COOKIE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(str::to_owned);
    (status, body_json(resp).await, cookie)
}

async fn call(
    app: &axum::Router,
    method: &str,
    uri: &str,
    cookie: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let payload = body.map(|value| value.to_string());
    let (status, body, _) = raw_call(app, method, uri, Some(cookie), &[], payload.as_deref()).await;
    (status, body)
}

async fn bootstrap_admin(app: &axum::Router) -> String {
    let (status, body, cookie) = raw_call(
        app,
        "POST",
        "/api/auth/bootstrap",
        None,
        &[],
        Some(r#"{"username":"admin","password":"password123"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "bootstrap: {body}");
    cookie.expect("session cookie")
}

async fn login(app: &axum::Router) -> String {
    let (status, body, cookie) = raw_call(
        app,
        "POST",
        "/api/auth/login",
        None,
        &[],
        Some(r#"{"username":"admin","password":"password123"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "login: {body}");
    cookie.expect("session cookie")
}

fn unix_now() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_secs(),
    )
    .expect("timestamp")
}

fn random_nonce() -> String {
    let mut bytes = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

async fn redeem(app: &axum::Router, cookie: &str, device_id: &str) -> (StatusCode, Value) {
    let (status, init) = call(app, "POST", "/api/challenge/init", cookie, None).await;
    assert_eq!(status, StatusCode::OK, "challenge init: {init}");
    let challenge_id = init["challenge_id"]
        .as_str()
        .expect("challenge id")
        .to_owned();
    let server_random = init["server_random"].as_str().expect("random").to_owned();
    let proof = signing::challenge_proof(&challenge_id, &server_random, device_id);
    call(
        app,
        "POST",
        "/api/challenge/redeem",
        cookie,
        Some(json!({
            "challenge_id": challenge_id,
            "proof": proof,
            "device_id": device_id,
        })),
    )
    .await
}

async fn signed_call(
    app: &axum::Router,
    method: &str,
    uri: &str,
    cookie: &str,
    key_hex: &str,
    kid: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let payload = body.map(|value| value.to_string());
    let ts = unix_now().to_string();
    let nonce = random_nonce();
    let mac = signing::sign_request(
        key_hex,
        method,
        uri,
        payload.as_deref().unwrap_or_default().as_bytes(),
        &ts,
        &nonce,
    );
    let signature = format!("v1.{kid}.{ts}.{nonce}.{mac}");
    let (status, body, _) = raw_call(
        app,
        method,
        uri,
        Some(cookie),
        &[("x-glass-sig", signature.as_str())],
        payload.as_deref(),
    )
    .await;
    (status, body)
}

const DEVICE_ID: &str = "0123456789abcdef0123456789abcdef";

#[tokio::test]
async fn signed_requests_pass_and_tampering_fails() {
    let state = test_state().await;
    let app = build_test_router(Arc::clone(&state));
    let cookie = bootstrap_admin(&app).await;

    let (status, body) = call(&app, "GET", "/api/stats", &cookie, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "unsigned request");
    assert_eq!(body["detail"], "resign");

    let (status, redeemed) = redeem(&app, &cookie, DEVICE_ID).await;
    assert_eq!(status, StatusCode::OK, "redeem: {redeemed}");
    let key = redeemed["device_key"]
        .as_str()
        .expect("device key")
        .to_owned();
    let kid = redeemed["kid"].as_str().expect("kid").to_owned();

    let (status, _) = signed_call(&app, "GET", "/api/stats", &cookie, &key, &kid, None).await;
    assert_eq!(status, StatusCode::OK, "signed request passes");

    // Tampering with the query while reusing the signature must fail.
    let ts = unix_now().to_string();
    let nonce = random_nonce();
    let mac = signing::sign_request(&key, "GET", "/api/stats?days=1", b"", &ts, &nonce);
    let signature = format!("v1.{kid}.{ts}.{nonce}.{mac}");
    let (status, _, _) = raw_call(
        &app,
        "GET",
        "/api/stats?days=2",
        Some(&cookie),
        &[("x-glass-sig", signature.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "query tampering");

    // Tampering with the body must fail.
    let (status, _, _) = {
        let ts = unix_now().to_string();
        let nonce = random_nonce();
        let mac = signing::sign_request(
            &key,
            "PUT",
            "/api/settings",
            br#"{"query_window_days":30}"#,
            &ts,
            &nonce,
        );
        let signature = format!("v1.{kid}.{ts}.{nonce}.{mac}");
        raw_call(
            &app,
            "PUT",
            "/api/settings",
            Some(&cookie),
            &[("x-glass-sig", signature.as_str())],
            Some(r#"{"query_window_days":31}"#),
        )
        .await
    };
    assert_eq!(status, StatusCode::UNAUTHORIZED, "body tampering");

    // Replaying the same nonce must fail.
    let ts = unix_now().to_string();
    let nonce = random_nonce();
    let mac = signing::sign_request(&key, "GET", "/api/stats", b"", &ts, &nonce);
    let signature = format!("v1.{kid}.{ts}.{nonce}.{mac}");
    let (status, _, _) = raw_call(
        &app,
        "GET",
        "/api/stats",
        Some(&cookie),
        &[("x-glass-sig", signature.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = raw_call(
        &app,
        "GET",
        "/api/stats",
        Some(&cookie),
        &[("x-glass-sig", signature.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "nonce replay");

    // Clock skew: 2 minutes late fails, 30 seconds early still passes.
    for (offset, expected) in [(-120_i64, StatusCode::UNAUTHORIZED), (-30, StatusCode::OK)] {
        let ts = (unix_now() + offset).to_string();
        let nonce = random_nonce();
        let mac = signing::sign_request(&key, "GET", "/api/stats", b"", &ts, &nonce);
        let signature = format!("v1.{kid}.{ts}.{nonce}.{mac}");
        let (status, _, _) = raw_call(
            &app,
            "GET",
            "/api/stats",
            Some(&cookie),
            &[("x-glass-sig", signature.as_str())],
            None,
        )
        .await;
        assert_eq!(status, expected, "clock offset {offset}");
    }
}

#[tokio::test]
async fn challenges_are_single_use_and_session_bound() {
    let state = test_state().await;
    let app = build_test_router(Arc::clone(&state));
    let cookie_a = bootstrap_admin(&app).await;
    let cookie_b = login(&app).await;

    let (status, init) = call(&app, "POST", "/api/challenge/init", &cookie_a, None).await;
    assert_eq!(status, StatusCode::OK);
    let challenge_id = init["challenge_id"].as_str().expect("id").to_owned();
    let server_random = init["server_random"].as_str().expect("random").to_owned();
    let proof = signing::challenge_proof(&challenge_id, &server_random, DEVICE_ID);

    // Session B cannot redeem or consume session A's challenge.
    let (status, _) = call(
        &app,
        "POST",
        "/api/challenge/redeem",
        &cookie_b,
        Some(json!({
            "challenge_id": challenge_id,
            "proof": proof,
            "device_id": DEVICE_ID,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, body) = call(
        &app,
        "POST",
        "/api/challenge/redeem",
        &cookie_a,
        Some(json!({
            "challenge_id": challenge_id,
            "proof": proof,
            "device_id": DEVICE_ID,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "owner redemption: {body}");

    // The challenge is single-use.
    let (status, _) = call(
        &app,
        "POST",
        "/api/challenge/redeem",
        &cookie_a,
        Some(json!({
            "challenge_id": challenge_id,
            "proof": proof,
            "device_id": DEVICE_ID,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "reused challenge");
}

#[tokio::test]
async fn multi_tab_keys_coexist_and_bad_proof_is_rejected() {
    let state = test_state().await;
    let app = build_test_router(Arc::clone(&state));
    let cookie = bootstrap_admin(&app).await;

    let (_, first) = redeem(&app, &cookie, DEVICE_ID).await;
    let (_, second) = redeem(&app, &cookie, "fedcba9876543210fedcba9876543210").await;
    for redeemed in [&first, &second] {
        let key = redeemed["device_key"].as_str().expect("key");
        let kid = redeemed["kid"].as_str().expect("kid");
        let (status, _) = signed_call(&app, "GET", "/api/stats", &cookie, key, kid, None).await;
        assert_eq!(status, StatusCode::OK, "both tabs keep a valid key");
    }

    let (_, init) = call(&app, "POST", "/api/challenge/init", &cookie, None).await;
    let challenge_id = init["challenge_id"].as_str().expect("id").to_owned();
    let (status, body) = call(
        &app,
        "POST",
        "/api/challenge/redeem",
        &cookie,
        Some(json!({
            "challenge_id": challenge_id,
            "proof": "00".repeat(32),
            "device_id": DEVICE_ID,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "bad proof: {body}");
}

#[tokio::test]
async fn totp_enabled_accounts_require_device_approval_before_keys() {
    let state = test_state().await;
    let app = build_test_router(Arc::clone(&state));
    let cookie = bootstrap_admin(&app).await;

    let (status, setup) = call(&app, "POST", "/api/auth/totp/setup", &cookie, None).await;
    assert_eq!(status, StatusCode::OK, "setup: {setup}");
    let secret = setup["secret"].as_str().expect("secret").to_owned();
    let code = totp::code_at(&secret, totp::current_step(), totp::DIGITS).expect("code");
    let (status, body, rotated) = raw_call(
        &app,
        "POST",
        "/api/auth/totp/confirm",
        Some(&cookie),
        &[],
        Some(&json!({ "code": code }).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "confirm: {body}");
    let cookie = rotated.expect("rotated cookie");

    let (status, body) = redeem(&app, &cookie, DEVICE_ID).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "unknown device: {body}");
    assert_eq!(body["detail"], "device_approval_required");

    // Approve the device through the TOTP re-auth path, then redeem again.
    state
        .catalog
        .update_user_totp_last_step(1, -1)
        .await
        .expect("reset");
    let current_code = totp::code_at(&secret, totp::current_step(), totp::DIGITS).expect("code");
    let (status, reauth) = call(
        &app,
        "POST",
        "/api/auth/reauth",
        &cookie,
        Some(json!({ "scope": "device-manage", "code": current_code })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reauth: {reauth}");
    let token = reauth["reauth_token"].as_str().expect("token").to_owned();
    let (status, body) = call(
        &app,
        "POST",
        "/api/auth/devices/approve",
        &cookie,
        Some(json!({ "device_id": DEVICE_ID, "label": "test" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "approve needs X-Reauth: {body}"
    );
    let (status, body, _) = raw_call(
        &app,
        "POST",
        "/api/auth/devices/approve",
        Some(&cookie),
        &[("x-reauth", token.as_str())],
        Some(&json!({ "device_id": DEVICE_ID, "label": "test" }).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "approve: {body}");

    let (status, redeemed) = redeem(&app, &cookie, DEVICE_ID).await;
    assert_eq!(status, StatusCode::OK, "approved device: {redeemed}");
}
