//! Phase 1 machine-plane tests: per-host tokens, scopes, and shared-token retirement.

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::header::{AUTHORIZATION, COOKIE, SET_COOKIE};
use axum::http::{Request, StatusCode};
use glass_core::config::GlassConfig;
use glass_core::db_sea::{SeaCatalog, SeaRuntime};
use serde_json::{Value, json};
use tower::ServiceExt;

use glass_master::routes::build_test_router;
use glass_master::state::MasterState;

async fn test_state(accept_shared: bool) -> Arc<MasterState> {
    let mut cfg = GlassConfig::default();
    cfg.master.cluster_token = "shared-secret".to_owned();
    cfg.master.accept_shared_cluster_token = accept_shared;
    cfg.master.credential_key = "test-cred-passphrase".to_owned();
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

async fn call(
    app: &axum::Router,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Value, Option<String>) {
    let mut builder = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let payload = body.map(|value| value.to_string());
    if payload.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    let request = builder
        .body(payload.map_or_else(Body::empty, Body::from))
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

async fn bootstrap_admin(app: &axum::Router) -> String {
    let (status, body, cookie) = call(
        app,
        "POST",
        "/api/auth/bootstrap",
        &[],
        Some(json!({ "username": "admin", "password": "password123" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "bootstrap: {body}");
    cookie.expect("cookie")
}

async fn issue_token(app: &axum::Router, cookie: &str, host_id: &str, scopes: &[&str]) -> Value {
    let (status, body, _) = call(
        app,
        "POST",
        &format!("/api/admin/hosts/{host_id}/tokens"),
        &[("cookie", cookie)],
        Some(json!({ "scopes": scopes })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "issue token: {body}");
    body
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

#[tokio::test]
async fn per_host_tokens_enforce_scopes_and_revocation() {
    let state = test_state(true).await;
    let app = build_test_router(Arc::clone(&state));
    let cookie = bootstrap_admin(&app).await;

    let host = issue_token(&app, &cookie, "host-1", &["host:self"]).await;
    let host_token = host["token"].as_str().expect("token").to_owned();
    let host_token_id = host["id"].as_i64().expect("id");

    // `host:self` cannot read the fleet listing.
    let (status, _, _) = call(
        &app,
        "GET",
        "/api/hosts",
        &[("authorization", bearer(&host_token).as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // A lease request bound to another host is rejected.
    let (status, body, _) = call(
        &app,
        "POST",
        "/api/proxy/lease",
        &[
            ("authorization", bearer(&host_token).as_str()),
            ("content-type", "application/json"),
        ],
        Some(json!({ "host_id": "host-2", "source": "demo-market", "worker_id": "w" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "host mismatch: {body}");

    let fleet = issue_token(
        &app,
        &cookie,
        "release-bot",
        &["hosts:read", "release:push"],
    )
    .await;
    let fleet_token = fleet["token"].as_str().expect("token");
    let (status, _, _) = call(
        &app,
        "GET",
        "/api/hosts",
        &[("authorization", bearer(fleet_token).as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let metrics = issue_token(&app, &cookie, "monitor", &["metrics:read"]).await;
    let metrics_token = metrics["token"].as_str().expect("token");
    let (status, _, _) = call(
        &app,
        "GET",
        "/metrics",
        &[("authorization", bearer(metrics_token).as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = call(
        &app,
        "GET",
        "/api/hosts",
        &[("authorization", bearer(metrics_token).as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // The listing never exposes token material.
    let (status, listing, _) = call(
        &app,
        "GET",
        "/api/admin/host-tokens",
        &[("cookie", cookie.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let items = listing["items"].as_array().expect("items");
    assert_eq!(items.len(), 3);
    assert!(items[0].get("token").is_none());
    assert!(items[0].get("token_hash").is_none());

    let (status, _, _) = call(
        &app,
        "DELETE",
        &format!("/api/admin/host-tokens/{host_token_id}"),
        &[("cookie", cookie.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = call(
        &app,
        "GET",
        "/api/hosts",
        &[("authorization", bearer(&host_token).as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "revoked token");
}

#[tokio::test]
async fn shared_token_is_optional_and_unknown_scopes_are_rejected() {
    let state = test_state(false).await;
    let app = build_test_router(Arc::clone(&state));
    let cookie = bootstrap_admin(&app).await;

    let (status, _, _) = call(
        &app,
        "GET",
        "/api/hosts",
        &[("authorization", "Bearer shared-secret")],
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "shared token retires after the rollout"
    );

    let issued = issue_token(&app, &cookie, "host-1", &["hosts:read"]).await;
    let token = issued["token"].as_str().expect("token");
    let (status, _, _) = call(
        &app,
        "GET",
        "/api/hosts",
        &[("authorization", bearer(token).as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "per-host token still works");

    let (status, body, _) = call(
        &app,
        "POST",
        "/api/admin/hosts/host-1/tokens",
        &[("cookie", cookie.as_str())],
        Some(json!({ "scopes": ["root:everything"] })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "unknown scope: {body}");
}

#[tokio::test]
async fn admin_sessions_still_work_on_machine_endpoints() {
    let state = test_state(true).await;
    let app = build_test_router(Arc::clone(&state));
    let cookie = bootstrap_admin(&app).await;
    let (status, _, _) = call(
        &app,
        "GET",
        "/api/hosts",
        &[(COOKIE.as_str(), cookie.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "admin dashboard host API");
    let _ = AUTHORIZATION;
}

#[tokio::test]
async fn retired_shared_token_cannot_reach_human_export() {
    let enabled = test_state(true).await;
    let app = build_test_router(enabled);
    let (status, _, _) = call(
        &app,
        "GET",
        "/api/export/accounts?format=csv",
        &[("x-cluster-token", "shared-secret")],
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "shared token allowed during rollout"
    );

    let disabled = test_state(false).await;
    let app = build_test_router(disabled);
    let (status, _, _) = call(
        &app,
        "GET",
        "/api/export/accounts?format=csv",
        &[("x-cluster-token", "shared-secret")],
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "retired shared token must not bypass admin/re-auth on the human plane"
    );
}
