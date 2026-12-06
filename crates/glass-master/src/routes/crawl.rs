//! crawl HTTP routes and handlers.

use std::collections::HashSet;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use glass_core::db::utc_now_str;
use glass_core::db_sea::{
    SeaCrawlSourceRow as CrawlSourceRow, SeaCrawlTargetRow as CrawlTargetRow,
};
use glass_core::runtime_models::SourceHealthRow;
use glass_proto::{CredentialSecret, HostId, MasterMessage, Source};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::auth::{AdminUser, ApiError, Items, authorize_machine, consume_reauth};
use crate::backfill;
use crate::state::MasterState;

use super::*;

#[derive(Debug, Deserialize)]
pub(super) struct ProxyLeaseRequest {
    host_id: String,
    source: String,
    /// Logical worker requesting the lease; required for per-worker exclusive sources.
    #[serde(default)]
    worker_id: String,
    /// Minimum remaining TTL the caller needs for its batch; short leases are rotated.
    #[serde(default)]
    min_ttl_secs: u64,
    /// Task that triggered this lease request (attribution only).
    #[serde(default)]
    task_id: Option<u64>,
    /// Task type (`list`, `detail_batch`, `check_active`, `warmup`).
    #[serde(default)]
    task_type: Option<String>,
    /// Scheduler lane derived from the task's dedupe key.
    #[serde(default)]
    lane: Option<String>,
    /// Internal game slug.
    #[serde(default)]
    game_id: Option<String>,
}

pub(super) fn parse_proxy_source(slug: &str) -> Option<Source> {
    Source::parse_str(slug).ok()
}

pub(super) async fn proxy_lease_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
    Json(request): Json<ProxyLeaseRequest>,
) -> Result<Json<glass_proto::ProxyLeaseGrant>, ApiError> {
    let principal = authorize_machine(&state, &headers, "host:self").await?;
    let source = parse_proxy_source(&request.source)
        .ok_or_else(|| ApiError::bad_request("unknown proxy source"))?;
    let host_id = request.host_id.trim();
    if host_id.is_empty() {
        return Err(ApiError::bad_request("host_id is required"));
    }
    if let Some(bound) = principal.bound_host_id()
        && bound != host_id
    {
        return Err(ApiError::forbidden(
            "machine token is bound to a different host",
        ));
    }
    let pools = state
        .proxy_pools
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    // Per-worker exclusive leases are a per-source operator setting; read it live so
    // toggling it applies without a restart.
    let exclusive = state
        .catalog
        .list_crawl_sources()
        .await
        .unwrap_or_default()
        .into_iter()
        .find(|row| row.source == request.source)
        .is_some_and(|row| row.lease_per_worker);
    let worker_id = request.worker_id.trim();
    if exclusive && worker_id.is_empty() {
        return Err(ApiError::bad_request(
            "worker_id is required for a per-worker lease source",
        ));
    }
    let now = crate::budget::now_from_clock(state.clock.as_ref());
    let reservation = state.daily_budget.try_reserve(now);
    let allow_extract = reservation != crate::budget::Reserve::Denied;
    let policy = state.adaptive.policy(source.as_str());
    let arm = if policy.mode == crate::adaptive::AdaptiveMode::Auto {
        policy.ceiling_interval_ms.and_then(|_| {
            request
                .task_id
                .map(|task_id| crate::adaptive::arm_for(source.as_str(), task_id))
        })
    } else {
        None
    };
    let ceiling_interval_ms = if arm == Some("fixed") {
        // The A/B control arm runs without adaptive pacing.
        None
    } else {
        policy.ceiling_interval_ms
    };
    let outcome = state
        .proxy_broker
        .acquire_with_policy(
            &pools,
            "",
            host_id,
            worker_id,
            source,
            exclusive,
            request.min_ttl_secs,
            allow_extract,
            arm,
            ceiling_interval_ms,
        )
        .await;
    // A provider IP consumed during a denied exclusive request still counts.
    if outcome.extracted {
        state.daily_budget.commit(reservation, now);
    } else {
        state.daily_budget.release(reservation, now);
    }
    // Record every extraction, including one the broker refused to hand out (duplicate
    // exclusive egress): the IP was consumed and must survive a restart in the events.
    if outcome.extracted || outcome.grant.is_some() {
        state
            .telemetry_batcher
            .push_proxy_event(glass_core::runtime_models::ProxyFetchEvent {
                kind: if outcome.extracted {
                    "extract"
                } else {
                    "reuse"
                },
                origin: "broker",
                count: 1,
                source: Some(source.as_str().to_owned()),
                lane: request.lane.clone(),
                task_type: request.task_type.clone(),
                game_id: request.game_id.clone(),
                worker_id: (!worker_id.is_empty()).then(|| worker_id.to_owned()),
                egress: outcome.grant.as_ref().map(|grant| grant.egress.clone()),
                lease_id: outcome.grant.as_ref().map(|grant| grant.lease_id.clone()),
                arm: outcome.grant.as_ref().and_then(|grant| grant.arm.clone()),
                task_id: request.task_id.and_then(|id| i64::try_from(id).ok()),
                ttl_secs: outcome
                    .grant
                    .as_ref()
                    .and_then(|grant| i64::try_from(grant.ttl_secs).ok()),
            });
    }
    if outcome.grant.is_none()
        && !outcome.extracted
        && matches!(
            &outcome.error,
            Some(crate::proxy_broker::BrokerError::Provider(_))
        )
    {
        state
            .telemetry_batcher
            .push_proxy_event(glass_core::runtime_models::ProxyFetchEvent {
                kind: "fail",
                origin: "broker",
                count: 1,
                source: Some(source.as_str().to_owned()),
                lane: request.lane.clone(),
                task_type: request.task_type.clone(),
                game_id: request.game_id.clone(),
                worker_id: (!worker_id.is_empty()).then(|| worker_id.to_owned()),
                arm: arm.map(str::to_owned),
                ..glass_core::runtime_models::ProxyFetchEvent::default()
            });
    }
    if let Some(grant) = outcome.grant {
        return Ok(Json(grant));
    }
    match outcome.error {
        Some(crate::proxy_broker::BrokerError::BudgetExhausted) => Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "budget_exhausted",
        )),
        Some(crate::proxy_broker::BrokerError::Provider(err)) => Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            format!("proxy lease failed: {err}"),
        )),
        None => Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "proxy lease unavailable",
        )),
    }
}

pub(super) async fn proxy_report_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
    Json(report): Json<glass_proto::ProxyLeaseReport>,
) -> Result<Json<Value>, ApiError> {
    authorize_machine(&state, &headers, "host:self").await?;
    state.proxy_broker.report(&report).await;
    Ok(Json(json!({ "ok": true })))
}

/// Builds the proxy-pool ops payload from host heartbeats and the invalidation log.
pub(super) async fn proxy_pool_json(state: &MasterState) -> Result<Value, ApiError> {
    let leases = state
        .runtime_db(async |runtime| runtime.list_proxy_leases().await)
        .await?;
    let pools = state
        .proxy_pools
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let pause_remaining = state.proxy_pause_remaining();
    let stats = {
        let per_host = state.proxy_stats.lock().unwrap_or_else(|e| e.into_inner());
        let mut merged = glass_proto::ProxyPoolStats::default();
        for item in per_host.values() {
            merged.fetches += item.fetches;
            merged.cache_hits += item.cache_hits;
            merged.failures += item.failures;
            merged.fetches_1h += item.fetches_1h;
            merged.fetches_24h += item.fetches_24h;
            for (key, value) in &item.fetches_by_source_1h {
                *merged.fetches_by_source_1h.entry(key.clone()).or_default() += value;
            }
            for (key, value) in &item.fetches_by_source_24h {
                *merged.fetches_by_source_24h.entry(key.clone()).or_default() += value;
            }
            for (key, value) in &item.fetches_by_task_type_1h {
                *merged
                    .fetches_by_task_type_1h
                    .entry(key.clone())
                    .or_default() += value;
            }
            for (key, value) in &item.fetches_by_task_type_24h {
                *merged
                    .fetches_by_task_type_24h
                    .entry(key.clone())
                    .or_default() += value;
            }
            if item.surplus.is_some() {
                merged.surplus = item.surplus;
            }
            if item.last_error.is_some() {
                merged.last_error = item.last_error.clone();
            }
        }
        merged.daily_rate = (merged.fetches_1h as f64 * 24.0).max(merged.fetches_24h as f64);
        merged.est_days = merged
            .surplus
            .filter(|_| merged.daily_rate > 0.0)
            .map(|surplus| surplus as f64 / merged.daily_rate);
        merged
    };
    let configured = pools
        .iter()
        .any(|pool| pool.enabled && !pool.url.trim().is_empty())
        || !state.config.proxy.url.trim().is_empty()
        || !leases.is_empty();
    let invalidations: Vec<Value> = state
        .proxy_invalidations
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .take(10)
        .map(|(egress, reason, at)| json!({ "egress": egress, "reason": reason, "at": at }))
        .collect();
    let lease_json: Vec<Value> = leases
        .iter()
        .map(|lease| {
            let egress = lease
                .proxy_key
                .split_once(':')
                .map_or(lease.proxy_key.as_str(), |(_, egress)| egress);
            json!({
                "worker_id": lease.worker_id,
                "source": lease.source,
                "egress": egress,
                "exclusive": lease.exclusive,
                "remaining": lease.remaining_secs.max(0),
                "ttl": lease.ttl_secs,
                "expires_at": lease.expires_at,
            })
        })
        .collect();
    let enabled_override = *state
        .proxy_pool_enabled
        .read()
        .unwrap_or_else(|e| e.into_inner());
    let fallback = state
        .proxy_pool_fallback
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let surplus = state
        .proxy_broker
        .surplus()
        .or(stats.surplus)
        .or_else(|| state.proxy_surplus());
    // Host `fetches` count lease grants, including broker cache hits. The broker's
    // in-memory counters are the real provider extraction count; prefer them when
    // the broker has served traffic, and fall back to durable host deltas for
    // local-pool hosts. (A lease grant is not an IP extraction: reusing a live
    // lease costs no provider quota.)
    let (extractions_1h, extractions_24h, failures) = state
        .runtime_db(async |runtime| {
            let (extract_24h, fail_24h) = runtime.proxy_burn_window(1_440).await?;
            let (extract_1h, _) = runtime.proxy_burn_window(60).await?;
            Ok::<_, glass_core::db_sea::SeaDbError>((extract_1h, extract_24h, fail_24h))
        })
        .await
        .unwrap_or((0, 0, 0));
    let (mem_extractions_1h, mem_extractions_24h) = state.proxy_broker.extractions();
    let (extractions_1h, extractions_24h, failures) = if mem_extractions_24h > 0 {
        (mem_extractions_1h, mem_extractions_24h, stats.failures)
    } else {
        (extractions_1h, extractions_24h, failures)
    };
    let burn_rate = (extractions_1h as f64 * 24.0).max(extractions_24h as f64);
    let daily_rate = if burn_rate > 0.0 {
        burn_rate
    } else {
        stats.daily_rate
    };
    let est_days = if daily_rate > 0.0 {
        surplus.map(|value| f64::from(i32::try_from(value).unwrap_or(i32::MAX)) / daily_rate)
    } else {
        stats.est_days
    };
    Ok(json!({
        "enabled": enabled_override.unwrap_or(configured),
        "configured": configured,
        "mode": "leader-broker",
        "broker_leases": state.proxy_broker.snapshot(),
        "fallback": fallback,
        "pools": pools,
        "pool_count": pools.len(),
        "paused": pause_remaining.is_some(),
        "pause_seconds_remaining": pause_remaining.map_or(0, |remaining| remaining.as_secs()),
        "surplus": surplus,
        "surplus_updated_at": state.proxy_surplus_updated_at(),
        "fetches": stats.fetches,
        "cache_hits": stats.cache_hits,
        "hit_rate": if stats.fetches + stats.cache_hits > 0 {
            stats.cache_hits as f64 / (stats.fetches + stats.cache_hits) as f64
        } else {
            0.0
        },
        "fetches_1h": stats.fetches_1h,
        "fetches_24h": stats.fetches_24h,
        "fetches_by_source_1h": stats.fetches_by_source_1h,
        "fetches_by_source_24h": stats.fetches_by_source_24h,
        "fetches_by_task_type_1h": stats.fetches_by_task_type_1h,
        "fetches_by_task_type_24h": stats.fetches_by_task_type_24h,
        "daily_rate": daily_rate,
        "extractions_1h": extractions_1h,
        "extractions_24h": extractions_24h,
        "budget": state
            .daily_budget
            .status(crate::budget::now_from_clock(state.clock.as_ref())),
        "est_days": est_days,
        "failures": failures,
        "last_error": stats.last_error,
        "workers": leases
            .iter()
            .map(|lease| lease.worker_id.as_str())
            .collect::<HashSet<_>>()
            .len(),
        "leases": lease_json,
        "active_leases": leases.len(),
        "recent_invalidations": invalidations,
    }))
}

pub(super) async fn proxy_pool_status_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_cluster_or_admin(&state, &headers).await?;
    Ok(Json(proxy_pool_json(&state).await?))
}

#[derive(Debug, Deserialize)]
pub(super) struct ProxyPoolsBody {
    #[serde(default)]
    pools: Option<Vec<glass_proto::ProxyPoolEndpoint>>,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    fallback: Option<String>,
}

pub(super) async fn proxy_pool_update_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
    Json(body): Json<ProxyPoolsBody>,
) -> Result<Json<Value>, ApiError> {
    require_cluster_or_admin(&state, &headers).await?;
    if body.pools.is_none() && body.enabled.is_none() && body.fallback.is_none() {
        return Err(ApiError::bad_request(
            "至少需要提供 pools、enabled 或 fallback 之一",
        ));
    }

    if let Some(ref fb) = body.fallback
        && !matches!(fb.as_str(), "direct" | "static" | "raise")
    {
        return Err(ApiError::bad_request(
            "fallback 仅支持 direct、static 或 raise",
        ));
    }

    if let Some(ref pools) = body.pools {
        if pools.len() > 20 {
            return Err(ApiError::bad_request("最多配置 20 个代理池 API"));
        }
        let mut seen = HashSet::new();
        for pool in pools {
            if pool.id.trim().is_empty() || pool.name.trim().is_empty() {
                return Err(ApiError::bad_request("代理池的 id 与 name 不能为空"));
            }
            if !seen.insert(pool.id.clone()) {
                return Err(ApiError::bad_request("代理池 id 重复"));
            }
            let url = pool.url.trim();
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                return Err(ApiError::bad_request(format!(
                    "代理池 {} 的 URL 必须是 http(s)",
                    pool.name
                )));
            }
        }
    }

    let pools_raw = body
        .pools
        .as_ref()
        .map(|pools| serde_json::to_string(pools).map_err(ApiError::internal_err))
        .transpose()?;
    let enabled_opt = body.enabled;
    let fallback_opt = body.fallback.clone();
    state
        .catalog_db(
            async move |catalog| -> Result<(), glass_core::db_sea::SeaDbError> {
                if let Some(raw) = pools_raw {
                    catalog.set_setting("proxy_pools_json", &raw).await?;
                }
                if let Some(enabled) = enabled_opt {
                    catalog
                        .set_setting("proxy_pool_enabled", if enabled { "true" } else { "false" })
                        .await?;
                }
                if let Some(fb) = fallback_opt {
                    catalog.set_setting("proxy_pool_fallback", &fb).await?;
                }
                Ok(())
            },
        )
        .await?;

    let mut broadcast_pools: Option<Vec<glass_proto::ProxyPoolEndpoint>> = None;
    if let Some(pools) = body.pools {
        *state.proxy_pools.write().unwrap_or_else(|e| e.into_inner()) = pools.clone();
        state.resume_proxy_pool();
        broadcast_pools = Some(pools);
    }
    if let Some(enabled) = body.enabled {
        *state
            .proxy_pool_enabled
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(enabled);
        if enabled {
            state.resume_proxy_pool();
        }
        if broadcast_pools.is_none() {
            let current = state
                .proxy_pools
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if !current.is_empty() {
                let effective: Vec<glass_proto::ProxyPoolEndpoint> = current
                    .into_iter()
                    .map(|mut p| {
                        p.enabled = enabled && p.enabled;
                        p
                    })
                    .collect();
                broadcast_pools = Some(effective);
            }
        }
    }
    if let Some(fb) = body.fallback {
        *state
            .proxy_pool_fallback
            .write()
            .unwrap_or_else(|e| e.into_inner()) = fb;
    }

    let mut sent = 0_usize;
    if let Some(pools) = broadcast_pools {
        let hosts: Vec<HostId> = state.hosts.read().await.keys().cloned().collect();
        for host in hosts {
            if send_host_command(
                &state,
                &host,
                MasterMessage::ProxyPools {
                    pools: pools.clone(),
                },
            )
            .await
            .is_ok()
            {
                sent += 1;
            }
        }
    }
    state.response_cache.invalidate_prefix("overview");
    Ok(Json(json!({
        "ok": true,
        "sent": sent,
        "persisted": true,
        "proxy": proxy_pool_json(&state).await?,
    })))
}

#[derive(Debug, Deserialize)]
pub(super) struct ProxyInvalidateBody {
    egress: String,
    reason: Option<String>,
}

pub(super) async fn proxy_pool_invalidate_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
    Json(body): Json<ProxyInvalidateBody>,
) -> Result<Json<Value>, ApiError> {
    require_cluster_or_admin(&state, &headers).await?;
    let egress = body.egress.trim().to_owned();
    if egress.is_empty() {
        return Err(ApiError::bad_request("egress is required"));
    }
    let egress_db = egress.clone();
    let removed = state
        .runtime_db(async move |runtime| runtime.delete_proxy_leases_by_egress(&egress_db).await)
        .await?;
    let hosts: Vec<HostId> = state.hosts.read().await.keys().cloned().collect();
    for host in hosts {
        let _ = send_host_command(
            &state,
            &host,
            MasterMessage::InvalidateProxy {
                egress: egress.clone(),
            },
        )
        .await;
    }
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    {
        let mut log = state
            .proxy_invalidations
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        log.push_front((
            egress.clone(),
            body.reason.unwrap_or_else(|| "manual".to_owned()),
            at,
        ));
        log.truncate(32);
    }
    state.response_cache.invalidate_prefix("overview");
    Ok(Json(json!({
        "ok": true,
        "removed": removed > 0,
        "proxy": proxy_pool_json(&state).await?,
    })))
}

/// Builds the marketplace source list, overlaying admin overrides from `crawl_sources`.
pub(super) async fn build_crawl_sources_from_catalog(
    catalog: &glass_core::db_sea::SeaCatalog,
) -> Vec<Value> {
    let creds = catalog.list_credentials().await.unwrap_or_default();
    let targets = catalog.list_crawl_targets().await.unwrap_or_default();
    let overrides = catalog.list_crawl_sources().await.unwrap_or_default();
    Source::ALL
        .iter()
        .map(|source| {
            let slug = source.as_str();
            let cred = creds.iter().find(|c| c.source == slug);
            let over = overrides.iter().find(|row| row.source == slug);
            let game_count = targets
                .iter()
                .filter(|t| t.source == slug && t.enabled)
                .count();
            json!({
                "source": slug,
                "name": over
                    .map(|row| row.name.clone())
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| source.display_name().to_owned()),
                "enabled": over.is_none_or(|row| row.enabled),
                "platform": over.map_or("", |row| row.platform.as_str()),
                "credential_id": cred
                    .map(|c| c.credential_id.clone())
                    .or_else(|| over.map(|row| row.credential_id.clone())),
                "credential_configured": cred.is_some(),
                "require_proxy": over.is_some_and(|row| row.require_proxy),
                "rate_ms": over.map_or(0, |row| row.rate_ms),
                "rate_ms_default": source.default_rate_ms(),
                "lease_per_worker": over.is_some_and(|row| row.lease_per_worker),
                "requires_browser": source.requires_browser(),
                "games": game_count,
                "updated_at": over
                    .and_then(|row| row.updated_at.clone())
                    .or_else(|| cred.map(|c| c.updated_at.clone())),
            })
        })
        .collect()
}

pub(super) async fn source_enabled(catalog: &glass_core::db_sea::SeaCatalog, source: &str) -> bool {
    catalog
        .list_crawl_sources()
        .await
        .unwrap_or_default()
        .iter()
        .find(|row| row.source == source)
        .is_none_or(|row| row.enabled)
}

/// Adds the observed crawlability fields to each `crawl_sources` item.
pub(super) fn overlay_source_health(items: &mut [Value], health: &[SourceHealthRow]) {
    for item in items {
        let Some(object) = item.as_object_mut() else {
            continue;
        };
        let source = object.get("source").and_then(Value::as_str).unwrap_or("");
        let row = health.iter().find(|row| row.source == source);
        object.insert(
            "health".to_owned(),
            json!(row.map_or("unknown", |row| row.state.as_str())),
        );
        object.insert(
            "health_reason".to_owned(),
            json!(
                row.map(|row| row.reason.as_str())
                    .filter(|reason| !reason.is_empty())
            ),
        );
        object.insert(
            "health_since".to_owned(),
            json!(row.map(|row| row.state_since.as_str())),
        );
        object.insert(
            "health_failures".to_owned(),
            json!(row.map_or(0, |row| row.consecutive_failures)),
        );
    }
}

pub(super) async fn crawl_sources_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_cluster_or_admin(&state, &headers).await?;
    let catalog = Arc::clone(&state.catalog);
    let runtime = Arc::clone(&state.runtime);
    let items = {
        let mut items = build_crawl_sources_from_catalog(&catalog).await;
        let health = runtime.list_source_health().await.unwrap_or_default();
        overlay_source_health(&mut items, &health);
        let cooldowns = runtime.list_block_cooldowns().await.unwrap_or_default();
        let now = utc_now_str();
        for item in &mut items {
            let Some(object) = item.as_object_mut() else {
                continue;
            };
            let slug = object.get("source").and_then(Value::as_str).unwrap_or("");
            let cooldown = cooldowns.iter().find(|row| row.source == slug);
            object.insert(
                "cooldown_until".to_owned(),
                cooldown.map_or(Value::Null, |row| json!(row.cooldown_until)),
            );
            object.insert(
                "cooldown_active".to_owned(),
                json!(cooldown.is_some_and(|row| row.cooldown_until.as_str() > now.as_str())),
            );
            object.insert(
                "consecutive_blocks".to_owned(),
                json!(cooldown.map_or(0, |row| row.consecutive_blocks)),
            );
        }
        items
    };
    Ok(Json(json!({ "items": items })))
}

pub(super) async fn clear_source_cooldown_handler(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
    AxumPath(source): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    require_cluster_or_admin(&state, &headers).await?;
    let known = source_from_path(&source)?;
    let slug = known.as_str().to_owned();
    state
        .runtime_db(async move |runtime| runtime.clear_block_cooldown(&slug).await)
        .await?;
    Ok(Json(json!({ "ok": true, "source": known.as_str() })))
}

/// Clears a sticky auto-pause so real tasks can probe the source again.
pub(super) async fn resume_source_handler(
    admin: AdminUser,
    State(state): State<Arc<MasterState>>,
    AxumPath(source): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let known = source_from_path(&source)?;
    let slug = known.as_str().to_owned();
    let now = utc_now_str();
    let health = state
        .runtime_db(async move |runtime| runtime.resume_source_health(&slug, &now).await)
        .await?;
    let cooldown_slug = known.as_str().to_owned();
    state
        .runtime_db(async move |runtime| runtime.clear_block_cooldown(&cooldown_slug).await)
        .await?;
    state.response_cache.invalidate_prefix("overview");
    crate::audit::record(
        &state,
        crate::audit::AuditEntry::for_user(&admin.0, "crawl-source-resume", "ok")
            .target(known.as_str())
            .meta(json!({
                "health": health.state.as_str(),
                "reason": health.reason,
            })),
    );
    Ok(Json(json!({
        "ok": true,
        "source": known.as_str(),
        "health": health,
    })))
}

/// Resolves an exact source slug from a request path (`404` for unsupported sources).
pub(super) fn source_from_path(source: &str) -> Result<Source, ApiError> {
    Source::ALL
        .into_iter()
        .find(|known| known.as_str() == source)
        .ok_or_else(|| ApiError::not_found("unknown source"))
}

#[derive(Debug, Deserialize)]
pub(super) struct UpdateCrawlSourceBody {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    require_proxy: Option<bool>,
    /// Per-request interval in ms; `0` restores the host default.
    #[serde(default)]
    rate_ms: Option<u64>,
    /// Whether this source's proxy lease is held by one logical worker.
    #[serde(default)]
    lease_per_worker: Option<bool>,
}

pub(super) async fn update_crawl_source_handler(
    admin: AdminUser,
    State(state): State<Arc<MasterState>>,
    AxumPath(source): AxumPath<String>,
    Json(body): Json<UpdateCrawlSourceBody>,
) -> Result<Json<Value>, ApiError> {
    let known = source_from_path(&source)?;
    if body.enabled.is_none()
        && body.name.is_none()
        && body.require_proxy.is_none()
        && body.rate_ms.is_none()
        && body.lease_per_worker.is_none()
    {
        return Err(ApiError::bad_request(
            "enabled, name, require_proxy, rate_ms, or lease_per_worker is required",
        ));
    }
    if let Some(rate_ms) = body.rate_ms
        && rate_ms != 0
        && !(100..=60_000).contains(&rate_ms)
    {
        return Err(ApiError::bad_request(
            "rate_ms must be 0 or between 100 and 60000",
        ));
    }
    let catalog = &state.catalog;
    let existing = catalog
        .list_crawl_sources()
        .await
        .map_err(ApiError::internal_err)?
        .into_iter()
        .find(|row| row.source == source);
    let mut credential_id = existing
        .as_ref()
        .map(|row| row.credential_id.clone())
        .filter(|id| !id.is_empty())
        .unwrap_or_default();
    if credential_id.is_empty() {
        credential_id = catalog
            .list_credentials()
            .await
            .unwrap_or_default()
            .into_iter()
            .find(|cred| cred.source == source)
            .map(|cred| cred.credential_id)
            .unwrap_or_default();
    }
    let row = CrawlSourceRow {
        source: source.clone(),
        name: body
            .name
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty())
            .or_else(|| existing.as_ref().map(|row| row.name.clone()))
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| known.display_name().to_owned()),
        enabled: body
            .enabled
            .or_else(|| existing.as_ref().map(|row| row.enabled))
            .unwrap_or(true),
        platform: existing
            .as_ref()
            .map_or_else(String::new, |row| row.platform.clone()),
        credential_id,
        require_proxy: body
            .require_proxy
            .or_else(|| existing.as_ref().map(|row| row.require_proxy))
            .unwrap_or(false),
        rate_ms: body
            .rate_ms
            .or_else(|| existing.as_ref().map(|row| row.rate_ms))
            .unwrap_or(0),
        lease_per_worker: body
            .lease_per_worker
            .or_else(|| existing.as_ref().map(|row| row.lease_per_worker))
            .unwrap_or(false),
        updated_at: None,
    };
    catalog
        .upsert_crawl_source(&row)
        .await
        .map_err(ApiError::internal_err)?;
    state.response_cache.invalidate_prefix("overview");
    let saved = catalog
        .list_crawl_sources()
        .await
        .unwrap_or_default()
        .into_iter()
        .find(|saved| saved.source == row.source)
        .unwrap_or(row);
    crate::audit::record(
        &state,
        crate::audit::AuditEntry::for_user(&admin.0, "crawl-source-update", "ok")
            .target(&source)
            .meta(json!({
                "enabled": saved.enabled,
                "previous_enabled": existing.as_ref().map(|row| row.enabled),
                "name": saved.name.clone(),
                "require_proxy": saved.require_proxy,
                "rate_ms": saved.rate_ms,
                "lease_per_worker": saved.lease_per_worker,
            })),
    );
    Ok(Json(json!({
        "ok": true,
        "source": {
            "source": saved.source,
            "name": saved.name,
            "enabled": saved.enabled,
            "platform": saved.platform,
            "credential_id": saved.credential_id,
            "rate_ms": saved.rate_ms,
            "lease_per_worker": saved.lease_per_worker,
            "updated_at": saved.updated_at,
        },
    })))
}

#[derive(Debug, Deserialize)]
pub(super) struct AddCrawlGameBody {
    game_id: String,
}

pub(super) async fn add_crawl_game_handler(
    _admin: AdminUser,
    State(state): State<Arc<MasterState>>,
    AxumPath(source): AxumPath<String>,
    Json(body): Json<AddCrawlGameBody>,
) -> Result<Json<Value>, ApiError> {
    source_from_path(&source)?;
    let game_id = body.game_id.trim().to_owned();
    if game_id.is_empty() {
        return Err(ApiError::bad_request("game_id is required"));
    }
    let platform = state
        .catalog
        .list_crawl_sources()
        .await
        .map_err(ApiError::internal_err)?
        .into_iter()
        .find(|row| row.source == source)
        .map_or_else(String::new, |row| row.platform);
    let existing = state
        .catalog
        .get_crawl_target(&source, &game_id, &platform)
        .await
        .map_err(ApiError::internal_err)?;
    let target = CrawlTargetRow {
        source: source.clone(),
        game_id: game_id.clone(),
        platform: platform.clone(),
        enabled: existing.as_ref().is_none_or(|target| target.enabled),
        mode: existing
            .as_ref()
            .map_or_else(|| "forward".to_owned(), |target| target.mode.clone()),
        backfill_generation: existing
            .as_ref()
            .map_or(0, |target| target.backfill_generation),
    };
    state
        .catalog
        .upsert_crawl_target(&target)
        .await
        .map_err(ApiError::internal_err)?;
    state.response_cache.invalidate_prefix("overview");
    Ok(Json(json!({
        "ok": true,
        "game_id": game_id,
        "platform": platform,
    })))
}

pub(super) async fn delete_crawl_game_handler(
    _admin: AdminUser,
    State(state): State<Arc<MasterState>>,
    AxumPath((source, game_id)): AxumPath<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let removed = state
        .catalog
        .delete_crawl_target(&source, &game_id)
        .await
        .map_err(ApiError::internal_err)?;
    state.response_cache.invalidate_prefix("overview");
    Ok(Json(json!({ "ok": true, "removed": removed > 0 })))
}

pub(super) async fn store_encrypted_credential(
    state: &MasterState,
    cred_id: &str,
    source: &str,
    cookie: String,
    refresh_token: String,
    expected_version: Option<u64>,
) -> Result<u64, ApiError> {
    let secret = CredentialSecret {
        cookie,
        refresh_token,
    };
    let json_bytes = serde_json::to_vec(&secret).map_err(ApiError::internal_err)?;
    let ciphertext = state
        .cipher
        .encrypt(&json_bytes)
        .map_err(ApiError::internal_err)?;
    let version = state
        .catalog
        .put_credential_cas(cred_id, source, &ciphertext, expected_version)
        .await
        .map_err(ApiError::conflict)?;
    state.response_cache.invalidate_prefix("overview");
    Ok(version)
}

pub(super) async fn get_source_credential_handler(
    AdminUser(_admin): AdminUser,
    State(state): State<Arc<MasterState>>,
    AxumPath(source): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let creds = state
        .catalog
        .list_credentials()
        .await
        .map_err(ApiError::internal_err)?;
    let found = creds.into_iter().find(|c| c.source == source);
    Ok(Json(json!({
        "credential_configured": found.is_some(),
        "cookie_configured": found.is_some(),
        "refresh_token_configured": false,
        "version": found.as_ref().map_or(0, |c| c.version),
        "updated_at": found.map(|c| c.updated_at),
    })))
}

#[derive(Debug, Deserialize)]
pub(super) struct SourceCredPutBody {
    #[serde(default)]
    cookie: String,
    #[serde(default)]
    refresh_token: String,
    base_version: Option<u64>,
}

pub(super) async fn put_source_credential_handler(
    AdminUser(_admin): AdminUser,
    State(state): State<Arc<MasterState>>,
    AxumPath(source): AxumPath<String>,
    Json(body): Json<SourceCredPutBody>,
) -> Result<Json<Value>, ApiError> {
    let cred_id = format!("{source}-main");
    let version = store_encrypted_credential(
        &state,
        &cred_id,
        &source,
        body.cookie,
        body.refresh_token,
        body.base_version,
    )
    .await?;
    Ok(Json(json!({
        "ok": true,
        "credential_configured": true,
        "version": version,
    })))
}

pub(super) async fn list_targets_handler(
    _admin: AdminUser,
    State(state): State<Arc<MasterState>>,
) -> Result<Json<Items<Vec<Value>>>, ApiError> {
    let items = state
        .catalog_db(async |catalog| {
            let targets = catalog
                .list_crawl_targets()
                .await
                .map_err(|e| e.to_string())?;
            let jobs = catalog
                .list_backfill_jobs()
                .await
                .map_err(|e| e.to_string())?;
            let overrides = catalog.list_crawl_sources().await.unwrap_or_default();
            Ok::<_, String>(
                targets
                    .iter()
                    .map(|target| {
                        let job = jobs.iter().find(|job| {
                            job.source == target.source
                                && job.game_id == target.game_id
                                && job.platform == target.platform
                        });
                        let enabled = overrides
                            .iter()
                            .find(|row| row.source == target.source)
                            .is_none_or(|row| row.enabled);
                        backfill::target_json(target, job, enabled)
                    })
                    .collect::<Vec<_>>(),
            )
        })
        .await?;
    Ok(Json(Items { items }))
}

#[derive(Debug, Deserialize)]
pub(super) struct UpsertTargetBody {
    source: String,
    game_id: String,
    #[serde(default)]
    platform: String,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    backfill_generation: Option<i64>,
    #[serde(default)]
    action: Option<String>,
}

pub(super) async fn upsert_target_handler(
    AdminUser(_admin): AdminUser,
    State(state): State<Arc<MasterState>>,
    Json(body): Json<UpsertTargetBody>,
) -> Result<Json<Value>, ApiError> {
    if body.enabled.is_none() && body.mode.is_none() && body.action.is_none() {
        return Err(ApiError::bad_request(
            "enabled, mode, or action is required",
        ));
    }
    let action = body.action.clone();
    if let Some(action) = action.as_deref()
        && !matches!(action, "pause" | "resume" | "stop" | "restart" | "skip")
    {
        return Err(ApiError::bad_request(format!("unknown action: {action}")));
    }
    let catalog = Arc::clone(&state.catalog);
    let existing = catalog
        .get_crawl_target(&body.source, &body.game_id, &body.platform)
        .await
        .map_err(ApiError::internal_err)?;
    if action.is_some() && existing.is_none() {
        return Err(ApiError::not_found("crawl target not found"));
    }
    let target = CrawlTargetRow {
        source: body.source.clone(),
        game_id: body.game_id.clone(),
        platform: body.platform.clone(),
        enabled: body
            .enabled
            .unwrap_or_else(|| existing.as_ref().is_none_or(|target| target.enabled)),
        mode: body.mode.clone().unwrap_or_else(|| {
            existing
                .as_ref()
                .map_or_else(|| "forward".to_owned(), |target| target.mode.clone())
        }),
        backfill_generation: body.backfill_generation.unwrap_or_else(|| {
            existing
                .as_ref()
                .map_or(0, |target| target.backfill_generation)
        }),
    };
    if let Some(action) = action {
        let target_for_action = existing.unwrap_or_else(|| target.clone());
        let action_state = Arc::clone(&state);
        let job = backfill::apply_action(&action_state, &target_for_action, &action)
            .await
            .map_err(ApiError::conflict)?;
        let refreshed = state
            .catalog
            .get_crawl_target(&target.source, &target.game_id, &target.platform)
            .await
            .map_err(ApiError::internal_err)?
            .unwrap_or(target);
        state.response_cache.invalidate_prefix("overview");
        return Ok(Json(json!({
            "ok": true,
            "target": backfill::target_json(
                &refreshed,
                job.as_ref(),
                source_enabled(&state.catalog, &refreshed.source).await,
            ),
        })));
    }
    state
        .catalog
        .upsert_crawl_target(&target)
        .await
        .map_err(ApiError::internal_err)?;
    state.response_cache.invalidate_prefix("overview");
    let job = state
        .catalog
        .get_backfill_job(&target.source, &target.game_id, &target.platform)
        .await
        .map_err(ApiError::internal_err)?;
    Ok(Json(json!({
        "ok": true,
        "target": backfill::target_json(
            &target,
            job.as_ref(),
            source_enabled(&state.catalog, &target.source).await,
        ),
    })))
}

pub(super) async fn list_credentials_handler(
    AdminUser(_admin): AdminUser,
    State(state): State<Arc<MasterState>>,
) -> Result<Json<Value>, ApiError> {
    let creds = state
        .catalog_db(async |catalog| catalog.list_credentials().await)
        .await?;
    let redacted: Vec<Value> = creds
        .into_iter()
        .map(|c| {
            json!({
                "credential_id": c.credential_id,
                "source": c.source,
                "version": c.version,
                "created_at": c.created_at,
                "updated_at": c.updated_at,
            })
        })
        .collect();
    Ok(Json(json!({ "items": redacted })))
}

#[derive(Debug, Deserialize)]
pub(super) struct PutCredentialBody {
    source: String,
    cookie: String,
    #[serde(default)]
    refresh_token: String,
    expected_version: Option<u64>,
}

pub(super) async fn put_credential_handler(
    admin: AdminUser,
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<PutCredentialBody>,
) -> Result<Json<Value>, ApiError> {
    consume_reauth(&state, &admin.0, &headers, "credential-write")?;
    let new_ver = store_encrypted_credential(
        &state,
        &id,
        &body.source,
        body.cookie,
        body.refresh_token,
        body.expected_version,
    )
    .await?;
    Ok(Json(
        json!({ "ok": true, "credential_id": id, "version": new_ver }),
    ))
}
