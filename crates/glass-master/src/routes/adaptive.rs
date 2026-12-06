//! Adaptive pacing status and per-source policy overrides.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::adaptive::AdaptiveMode;
use crate::auth::{AdminUser, ApiError};
use crate::state::MasterState;

/// Returns the controller switch and the latest per-source snapshots.
pub(super) async fn adaptive_status_handler(
    _admin: AdminUser,
    State(state): State<Arc<MasterState>>,
) -> Json<Value> {
    Json(json!({
        "enabled": state.adaptive.enabled(),
        "sources": state.adaptive.snapshots(),
    }))
}

#[derive(Debug, Deserialize)]
pub(super) struct AdaptiveSwitchBody {
    enabled: bool,
}

/// Toggles the process-wide adaptive kill switch.
pub(super) async fn adaptive_switch_handler(
    _admin: AdminUser,
    State(state): State<Arc<MasterState>>,
    Json(body): Json<AdaptiveSwitchBody>,
) -> Json<Value> {
    state.adaptive.set_enabled(body.enabled);
    Json(json!({ "enabled": state.adaptive.enabled() }))
}

#[derive(Debug, Deserialize)]
pub(super) struct AdaptiveSourceBody {
    mode: Option<String>,
    target_block_rate: Option<f64>,
    ceiling_interval_ms: Option<u64>,
}

/// Updates one source's adaptive mode, target, or ceiling.
pub(super) async fn adaptive_source_handler(
    _admin: AdminUser,
    State(state): State<Arc<MasterState>>,
    Path(source): Path<String>,
    Json(body): Json<AdaptiveSourceBody>,
) -> Result<Json<Value>, ApiError> {
    let existing = state
        .catalog
        .adaptive_source(&source)
        .await
        .map_err(ApiError::internal_err)?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "unknown source"))?;
    let mode = match body.mode.as_deref() {
        Some(raw) => AdaptiveMode::parse(raw)
            .ok_or_else(|| ApiError::bad_request("mode must be off, observe, or auto"))?,
        None => AdaptiveMode::parse(&existing.mode).unwrap_or(AdaptiveMode::Observe),
    };
    let target = body.target_block_rate.unwrap_or(existing.target_block_rate);
    if !(0.0..=0.5).contains(&target) {
        return Err(ApiError::bad_request(
            "target_block_rate must be within 0..=0.5",
        ));
    }
    let ceiling = match body.ceiling_interval_ms {
        // `0` clears the learned ceiling and returns the source to its base rate.
        Some(0) => None,
        Some(ms) => Some(ms),
        None => existing.ceiling_interval_ms,
    };
    if let Some(ms) = ceiling
        && !(100..=60_000).contains(&ms)
    {
        return Err(ApiError::bad_request(
            "ceiling_interval_ms must be within 100..=60000",
        ));
    }
    let updated = state
        .catalog
        .set_adaptive_policy(&source, mode.as_str(), target, ceiling)
        .await
        .map_err(ApiError::internal_err)?;
    if !updated {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "unknown source"));
    }
    state.adaptive.set_policy(&source, mode, target, ceiling);
    state.response_cache.invalidate_prefix("overview");
    Ok(Json(json!({
        "source": source,
        "mode": mode,
        "target_block_rate": target,
        "ceiling_interval_ms": ceiling,
    })))
}
