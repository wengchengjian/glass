//! Phase 0 hardening tests: human/machine router split, cookie-only human face,
//! proxy-header trust, and login failure delays.

use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::http::header::{COOKIE, SET_COOKIE};
use axum::http::{HeaderMap, Request, StatusCode};
use glass_core::config::GlassConfig;
use glass_core::db_sea::{SeaCatalog, SeaRuntime};
use serde_json::{Value, json};
use tower::ServiceExt;

use glass_master::auth::{extract_client_ip, normalize_ip_key};
use glass_master::routes::{build_machine_router, build_router};
use glass_master::state::{LoginFailureDelay, MasterState};

async fn test_state() -> Arc<MasterState> {
    let mut cfg = GlassConfig::default();
    cfg.master.cluster_token = "test-cluster-secret".to_owned();
    cfg.master.credential_key = "test-cred-passphrase".to_owned();
    let catalog = Arc::new(SeaCatalog::open_in_memory().await.expect("catalog"));
    let runtime = Arc::new(SeaRuntime::open_in_memory().await.expect("runtime"));
    Arc::new(MasterState::new(cfg, catalog, runtime).await)
}

async fn state_with_proxy_trust(trust: bool) -> MasterState {
    let mut cfg = GlassConfig::default();
    cfg.master.cluster_token = "test-cluster-secret".to_owned();
    cfg.master.credential_key = "test-cred-passphrase".to_owned();
    cfg.master.trust_proxy_headers = trust;
    let catalog = Arc::new(SeaCatalog::open_in_memory().await.expect("catalog"));
    let runtime = Arc::new(SeaRuntime::open_in_memory().await.expect("runtime"));
    MasterState::new(cfg, catalog, runtime).await
}

async fn bootstrap_admin(app: &axum::Router) -> String {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/bootstrap")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "username": "admin", "password": "password123" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "bootstrap must succeed");
    resp.headers()
        .get(SET_COOKIE)
        .expect("set-cookie")
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

async fn get(app: &axum::Router, uri: &str, headers: &[(&str, &str)]) -> axum::response::Response {
    let mut builder = Request::builder().method("GET").uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    app.clone()
        .oneshot(builder.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

#[tokio::test]
async fn body_json_helper_smoke() {
    let bytes = to_bytes(Body::from("{}"), 1024).await.expect("body");
    let value: Value = serde_json::from_slice(&bytes).expect("json");
    assert!(value.is_object());
}

#[test]
fn defaults_bind_to_loopback_and_split_ports() {
    let cfg = GlassConfig::default();
    assert_eq!(cfg.master.bind_addr, "127.0.0.1:8081");
    assert_eq!(cfg.master.machine_bind_addr, "127.0.0.1:8082");
    assert!(cfg.master.extra_human_binds.is_empty());
    assert!(cfg.master.extra_machine_binds.is_empty());
}

#[tokio::test]
async fn human_router_rejects_cluster_token_and_accepts_admin_cookie() {
    let state = test_state().await;
    let app = build_router(Arc::clone(&state));

    let resp = get(
        &app,
        "/api/hosts",
        &[("x-cluster-token", "test-cluster-secret")],
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::UNAUTHORIZED,
        "cluster bearer must not authenticate on the human plane"
    );

    let resp = get(
        &app,
        "/api/hosts",
        &[("authorization", "Bearer test-cluster-secret")],
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::UNAUTHORIZED,
        "authorization bearer must be stripped on the human plane"
    );

    let cookie = bootstrap_admin(&app).await;
    let resp = get(&app, "/api/hosts", &[(COOKIE.as_str(), cookie.as_str())]).await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "admin cookie must authenticate on the human plane"
    );
}

#[tokio::test]
async fn human_router_does_not_serve_machine_routes() {
    let state = test_state().await;
    let app = build_router(Arc::clone(&state));

    for uri in [
        "/ws/host",
        "/api/proxy/lease",
        "/api/release/file/pkg.tar.gz",
        "/metrics",
    ] {
        let resp = get(&app, uri, &[("x-cluster-token", "test-cluster-secret")]).await;
        assert_eq!(
            resp.status(),
            StatusCode::NOT_FOUND,
            "{uri} must not exist on the human plane"
        );
    }
}

#[tokio::test]
async fn machine_router_keeps_cluster_auth_and_hides_human_routes() {
    let state = test_state().await;
    let app = build_machine_router(Arc::clone(&state));

    let resp = get(
        &app,
        "/api/hosts",
        &[("x-cluster-token", "test-cluster-secret")],
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "release automation reads /api/hosts with the machine token"
    );

    let resp = get(
        &app,
        "/api/nodes",
        &[("x-cluster-token", "test-cluster-secret")],
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "release automation maps worker ids via /api/nodes"
    );

    let resp = get(&app, "/api/hosts", &[]).await;
    assert_eq!(
        resp.status(),
        StatusCode::UNAUTHORIZED,
        "machine routes still require credentials"
    );

    for uri in ["/api/stats", "/api/accounts", "/api/admin/users"] {
        let resp = get(&app, uri, &[("x-cluster-token", "test-cluster-secret")]).await;
        assert_eq!(
            resp.status(),
            StatusCode::NOT_FOUND,
            "{uri} must not exist on the machine plane"
        );
    }

    // The WS route exists on the machine plane even without upgrade headers.
    let resp = get(
        &app,
        "/ws/host",
        &[("x-cluster-token", "test-cluster-secret")],
    )
    .await;
    assert_ne!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn proxy_headers_are_only_trusted_from_loopback() {
    let state = state_with_proxy_trust(true).await;

    let mut headers = HeaderMap::new();
    headers.insert("x-real-ip", "203.0.113.7".parse().unwrap());
    let remote_peer: std::net::SocketAddr = "198.51.100.9:4000".parse().unwrap();
    assert_eq!(
        extract_client_ip(&state, &headers, Some(remote_peer)).as_deref(),
        Some("198.51.100.9"),
        "direct connections must ignore spoofed X-Real-IP"
    );

    let mut cf_headers = HeaderMap::new();
    cf_headers.insert("cf-connecting-ip", "203.0.113.77".parse().unwrap());
    let loopback_peer: std::net::SocketAddr = "127.0.0.1:9000".parse().unwrap();
    assert_eq!(
        extract_client_ip(&state, &cf_headers, Some(loopback_peer)).as_deref(),
        Some("203.0.113.77"),
        "loopback proxy may supply CF-Connecting-IP"
    );

    let mut invalid_cf = HeaderMap::new();
    invalid_cf.insert("cf-connecting-ip", "not-an-ip".parse().unwrap());
    invalid_cf.insert("x-real-ip", "198.51.100.44".parse().unwrap());
    assert_eq!(
        extract_client_ip(&state, &invalid_cf, Some(loopback_peer)).as_deref(),
        Some("198.51.100.44"),
        "invalid CF header falls through to the next trusted candidate"
    );

    let mut xff_headers = HeaderMap::new();
    xff_headers.insert(
        "x-forwarded-for",
        "1.2.3.4, 198.51.100.55, 10.0.0.1".parse().unwrap(),
    );
    assert_eq!(
        extract_client_ip(&state, &xff_headers, Some(loopback_peer)).as_deref(),
        Some("10.0.0.1"),
        "right-most X-Forwarded-For entry wins"
    );

    let untrusted = state_with_proxy_trust(false).await;
    assert_eq!(
        extract_client_ip(&untrusted, &cf_headers, Some(loopback_peer)).as_deref(),
        Some("127.0.0.1")
    );
}

#[test]
fn ipv6_rate_limit_keys_normalize_to_64() {
    assert_eq!(normalize_ip_key("203.0.113.7"), "203.0.113.7");
    assert_eq!(
        normalize_ip_key("2001:db8:abcd:1234::1"),
        "2001:db8:abcd:1234::/64"
    );
    assert_eq!(normalize_ip_key("not-an-ip"), "not-an-ip");
}

#[test]
fn login_failure_delay_is_progressive_and_capped() {
    let delay = LoginFailureDelay::new(5, Duration::from_secs(1), Duration::from_secs(30));

    for _ in 0..5 {
        delay.record_failure("alice");
    }
    assert_eq!(delay.delay_for("alice"), Duration::ZERO);

    delay.record_failure("alice");
    assert_eq!(delay.delay_for("alice"), Duration::from_secs(1));

    for _ in 0..100 {
        delay.record_failure("alice");
    }
    assert_eq!(delay.delay_for("alice"), Duration::from_secs(30));

    delay.record_success("alice");
    assert_eq!(delay.delay_for("alice"), Duration::ZERO);
}
