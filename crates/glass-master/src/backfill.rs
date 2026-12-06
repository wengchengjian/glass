//! Deep-pagination ("backfill") job state machine for `mode = backward` crawl targets.
//!
//! A job walks list pages sequentially (`phase = list`), then waits for details of the
//! ids discovered on that page (`phase = details`), and finally advances to the next page.
//! Jobs stop on an empty page, after [`WRAP_PAGES`] consecutive pages with no unseen ids,
//! or at [`MAX_PAGES`]. Progress persists in `catalog.db::backfill_jobs` so a restart
//! resumes where it left off, and `backfill_seen` detects wrap-around pagination.

use std::collections::{HashMap, HashSet};

use glass_core::db::utc_now_str;
use glass_core::db_sea::{
    SeaBackfillJobRow as BackfillJobRow, SeaCrawlTargetRow as CrawlTargetRow,
};
use glass_core::runtime_models::NewTask;
use glass_proto::{Source, TaskPayload, TaskType};
use serde_json::{Value, json};
use tracing::{debug, warn};

use crate::state::MasterState;

/// Backfill tasks run on the lowest scheduler lane.
const BACKFILL_PRIORITY: i32 = 1;
/// Hard cap on pages per generation (legacy default).
const MAX_PAGES: i64 = 5000;
/// Complete the job after this many consecutive pages without unseen ids.
const WRAP_PAGES: i64 = 3;

/// Identifies a backfill list task (from the runtime task row).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackfillTaskInfo {
    /// Source slug.
    pub source: String,
    /// Game slug.
    pub game_id: String,
    /// Platform qualifier.
    pub platform: String,
    /// Page this task fetched.
    pub page: i64,
    /// Job generation this task belongs to.
    pub generation: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RemainingItem {
    product_id: String,
    game_id: String,
}

/// Returns backfill metadata for a completed list task, or `None` for other tasks.
#[must_use]
pub async fn list_task_info(state: &MasterState, task_id: i64) -> Option<BackfillTaskInfo> {
    let (task_type, payload_json, _) = state.runtime.task_info(task_id).await.ok().flatten()?;
    if task_type != "list" {
        return None;
    }
    let TaskPayload::List {
        source,
        game_id,
        platform,
        page,
        mode,
    } = serde_json::from_str::<TaskPayload>(&payload_json).ok()?
    else {
        return None;
    };
    if mode != "backfill" {
        return None;
    }
    let key = state
        .runtime
        .task_dedupe_key(task_id)
        .await
        .ok()
        .flatten()?;
    Some(BackfillTaskInfo {
        source: source.as_str().to_owned(),
        game_id,
        platform,
        page: i64::from(page),
        generation: parse_generation(&key)?,
    })
}

fn parse_generation(dedupe_key: &str) -> Option<i64> {
    let tail = dedupe_key.rsplit_once(":g")?.1;
    let digits: String = tail.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// Extracts de-duplicated product ids from scraped list records.
#[must_use]
pub fn record_product_ids(records: &[Value]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for rec in records {
        let Some(id) = rec
            .get("goodsNo")
            .or_else(|| rec.get("productNo"))
            .or_else(|| rec.get("productId"))
            .or_else(|| rec.get("goodsId"))
            .or_else(|| rec.get("id"))
            .and_then(|value| match value {
                Value::String(text) => Some(text.clone()),
                Value::Number(number) => Some(number.to_string()),
                _ => None,
            })
        else {
            continue;
        };
        let id = id.trim().to_owned();
        if !id.is_empty() && seen.insert(id.clone()) {
            ids.push(id);
        }
    }
    ids
}

/// Counts how many of `ids` did not exist before ingestion.
#[must_use]
pub async fn count_new(state: &MasterState, info: &BackfillTaskInfo, ids: &[String]) -> usize {
    match state.catalog.existing_product_ids(&info.source, ids).await {
        Ok(existing) => ids.len().saturating_sub(existing.len()),
        Err(err) => {
            warn!(error = %err, "backfill existing_product_ids failed");
            0
        }
    }
}

/// Advances the job after a backfill list page was ingested.
pub async fn on_list_result(
    state: &MasterState,
    info: &BackfillTaskInfo,
    records: &[Value],
    new_count: usize,
) {
    let Ok(Some(job)) = state
        .catalog
        .get_backfill_job(&info.source, &info.game_id, &info.platform)
        .await
    else {
        return;
    };
    if job.generation != info.generation
        || job.status != "running"
        || job.phase != "list"
        || job.page != info.page
    {
        debug!(
            source = %info.source, game_id = %info.game_id, platform = %info.platform,
            page = info.page, "ignoring stale backfill list result"
        );
        return;
    }
    if records.is_empty() {
        complete_job(state, &job, "empty-page").await;
        return;
    }
    let ids = record_product_ids(records);
    if ids.is_empty() {
        warn!(
            source = %info.source, game_id = %info.game_id, page = info.page,
            "backfill page had records but no parseable product ids"
        );
        return;
    }
    let prior = state
        .catalog
        .prior_seen_product_ids(
            &info.source,
            &info.game_id,
            &info.platform,
            job.generation,
            job.page,
            &ids,
        )
        .await
        .unwrap_or_default();
    let session_new: Vec<String> = ids
        .iter()
        .filter(|id| !prior.contains(*id))
        .cloned()
        .collect();
    let _ = state
        .catalog
        .record_backfill_seen(
            &info.source,
            &info.game_id,
            &info.platform,
            job.generation,
            job.page,
            &ids,
        )
        .await;

    let mut next = job.clone();
    next.pages_done += 1;
    next.new_accounts += i64::try_from(new_count).unwrap_or(0);
    next.updated_at = utc_now_str();
    if session_new.is_empty() {
        next.consecutive_wrap_pages += 1;
        if next.consecutive_wrap_pages >= WRAP_PAGES {
            complete_job(state, &next, "wrap").await;
            return;
        }
        next.page += 1;
    } else {
        next.consecutive_wrap_pages = 0;
        let pending = state
            .catalog
            .detail_pending_ids(&info.source, &session_new)
            .await
            .unwrap_or_else(|_| session_new.iter().cloned().collect());
        let remaining: Vec<RemainingItem> = session_new
            .iter()
            .filter(|id| pending.contains(*id))
            .map(|id| RemainingItem {
                product_id: id.clone(),
                game_id: info.game_id.clone(),
            })
            .collect();
        if remaining.is_empty() {
            next.page += 1;
        } else {
            next.phase = "details".to_owned();
            next.remaining_json = remaining_json(&remaining);
        }
    }
    if !state
        .catalog
        .update_backfill_job(&next, job.generation, job.page)
        .await
        .unwrap_or(false)
    {
        debug!(
            source = %info.source, game_id = %info.game_id, page = info.page,
            "backfill job changed while applying list result"
        );
        return;
    }
    if next.phase == "details" {
        let credential = credential_for(state, &next.source).await;
        for item in parse_remaining(&next.remaining_json) {
            enqueue_detail_item(state, &next, &item, credential.as_deref()).await;
        }
    } else {
        let credential = credential_for(state, &next.source).await;
        enqueue_list_page(state, &next, next.page, credential.as_deref()).await;
    }
}

/// Enqueues work for every running job (scheduler safety net).
pub async fn schedule(
    state: &MasterState,
    credentials: &HashMap<String, String>,
    disabled_sources: &HashSet<String>,
) {
    let Ok(jobs) = state.catalog.list_backfill_jobs().await else {
        return;
    };
    if jobs.is_empty() {
        return;
    }
    let Ok(targets) = state.catalog.list_crawl_targets().await else {
        return;
    };
    let target_map: HashMap<(String, String, String), CrawlTargetRow> = targets
        .into_iter()
        .map(|target| {
            (
                (
                    target.source.clone(),
                    target.game_id.clone(),
                    target.platform.clone(),
                ),
                target,
            )
        })
        .collect();

    for job in jobs {
        if job.status != "running" || disabled_sources.contains(&job.source) {
            continue;
        }
        let key = (
            job.source.clone(),
            job.game_id.clone(),
            job.platform.clone(),
        );
        let Some(target) = target_map.get(&key) else {
            continue;
        };
        if !target.enabled || target.mode != "backward" {
            continue;
        }
        let credential = credentials.get(&job.source).cloned();
        match job.phase.as_str() {
            "list" => {
                if job.page > MAX_PAGES {
                    complete_job(state, &job, "max-pages").await;
                    continue;
                }
                enqueue_list_page(state, &job, job.page, credential.as_deref()).await;
            }
            "details" => {
                let remaining = parse_remaining(&job.remaining_json);
                if remaining.is_empty() {
                    advance_after_details(state, &job, credential.as_deref()).await;
                    continue;
                }
                let ids: Vec<String> = remaining
                    .iter()
                    .map(|item| item.product_id.clone())
                    .collect();
                let pending = state
                    .catalog
                    .detail_pending_ids(&job.source, &ids)
                    .await
                    .unwrap_or_else(|_| ids.iter().cloned().collect());
                let rest: Vec<RemainingItem> = remaining
                    .into_iter()
                    .filter(|item| pending.contains(&item.product_id))
                    .collect();
                if rest.is_empty() {
                    advance_after_details(state, &job, credential.as_deref()).await;
                    continue;
                }
                for item in &rest {
                    enqueue_detail_item(state, &job, item, credential.as_deref()).await;
                }
                if rest.len() < ids.len() {
                    let mut next = job.clone();
                    next.remaining_json = remaining_json(&rest);
                    next.updated_at = utc_now_str();
                    let _ = state
                        .catalog
                        .update_backfill_job(&next, job.generation, job.page)
                        .await;
                }
            }
            _ => {}
        }
    }
}

async fn advance_after_details(
    state: &MasterState,
    job: &BackfillJobRow,
    credential: Option<&str>,
) {
    let mut next = job.clone();
    next.phase = "list".to_owned();
    next.page += 1;
    next.remaining_json = "[]".to_owned();
    next.updated_at = utc_now_str();
    if !state
        .catalog
        .update_backfill_job(&next, job.generation, job.page)
        .await
        .unwrap_or(false)
    {
        return;
    }
    if next.page > MAX_PAGES {
        complete_job(state, &next, "max-pages").await;
        return;
    }
    enqueue_list_page(state, &next, next.page, credential).await;
}

async fn complete_job(state: &MasterState, job: &BackfillJobRow, reason: &str) {
    let mut next = job.clone();
    next.status = "completed".to_owned();
    next.phase = "list".to_owned();
    next.remaining_json = "[]".to_owned();
    next.last_reason = Some(reason.to_owned());
    next.updated_at = utc_now_str();
    if !state
        .catalog
        .update_backfill_job(&next, job.generation, job.page)
        .await
        .unwrap_or(false)
    {
        debug!(
            source = %job.source, game_id = %job.game_id, platform = %job.platform,
            "backfill completion was superseded"
        );
        return;
    }
    debug!(
        source = %job.source, game_id = %job.game_id, platform = %job.platform,
        page = job.page, reason, "backfill job completed"
    );
}

async fn enqueue_list_page(
    state: &MasterState,
    job: &BackfillJobRow,
    page: i64,
    credential: Option<&str>,
) {
    let Some(source) = parse_source(&job.source) else {
        return;
    };
    let Ok(page) = u32::try_from(page) else {
        return;
    };
    let payload = TaskPayload::List {
        source,
        game_id: job.game_id.clone(),
        platform: job.platform.clone(),
        page,
        mode: "backfill".to_owned(),
    };
    let Ok(payload_json) = serde_json::to_string(&payload) else {
        return;
    };
    let task = NewTask {
        task_type: TaskType::List,
        dedupe_key: Some(format!(
            "backfill:{}:{}:{}:g{}:p{page}",
            job.source, job.game_id, job.platform, job.generation
        )),
        source: job.source.clone(),
        target_key: format!("{}:{}", job.game_id, job.platform),
        payload_json,
        priority: BACKFILL_PRIORITY,
        credential_id: credential.map(str::to_owned),
        max_attempts: 3,
        not_before: None,
        require_proxy: true,
    };
    if let Err(err) = state.runtime.enqueue_task(&task).await {
        warn!(error = %err, "enqueue backfill list task failed");
    }
}

async fn enqueue_detail_item(
    state: &MasterState,
    job: &BackfillJobRow,
    item: &RemainingItem,
    credential: Option<&str>,
) {
    let Some(source) = parse_source(&job.source) else {
        return;
    };
    let payload = TaskPayload::DetailBatch {
        source,
        game_id: item.game_id.clone(),
        product_ids: vec![item.product_id.clone()],
    };
    let Ok(payload_json) = serde_json::to_string(&payload) else {
        return;
    };
    let task = NewTask {
        task_type: TaskType::DetailBatch,
        dedupe_key: Some(format!(
            "backfill:{}:{}:{}:g{}:p{}:d:{}",
            job.source, job.game_id, job.platform, job.generation, job.page, item.product_id
        )),
        source: job.source.clone(),
        target_key: format!("{}:{}", job.game_id, job.platform),
        payload_json,
        priority: BACKFILL_PRIORITY,
        credential_id: credential.map(str::to_owned),
        max_attempts: 3,
        not_before: None,
        require_proxy: true,
    };
    if let Err(err) = state.runtime.enqueue_task(&task).await {
        warn!(error = %err, "enqueue backfill detail task failed");
    }
}

async fn credential_for(state: &MasterState, source: &str) -> Option<String> {
    let creds = state.catalog.list_credentials().await.ok()?;
    let preferred = format!("{source}-main");
    creds
        .iter()
        .find(|cred| cred.credential_id == preferred)
        .or_else(|| creds.iter().find(|cred| cred.source == source))
        .map(|cred| cred.credential_id.clone())
}

fn parse_source(slug: &str) -> Option<Source> {
    Source::parse_str(slug).ok()
}

fn remaining_json(items: &[RemainingItem]) -> String {
    let value: Vec<Value> = items
        .iter()
        .map(|item| json!({"product_id": item.product_id, "game_id": item.game_id}))
        .collect();
    serde_json::to_string(&value).unwrap_or_else(|_| "[]".to_owned())
}

fn parse_remaining(raw: &str) -> Vec<RemainingItem> {
    serde_json::from_str::<Vec<Value>>(raw)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|item| {
            Some(RemainingItem {
                product_id: item.get("product_id")?.as_str()?.to_owned(),
                game_id: item.get("game_id")?.as_str()?.to_owned(),
            })
        })
        .collect()
}

fn remaining_count(job: &BackfillJobRow) -> usize {
    parse_remaining(&job.remaining_json).len()
}

/// Applies one admin action to a target's backfill job.
///
/// # Errors
///
/// Returns a diagnostic when the target state does not allow the action.
pub async fn apply_action(
    state: &MasterState,
    target: &CrawlTargetRow,
    action: &str,
) -> Result<Option<BackfillJobRow>, String> {
    if target.mode != "backward" {
        return Err("target is not in backward mode".to_owned());
    }
    let needs_ready = matches!(action, "resume" | "restart" | "skip");
    if needs_ready && !target.enabled {
        return Err("target is disabled".to_owned());
    }
    if needs_ready && credential_for(state, &target.source).await.is_none() {
        return Err("source credential is not configured".to_owned());
    }
    let key = (&target.source, &target.game_id, &target.platform);
    match action {
        "pause" => {
            let Some(job) = state
                .catalog
                .get_backfill_job(key.0, key.1, key.2)
                .await
                .map_err(|e| e.to_string())?
            else {
                return Err("no running backfill job".to_owned());
            };
            if !matches!(job.status.as_str(), "running" | "paused") {
                return Err("job cannot be paused".to_owned());
            }
            if job.status == "running"
                && !state
                    .catalog
                    .set_backfill_status(key.0, key.1, key.2, &["running"], "paused")
                    .await
                    .map_err(|e| e.to_string())?
            {
                return Err("job state changed".to_owned());
            }
            refresh_job(state, target).await
        }
        "stop" => {
            let Some(job) = state
                .catalog
                .get_backfill_job(key.0, key.1, key.2)
                .await
                .map_err(|e| e.to_string())?
            else {
                return Err("no backfill job".to_owned());
            };
            if matches!(job.status.as_str(), "running" | "paused")
                && !state
                    .catalog
                    .set_backfill_status(key.0, key.1, key.2, &["running", "paused"], "stopped")
                    .await
                    .map_err(|e| e.to_string())?
            {
                return Err("job state changed".to_owned());
            }
            if !matches!(job.status.as_str(), "running" | "paused" | "stopped") {
                return Err("job cannot be stopped".to_owned());
            }
            refresh_job(state, target).await
        }
        "resume" => {
            let existing = state
                .catalog
                .get_backfill_job(key.0, key.1, key.2)
                .await
                .map_err(|e| e.to_string())?;
            match existing {
                None => start_job(state, target).await,
                Some(job) if job.status == "running" => Ok(Some(job)),
                Some(job)
                    if matches!(
                        job.status.as_str(),
                        "idle" | "paused" | "stopped" | "failed"
                    ) =>
                {
                    if !state
                        .catalog
                        .resume_backfill_job(key.0, key.1, key.2)
                        .await
                        .map_err(|e| e.to_string())?
                    {
                        return Err("job state changed".to_owned());
                    }
                    refresh_job(state, target).await
                }
                Some(_) => Err("job already completed; restart it".to_owned()),
            }
        }
        "restart" => start_job(state, target).await,
        "skip" => {
            let Some(job) = state
                .catalog
                .get_backfill_job(key.0, key.1, key.2)
                .await
                .map_err(|e| e.to_string())?
            else {
                return Err("no backfill job".to_owned());
            };
            if !matches!(job.status.as_str(), "paused" | "failed") || job.phase != "details" {
                return Err("no pending detail to skip".to_owned());
            }
            let mut remaining = parse_remaining(&job.remaining_json);
            if remaining.is_empty() {
                return Err("no pending detail to skip".to_owned());
            }
            remaining.remove(0);
            let (next_page, next_phase) = if remaining.is_empty() {
                (job.page + 1, "list")
            } else {
                (job.page, "details")
            };
            if !state
                .catalog
                .skip_backfill_detail(
                    key.0,
                    key.1,
                    key.2,
                    &remaining_json(&remaining),
                    next_page,
                    next_phase,
                )
                .await
                .map_err(|e| e.to_string())?
            {
                return Err("job state changed".to_owned());
            }
            refresh_job(state, target).await
        }
        other => Err(format!("unknown action: {other}")),
    }
}

async fn start_job(
    state: &MasterState,
    target: &CrawlTargetRow,
) -> Result<Option<BackfillJobRow>, String> {
    let generation = state
        .catalog
        .next_backfill_generation(&target.source, &target.game_id, &target.platform)
        .await
        .map_err(|e| e.to_string())?;
    state
        .catalog
        .clear_backfill_seen(
            &target.source,
            &target.game_id,
            &target.platform,
            generation,
        )
        .await
        .map_err(|e| e.to_string())?;
    state
        .catalog
        .start_backfill_job(
            &target.source,
            &target.game_id,
            &target.platform,
            generation,
        )
        .await
        .map_err(|e| e.to_string())?;
    refresh_job(state, target).await
}

async fn refresh_job(
    state: &MasterState,
    target: &CrawlTargetRow,
) -> Result<Option<BackfillJobRow>, String> {
    state
        .catalog
        .get_backfill_job(&target.source, &target.game_id, &target.platform)
        .await
        .map_err(|e| e.to_string())
}

/// Renders a crawl target plus its backfill job in the frontend contract.
#[must_use]
pub fn target_json(
    target: &CrawlTargetRow,
    job: Option<&BackfillJobRow>,
    source_enabled: bool,
) -> Value {
    let can_skip = job.is_some_and(|job| {
        matches!(job.status.as_str(), "paused" | "failed")
            && job.phase == "details"
            && remaining_count(job) > 0
    });
    json!({
        "source": target.source,
        "game_id": target.game_id,
        "platform": target.platform,
        "enabled": target.enabled,
        "source_enabled": source_enabled,
        "mode": target.mode,
        "backfill_generation": target.backfill_generation,
        "backfill_status": job.map_or("idle", |job| job.status.as_str()),
        "backfill_phase": job.map(|job| job.phase.as_str()),
        "backfill_page": job.map(|job| job.page),
        "backfill_remaining": job.map_or(0, remaining_count),
        "backfill_pages_done": job.map_or(0, |job| job.pages_done),
        "backfill_new_accounts": job.map_or(0, |job| job.new_accounts),
        "backfill_skipped": job.map_or(0, |job| job.skipped),
        "backfill_error": job.and_then(|job| job.last_error.as_deref()),
        "backfill_reason": job.and_then(|job| job.last_reason.as_deref()),
        "backfill_waiting": false,
        "backfill_can_skip": can_skip,
        "backfill_supported": glass_proto::Source::parse_str(target.source.as_str()).is_ok(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_generation_from_dedupe_keys() {
        assert_eq!(
            parse_generation("backfill:demo-market:303:::g7:p12"),
            Some(7)
        );
        assert_eq!(
            parse_generation("backfill:demo-exchange:demo:6:g0:p1"),
            Some(0)
        );
        assert_eq!(parse_generation("list:demo-market:303:6:p1"), None);
    }

    #[test]
    fn extracts_unique_product_ids_from_records() {
        let records = vec![
            json!({"goodsNo": "a1"}),
            json!({"productId": 42}),
            json!({"goodsNo": "a1"}),
            json!({"id": "  "}),
            json!({"unknown": "ignored"}),
        ];
        assert_eq!(record_product_ids(&records), vec!["a1", "42"]);
    }

    #[test]
    fn remaining_items_round_trip() {
        let items = vec![
            RemainingItem {
                product_id: "p1".to_owned(),
                game_id: "demo".to_owned(),
            },
            RemainingItem {
                product_id: "p2".to_owned(),
                game_id: "demo".to_owned(),
            },
        ];
        let encoded = remaining_json(&items);
        assert_eq!(parse_remaining(&encoded), items);
        assert_eq!(parse_remaining("[]"), Vec::new());
        assert_eq!(parse_remaining("garbage"), Vec::new());
    }
}
