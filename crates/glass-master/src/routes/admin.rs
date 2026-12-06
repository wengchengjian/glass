//! admin HTTP routes and handlers.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use glass_proto::{HostId, MasterMessage, ReleaseNotice, WorkerId};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::auth::{
    AdminUser, ApiError, authorize_machine, authorize_machine_any, consume_reauth,
    require_download_grant,
};
use crate::state::MasterState;

use super::*;

/// Query string for `GET /api/admin/audit`.
#[derive(Debug, Deserialize)]
pub struct AuditQuery {
    /// 1-based page number.
    page: Option<u32>,
    /// Page size (`1..=200`, default 50).
    page_size: Option<u32>,
    /// Comma-separated action slugs to include.
    action: Option<String>,
    /// Filter by actor username.
    actor: Option<String>,
    /// Filter by actor role (`admin`, `tenant`, `vip`, `member`).
    role: Option<String>,
    /// Keyword matched against actor or target.
    q: Option<String>,
    /// Restrict to the last N days (`0`/absent = no time filter).
    days: Option<i64>,
}

/// Query string for `GET /api/admin/tenant-report`.
#[derive(Debug, Deserialize)]
pub struct TenantReportQuery {
    /// Window in days (`1..=365`, default 7).
    days: Option<i64>,
}

/// Aggregates tenant audit activity for the admin report.
pub(super) async fn admin_tenant_report_handler(
    AdminUser(_admin): AdminUser,
    State(state): State<Arc<MasterState>>,
    Query(query): Query<TenantReportQuery>,
) -> Result<Json<Value>, ApiError> {
    let days = query.days.unwrap_or(7).clamp(1, 365);
    let items = state
        .runtime_db(async move |runtime| runtime.tenant_activity(days).await)
        .await?;
    Ok(Json(json!({ "days": days, "items": items })))
}

/// Lists audit events (admin and tenant actions together) newest-first with pagination.
pub(super) async fn admin_audit_handler(
    AdminUser(_admin): AdminUser,
    State(state): State<Arc<MasterState>>,
    Query(query): Query<AuditQuery>,
) -> Result<Json<Value>, ApiError> {
    let page = query.page.unwrap_or(1).max(1);
    let page_size = query.page_size.unwrap_or(50).clamp(1, 200);
    let offset = (page - 1) * page_size;
    let actions: Vec<String> = query
        .action
        .as_deref()
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty() && *value != "all")
        .map(str::to_owned)
        .collect();
    let actor = query.actor.filter(|value| !value.trim().is_empty());
    let role = query
        .role
        .filter(|value| !value.trim().is_empty() && value != "all");
    let keyword = query.q.filter(|value| !value.trim().is_empty());
    let days = query.days.filter(|days| *days > 0);
    let (items, total) = state
        .runtime_db(async move |runtime| {
            runtime
                .list_audit_events_page(
                    page_size as usize,
                    offset as usize,
                    &actions,
                    actor.as_deref(),
                    role.as_deref(),
                    keyword.as_deref(),
                    days,
                )
                .await
        })
        .await?;
    Ok(Json(json!({
        "items": items,
        "total": total,
        "page": page,
        "page_size": page_size,
    })))
}

pub(super) async fn dispatch_canary_update(
    state: &Arc<MasterState>,
    target: &str,
    fallback: ReleaseNotice,
    platform_notices: HashMap<String, ReleaseNotice>,
) -> Result<HostId, ApiError> {
    let host_id = resolve_update_target_host(state, target)
        .await
        .ok_or_else(|| ApiError::not_found("no online host matches the update target"))?;
    let host_notice = notice_for_host(state, &host_id, &platform_notices, &fallback)
        .await
        .ok_or_else(|| {
            ApiError::conflict("release has no artifact for the target host's platform")
        })?;
    send_host_command(state, &host_id, MasterMessage::UpdateAvailable(host_notice)).await?;
    let sent_hosts = vec![host_id.as_str().to_owned()];
    state
        .record_release_with_platforms(fallback, platform_notices, sent_hosts, false)
        .await;
    Ok(host_id)
}

pub(super) fn scan_release_artifacts(data_dir: &str) -> Value {
    let releases_dir = Path::new(data_dir).join("releases");
    let mut artifacts = serde_json::Map::new();
    if let Ok(entries) = std::fs::read_dir(&releases_dir) {
        let mut names: Vec<(String, u64)> = entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let path = entry.path();
                if !path.is_file() {
                    return None;
                }
                let name = entry.file_name().to_str()?.to_owned();
                if name.starts_with('.') || name == "manifest.json" {
                    return None;
                }
                let size = entry.metadata().ok().map_or(0, |m| m.len());
                Some((name, size))
            })
            .collect();
        names.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, size) in names {
            artifacts.insert(
                name.clone(),
                json!({
                    "file": name,
                    "size": size,
                    "url": format!("/api/release/file/{name}"),
                }),
            );
        }
    }
    Value::Object(artifacts)
}

pub(super) fn is_safe_release_filename(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.contains("..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub(super) async fn release_latest_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    authorize_machine_any(
        &state,
        &headers,
        &["host:self", "hosts:read", "release:push"],
    )
    .await?;
    let snapshot = state.last_release.read().await.clone();
    let fallback_artifacts = scan_release_artifacts(&state.config.storage.data_dir);
    Ok(Json(match snapshot {
        Some(rel) => {
            let file = rel
                .notice
                .download_url
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_owned();
            let artifacts = if !rel.platform_notices.is_empty() {
                let mut entries: Vec<(&String, &ReleaseNotice)> =
                    rel.platform_notices.iter().collect();
                entries.sort_by(|a, b| a.0.cmp(b.0));
                let mut map = serde_json::Map::new();
                for (platform, notice) in entries {
                    let asset_file = notice
                        .download_url
                        .rsplit('/')
                        .next()
                        .unwrap_or_default()
                        .to_owned();
                    map.insert(
                        platform.clone(),
                        json!({
                            "file": asset_file,
                            "url": notice.download_url,
                            "sha256": notice.sha256_hex,
                            "signature": notice.ed25519_sig_hex,
                        }),
                    );
                }
                Value::Object(map)
            } else {
                fallback_artifacts
            };
            json!({
                "version": rel.notice.version,
                "file": file,
                "sha256": rel.notice.sha256_hex,
                "signature": rel.notice.ed25519_sig_hex,
                "created_at": rel.pushed_at,
                "artifacts": artifacts,
            })
        }
        None => json!({
            "version": "",
            "file": "",
            "sha256": "",
            "signature": "",
            "artifacts": fallback_artifacts,
        }),
    }))
}

pub(super) async fn download_release_file_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
    AxumPath(name): AxumPath<String>,
) -> Result<Response, ApiError> {
    authorize_machine_any(
        &state,
        &headers,
        &["host:self", "hosts:read", "release:push"],
    )
    .await?;
    if !is_safe_release_filename(&name) {
        return Err(ApiError::bad_request("invalid release file name"));
    }
    let path = Path::new(&state.config.storage.data_dir)
        .join("releases")
        .join(&name);
    let bytes = tokio::fs::read(&path).await.map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            ApiError::not_found("release file not found")
        } else {
            ApiError::internal_err(err)
        }
    })?;
    attachment_response(bytes, "application/octet-stream", &name)
}

pub(super) async fn cluster_updates_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_cluster_or_admin(&state, &headers).await?;
    let snapshot = state.last_release.read().await.clone();
    Ok(Json(match snapshot {
        Some(rel) => json!({
            "version": rel.notice.version,
            "status": format!("sent to {} host(s) at {}", rel.sent_hosts.len(), rel.pushed_at),
            "sent": rel.sent_hosts,
        }),
        None => json!({}),
    }))
}

#[derive(Debug, Deserialize)]
pub(super) struct TriggerUpdateBody {
    #[serde(default)]
    target: Option<String>,
}

/// Resolves an update target ("canary" = first connected host, a worker id, or a host id)
/// to a host that currently has a live `/ws/host` connection.
pub(super) async fn resolve_update_target_host(
    state: &MasterState,
    target: &str,
) -> Option<HostId> {
    if target == "canary" {
        let hosts = state.hosts.read().await;
        let mut ids: Vec<&HostId> = hosts.keys().collect();
        ids.sort_by_key(|host| host.as_str());
        return ids.first().map(|host| (*host).clone());
    }
    if let Ok(worker) = WorkerId::try_new(target.to_owned())
        && let Some((_, host)) = state.worker_to_host.read().await.get(&worker)
    {
        return Some(host.clone());
    }
    HostId::try_new(target.to_owned()).ok()
}

/// Picks the release notice built for this host's platform.
///
/// Returns `None` when the release carries platform-specific artifacts but none for
/// this host: a foreign-platform binary must never be delivered, matching the broadcast
/// path in [`MasterState::broadcast_update_for_platforms`].
pub(super) async fn notice_for_host(
    state: &MasterState,
    host_id: &HostId,
    platform_notices: &HashMap<String, ReleaseNotice>,
    fallback: &ReleaseNotice,
) -> Option<ReleaseNotice> {
    if platform_notices.is_empty() {
        return Some(fallback.clone());
    }
    let hid_str = host_id.as_str().to_owned();
    let host_platform = state
        .runtime_db(async |runtime| runtime.list_hosts().await)
        .await
        .ok()
        .unwrap_or_default()
        .into_iter()
        .find(|h| h.host_id == hid_str)
        .map(|h| h.platform);
    host_platform
        .as_deref()
        .and_then(|platform| platform_notices.get(platform))
        .cloned()
}

pub(super) async fn trigger_update_handler(
    admin: AdminUser,
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
    Json(body): Json<TriggerUpdateBody>,
) -> Result<Json<Value>, ApiError> {
    consume_reauth(&state, &admin.0, &headers, "ota-push")?;
    let target = body.target.unwrap_or_else(|| "all".to_owned());
    let Some(rel) = state.last_release.read().await.clone() else {
        return Err(ApiError::conflict("no release notice has been pushed yet"));
    };
    let notice = rel.notice;
    let platform_notices = rel.platform_notices;
    let version = notice.version.clone();
    if target == "all" {
        let sent_hosts = state
            .broadcast_update_for_platforms(Some(&notice), &platform_notices)
            .await;
        let sent_count = sent_hosts.len();
        state
            .record_release_with_platforms(notice, platform_notices, sent_hosts.clone(), true)
            .await;
        return Ok(Json(json!({
            "version": version,
            "status": format!("sent to {sent_count} host(s)"),
            "canary_worker": Value::Null,
            "sent": sent_hosts,
        })));
    }
    let host_id = dispatch_canary_update(&state, &target, notice, platform_notices).await?;
    let sent_hosts = vec![host_id.as_str().to_owned()];
    Ok(Json(json!({
        "version": version,
        "status": format!("canary sent to {}", host_id.as_str()),
        "canary_worker": host_id.as_str(),
        "sent": sent_hosts,
    })))
}

pub(super) async fn create_backup_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_cluster_or_admin(&state, &headers).await?;
    {
        let mut progress = state
            .backup_progress
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if progress.running {
            return Err(ApiError::conflict("backup already running"));
        }
        progress.begin();
    }
    let state_bg = Arc::clone(&state);
    // The snapshot runs in the background; the UI polls /api/admin/backup/status for
    // stage/percent instead of holding the HTTP request open for the whole backup.
    tokio::spawn(async move {
        if let Err(err) = crate::backup::create_backup(&state_bg).await {
            tracing::warn!(error = %err, "catalog backup failed");
        }
    });
    Ok(Json(json!({ "started": true })))
}

pub(super) async fn backup_status_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_cluster_or_admin(&state, &headers).await?;
    let progress = state
        .backup_progress
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    Ok(Json(
        serde_json::to_value(progress).unwrap_or_else(|_| json!({})),
    ))
}

pub(super) async fn list_backups_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_cluster_or_admin(&state, &headers).await?;
    Ok(Json(json!({
        "items": crate::backup::list_backups(&state),
        "keep": crate::backup::KEEP,
        "auto_hours": state.config.master.backup_auto_hours,
    })))
}

/// Query string shared by native download endpoints.
#[derive(Debug, Deserialize)]
pub(super) struct TicketQuery {
    pub(super) ticket: Option<String>,
}

pub(super) async fn download_backup_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
    AxumPath(name): AxumPath<String>,
    Query(query): Query<TicketQuery>,
) -> Result<Response, ApiError> {
    require_cluster_or_admin(&state, &headers).await?;
    require_download_grant(&state, &headers, "backup-download", query.ticket.as_deref()).await?;
    let Some(path) = crate::backup::find_backup(&state, &name) else {
        return Err(ApiError::not_found("backup not found"));
    };
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(ApiError::internal_err)?;
    let media = if name.ends_with(".zst") {
        "application/zstd"
    } else if name.ends_with(".gz") {
        "application/gzip"
    } else {
        "application/octet-stream"
    };
    attachment_response(bytes, media, &name)
}

pub(super) async fn delete_backup_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
    AxumPath(name): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    require_cluster_or_admin(&state, &headers).await?;
    let removed = crate::backup::delete_backup(&state, &name).map_err(ApiError::internal)?;
    if !removed {
        return Err(ApiError::not_found("backup not found"));
    }
    Ok(Json(json!({ "removed": name })))
}

pub(super) async fn get_settings_handler(
    _admin: AdminUser,
    State(state): State<Arc<MasterState>>,
) -> Json<Value> {
    let days = state.query_window_days.load(Ordering::Relaxed);
    Json(json!({
        "query_window_days": days,
        "daily_proxy_budget": state.daily_budget.limit(),
    }))
}

#[derive(Debug, Deserialize)]
pub(super) struct SettingsPutBody {
    query_window_days: Option<u32>,
    daily_proxy_budget: Option<u64>,
}

pub(super) async fn put_settings_handler(
    AdminUser(_admin): AdminUser,
    State(state): State<Arc<MasterState>>,
    Json(body): Json<SettingsPutBody>,
) -> Result<Json<Value>, ApiError> {
    let days = if let Some(days) = body.query_window_days {
        let clamped = days.clamp(1, 365);
        state
            .catalog
            .set_setting("query_window_days", &clamped.to_string())
            .await
            .map_err(ApiError::internal_err)?;
        state.query_window_days.store(clamped, Ordering::Relaxed);
        state.response_cache.invalidate_prefix("stats");
        state.response_cache.invalidate_prefix("overview");
        clamped
    } else {
        state.query_window_days.load(Ordering::Relaxed)
    };
    let daily_proxy_budget = if let Some(limit) = body.daily_proxy_budget {
        if limit > 1_000_000 {
            return Err(ApiError::bad_request(
                "daily_proxy_budget must be between 0 and 1000000",
            ));
        }
        state
            .catalog
            .set_setting("daily_proxy_budget", &limit.to_string())
            .await
            .map_err(ApiError::internal_err)?;
        state.daily_budget.set_limit(limit);
        state.response_cache.invalidate_prefix("overview");
        state.response_cache.invalidate_prefix("proxy");
        limit
    } else {
        state.daily_budget.limit()
    };
    Ok(Json(json!({
        "query_window_days": days,
        "daily_proxy_budget": daily_proxy_budget,
    })))
}

pub(super) async fn push_update_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    authorize_machine(&state, &headers, "release:push").await?;
    let version = body
        .get("version")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::bad_request("release version is required"))?
        .to_owned();
    // Optional canary routing: "canary", a worker id, or a host id; absent/"all" broadcasts.
    let target = body
        .get("target")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty() && *value != "all")
        .map(str::to_owned);

    let mut platform_notices: HashMap<String, ReleaseNotice> = HashMap::new();
    if let Some(artifacts) = body.get("artifacts").and_then(Value::as_object) {
        for (platform, item) in artifacts {
            let download_url = item
                .get("download_url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_owned();
            let sha256_hex = item
                .get("sha256_hex")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_owned();
            let ed25519_sig_hex = item
                .get("ed25519_sig_hex")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_owned();
            if !download_url.is_empty() && !sha256_hex.is_empty() && !ed25519_sig_hex.is_empty() {
                platform_notices.insert(
                    platform.clone(),
                    ReleaseNotice {
                        version: version.clone(),
                        download_url,
                        sha256_hex,
                        ed25519_sig_hex,
                        ml_dsa_sig_hex: item
                            .get("ml_dsa_sig_hex")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .trim()
                            .to_owned(),
                    },
                );
            }
        }
    }

    let fallback = if body.get("download_url").and_then(Value::as_str).is_some() {
        serde_json::from_value::<ReleaseNotice>(body)
            .map_err(|e| ApiError::bad_request(format!("invalid release notice: {e}")))?
    } else if let Some(linux_notice) = platform_notices
        .get("linux-x86_64")
        .or_else(|| platform_notices.values().next())
        .cloned()
    {
        linux_notice
    } else {
        return Err(ApiError::bad_request(
            "release payload must provide either download_url or non-empty artifacts map",
        ));
    };

    if let Some(target) = target {
        let host_id = dispatch_canary_update(&state, &target, fallback, platform_notices).await?;
        let sent_hosts = vec![host_id.as_str().to_owned()];
        return Ok(Json(json!({
            "ok": true,
            "version": version,
            "notified_hosts": sent_hosts.len(),
            "sent": sent_hosts,
        })));
    }

    let sent_hosts = state
        .broadcast_update_for_platforms(Some(&fallback), &platform_notices)
        .await;
    let count = sent_hosts.len();
    state
        .record_release_with_platforms(fallback, platform_notices, sent_hosts.clone(), true)
        .await;
    Ok(Json(json!({
        "ok": true,
        "version": version,
        "notified_hosts": count,
        "sent": sent_hosts,
    })))
}
