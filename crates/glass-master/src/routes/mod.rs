//! Axum HTTP REST API, SSE event stream, CORS/Cookie security, and static asset routing for `glass-master`.

mod adaptive;
mod admin;
mod cluster;
mod crawl;
mod demo;

use adaptive::*;
use admin::*;
use cluster::*;
use crawl::*;
use demo::*;

#[cfg(not(feature = "embed-static"))]
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::Json;
use axum::extract::{Query, Request, State};
#[cfg(feature = "embed-static")]
use axum::http::Uri;
use axum::http::header::{AUTHORIZATION, CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method};
use axum::middleware::Next;
use axum::response::Response;
use axum::routing::{delete, get, patch, post, put};
use axum::{Router, middleware};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tower_http::compression::CompressionLayer;
use tower_http::cors::{AllowOrigin, CorsLayer};
#[cfg(not(feature = "embed-static"))]
use tower_http::services::{ServeDir, ServeFile};

use crate::auth::{
    AdminUser, ApiError, AuthUser, admin_create_invite, admin_create_user, admin_delete_invite,
    admin_issue_host_token, admin_kick_user, admin_list_host_tokens, admin_list_invites,
    admin_list_users, admin_reset_password, admin_revoke_host_token, admin_revoke_invite,
    admin_update_user, auth_bootstrap, auth_change_password, auth_device_approve,
    auth_device_revoke, auth_devices_list, auth_fingerprint_confirm, auth_login, auth_logout,
    auth_me, auth_reauth, auth_register, auth_status, auth_totp_confirm, auth_totp_setup,
    require_download_grant, verify_cluster_bearer,
};
use crate::signing::{
    challenge_init, challenge_redeem, download_ticket, require_api_signature, sse_ticket,
};
use crate::state::MasterState;
use crate::ws::ws_host_handler;

pub(super) fn build_cors_layer(origins: &[String], dev_mode: bool) -> Option<CorsLayer> {
    let parsed: Vec<HeaderValue> = origins
        .iter()
        .filter_map(|s| glass_core::config::parse_cors_origin(s).ok())
        .filter_map(|s| s.parse::<HeaderValue>().ok())
        .collect();
    if parsed.is_empty() {
        if dev_mode {
            Some(CorsLayer::permissive())
        } else {
            None
        }
    } else {
        Some(
            CorsLayer::new()
                .allow_origin(AllowOrigin::list(parsed))
                .allow_methods([
                    Method::GET,
                    Method::POST,
                    Method::PUT,
                    Method::PATCH,
                    Method::DELETE,
                    Method::OPTIONS,
                ])
                .allow_headers([
                    AUTHORIZATION,
                    CONTENT_TYPE,
                    HeaderName::from_static("x-cluster-token"),
                    HeaderName::from_static("x-glass-fp"),
                    HeaderName::from_static("x-glass-sig"),
                    HeaderName::from_static("x-reauth"),
                ])
                .allow_credentials(true),
        )
    }
}

/// Builds the human-plane router (the only plane exposed through the Cloudflare Tunnel).
///
/// Machine bearer credentials are stripped here, so `X-Cluster-Token` / `Authorization`
/// can never authenticate against the public face; human routes require the session cookie.
pub fn build_router(state: Arc<MasterState>) -> Router {
    let router = human_routes().layer(middleware::from_fn(strip_machine_credentials));
    finish_router(router, state, true)
}

/// Builds the machine-plane router (host WebSocket, proxy broker, release files, metrics).
///
/// Served on loopback/tailnet listeners only; never mounted behind the Cloudflare Tunnel.
pub fn build_machine_router(state: Arc<MasterState>) -> Router {
    let router = machine_routes()
        .route("/healthz", get(healthz))
        .route("/api/hosts", get(hosts_handler))
        .route("/api/nodes", get(nodes_handler))
        .route("/api/release/latest", get(release_latest_handler));
    finish_router(router, state, false)
}

/// Test-only combined router preserving the pre-split single-app semantics.
#[doc(hidden)]
pub fn build_test_router(state: Arc<MasterState>) -> Router {
    let router = human_routes().merge(machine_routes());
    finish_router(router, state, true)
}

/// Removes machine-plane credentials so they can never authenticate on the human plane.
pub(super) async fn strip_machine_credentials(mut request: Request, next: Next) -> Response {
    request.headers_mut().remove(AUTHORIZATION);
    request.headers_mut().remove("x-cluster-token");
    next.run(request).await
}

pub(super) fn human_routes() -> Router<Arc<MasterState>> {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/api/auth/status", get(auth_status))
        .route("/api/auth/bootstrap", post(auth_bootstrap))
        .route("/api/auth/login", post(auth_login))
        .route("/api/auth/register", post(auth_register))
        .route("/api/auth/logout", post(auth_logout))
        .route("/api/auth/password", post(auth_change_password))
        .route("/api/auth/me", get(auth_me))
        .route("/api/auth/totp/setup", post(auth_totp_setup))
        .route("/api/auth/totp/confirm", post(auth_totp_confirm))
        .route("/api/auth/reauth", post(auth_reauth))
        .route(
            "/api/auth/fingerprint/confirm",
            post(auth_fingerprint_confirm),
        )
        .route("/api/auth/devices", get(auth_devices_list))
        .route("/api/auth/devices/approve", post(auth_device_approve))
        .route("/api/auth/devices/{device_id}", delete(auth_device_revoke))
        .route("/api/challenge/init", post(challenge_init))
        .route("/api/challenge/redeem", post(challenge_redeem))
        .route("/api/download-ticket", post(download_ticket))
        .route(
            "/api/admin/users",
            get(admin_list_users).post(admin_create_user),
        )
        .route("/api/admin/audit", get(admin_audit_handler))
        .route("/api/admin/tenant-report", get(admin_tenant_report_handler))
        .route(
            "/api/admin/hosts/{host_id}/tokens",
            post(admin_issue_host_token),
        )
        .route("/api/admin/host-tokens", get(admin_list_host_tokens))
        .route(
            "/api/admin/host-tokens/{token_id}",
            delete(admin_revoke_host_token),
        )
        .route("/api/admin/users/{user_id}", patch(admin_update_user))
        .route(
            "/api/admin/users/{user_id}/reset-password",
            post(admin_reset_password),
        )
        .route("/api/admin/users/{user_id}/kick", post(admin_kick_user))
        .route(
            "/api/admin/invites",
            get(admin_list_invites).post(admin_create_invite),
        )
        .route("/api/admin/invites/{code}", delete(admin_revoke_invite))
        .route(
            "/api/admin/invites/{code}/purge",
            delete(admin_delete_invite),
        )
        .route("/api/admin/backup", post(create_backup_handler))
        .route("/api/admin/backup/status", get(backup_status_handler))
        .route("/api/admin/backups", get(list_backups_handler))
        .route(
            "/api/admin/backups/{name}",
            get(download_backup_handler).delete(delete_backup_handler),
        )
        .route("/api/release/latest", get(release_latest_handler))
        .route("/api/cluster/updates", get(cluster_updates_handler))
        .route("/api/cluster/update", post(trigger_update_handler))
        .route("/api/mappings", get(mappings_handler))
        .route("/api/accounts", get(accounts_handler))
        .route("/api/accounts/{id}/valuation", get(valuation_handler))
        .route("/api/accounts/{id}/comparables", get(comparables_handler))
        .route(
            "/api/favorites/{id}",
            post(add_favorite_handler).delete(remove_favorite_handler),
        )
        .route("/api/games/{game}/bargains", get(bargains_handler))
        .route("/api/games/{game}/market", get(market_handler))
        .route("/api/games/{game}/price-trend", get(price_trend_handler))
        .route("/api/stats", get(stats_handler))
        .route("/api/stats/trend", get(stats_trend_handler))
        .route("/api/export/accounts", get(export_accounts_handler))
        .route("/api/risk", get(risk_snapshot_handler))
        .route("/api/overview", get(overview_handler))
        .route("/api/hosts", get(hosts_handler))
        .route("/api/hosts/{host_id}", delete(delete_host_handler))
        .route("/api/hosts/{host_id}/scale", post(scale_host_handler))
        .route("/api/nodes", get(nodes_handler))
        .route("/api/nodes/{worker_id}", delete(delete_node_handler))
        .route("/api/nodes/{worker_id}/drain", post(drain_node_handler))
        .route("/api/nodes/{worker_id}/exec", post(exec_node_handler))
        .route(
            "/api/nodes/{worker_id}/node_type",
            post(set_node_type_handler),
        )
        .route("/api/tasks", get(tasks_handler))
        .route("/api/tasks/{id}", get(task_detail_handler))
        .route("/api/scheduler/metrics", get(scheduler_metrics_handler))
        .route("/api/diagnostics/crawl", get(crawl_diagnostics_handler))
        .route(
            "/api/adaptive",
            get(adaptive_status_handler).put(adaptive_switch_handler),
        )
        .route("/api/adaptive/{source}", put(adaptive_source_handler))
        .route("/api/runtime/refresh", post(runtime_refresh_handler))
        .route(
            "/api/crawl/targets",
            get(list_targets_handler).put(upsert_target_handler),
        )
        .route(
            "/api/crawl-targets",
            get(list_targets_handler).put(upsert_target_handler),
        )
        .route("/api/crawl-sources", get(crawl_sources_handler))
        .route(
            "/api/crawl-sources/{source}/credential",
            get(get_source_credential_handler).put(put_source_credential_handler),
        )
        .route(
            "/api/crawl-sources/{source}",
            put(update_crawl_source_handler),
        )
        .route(
            "/api/crawl-sources/{source}/cooldown/clear",
            post(clear_source_cooldown_handler),
        )
        .route(
            "/api/crawl-sources/{source}/resume",
            post(resume_source_handler),
        )
        .route(
            "/api/crawl-sources/{source}/games",
            post(add_crawl_game_handler),
        )
        .route(
            "/api/crawl-sources/{source}/games/{game_id}",
            delete(delete_crawl_game_handler),
        )
        .route("/api/cluster/leader", get(cluster_leader_handler))
        .route("/api/cluster/autoscale", get(autoscale_handler))
        .route(
            "/api/config/live",
            get(live_config_handler).put(save_live_config_handler),
        )
        .route("/api/patrol/status", get(patrol_status_handler))
        .route("/api/patrol/run", post(patrol_run_handler))
        .route("/api/performance", get(performance_handler))
        .route(
            "/api/proxy-pool",
            get(proxy_pool_status_handler).put(proxy_pool_update_handler),
        )
        .route(
            "/api/proxy-pool/invalidate",
            post(proxy_pool_invalidate_handler),
        )
        .route("/api/credentials", get(list_credentials_handler))
        .route("/api/credentials/{id}", put(put_credential_handler))
        .route(
            "/api/settings",
            get(get_settings_handler).put(put_settings_handler),
        )
        .route("/api/events", get(sse_events_handler))
        .route("/api/events/ticket", post(sse_ticket))
}

pub(super) fn machine_routes() -> Router<Arc<MasterState>> {
    Router::new()
        .route("/metrics", get(metrics_handler))
        .route("/ws/host", get(ws_host_handler))
        .route(
            "/api/release/file/{name}",
            get(download_release_file_handler),
        )
        .route("/api/proxy/lease", post(proxy_lease_handler))
        .route("/api/proxy/report", post(proxy_report_handler))
        .route("/api/hosts/push-update", post(push_update_handler))
}

pub(super) fn finish_router(
    router: Router<Arc<MasterState>>,
    state: Arc<MasterState>,
    with_static: bool,
) -> Router {
    let cors = build_cors_layer(&state.config.master.cors_origins, state.dev_mode);
    let mut router = router;

    if with_static {
        #[cfg(feature = "embed-static")]
        {
            router = router
                .route("/static", get(embedded_static))
                .route("/static/{*path}", get(embedded_static))
                .fallback(get(embedded_static));
        }
        #[cfg(not(feature = "embed-static"))]
        {
            let static_dir = Path::new("static");
            if static_dir.is_dir() {
                let index_file = static_dir.join("index.html");
                router = router.nest_service("/static", ServeDir::new(static_dir));
                if index_file.is_file() {
                    router = router.fallback_service(ServeFile::new(index_file));
                }
            }
        }
    }

    if with_static && state.config.master.require_signature {
        router = router.layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            require_api_signature,
        ));
    }

    let app = router
        .layer(CompressionLayer::new())
        .layer(middleware::map_response(add_no_cache_for_api))
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            record_request_performance,
        ));
    let app = if with_static {
        app.layer(middleware::from_fn(add_security_headers))
    } else {
        app
    };
    if let Some(cors_layer) = cors {
        app.layer(cors_layer).with_state(state)
    } else {
        app.with_state(state)
    }
}

/// Adds browser hardening headers to the human-plane responses.
pub(super) async fn add_security_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        "content-security-policy",
        HeaderValue::from_static(
            "default-src 'self'; script-src 'self' 'unsafe-eval'; style-src 'self' 'unsafe-inline'; \
             img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self'; \
             media-src 'self' blob:; worker-src 'self' blob:; object-src 'none'; \
             base-uri 'self'; form-action 'self'; frame-ancestors 'none'",
        ),
    );
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert("x-frame-options", HeaderValue::from_static("DENY"));
    headers.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    headers.insert(
        "permissions-policy",
        HeaderValue::from_static("geolocation=(), microphone=(), camera=()"),
    );
    headers.insert(
        "cross-origin-opener-policy",
        HeaderValue::from_static("same-origin"),
    );
    headers.insert(
        "cross-origin-resource-policy",
        HeaderValue::from_static("same-origin"),
    );
    response
}

pub(super) async fn record_request_performance(
    State(state): State<Arc<MasterState>>,
    request: Request,
    next: Next,
) -> Response {
    let name = crate::perf::normalize_path(request.uri().path());
    let started = std::time::Instant::now();
    let response = next.run(request).await;
    let ok = !response.status().is_client_error() && !response.status().is_server_error();
    state
        .perf
        .record(&name, started.elapsed().as_secs_f64() * 1000.0, ok);
    response
}

pub(super) async fn add_no_cache_for_api(
    mut resp: axum::response::Response,
) -> axum::response::Response {
    resp.headers_mut()
        .entry("cache-control")
        .or_insert_with(|| "no-store".parse().expect("valid header value"));
    resp
}

pub(super) async fn healthz() -> Json<Value> {
    Json(json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
        "build_id": option_env!("GLASS_BUILD_ID").unwrap_or(env!("CARGO_PKG_VERSION")),
        "ui_build_id": static_ui_build_id(),
    }))
}

/// Serves a file from the frontend bundle embedded at compile time (`embed-static`).
#[cfg(feature = "embed-static")]
async fn embedded_static(uri: Uri) -> Response {
    crate::embedded_assets::serve(&uri)
}

/// Reads the frontend build id stamped into `static/index.html` at build time.
///
/// Read per request, not cached: a static-only deploy replaces `static/` without
/// restarting the master, and a cached id would keep old tabs from refreshing.
/// Returns `None` when the frontend is not built (API-only deployment) or predates
/// the stamp. The dashboard compares this with its own `__UI_BUILD_ID__` to detect a
/// stale tab after a deployment.
fn static_ui_build_id() -> Option<String> {
    #[cfg(feature = "embed-static")]
    let index = crate::embedded_assets::find("index.html")
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .map(str::to_owned);
    #[cfg(not(feature = "embed-static"))]
    let index = std::fs::read_to_string(Path::new("static/index.html")).ok();
    parse_ui_build_id(&index?)
}

/// Extracts the `glass-ui-build` meta content from an `index.html` body.
fn parse_ui_build_id(index: &str) -> Option<String> {
    const MARKER: &str = "name=\"glass-ui-build\" content=\"";
    let start = index.find(MARKER)? + MARKER.len();
    let rest = &index[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_owned())
}

#[cfg(test)]
mod build_id_tests {
    use super::parse_ui_build_id;

    #[test]
    fn parses_ui_build_id_meta() {
        let html = r#"<head><meta name="glass-ui-build" content="20261205T120000Z"></head>"#;
        assert_eq!(parse_ui_build_id(html).as_deref(), Some("20261205T120000Z"));
        assert_eq!(parse_ui_build_id("<head></head>"), None);
    }
}

#[derive(Serialize)]
pub(super) struct QueueSummaryView {
    pending: u64,
    leased: u64,
    done: u64,
    dead: u64,
    total: u64,
}

impl From<&glass_core::runtime_models::QueueSummary> for QueueSummaryView {
    #[inline]
    fn from(q: &glass_core::runtime_models::QueueSummary) -> Self {
        Self {
            pending: q.pending,
            leased: q.leased,
            done: q.completed,
            dead: q.failed,
            total: q.pending + q.leased + q.completed + q.failed,
        }
    }
}

pub(super) fn attachment_response(
    body: Vec<u8>,
    content_type: &str,
    filename: &str,
) -> Result<Response, ApiError> {
    let mut response = Response::new(axum::body::Body::from(body));
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_str(content_type).map_err(ApiError::internal_err)?,
    );
    response.headers_mut().insert(
        CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!("attachment; filename=\"{filename}\""))
            .map_err(ApiError::internal_err)?,
    );
    Ok(response)
}

pub(super) async fn require_cluster_or_admin(
    state: &MasterState,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    if verify_cluster_bearer(state, headers) {
        return Ok(());
    }
    if let Some(tok) = crate::auth::extract_session_token(headers) {
        let hash = glass_core::crypto::hash_session_token(&tok);
        if let Ok(Some(user)) = crate::auth::resolve_active_session(state, hash).await
            && user.role == "admin"
        {
            return Ok(());
        }
    }
    Err(ApiError::unauthorized(
        "cluster bearer token or admin session required",
    ))
}

/// Short cache for the whole dashboard payload; it aggregates several read queries and
/// tabs/pollers often request it back-to-back.
pub(super) const OVERVIEW_CACHE_TTL: Duration = Duration::from_secs(5);
/// Scheduler metrics aggregate the task table; the dashboard polls every 10s.
pub(super) const SCHEDULER_METRICS_CACHE_TTL: Duration = Duration::from_secs(30);
/// New-listing buckets scan the catalog; a short cache keeps dashboard polls cheap.
pub(super) const NEW_ACCOUNTS_CACHE_TTL: Duration = Duration::from_secs(30);

#[derive(Debug, Deserialize)]
pub(super) struct TrendDaysQuery {
    days: Option<u32>,
}

/// Catalog totals used by the dashboard stat tiles.
pub(super) async fn stats_handler(
    _user: AuthUser,
    State(state): State<Arc<MasterState>>,
) -> Result<Json<Value>, ApiError> {
    let window_days = state.query_window_days.load(Ordering::Relaxed);
    let stats = state
        .catalog_stats_cached(window_days)
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(json!({
        "total": stats.total,
        "active": stats.active,
        "sold": stats.sold,
        "by_source": stats.by_source,
        "by_game": stats.by_game,
    })))
}

/// Daily listing counts over the requested window.
pub(super) async fn stats_trend_handler(
    _admin: AdminUser,
    State(state): State<Arc<MasterState>>,
    Query(q): Query<TrendDaysQuery>,
) -> Result<Json<Value>, ApiError> {
    let days = q.days.unwrap_or(7).clamp(1, 365);
    let stats = state
        .catalog_stats_cached(days)
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(json!(stats.trend)))
}

#[derive(Debug, Deserialize)]
pub(super) struct ExportQuery {
    format: Option<String>,
    source: Option<String>,
    game_id: Option<String>,
    keyword: Option<String>,
    q: Option<String>,
    is_active: Option<String>,
    min_price: Option<f64>,
    max_price: Option<f64>,
    ticket: Option<String>,
}

/// Exports the catalog as CSV or JSON. Requires a scoped re-auth grant or ticket.
pub(super) async fn export_accounts_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
    Query(query): Query<ExportQuery>,
) -> Result<Response, ApiError> {
    require_cluster_or_admin(&state, &headers).await?;
    require_download_grant(&state, &headers, "export", query.ticket.as_deref()).await?;
    let ExportQuery {
        format,
        source,
        game_id,
        keyword,
        q,
        is_active,
        min_price,
        max_price,
        ticket: _,
    } = query;
    let format = format
        .unwrap_or_else(|| "csv".to_owned())
        .to_ascii_lowercase();
    if format != "csv" && format != "json" {
        return Err(ApiError::bad_request("format must be csv or json"));
    }
    let active_only = matches!(is_active.as_deref(), Some("1" | "true" | "yes"));
    let keyword = keyword.or(q);
    let rows = state
        .catalog_db(async move |catalog| {
            catalog
                .export_account_rows(
                    source.as_deref(),
                    game_id.as_deref(),
                    keyword.as_deref(),
                    active_only,
                    min_price,
                    max_price,
                )
                .await
                .map_err(|e| e.to_string())
        })
        .await?;
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S").to_string();
    if format == "json" {
        let body = serde_json::to_vec(&rows).map_err(ApiError::internal_err)?;
        attachment_response(
            body,
            "application/json; charset=utf-8",
            &format!("accounts-{stamp}.json"),
        )
    } else {
        attachment_response(
            export_rows_csv(&rows).into_bytes(),
            "text/csv; charset=utf-8",
            &format!("accounts-{stamp}.csv"),
        )
    }
}

fn export_rows_csv(rows: &[glass_core::db_sea::SeaAccountExportRow]) -> String {
    fn escape(value: &str) -> String {
        if value.contains([',', '"', '\n', '\r']) {
            format!("\"{}\"", value.replace('"', "\"\""))
        } else {
            value.to_owned()
        }
    }
    let mut out = String::from('\u{feff}');
    out.push_str(
        "id,source,game_id,product_id,title,price,tags,is_active,first_seen_at,created_at,last_detail_check\n",
    );
    for row in rows {
        let fields = [
            row.id.to_string(),
            row.source.clone(),
            row.game_id.clone(),
            row.product_id.clone(),
            row.title.clone().unwrap_or_default(),
            row.price.map(|p| format!("{p:.2}")).unwrap_or_default(),
            row.tags.clone().unwrap_or_default(),
            if row.is_active { "1" } else { "0" }.to_owned(),
            row.first_seen_at.clone(),
            row.created_at.clone(),
            row.last_detail_check.clone().unwrap_or_default(),
        ];
        let line: Vec<String> = fields.iter().map(|field| escape(field)).collect();
        out.push_str(&line.join(","));
        out.push('\n');
    }
    out
}

/// Returns the source/game registry and search schema used by the dashboard.
pub(super) async fn mappings_handler(
    _user: AuthUser,
    State(_state): State<Arc<MasterState>>,
) -> Result<Json<Value>, ApiError> {
    let mut sources = serde_json::Map::new();
    for source in glass_proto::Source::ALL {
        sources.insert(source.as_str().to_owned(), json!(source.display_name()));
    }
    Ok(Json(json!({
        "sources": sources,
        "games": glass_core::games::games_mapping(),
        "schemas": glass_core::search_schema::search_schema(),
        "hot_picks": {},
        "computed": {},
    })))
}
