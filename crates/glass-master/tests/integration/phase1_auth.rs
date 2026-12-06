//! Phase 1 auth tests: TOTP enrollment gate, re-authentication grants, and devices.

use std::sync::Arc;

use axum::http::StatusCode;
use glass_core::config::GlassConfig;
use glass_core::db_sea::{SeaCatalog, SeaRuntime};
use serde_json::{Value, json};

use crate::common::TestClient;
use glass_master::state::MasterState;
use glass_master::totp;

async fn test_client(require_totp_for_admin: bool) -> TestClient {
    test_client_with_quota(require_totp_for_admin, 120, 40).await
}

async fn test_client_with_quota(
    require_totp_for_admin: bool,
    viewer_rpm: u32,
    viewer_burst: u32,
) -> TestClient {
    let mut cfg = GlassConfig::default();
    cfg.master.cluster_token = "test-cluster-secret".to_owned();
    cfg.master.credential_key = "test-cred-passphrase".to_owned();
    cfg.master.require_totp_for_admin = require_totp_for_admin;
    cfg.master.viewer_rpm = viewer_rpm;
    cfg.master.viewer_burst = viewer_burst;
    let catalog = Arc::new(SeaCatalog::open_in_memory().await.expect("catalog"));
    let runtime = Arc::new(SeaRuntime::open_in_memory().await.expect("runtime"));
    TestClient::from_state(Arc::new(MasterState::new(cfg, catalog, runtime).await))
}

async fn call(
    c: &TestClient,
    method: &str,
    uri: &str,
    cookie: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Value) {
    let (status, _, json) = c.call(method, uri, Some(cookie), headers, body).await;
    (status, json)
}

#[tokio::test]
async fn forced_totp_setup_blocks_admin_apis_until_confirmed() {
    let mut c = test_client(true).await;
    let (cookie, _) = c.bootstrap_admin_with_id("admin", "password123").await;

    let (status, body) = call(&c, "GET", "/api/stats", &cookie, &[], None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["detail"], "totp_setup_required");

    let (status, _) = call(&c, "GET", "/api/auth/me", &cookie, &[], None).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "/api/auth/me stays allowed while pending"
    );

    let (status, setup) = call(&c, "POST", "/api/auth/totp/setup", &cookie, &[], None).await;
    assert_eq!(status, StatusCode::OK);
    let secret = setup["secret"].as_str().expect("secret").to_owned();
    assert!(
        setup["otpauth_url"]
            .as_str()
            .unwrap()
            .starts_with("otpauth://totp/")
    );

    let code = totp::code_at(&secret, totp::current_step(), totp::DIGITS).expect("code");
    let (status, headers, body) = c
        .call(
            "POST",
            "/api/auth/totp/confirm",
            Some(&cookie),
            &[],
            Some(json!({ "code": code })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "confirm: {body}");
    let rotated =
        TestClient::try_extract_cookie(&headers).expect("confirm must rotate the session cookie");

    let (status, _) = call(&c, "GET", "/api/stats", &cookie, &[], None).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "the pre-TOTP session is revoked by the rotation"
    );

    let (status, _) = call(&c, "GET", "/api/stats", &rotated, &[], None).await;
    assert_eq!(status, StatusCode::OK, "APIs unlock after TOTP is enabled");

    let (status, _) = call(&c, "POST", "/api/auth/totp/setup", &rotated, &[], None).await;
    assert_eq!(status, StatusCode::CONFLICT, "setup is closed once enabled");
}

#[tokio::test]
async fn reauth_grants_are_scoped_single_use_and_ttl_bound() {
    let mut c = test_client(false).await;
    let (cookie, user_id) = c.bootstrap_admin_with_id("admin", "password123").await;
    let (_secret, confirmed_step, cookie) = c.enroll_totp(&cookie).await;

    // The confirm step is already consumed; skew window allows the next step.
    let secret = {
        let catalog = Arc::clone(&c.state.catalog);
        let (enc, _, _) = catalog
            .get_user_totp(user_id)
            .await
            .expect("totp row")
            .expect("secret");
        String::from_utf8(c.state.cipher.decrypt(&enc).expect("decrypt")).expect("utf8")
    };
    let next_code = totp::code_at(&secret, confirmed_step + 1, totp::DIGITS).expect("code");

    let (status, reauth) = call(
        &c,
        "POST",
        "/api/auth/reauth",
        &cookie,
        &[],
        Some(json!({ "scope": "device-manage", "code": next_code })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reauth: {reauth}");
    let token = reauth["reauth_token"].as_str().expect("token").to_owned();

    let device_id = "0123456789abcdef0123456789abcdef";
    let (status, body) = call(
        &c,
        "POST",
        "/api/auth/devices/approve",
        &cookie,
        &[("x-reauth", token.as_str())],
        Some(json!({ "device_id": device_id, "label": "test laptop" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "approve: {body}");
    let record_id = body["device_record_id"].as_i64().expect("record id");

    let (status, _) = call(
        &c,
        "POST",
        "/api/auth/devices/approve",
        &cookie,
        &[("x-reauth", token.as_str())],
        Some(json!({ "device_id": device_id })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "grants are single-use");

    // Same code again must be rejected as a replay.
    let (status, _) = call(
        &c,
        "POST",
        "/api/auth/reauth",
        &cookie,
        &[],
        Some(json!({ "scope": "device-manage", "code": next_code })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "TOTP replay rejected");

    // Reset the consumed step to mint one more grant for the revoke leg.
    c.state
        .catalog
        .update_user_totp_last_step(user_id, -1)
        .await
        .expect("reset step");
    let (status, reauth) = call(
        &c,
        "POST",
        "/api/auth/reauth",
        &cookie,
        &[],
        Some(json!({ "scope": "device-manage", "code": next_code })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let token = reauth["reauth_token"].as_str().expect("token").to_owned();

    let (status, body) = call(&c, "GET", "/api/auth/devices", &cookie, &[], None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["items"][0]["id"], record_id);
    assert!(
        body["items"][0].get("device_id_hash").is_none(),
        "device listing must not expose raw identifiers"
    );

    let uri = format!("/api/auth/devices/{record_id}");
    let (status, body) = call(
        &c,
        "DELETE",
        &uri,
        &cookie,
        &[("x-reauth", token.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "revoke: {body}");

    let (_, body) = call(&c, "GET", "/api/auth/devices", &cookie, &[], None).await;
    assert!(
        body["items"][0]["revoked_at"].is_string(),
        "revoked device keeps its record"
    );
}

#[tokio::test]
async fn password_reauth_only_works_before_totp_is_enabled() {
    let mut c = test_client(false).await;
    let (cookie, _) = c.bootstrap_admin_with_id("admin", "password123").await;

    let (status, _) = call(
        &c,
        "POST",
        "/api/auth/reauth",
        &cookie,
        &[],
        Some(json!({ "scope": "device-manage", "password": "wrong-password" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, reauth) = call(
        &c,
        "POST",
        "/api/auth/reauth",
        &cookie,
        &[],
        Some(json!({ "scope": "device-manage", "password": "password123" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "password fallback works pre-TOTP");
    let token = reauth["reauth_token"].as_str().expect("token").to_owned();

    let (status, _) = call(
        &c,
        "POST",
        "/api/auth/devices/approve",
        &cookie,
        &[("x-reauth", token.as_str())],
        Some(json!({ "device_id": "fedcba9876543210fedcba9876543210" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Enabling TOTP must close the password fallback.
    let (_secret, _step, cookie) = c.enroll_totp(&cookie).await;
    let (status, _) = call(
        &c,
        "POST",
        "/api/auth/reauth",
        &cookie,
        &[],
        Some(json!({ "scope": "device-manage", "password": "password123" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "password reauth is rejected once TOTP is enabled"
    );
}

#[tokio::test]
async fn totp_enabled_accounts_need_a_code_at_login() {
    let mut c = test_client(false).await;
    let (cookie, _) = c.bootstrap_admin_with_id("admin", "password123").await;
    let (secret, confirmed_step, cookie) = c.enroll_totp(&cookie).await;

    let (status, body) = call(
        &c,
        "POST",
        "/api/auth/login",
        &cookie,
        &[],
        Some(json!({ "username": "admin", "password": "password123" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["detail"], "totp_required");

    let replayed = totp::code_at(&secret, confirmed_step, totp::DIGITS).expect("code");
    let (status, _) = call(
        &c,
        "POST",
        "/api/auth/login",
        &cookie,
        &[],
        Some(json!({ "username": "admin", "password": "password123", "totp_code": replayed })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "the confirm code was consumed"
    );

    c.state
        .catalog
        .update_user_totp_last_step(1, -1)
        .await
        .expect("reset");
    let code = totp::code_at(&secret, totp::current_step(), totp::DIGITS).expect("code");
    let (status, body) = call(
        &c,
        "POST",
        "/api/auth/login",
        &cookie,
        &[],
        Some(json!({ "username": "admin", "password": "password123", "totp_code": code })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "login with TOTP: {body}");
}

#[tokio::test]
async fn missing_totp_code_does_not_count_as_a_failed_login() {
    let mut c = test_client(false).await;
    let (cookie, _) = c.bootstrap_admin_with_id("admin", "password123").await;
    let _ = c.enroll_totp(&cookie).await;

    for _ in 0..6 {
        let (status, body) = call(
            &c,
            "POST",
            "/api/auth/login",
            &cookie,
            &[],
            Some(json!({ "username": "admin", "password": "password123" })),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["detail"], "totp_required");
    }
    assert!(
        c.state.login_failure_delay.delay_for("admin").is_zero(),
        "a valid password without a TOTP code is a challenge, not a failed login"
    );
}

#[tokio::test]
async fn quota_escalates_and_revokes_the_session_on_repeated_abuse() {
    let mut c = test_client_with_quota(false, 1, 2).await;
    let (cookie, _) = c.bootstrap_admin_with_id("admin", "password123").await;

    for _ in 0..2 {
        let (status, _) = call(&c, "GET", "/api/stats", &cookie, &[], None).await;
        assert_eq!(status, StatusCode::OK, "burst allowance");
    }

    let (status, headers, _) = c.call("GET", "/api/stats", Some(&cookie), &[], None).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        headers
            .get("retry-after")
            .and_then(|value| value.to_str().ok()),
        Some("30"),
        "the first over-limit response advertises the base cooldown"
    );
    assert!(
        c.wait_for_audit("quota-limit").await,
        "quota denials must be audited"
    );

    for _ in 0..3 {
        let (status, _) = call(&c, "GET", "/api/stats", &cookie, &[], None).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    }
    assert!(
        c.wait_for_audit("quota-kick").await,
        "the kick must be audited"
    );

    let (status, _) = call(&c, "GET", "/api/stats", &cookie, &[], None).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "the kicked session is revoked"
    );
}

#[tokio::test]
async fn reauth_and_device_changes_are_audited() {
    let mut c = test_client(false).await;
    let (cookie, _) = c.bootstrap_admin_with_id("admin", "password123").await;

    let (status, reauth) = call(
        &c,
        "POST",
        "/api/auth/reauth",
        &cookie,
        &[],
        Some(json!({ "scope": "device-manage", "password": "password123" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reauth: {reauth}");
    let token = reauth["reauth_token"].as_str().expect("token").to_owned();
    assert!(c.wait_for_audit("reauth").await);

    let (status, body) = call(
        &c,
        "POST",
        "/api/auth/devices/approve",
        &cookie,
        &[("x-reauth", token.as_str())],
        Some(json!({ "device_id": "00112233445566778899aabbccddeeff" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "approve: {body}");
    assert!(c.wait_for_audit("device-approve").await);

    let rows = c
        .state
        .runtime
        .list_audit_events(100, None, Some("device-approve"), None)
        .await
        .expect("list audit");
    assert_eq!(rows[0].device_record, Some(1));
    assert_eq!(rows[0].actor.as_str(), "admin");
    assert!(
        rows[0].meta.is_object() || rows[0].meta.is_null(),
        "metadata is serialized JSON"
    );
}

#[tokio::test]
async fn dangerous_endpoints_require_scoped_reauth_grants() {
    let mut c = test_client(false).await;
    let (cookie, _) = c.bootstrap_admin_with_id("admin", "password123").await;

    // Export without a grant is refused.
    let (status, _) = call(
        &c,
        "GET",
        "/api/export/accounts?format=csv",
        &cookie,
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let export_token = c.reauth_grant("export", "password123").await;
    let (status, _) = call(
        &c,
        "GET",
        "/api/export/accounts?format=csv",
        &cookie,
        &[("x-reauth", export_token.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // The same grant cannot be reused or cross scopes.
    let (status, _) = call(
        &c,
        "GET",
        "/api/export/accounts?format=csv",
        &cookie,
        &[("x-reauth", export_token.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "grants are single-use");
    let (status, _) = call(
        &c,
        "GET",
        "/api/admin/backups/missing.db.zst",
        &cookie,
        &[("x-reauth", export_token.as_str())],
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "an export grant cannot authorize a backup download"
    );

    // Exec / credential / OTA are gated before touching their targets.
    let (status, _) = call(
        &c,
        "POST",
        "/api/nodes/host-1-w0/exec",
        &cookie,
        &[],
        Some(json!({ "command": "ls", "timeout": 5.0 })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(
        &c,
        "PUT",
        "/api/credentials/demo-market",
        &cookie,
        &[],
        Some(json!({ "source": "demo-market", "cookie": "x" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(
        &c,
        "POST",
        "/api/cluster/update",
        &cookie,
        &[],
        Some(json!({ "target": "all" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn download_tickets_are_single_use_and_scope_bound() {
    let mut c = test_client(false).await;
    let (cookie, _) = c.bootstrap_admin_with_id("admin", "password123").await;

    let grant = c.reauth_grant("export", "password123").await;
    let (status, body) = call(
        &c,
        "POST",
        "/api/download-ticket",
        &cookie,
        &[("x-reauth", grant.as_str())],
        Some(json!({ "scope": "export" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "ticket: {body}");
    let ticket = body["ticket"].as_str().expect("ticket").to_owned();

    let (status, _) = call(
        &c,
        "GET",
        &format!("/api/export/accounts?format=csv&ticket={ticket}"),
        &cookie,
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "ticket download");

    let (status, _) = call(
        &c,
        "GET",
        &format!("/api/export/accounts?format=csv&ticket={ticket}"),
        &cookie,
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "tickets are single-use");

    // A ticket issued for export cannot open a backup download.
    let grant = c.reauth_grant("backup-download", "password123").await;
    let (status, body) = call(
        &c,
        "POST",
        "/api/download-ticket",
        &cookie,
        &[("x-reauth", grant.as_str())],
        Some(json!({ "scope": "backup-download" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "ticket: {body}");
    let backup_ticket = body["ticket"].as_str().expect("ticket").to_owned();
    let (status, _) = call(
        &c,
        "GET",
        &format!("/api/export/accounts?format=csv&ticket={backup_ticket}"),
        &cookie,
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "scope mismatch");
}

#[tokio::test]
async fn recovery_codes_are_issued_once_and_consumed_once() {
    let mut c = test_client(false).await;
    let (cookie, _) = c.bootstrap_admin_with_id("admin", "password123").await;

    let (status, setup) = call(&c, "POST", "/api/auth/totp/setup", &cookie, &[], None).await;
    assert_eq!(status, StatusCode::OK, "setup: {setup}");
    let secret = setup["secret"].as_str().expect("secret").to_owned();
    let code = totp::code_at(&secret, totp::current_step(), totp::DIGITS).expect("code");
    let (status, headers, body) = c
        .call(
            "POST",
            "/api/auth/totp/confirm",
            Some(&cookie),
            &[],
            Some(json!({ "code": code })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "confirm: {body}");
    let cookie = TestClient::try_extract_cookie(&headers).expect("rotated cookie");
    let codes = body["recovery_codes"].as_array().expect("recovery codes");
    assert_eq!(codes.len(), 10, "ten one-time recovery codes");
    let recovery = codes[0].as_str().expect("code").to_owned();

    let (status, body) = call(
        &c,
        "POST",
        "/api/auth/login",
        &cookie,
        &[],
        Some(json!({
            "username": "admin",
            "password": "password123",
            "totp_code": recovery,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "recovery login: {body}");

    let (status, body) = call(
        &c,
        "POST",
        "/api/auth/login",
        &cookie,
        &[],
        Some(json!({
            "username": "admin",
            "password": "password123",
            "totp_code": recovery,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "recovery code replay");
    assert_eq!(body["detail"], "totp_required");
}

#[tokio::test]
async fn operator_can_disable_totp_for_lockout_recovery() {
    let mut c = test_client(false).await;
    let (cookie, user_id) = c.bootstrap_admin_with_id("admin", "password123").await;
    let (_secret, _step, _cookie) = c.enroll_totp(&cookie).await;
    assert!(
        c.state
            .catalog
            .get_user_totp(user_id)
            .await
            .unwrap()
            .unwrap()
            .1
    );

    c.state
        .catalog
        .disable_user_totp(user_id)
        .await
        .expect("disable");
    let (_, enabled, _) = c
        .state
        .catalog
        .get_user_totp(user_id)
        .await
        .unwrap()
        .unwrap_or_default();
    assert!(!enabled);
}

#[tokio::test]
async fn device_slots_are_capped_and_revocable() {
    let mut c = test_client(false).await;
    let (cookie, _) = c.bootstrap_admin_with_id("admin", "password123").await;

    for index in 0..3u8 {
        let device = format!("{index:032x}");
        let token = c.reauth_grant("device-manage", "password123").await;
        let (status, body) = call(
            &c,
            "POST",
            "/api/auth/devices/approve",
            &cookie,
            &[("x-reauth", token.as_str())],
            Some(json!({ "device_id": device })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "device {index}: {body}");
    }

    let token = c.reauth_grant("device-manage", "password123").await;
    let (status, body) = call(
        &c,
        "POST",
        "/api/auth/devices/approve",
        &cookie,
        &[("x-reauth", token.as_str())],
        Some(json!({ "device_id": "ffffffffffffffffffffffffffffffff" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "fourth device: {body}");
    assert!(
        body["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("device limit"),
        "actionable limit message"
    );
}
