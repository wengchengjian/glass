//! Read-only demo marketplace APIs for the bundled dashboard.
//!
//! Every response is derived from the catalog rows that the demo host ingests
//! from its fixture files. No endpoint performs network access or delegates to
//! a site-specific implementation. A real deployment replaces these handlers
//! (or serves the same shapes from its own service) when it plugs in a
//! [`glass_valuer::GameValuer`] and a real marketplace adapter.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use chrono::{Duration, Utc};
use glass_core::db_sea::{SeaAccountListRow, SeaListAccountsParams};
use glass_core::games::{game_display_name, resolve_game_key};
use glass_db_migration::entity::catalog::{listing_details, listings, user_favorites};
use glass_proto::Source;
use glass_valuer::{Valuation, ValuationInput, valuator};
use sea_orm::sea_query::OnConflict;
use sea_orm::{ColumnTrait, DbErr, EntityTrait, QueryFilter, QueryOrder, Set};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::auth::{ApiError, AuthUser};
use crate::state::MasterState;

/// One catalog row joined with its parsed detail.
struct ListingView {
    row: listings::Model,
    attrs: Map<String, Value>,
    tags: Vec<String>,
}

#[derive(Debug, Deserialize, Default)]
pub(super) struct AccountsQuery {
    page: Option<u32>,
    size: Option<u32>,
    source: Option<String>,
    game_name: Option<String>,
    keyword: Option<String>,
    min_price: Option<f64>,
    max_price: Option<f64>,
    sort: Option<String>,
    filters: Option<String>,
    favorite: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub(super) struct DaysQuery {
    days: Option<u32>,
}

#[derive(Debug, Deserialize, Default)]
pub(super) struct BargainsQuery {
    limit: Option<u32>,
    min_price: Option<f64>,
    max_price: Option<f64>,
    source: Option<String>,
    keyword: Option<String>,
    favorite: Option<String>,
    filters: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub(super) struct PriceTrendQuery {
    days: Option<u32>,
    source: Option<String>,
    keyword: Option<String>,
    min_price: Option<f64>,
    max_price: Option<f64>,
    filters: Option<String>,
}

/// `GET /api/accounts` — paginated catalog listings.
pub(super) async fn accounts_handler(
    user: AuthUser,
    State(state): State<Arc<MasterState>>,
    Query(q): Query<AccountsQuery>,
) -> Result<Json<Value>, ApiError> {
    let page = q.page.unwrap_or(1).max(1);
    let size = q.size.unwrap_or(20).clamp(1, 100);
    let filters = q
        .filters
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok());
    let game_id = q
        .game_name
        .as_deref()
        .map(str::trim)
        .filter(|game| !game.is_empty())
        .map(|game| resolve_game_key(game).unwrap_or(game));
    let favorite_only = matches!(q.favorite.as_deref(), Some("1" | "true"));
    let params = SeaListAccountsParams {
        game_id,
        source: q.source.as_deref().map(str::trim).filter(|s| !s.is_empty()),
        active_only: false,
        window_days: None,
        query: q
            .keyword
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        filters: filters.as_ref(),
        computed: None,
        min_price: q.min_price,
        max_price: q.max_price,
        favorite_user_id: favorite_only.then_some(user.id),
        sort: q.sort.as_deref(),
        limit: size as usize,
        offset: (page.saturating_sub(1) * size) as usize,
    };
    let (rows, total) = state
        .catalog
        .list_accounts(&params)
        .await
        .map_err(ApiError::internal_err)?;
    let ids: Vec<i64> = rows.iter().map(|row| row.account.id).collect();
    let favorites = favorite_ids(&state, user.id, &ids).await?;
    let items: Vec<Value> = rows
        .iter()
        .map(|row| account_json(row, favorites.contains(&row.account.id)))
        .collect();
    Ok(Json(json!({
        "items": items,
        "total": total,
        "page": page,
        "size": size,
    })))
}

/// `POST|DELETE /api/favorites/{id}` — toggles one catalog favorite.
pub(super) async fn add_favorite_handler(
    user: AuthUser,
    State(state): State<Arc<MasterState>>,
    AxumPath(account_id): AxumPath<i64>,
) -> Result<Json<Value>, ApiError> {
    set_favorite(&state, user.id, account_id, true).await?;
    Ok(Json(json!({ "ok": true, "favorite": true })))
}

pub(super) async fn remove_favorite_handler(
    user: AuthUser,
    State(state): State<Arc<MasterState>>,
    AxumPath(account_id): AxumPath<i64>,
) -> Result<Json<Value>, ApiError> {
    set_favorite(&state, user.id, account_id, false).await?;
    Ok(Json(json!({ "ok": true, "favorite": false })))
}

/// `GET /api/accounts/{id}/valuation` — explainable demo valuation.
pub(super) async fn valuation_handler(
    _user: AuthUser,
    State(state): State<Arc<MasterState>>,
    AxumPath(account_id): AxumPath<i64>,
) -> Result<Json<Value>, ApiError> {
    let Some(view) = load_view(&state, account_id).await? else {
        return Err(ApiError::not_found("account not found"));
    };
    let value =
        estimate(&view).ok_or_else(|| ApiError::not_found("no demo valuer for this game"))?;
    Ok(Json(valuation_json(&view, &value)))
}

/// `GET /api/accounts/{id}/comparables` — nearest listings by attributes.
pub(super) async fn comparables_handler(
    _user: AuthUser,
    State(state): State<Arc<MasterState>>,
    AxumPath(account_id): AxumPath<i64>,
) -> Result<Json<Value>, ApiError> {
    let Some(target) = load_view(&state, account_id).await? else {
        return Err(ApiError::not_found("account not found"));
    };
    let target_level = attr_number(&target.attrs, "level");
    let target_rarity = attr_number(&target.attrs, "rarity");
    let mut peers: Vec<ListingView> = load_game_views(&state, &target.row.game_slug)
        .await?
        .into_iter()
        .filter(|view| view.row.id != target.row.id && view.row.price.unwrap_or(0.0) > 0.0)
        .collect();

    peers.sort_by(|a, b| {
        similarity(b, target_level, target_rarity)
            .partial_cmp(&similarity(a, target_level, target_rarity))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    peers.truncate(8);

    let mut prices: Vec<f64> = vec![];
    let mut sold_prices: Vec<f64> = vec![];
    for view in &peers {
        let Some(price) = view.row.price.filter(|price| *price > 0.0) else {
            continue;
        };
        if view.row.is_active.unwrap_or(1) != 0 {
            prices.push(price);
        } else {
            sold_prices.push(price);
        }
    }
    prices.sort_by(f64::total_cmp);
    sold_prices.sort_by(f64::total_cmp);
    let median = (!prices.is_empty()).then(|| round2(percentile(&prices, 0.5)));
    let sold_median = (!sold_prices.is_empty()).then(|| round2(percentile(&sold_prices, 0.5)));
    let target_price = target.row.price.unwrap_or(0.0);
    let vs_median_pct = median
        .filter(|median| *median > 0.0)
        .map(|median| round2((target_price - median) / median * 100.0));

    let items: Vec<Value> = peers
        .iter()
        .map(|view| {
            let fair = estimate(view).map(|value| value.fair_p50);
            let price = view.row.price.unwrap_or(0.0);
            json!({
                "account_id": view.row.id,
                "source": view.row.source,
                "source_name": source_name(&view.row.source),
                "title": view.row.title.clone().unwrap_or_default(),
                "url": Value::Null,
                "price": price,
                "fair_p50": fair,
                "is_active": view.row.is_active.unwrap_or(1) != 0,
                "sold_status": view.row.sold_status,
                "similarity_pct": round1(similarity(view, target_level, target_rarity)),
                "price_diff": fair.map(|fair| round2(price - fair)),
                "price_diff_pct": fair
                    .filter(|fair| *fair > 0.0)
                    .map(|fair| round2((price - fair) / fair * 100.0)),
                "summary": attr_summary(&view.attrs),
                "risk_flags": estimate(view).map(|value| value.risk_flags).unwrap_or_default(),
            })
        })
        .collect();

    Ok(Json(json!({
        "account_id": target.row.id,
        "game": game_display_name(&target.row.game_slug),
        "target_price": target.row.price,
        "summary": {
            "count": items.len(),
            "median_price": median,
            "sold_median_price": sold_median,
            "vs_median_pct": vs_median_pct,
        },
        "items": items,
    })))
}

/// `GET /api/games/{game}/bargains` — ranked demo deals for one game.
pub(super) async fn bargains_handler(
    user: AuthUser,
    State(state): State<Arc<MasterState>>,
    AxumPath(game): AxumPath<String>,
    Query(q): Query<BargainsQuery>,
) -> Result<Json<Value>, ApiError> {
    let slug = game_slug(&game);
    let mut views = load_game_views(&state, &slug).await?;
    let filters = q
        .filters
        .as_deref()
        .filter(|raw| !raw.is_empty())
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok());
    if let Some(filters) = filters.as_ref() {
        views.retain(|view| matches_filters(view, filters));
    }
    if let Some(source) = q.source.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        views.retain(|view| view.row.source == source);
    }
    if let Some(keyword) = q
        .keyword
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        views.retain(|view| {
            view.row
                .title
                .as_deref()
                .is_some_and(|title| title.to_lowercase().contains(&keyword.to_lowercase()))
        });
    }
    let min_price = q.min_price.unwrap_or(0.0).max(0.0);
    views.retain(|view| view.row.price.is_some_and(|price| price >= min_price));
    if let Some(max_price) = q.max_price.filter(|price| *price > 0.0) {
        views.retain(|view| view.row.price.is_some_and(|price| price <= max_price));
    }
    let favorite_only = matches!(q.favorite.as_deref(), Some("1" | "true"));
    let ids: Vec<i64> = views.iter().map(|view| view.row.id).collect();
    let favorites = favorite_ids(&state, user.id, &ids).await?;
    if favorite_only {
        views.retain(|view| favorites.contains(&view.row.id));
    }

    let sample_pool = views.len();
    let mut items: Vec<Value> = views
        .iter()
        .filter_map(|view| {
            let price = view.row.price.filter(|price| *price > 0.0)?;
            let value = estimate(view)?;
            Some(bargain_item(
                view,
                &value,
                price,
                favorites.contains(&view.row.id),
            ))
        })
        .collect();
    items.sort_by(|a, b| {
        let left = a["score"].as_f64().unwrap_or(0.0);
        let right = b["score"].as_f64().unwrap_or(0.0);
        right
            .partial_cmp(&left)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let limit = q.limit.unwrap_or(20).clamp(1, 100) as usize;
    items.truncate(limit);
    for (idx, item) in items.iter_mut().enumerate() {
        if let Some(object) = item.as_object_mut() {
            object.insert("rank".to_owned(), json!(idx + 1));
        }
    }
    Ok(Json(json!({
        "game": game_display_name(&slug),
        "engine": "demo",
        "model_note": "Demo valuation: base + level + rarity",
        "sample_pool": sample_pool,
        "items": items,
        "locked_count": 0,
        "preview_limit": limit,
    })))
}

/// `GET /api/games/{game}/market` — daily demo market aggregates.
pub(super) async fn market_handler(
    _user: AuthUser,
    State(state): State<Arc<MasterState>>,
    AxumPath(game): AxumPath<String>,
    Query(q): Query<DaysQuery>,
) -> Result<Json<Value>, ApiError> {
    let slug = game_slug(&game);
    let views = load_game_views(&state, &slug).await?;
    let days = q.days.unwrap_or(30).clamp(7, 365);
    let today = Utc::now().date_naive();
    let window = days as u64;
    let mut daily = Vec::with_capacity(days as usize);
    let mut bands = Vec::with_capacity(days as usize);
    for offset in 0..window {
        let day = today - Duration::days(i64::try_from(window - 1 - offset).unwrap_or(0));
        let new_count = views
            .iter()
            .filter(|view| demo_day_offset(view.row.id, window) == offset)
            .count();
        let delisted = views
            .iter()
            .filter(|view| {
                demo_day_offset(view.row.id, window) == offset
                    && view.row.is_active.unwrap_or(1) == 0
            })
            .count();
        let visible: Vec<&ListingView> = views
            .iter()
            .filter(|view| demo_day_offset(view.row.id, window) <= offset)
            .collect();
        let mut prices: Vec<f64> = visible
            .iter()
            .filter_map(|view| view.row.price.filter(|price| *price > 0.0))
            .collect();
        prices.sort_by(f64::total_cmp);
        let (p25, median, p75) = if prices.is_empty() {
            (None, None, None)
        } else {
            (
                Some(round2(percentile(&prices, 0.25))),
                Some(round2(percentile(&prices, 0.5))),
                Some(round2(percentile(&prices, 0.75))),
            )
        };
        daily.push(json!({
            "day": day.format("%Y-%m-%d").to_string(),
            "new_count": new_count,
            "delisted": delisted,
            "inventory": visible.len(),
            "p25": p25,
            "median": median,
            "p75": p75,
        }));
        let mut counts = [0_u64; 5];
        for view in &visible {
            if let Some(price) = view.row.price.filter(|price| *price > 0.0) {
                counts[price_band(price)] += 1;
            }
        }
        bands.push(json!({
            "day": day.format("%Y-%m-%d").to_string(),
            "counts": counts,
        }));
    }

    let mut prices: Vec<f64> = views
        .iter()
        .filter_map(|view| view.row.price.filter(|price| *price > 0.0))
        .collect();
    prices.sort_by(f64::total_cmp);
    let dom_median = if prices.is_empty() {
        0.0
    } else {
        round1(views.iter().map(|view| demo_dom(view.row.id)).sum::<f64>() / views.len() as f64)
    };
    let mut dom_counts = [0_u64; 5];
    let mut hour_counts = [0_u64; 24];
    let mut valuation_counts = [0_u64; 5];
    for view in &views {
        dom_counts[dom_bucket(demo_dom(view.row.id))] += 1;
        hour_counts[(view.row.id.unsigned_abs() * 7 % 24) as usize] += 1;
        if let Some(value) = estimate(view) {
            valuation_counts[valuation_bucket(value.value_ratio)] += 1;
        }
    }

    Ok(Json(json!({
        "days": days,
        "daily": daily,
        "bands": bands,
        "dom": dom_buckets(dom_counts),
        "dom_median": dom_median,
        "hours": hour_buckets(hour_counts),
        "agents": [],
        "valuation": valuation_buckets(valuation_counts),
    })))
}

/// `GET /api/games/{game}/price-trend` — daily price quantiles.
pub(super) async fn price_trend_handler(
    _user: AuthUser,
    State(state): State<Arc<MasterState>>,
    AxumPath(game): AxumPath<String>,
    Query(q): Query<PriceTrendQuery>,
) -> Result<Json<Value>, ApiError> {
    let slug = game_slug(&game);
    let mut views = load_game_views(&state, &slug).await?;
    if let Some(source) = q.source.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        views.retain(|view| view.row.source == source);
    }
    if let Some(keyword) = q
        .keyword
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let needle = keyword.to_lowercase();
        views.retain(|view| {
            view.row
                .title
                .as_deref()
                .is_some_and(|title| title.to_lowercase().contains(&needle))
        });
    }
    if let Some(min_price) = q.min_price.filter(|price| *price > 0.0) {
        views.retain(|view| view.row.price.is_some_and(|price| price >= min_price));
    }
    if let Some(max_price) = q.max_price.filter(|price| *price > 0.0) {
        views.retain(|view| view.row.price.is_some_and(|price| price <= max_price));
    }
    if let Some(filters) = q
        .filters
        .as_deref()
        .filter(|raw| !raw.is_empty())
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
    {
        views.retain(|view| matches_filters(view, &filters));
    }

    let days = q.days.unwrap_or(30).clamp(7, 365);
    let today = Utc::now().date_naive();
    let window = days as u64;
    let mut items = Vec::new();
    for offset in 0..window {
        let mut prices: Vec<f64> = views
            .iter()
            .filter(|view| demo_day_offset(view.row.id, window) == offset)
            .filter_map(|view| view.row.price.filter(|price| *price > 0.0))
            .collect();
        if prices.is_empty() {
            continue;
        }
        prices.sort_by(f64::total_cmp);
        let day = today - Duration::days(i64::try_from(window - 1 - offset).unwrap_or(0));
        items.push(json!({
            "day": day.format("%Y-%m-%d").to_string(),
            "p25": round2(percentile(&prices, 0.25)),
            "median": round2(percentile(&prices, 0.5)),
            "p75": round2(percentile(&prices, 0.75)),
            "min": round2(prices[0]),
            "max": round2(prices[prices.len() - 1]),
            "premium": Value::Null,
            "n": prices.len(),
            "baseline": Value::Null,
        }));
    }
    Ok(Json(json!({ "items": items })))
}

fn account_json(row: &SeaAccountListRow, favorite: bool) -> Value {
    let attributes = row
        .parsed_data
        .as_deref()
        .and_then(parse_json)
        .and_then(|value| value.get("attributes").and_then(Value::as_object).cloned())
        .unwrap_or_default();
    let game = resolve_game_key(&row.account.game_id).unwrap_or(&row.account.game_id);
    let valuation = valuator().supports(game).then(|| {
        valuator().estimate(&ValuationInput {
            game_id: game,
            source: &row.account.source,
            price: row.account.price,
            attributes: &attributes,
        })
    });
    let mut summary = Map::new();
    if let Some(level) = attributes.get("level").and_then(Value::as_f64) {
        summary.insert("level".to_owned(), json!(level));
    }
    if let Some(rarity) = attributes.get("rarity").and_then(Value::as_f64) {
        summary.insert("rarity".to_owned(), json!(rarity));
    }
    json!({
        "id": row.account.id,
        "source": row.account.source,
        "game_id": row.account.game_id,
        "product_id": row.account.product_id,
        "title": row.account.title,
        "price": row.account.price,
        "first_price": row.account.first_price,
        "is_active": row.account.is_active,
        "first_seen_at": row.account.first_seen_at,
        "created_at": row.account.created_at,
        "url": Value::Null,
        "favorite": favorite,
        "predicted_price": valuation.as_ref().map(|value| round2(value.fair_p50)),
        "price_gap": valuation.as_ref().and_then(|value| {
            row.account
                .price
                .filter(|price| *price > 0.0 && value.fair_p50 > 0.0)
                .map(|price| round4((price - value.fair_p50) / value.fair_p50))
        }),
        "summary": Value::Object(summary),
        "computed": [],
        "tags": merged_tags(row),
    })
}

fn valuation_json(view: &ListingView, value: &Valuation) -> Value {
    let is_bargain = value.value_ratio >= 1.1;
    let components: Vec<Value> = value
        .components
        .iter()
        .map(|component| {
            let pct = if value.fair_p50.abs() > f64::EPSILON {
                round1(component.value / value.fair_p50 * 100.0)
            } else {
                0.0
            };
            json!({
                "key": component.label.to_lowercase(),
                "label": component.label,
                "detail": Value::Null,
                "category": "attribute",
                "amount": round2(component.value),
                "pct": pct,
            })
        })
        .collect();
    json!({
        "account_id": view.row.id,
        "game": game_display_name(&view.row.game_slug),
        "source": view.row.source,
        "source_name": source_name(&view.row.source),
        "title": view.row.title.clone().unwrap_or_default(),
        "url": Value::Null,
        "engine": "demo",
        "price": view.row.price,
        "list_p50": round2(value.fair_p50),
        "fair_p25": round2(value.fair_p25),
        "fair_p50": round2(value.fair_p50),
        "fair_p75": round2(value.fair_p75),
        "debiased_delta": view.row.price.map(|price| round2(value.fair_p50 - price)),
        "haggle_discount_pct": Value::Null,
        "net_profit": view
            .row
            .price
            .map(|price| round2((value.fair_p50 - price) * 0.92)),
        "safe_profit": view
            .row
            .price
            .map(|price| round2((value.fair_p25 - price) * 0.92)),
        "saving": view.row.price.map(|price| round2(value.fair_p50 - price)),
        "upside_pct": view
            .row
            .price
            .filter(|price| *price > 0.0)
            .map(|price| round1((value.fair_p50 - price) / price * 100.0)),
        "roi_pct": view
            .row
            .price
            .filter(|price| *price > 0.0)
            .map(|price| round1((value.fair_p50 - price) * 0.92 / price * 100.0)),
        "value_ratio": round4(value.value_ratio),
        "score": round1(value.score),
        "is_bargain": is_bargain,
        "risk_flags": value.risk_flags.clone(),
        "components": components,
    })
}

fn bargain_item(view: &ListingView, value: &Valuation, price: f64, favorite: bool) -> Value {
    let fee_rate = 0.08;
    let gross = value.fair_p50 - price;
    let net = gross * (1.0 - fee_rate);
    let ratio = value.value_ratio;
    let liquidity = if ratio >= 1.2 {
        "fast"
    } else if ratio >= 1.05 {
        "normal"
    } else {
        "slow"
    };
    json!({
        "id": view.row.id,
        "account_id": view.row.id,
        "rank": 0,
        "source": view.row.source,
        "source_name": source_name(&view.row.source),
        "game_id": view.row.game_slug,
        "product_id": view.row.product_id,
        "title": view.row.title.clone().unwrap_or_default(),
        "price": round2(price),
        "list_p50": round2(value.fair_p50),
        "fair_p25": round2(value.fair_p25),
        "fair_p50": round2(value.fair_p50),
        "fair_p75": round2(value.fair_p75),
        "fair_price": round2(value.fair_p50),
        "fee_rate": fee_rate,
        "gross_profit": round2(gross),
        "net_profit": round2(net),
        "safe_profit": round2(value.fair_p25 - price),
        "upside_pct": round1((value.fair_p50 - price) / price * 100.0),
        "roi_pct": round1(net / price * 100.0),
        "profit_score": round1(value.score),
        "saving": round2(gross),
        "spread": round2(gross),
        "discount_pct": round1((1.0 - price / value.fair_p50) * 100.0),
        "value_ratio": round4(ratio),
        "score": round1(value.score),
        "is_bargain": ratio >= 1.1,
        "highlights": value.highlights.clone(),
        "favorite": favorite,
        "first_seen_at": view.row.first_seen_at.clone().unwrap_or_default(),
        "sell_prob_72h": round4(((ratio - 1.0) * 0.5 + 0.5).clamp(0.0, 1.0)),
        "expected_days": if ratio >= 1.2 { 3 } else if ratio >= 1.05 { 7 } else { 21 },
        "liquidity_tier": liquidity,
        "trap_risk": if view.attrs.is_empty() { 0.5 } else { 0.05 },
        "risk_flags": value.risk_flags.clone(),
    })
}

fn estimate(view: &ListingView) -> Option<Valuation> {
    let game = view.row.game_slug.as_str();
    valuator().supports(game).then(|| {
        valuator().estimate(&ValuationInput {
            game_id: game,
            source: &view.row.source,
            price: view.row.price,
            attributes: &view.attrs,
        })
    })
}

async fn load_view(state: &MasterState, account_id: i64) -> Result<Option<ListingView>, ApiError> {
    let conn = state.catalog.connection();
    let Some(row) = listings::Entity::find_by_id(account_id)
        .one(conn)
        .await
        .map_err(ApiError::internal_err)?
    else {
        return Ok(None);
    };
    let detail = listing_details::Entity::find()
        .filter(listing_details::Column::ListingId.eq(account_id))
        .one(conn)
        .await
        .map_err(ApiError::internal_err)?;
    Ok(Some(view_from(row, detail)))
}

async fn load_game_views(
    state: &MasterState,
    game_slug: &str,
) -> Result<Vec<ListingView>, ApiError> {
    let conn = state.catalog.connection();
    let rows = listings::Entity::find()
        .filter(listings::Column::GameSlug.eq(game_slug))
        .order_by_desc(listings::Column::Id)
        .all(conn)
        .await
        .map_err(ApiError::internal_err)?;
    let details = listing_details::Entity::find()
        .all(conn)
        .await
        .map_err(ApiError::internal_err)?;
    let by_listing: HashMap<i64, listing_details::Model> = details
        .into_iter()
        .map(|detail| (detail.listing_id, detail))
        .collect();
    Ok(rows
        .into_iter()
        .map(|row| {
            let detail = by_listing.get(&row.id).cloned();
            view_from(row, detail)
        })
        .collect())
}

fn view_from(row: listings::Model, detail: Option<listing_details::Model>) -> ListingView {
    let attrs = detail
        .as_ref()
        .and_then(|detail| parse_json(&detail.parsed_data))
        .and_then(|value| value.get("attributes").and_then(Value::as_object).cloned())
        .unwrap_or_default();
    let mut tags = Vec::new();
    if let Some(detail) = &detail {
        push_tags(&mut tags, detail.detail_tags.as_deref());
    }
    push_tags(&mut tags, row.title_tags.as_deref());
    ListingView { row, attrs, tags }
}

async fn favorite_ids(
    state: &MasterState,
    user_id: i64,
    account_ids: &[i64],
) -> Result<HashSet<i64>, ApiError> {
    if account_ids.is_empty() {
        return Ok(HashSet::new());
    }
    let rows = user_favorites::Entity::find()
        .filter(user_favorites::Column::UserId.eq(user_id))
        .filter(user_favorites::Column::ListingId.is_in(account_ids.iter().copied()))
        .all(state.catalog.connection())
        .await
        .map_err(ApiError::internal_err)?;
    Ok(rows.into_iter().map(|row| row.listing_id).collect())
}

async fn set_favorite(
    state: &MasterState,
    user_id: i64,
    account_id: i64,
    favorite: bool,
) -> Result<(), ApiError> {
    let conn = state.catalog.connection();
    if listings::Entity::find_by_id(account_id)
        .one(conn)
        .await
        .map_err(ApiError::internal_err)?
        .is_none()
    {
        return Err(ApiError::not_found("account not found"));
    }
    if favorite {
        let row = user_favorites::ActiveModel {
            user_id: Set(user_id),
            listing_id: Set(account_id),
            created_at: Set(Utc::now().format("%Y-%m-%d %H:%M:%S").to_string()),
        };
        match user_favorites::Entity::insert(row)
            .on_conflict(
                OnConflict::columns([
                    user_favorites::Column::UserId,
                    user_favorites::Column::ListingId,
                ])
                .do_nothing()
                .to_owned(),
            )
            .exec(conn)
            .await
        {
            Ok(_) | Err(DbErr::RecordNotInserted) => {}
            Err(error) => return Err(ApiError::internal_err(error)),
        }
    } else {
        user_favorites::Entity::delete_many()
            .filter(user_favorites::Column::UserId.eq(user_id))
            .filter(user_favorites::Column::ListingId.eq(account_id))
            .exec(conn)
            .await
            .map_err(ApiError::internal_err)?;
    }
    Ok(())
}

fn merged_tags(row: &SeaAccountListRow) -> Vec<String> {
    let mut tags = Vec::new();
    push_tags(&mut tags, row.detail_tags.as_deref());
    push_tags(&mut tags, row.account_tags.as_deref());
    tags
}

fn push_tags(out: &mut Vec<String>, raw: Option<&str>) {
    let Some(raw) = raw else { return };
    for tag in raw.split(['\n', ',', '，']) {
        let tag = tag.trim();
        if !tag.is_empty() && !out.iter().any(|existing| existing == tag) {
            out.push(tag.to_owned());
        }
    }
}

fn parse_json(raw: &str) -> Option<Value> {
    serde_json::from_str(raw).ok()
}

fn attr_number(attrs: &Map<String, Value>, key: &str) -> f64 {
    attrs
        .get(key)
        .and_then(|value| value.as_f64().or_else(|| value.as_str()?.parse().ok()))
        .filter(|value| value.is_finite())
        .unwrap_or(0.0)
}

fn attr_summary(attrs: &Map<String, Value>) -> String {
    let level = attrs.get("level").and_then(Value::as_f64);
    let rarity = attrs.get("rarity").and_then(Value::as_f64);
    match (level, rarity) {
        (Some(level), Some(rarity)) => format!("Lv {level} · R {rarity}"),
        (Some(level), None) => format!("Lv {level}"),
        (None, Some(rarity)) => format!("R {rarity}"),
        (None, None) => "—".to_owned(),
    }
}

fn game_slug(input: &str) -> String {
    resolve_game_key(input).map_or_else(|| input.trim().to_owned(), str::to_owned)
}

fn source_name(slug: &str) -> String {
    Source::parse_str(slug).map_or_else(
        |_| slug.to_owned(),
        |source| source.display_name().to_owned(),
    )
}

fn similarity(view: &ListingView, level: f64, rarity: f64) -> f64 {
    let level_diff = (attr_number(&view.attrs, "level") - level).abs();
    let rarity_diff = (attr_number(&view.attrs, "rarity") - rarity).abs();
    (100.0 - level_diff * 1.5 - rarity_diff * 8.0).clamp(0.0, 100.0)
}

/// Deterministic day slot in `0..days` so a single demo ingest still renders a
/// multi-day chart. Real adapters store real `first_seen_at` values.
fn demo_day_offset(id: i64, days: u64) -> u64 {
    id.unsigned_abs().wrapping_mul(7).wrapping_add(3) % days.max(1)
}

fn demo_dom(id: i64) -> f64 {
    f64::from(u32::try_from(id.unsigned_abs().wrapping_mul(13) % 60).unwrap_or(0)) + 0.5
}

fn price_band(price: f64) -> usize {
    match price {
        p if p < 500.0 => 0,
        p if p < 1_000.0 => 1,
        p if p < 2_000.0 => 2,
        p if p < 5_000.0 => 3,
        _ => 4,
    }
}

fn dom_bucket(days: f64) -> usize {
    match days {
        d if d < 3.0 => 0,
        d if d < 7.0 => 1,
        d if d < 14.0 => 2,
        d if d < 30.0 => 3,
        _ => 4,
    }
}

fn dom_buckets(counts: [u64; 5]) -> Vec<Value> {
    const LABELS: [&str; 5] = ["0–3天", "3–7天", "7–14天", "14–30天", "30天+"];
    LABELS
        .iter()
        .zip(counts)
        .map(|(label, count)| json!({ "label": label, "count": count }))
        .collect()
}

fn hour_buckets(counts: [u64; 24]) -> Vec<Value> {
    (0..24)
        .map(|hour| {
            json!({
                "label": format!("{hour:02}"),
                "count": counts[hour],
            })
        })
        .collect()
}

fn valuation_bucket(ratio: f64) -> usize {
    match ratio {
        r if r < 0.8 => 0,
        r if r < 1.0 => 1,
        r if r < 1.2 => 2,
        r if r < 1.5 => 3,
        _ => 4,
    }
}

fn valuation_buckets(counts: [u64; 5]) -> Vec<Value> {
    const LABELS: [&str; 5] = ["<0.8×", "0.8–1.0×", "1.0–1.2×", "1.2–1.5×", ">1.5×"];
    LABELS
        .iter()
        .zip(counts)
        .map(|(label, count)| json!({ "label": label, "count": count }))
        .collect()
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = (sorted.len() - 1) as f64 * p.clamp(0.0, 1.0);
    let lower = rank.floor() as usize;
    let upper = rank.ceil() as usize;
    sorted[lower] + (sorted[upper] - sorted[lower]) * (rank - lower as f64)
}

fn matches_filters(view: &ListingView, filters: &Value) -> bool {
    let Some(object) = filters.as_object() else {
        return true;
    };
    let any = object
        .get("mode")
        .and_then(Value::as_str)
        .is_some_and(|mode| mode.eq_ignore_ascii_case("any"));
    let mut checks = Vec::new();
    if let Some(conditions) = object.get("conditions").and_then(Value::as_array) {
        for condition in conditions {
            let Some(condition) = condition.as_object() else {
                continue;
            };
            let field = condition
                .get("field")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let op = condition.get("op").and_then(Value::as_str).unwrap_or(">=");
            let value = condition.get("value").cloned().unwrap_or(Value::Null);
            checks.push(matches_condition(view, field, op, &value));
        }
    }
    if checks.is_empty() {
        return true;
    }
    if any {
        checks.into_iter().any(|hit| hit)
    } else {
        checks.into_iter().all(|hit| hit)
    }
}

fn matches_condition(view: &ListingView, field: &str, op: &str, value: &Value) -> bool {
    let numeric = match field {
        "level" | "rarity" => attr_number(&view.attrs, field),
        "price" => view.row.price.unwrap_or(0.0),
        _ => return true,
    };
    let Some(target) = value
        .as_f64()
        .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
    else {
        let needle = value.as_str().unwrap_or_default().to_lowercase();
        return needle.is_empty()
            || view
                .tags
                .iter()
                .any(|tag| tag.to_lowercase().contains(&needle))
            || view
                .row
                .title
                .as_deref()
                .is_some_and(|title| title.to_lowercase().contains(&needle));
    };
    match op {
        "<" => numeric < target,
        "<=" => numeric <= target,
        "=" => (numeric - target).abs() < f64::EPSILON,
        "!=" => (numeric - target).abs() >= f64::EPSILON,
        ">" => numeric > target,
        _ => numeric >= target,
    }
}

fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn round4(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0
}
