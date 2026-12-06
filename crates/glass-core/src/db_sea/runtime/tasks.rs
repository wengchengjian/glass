//! Runtime task queue, leases, cooldowns, and task reads.

use std::collections::BTreeMap;

use glass_proto::{Source, TaskStatus};
use sea_orm::{ConnectionTrait, DbBackend, Statement, TransactionTrait};

use super::super::filter::AccountQuery;
use super::super::{SeaDbError, add_seconds_utc, parse_utc_str, placeholders, utc_now_str};
use super::{SeaRuntime, greatest2};
use crate::runtime_models::{
    BlockCooldownRow, LeasedTask, NewTask, PurgeStats, SourceRiskStats, TaskDetailRow, TaskListItem,
};

const MAX_COOLDOWN_SECS: u64 = 3600;
const CREDENTIAL_STALE_BINDING_SECS: i64 = 1800;
const BLOCKED_TASK_MAX_AGE_SECS: i64 = 24 * 3600;

const MAX_ERROR_CONTEXT_ATTEMPTS: usize = 5;
const MAX_ERROR_CONTEXT_MSG_CHARS: usize = 400;

fn display_task_status(raw: &str) -> String {
    match raw {
        "completed" => "done".to_owned(),
        "failed" => "dead".to_owned(),
        _ => raw.to_owned(),
    }
}

fn normalize_task_status_filter(status: Option<&str>) -> Option<&'static str> {
    match status.map(str::trim).filter(|value| !value.is_empty())? {
        "pending" => Some("pending"),
        "leased" => Some("leased"),
        "done" | "completed" => Some("completed"),
        "dead" | "failed" => Some("failed"),
        "cancelled" => Some("cancelled"),
        _ => None,
    }
}

fn append_error_context_json(
    existing: Option<&str>,
    attempt: u32,
    at: &str,
    worker_id: Option<&str>,
    error_msg: &str,
    extra: Option<&serde_json::Value>,
) -> String {
    let mut attempts: Vec<serde_json::Value> = existing
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
        .and_then(|value| value.get("attempts").and_then(|a| a.as_array()).cloned())
        .unwrap_or_default();
    let mut map = extra
        .and_then(serde_json::Value::as_object)
        .cloned()
        .unwrap_or_default();
    let redacted = crate::redact::redact_proxy(error_msg);
    let compact: String = redacted.chars().take(MAX_ERROR_CONTEXT_MSG_CHARS).collect();
    map.insert("attempt".to_owned(), serde_json::json!(attempt));
    map.insert("at".to_owned(), serde_json::json!(at));
    if let Some(worker_id) = worker_id.filter(|value| !value.is_empty()) {
        map.entry("worker_id".to_owned())
            .or_insert_with(|| serde_json::json!(worker_id));
    }
    map.insert("message".to_owned(), serde_json::json!(compact));
    attempts.push(serde_json::Value::Object(map));
    if attempts.len() > MAX_ERROR_CONTEXT_ATTEMPTS {
        let drop_n = attempts.len() - MAX_ERROR_CONTEXT_ATTEMPTS;
        attempts.drain(0..drop_n);
    }
    serde_json::json!({ "attempts": attempts }).to_string()
}

fn latest_timestamp_expr(backend: DbBackend) -> String {
    let updated = "COALESCE(NULLIF(t.updated_at, ''), t.created_at)";
    if backend == DbBackend::Postgres {
        // PostgreSQL cannot compare an empty string as a timestamp, so fall
        // back to the updated timestamp instead of ''.
        greatest2(
            backend,
            updated,
            &format!("COALESCE(t.not_before, {updated})"),
        )
    } else {
        greatest2(backend, updated, "COALESCE(t.not_before, '')")
    }
}

fn epoch_expr(backend: DbBackend, expr: &str) -> String {
    if backend == DbBackend::Postgres {
        format!("EXTRACT(EPOCH FROM ({expr})::timestamp)")
    } else {
        format!("CAST(strftime('%s', {expr}) AS INTEGER)")
    }
}

fn map_task_detail(row: &sea_orm::QueryResult) -> Result<TaskDetailRow, SeaDbError> {
    Ok(TaskDetailRow {
        id: row.try_get("", "id")?,
        task_type: row.try_get("", "task_type")?,
        source: row.try_get("", "source")?,
        status: display_task_status(&row.try_get::<String>("", "status")?),
        attempts: row.try_get::<i64>("", "attempts")?.max(0) as u32,
        duration_ms: row
            .try_get::<Option<i64>>("", "duration_ms")?
            .and_then(|value| u64::try_from(value.max(0)).ok()),
        last_error: row.try_get("", "last_error")?,
        error_context: row
            .try_get::<Option<String>>("", "error_context_json")?
            .and_then(|raw| serde_json::from_str(&raw).ok()),
        lease_owner: row.try_get("", "lease_owner")?,
        created_at: row.try_get("", "created_at")?,
        updated_at: row.try_get("", "updated_at")?,
        payload_json: row.try_get("", "payload_json")?,
        result_json: row.try_get("", "result_json")?,
        require_proxy: row.try_get::<i64>("", "require_proxy")? != 0,
    })
}

fn map_task_list_item(row: &sea_orm::QueryResult) -> Result<TaskListItem, SeaDbError> {
    Ok(TaskListItem {
        id: row.try_get("", "id")?,
        task_type: row.try_get("", "task_type")?,
        source: row.try_get("", "source")?,
        status: display_task_status(&row.try_get::<String>("", "status")?),
        attempts: row.try_get::<i64>("", "attempts")?.max(0) as u32,
        duration_ms: row
            .try_get::<Option<i64>>("", "duration_ms")?
            .and_then(|value| u64::try_from(value.max(0)).ok()),
        last_error: row.try_get("", "last_error")?,
        error_context: row
            .try_get::<Option<String>>("", "error_context_json")?
            .and_then(|raw| serde_json::from_str(&raw).ok()),
        lease_owner: row.try_get("", "lease_owner")?,
        created_at: row.try_get("", "created_at")?,
        updated_at: row.try_get("", "updated_at")?,
        payload: row.try_get("", "payload_json")?,
    })
}

fn task_detail_sql() -> &'static str {
    "SELECT id AS id, task_type AS task_type, source AS source, status AS status,
            attempts AS attempts, duration_ms AS duration_ms, last_error AS last_error,
            error_context_json AS error_context_json, lease_owner AS lease_owner,
            created_at AS created_at, updated_at AS updated_at,
            payload_json AS payload_json, result_json AS result_json,
            require_proxy AS require_proxy
     FROM tasks"
}

impl SeaRuntime {
    /// Returns an undelivered lease to the queue without consuming an attempt.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn release_lease(&self, task_id: i64, worker_id: &str) -> Result<bool, SeaDbError> {
        let backend = self.backend();
        let now = utc_now_str();
        let tx = self.db.begin().await?;
        let p = placeholders(backend, 2);
        let row = tx
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT credential_id AS credential_id FROM tasks \
                     WHERE id = {} AND status = 'leased' AND lease_owner = {}",
                    p[0], p[1]
                ),
                vec![task_id.into(), worker_id.to_owned().into()],
            ))
            .await?;
        let Some(row) = row else {
            return Ok(false);
        };
        let credential_id: Option<String> = row.try_get("", "credential_id")?;
        let p = placeholders(backend, 3);
        tx.execute_raw(Statement::from_sql_and_values(
            backend,
            format!(
                "UPDATE tasks SET status = 'pending', lease_owner = NULL, \
                 lease_expires_at = NULL, \
                 attempts = CASE WHEN attempts > 0 THEN attempts - 1 ELSE 0 END, \
                 updated_at = {} \
                 WHERE id = {} AND status = 'leased' AND lease_owner = {}",
                p[0], p[1], p[2]
            ),
            vec![now.into(), task_id.into(), worker_id.to_owned().into()],
        ))
        .await?;
        if let Some(credential_id) = credential_id {
            let p = placeholders(backend, 2);
            tx.execute_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "DELETE FROM credential_bindings \
                     WHERE credential_id = {} AND worker_id = {}",
                    p[0], p[1]
                ),
                vec![credential_id.into(), worker_id.to_owned().into()],
            ))
            .await?;
        }
        tx.commit().await?;
        Ok(true)
    }

    /// Releases all leases owned by `worker_id` back to `pending`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn release_worker_leases(&self, worker_id: &str) -> Result<usize, SeaDbError> {
        let p = placeholders(self.backend(), 2);
        let rows = self
            .exec(
                format!(
                    "UPDATE tasks SET status = 'pending', lease_owner = NULL, \
                     lease_at = NULL, lease_expires_at = NULL, updated_at = {} \
                     WHERE status = 'leased' AND lease_owner = {}",
                    p[0], p[1]
                ),
                vec![utc_now_str().into(), worker_id.to_owned().into()],
            )
            .await?;
        Ok(usize::try_from(rows).unwrap_or(0))
    }

    /// Deletes finished tasks, telemetry, and expired proxy leases older than the cutoffs.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn prune_history(
        &self,
        finished_before: &str,
        telemetry_before: &str,
        now: &str,
    ) -> Result<PurgeStats, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 3);
        // Attribution events back the 7-day adaptive A/B and cost metrics; the minute
        // aggregates stay the long-lived series.
        let proxy_events_before = add_seconds_utc(now, -7 * 24 * 3600)?;
        let proxy_usage_before = add_seconds_utc(now, -30 * 24 * 3600)?;
        let tx = self.db.begin().await?;
        let tasks = tx
            .execute_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "DELETE FROM tasks WHERE id IN (
                         SELECT id FROM tasks
                         WHERE status IN ('completed', 'failed', 'cancelled')
                           AND COALESCE(finished_at, updated_at) < {}
                         LIMIT 10000
                     )",
                    p[0]
                ),
                vec![finished_before.to_owned().into()],
            ))
            .await?
            .rows_affected();
        let crawl_events = tx
            .execute_raw(Statement::from_sql_and_values(
                backend,
                format!("DELETE FROM crawl_events WHERE created_at < {}", p[0]),
                vec![telemetry_before.to_owned().into()],
            ))
            .await?
            .rows_affected();
        let worker_metrics = tx
            .execute_raw(Statement::from_sql_and_values(
                backend,
                format!("DELETE FROM worker_metrics WHERE created_at < {}", p[0]),
                vec![telemetry_before.to_owned().into()],
            ))
            .await?
            .rows_affected();
        let proxy_fetch_events = tx
            .execute_raw(Statement::from_sql_and_values(
                backend,
                format!("DELETE FROM proxy_fetch_events WHERE created_at < {}", p[0]),
                vec![proxy_events_before.into()],
            ))
            .await?
            .rows_affected();
        let proxy_usage_minute = tx
            .execute_raw(Statement::from_sql_and_values(
                backend,
                format!("DELETE FROM proxy_usage_minute WHERE bucket_at < {}", p[0]),
                vec![proxy_usage_before.into()],
            ))
            .await?
            .rows_affected();
        let proxy_leases = tx
            .execute_raw(Statement::from_sql_and_values(
                backend,
                format!("DELETE FROM proxy_leases WHERE expires_at < {}", p[0]),
                vec![now.to_owned().into()],
            ))
            .await?
            .rows_affected();
        tx.commit().await?;
        Ok(PurgeStats {
            tasks: usize::try_from(tasks).unwrap_or(0),
            crawl_events: usize::try_from(crawl_events).unwrap_or(0),
            worker_metrics: usize::try_from(worker_metrics).unwrap_or(0),
            proxy_leases: usize::try_from(proxy_leases).unwrap_or(0),
            proxy_fetch_events: usize::try_from(proxy_fetch_events).unwrap_or(0),
            proxy_usage_minute: usize::try_from(proxy_usage_minute).unwrap_or(0),
        })
    }

    /// Replaces a finished task's raw result payload with a compact summary.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn set_task_result_summary(
        &self,
        task_id: i64,
        summary: &str,
    ) -> Result<(), SeaDbError> {
        let p = placeholders(self.backend(), 2);
        self.exec(
            format!(
                "UPDATE tasks SET result_json = {} WHERE id = {}",
                p[0], p[1]
            ),
            vec![summary.to_owned().into(), task_id.into()],
        )
        .await?;
        Ok(())
    }

    /// Appends one diagnostic attempt entry to a task's accumulated context.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn append_task_attempt(
        &self,
        task_id: i64,
        entry: &serde_json::Value,
    ) -> Result<(), SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 1);
        let row = self
            .db
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT attempts AS attempts, error_context_json AS error_context_json \
                     FROM tasks WHERE id = {}",
                    p[0]
                ),
                vec![task_id.into()],
            ))
            .await?;
        let Some(row) = row else {
            return Ok(());
        };
        let attempts: i64 = row.try_get("", "attempts")?;
        let existing: Option<String> = row.try_get("", "error_context_json")?;
        let message = entry
            .get("message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let next = append_error_context_json(
            existing.as_deref(),
            u32::try_from(attempts.max(0)).unwrap_or(0),
            &utc_now_str(),
            None,
            message,
            Some(entry),
        );
        let p = placeholders(backend, 2);
        self.exec(
            format!(
                "UPDATE tasks SET error_context_json = {} WHERE id = {}",
                p[0], p[1]
            ),
            vec![next.into(), task_id.into()],
        )
        .await?;
        Ok(())
    }

    /// Returns the full row for one task.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn task_detail(&self, task_id: i64) -> Result<Option<TaskDetailRow>, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 1);
        let row = self
            .db
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!("{} WHERE id = {}", task_detail_sql(), p[0]),
                vec![task_id.into()],
            ))
            .await?;
        row.as_ref().map(map_task_detail).transpose()
    }

    /// Enqueues a task unless an active dedupe-key match exists.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn enqueue_task(&self, task: &NewTask) -> Result<Option<i64>, SeaDbError> {
        let backend = self.backend();
        let now = utc_now_str();
        let tx = self.db.begin().await?;
        if let Some(key) = task.dedupe_key.as_deref() {
            let p = placeholders(backend, 1);
            let exists = tx
                .query_one_raw(Statement::from_sql_and_values(
                    backend,
                    format!(
                        "SELECT id AS id FROM tasks \
                         WHERE dedupe_key = {} AND status IN ('pending', 'leased') LIMIT 1",
                        p[0]
                    ),
                    vec![key.to_owned().into()],
                ))
                .await?;
            if exists.is_some() {
                return Ok(None);
            }
        }
        let p = placeholders(backend, 11);
        let row = tx
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "INSERT INTO tasks(
                        task_type, dedupe_key, source, target_key, payload_json,
                        status, priority, credential_id, attempts, max_attempts,
                        not_before, created_at, updated_at, require_proxy
                     ) VALUES ({}, {}, {}, {}, {}, 'pending', {}, {}, 0, {}, {}, {}, {}, {})
                     RETURNING id",
                    p[0], p[1], p[2], p[3], p[4], p[5], p[6], p[7], p[8], p[9], p[9], p[10]
                ),
                vec![
                    task.task_type.as_str().to_owned().into(),
                    task.dedupe_key.clone().into(),
                    task.source.clone().into(),
                    task.target_key.clone().into(),
                    task.payload_json.clone().into(),
                    i64::from(task.priority).into(),
                    task.credential_id.clone().into(),
                    i64::from(task.max_attempts.max(1)).into(),
                    task.not_before.clone().into(),
                    now.clone().into(),
                    i64::from(task.require_proxy).into(),
                ],
            ))
            .await?;
        tx.commit().await?;
        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(row.try_get("", "id")?))
    }

    /// Atomically enqueues a batch of tasks in one transaction.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn batch_enqueue_tasks(&self, tasks: &[NewTask]) -> Result<Vec<i64>, SeaDbError> {
        if tasks.is_empty() {
            return Ok(Vec::new());
        }
        let backend = self.backend();
        let now = utc_now_str();
        let tx = self.db.begin().await?;
        let mut inserted = Vec::with_capacity(tasks.len());
        for task in tasks {
            if let Some(key) = task.dedupe_key.as_deref() {
                let p = placeholders(backend, 1);
                let exists = tx
                    .query_one_raw(Statement::from_sql_and_values(
                        backend,
                        format!(
                            "SELECT 1 AS found FROM tasks \
                             WHERE dedupe_key = {} AND status IN ('pending', 'leased') LIMIT 1",
                            p[0]
                        ),
                        vec![key.to_owned().into()],
                    ))
                    .await?;
                if exists.is_some() {
                    continue;
                }
            }
            let p = placeholders(backend, 11);
            let row = tx
                .query_one_raw(Statement::from_sql_and_values(
                    backend,
                    format!(
                        "INSERT INTO tasks(
                            task_type, dedupe_key, source, target_key, payload_json,
                            status, priority, credential_id, attempts, max_attempts,
                            not_before, created_at, updated_at, require_proxy
                         ) VALUES ({}, {}, {}, {}, {}, 'pending', {}, {}, 0, {}, {}, {}, {}, {})
                         RETURNING id",
                        p[0], p[1], p[2], p[3], p[4], p[5], p[6], p[7], p[8], p[9], p[9], p[10]
                    ),
                    vec![
                        task.task_type.as_str().to_owned().into(),
                        task.dedupe_key.clone().into(),
                        task.source.clone().into(),
                        task.target_key.clone().into(),
                        task.payload_json.clone().into(),
                        i64::from(task.priority).into(),
                        task.credential_id.clone().into(),
                        i64::from(task.max_attempts.max(1)).into(),
                        task.not_before.clone().into(),
                        now.clone().into(),
                        i64::from(task.require_proxy).into(),
                    ],
                ))
                .await?;
            if let Some(row) = row {
                inserted.push(row.try_get::<i64>("", "id")?);
            }
        }
        tx.commit().await?;
        Ok(inserted)
    }

    /// Atomically leases the highest-priority eligible task for `worker_id`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on timestamp parse or query failure.
    pub async fn lease_next_task(
        &self,
        worker_id: &str,
        supported_sources: &[Source],
        lease_ttl_secs: u64,
        now: &str,
    ) -> Result<Option<LeasedTask>, SeaDbError> {
        self.lease_next_task_with_policy(worker_id, supported_sources, lease_ttl_secs, now, true)
            .await
    }

    /// Like [`Self::lease_next_task`], but `allow_proxy = false` skips tasks that
    /// require a proxy, leaving them pending while the daily budget is paced out.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on timestamp parse or query failure.
    pub async fn lease_next_task_with_policy(
        &self,
        worker_id: &str,
        supported_sources: &[Source],
        lease_ttl_secs: u64,
        now: &str,
        allow_proxy: bool,
    ) -> Result<Option<LeasedTask>, SeaDbError> {
        let backend = self.backend();
        let expires_at = add_seconds_utc(
            now,
            i64::try_from(lease_ttl_secs.max(1)).unwrap_or(i64::MAX),
        )?;
        let now_epoch = parse_utc_str(now)?.timestamp();
        let latest = latest_timestamp_expr(backend);
        let latest_epoch = epoch_expr(backend, &latest);
        let mut query = AccountQuery::new(backend);
        let now_placeholder = query.bind(now.to_owned());
        let worker_placeholder = query.bind(worker_id.to_owned());
        query.push_raw(format!(
            "t.status = 'pending'
             AND (t.not_before IS NULL OR t.not_before <= {now_placeholder})
             AND NOT EXISTS (
                 SELECT 1 FROM block_cooldowns bc
                 WHERE bc.source = t.source AND bc.cooldown_until > {now_placeholder}
             )
             AND NOT EXISTS (
                 SELECT 1 FROM source_health sh
                 WHERE sh.source = t.source AND sh.state = 'broken'
             )
             AND (
                 t.credential_id IS NULL
                 OR cb.worker_id IS NULL
                 OR cb.worker_id = {worker_placeholder}
                 OR bw.worker_id IS NULL
                 OR bw.status = 'offline'
             )"
        ));
        if !supported_sources.is_empty() {
            let placeholders: Vec<String> = supported_sources
                .iter()
                .map(|source| query.bind(source.as_str().to_owned()))
                .collect();
            query.push_raw(format!("t.source IN ({})", placeholders.join(", ")));
        }
        let allow_proxy_placeholder = query.bind(i64::from(allow_proxy));
        query.push_raw(format!(
            "(t.require_proxy = 0 OR {allow_proxy_placeholder} = 1)"
        ));
        let now_epoch_placeholder = query.bind(now_epoch);
        let sql = format!(
            "SELECT t.id AS id, t.task_type AS task_type, t.source AS source,
                    t.payload_json AS payload_json, t.dedupe_key AS dedupe_key,
                    t.credential_id AS credential_id,
                    t.attempts AS attempts, t.max_attempts AS max_attempts,
                    t.require_proxy AS require_proxy, t.created_at AS created_at
             FROM tasks t
             LEFT JOIN credential_bindings cb ON cb.credential_id = t.credential_id
             LEFT JOIN workers bw ON bw.worker_id = cb.worker_id{}
             ORDER BY
                 CASE
                     WHEN t.priority >= 100 THEN 2
                     WHEN t.task_type = 'list'
                          AND COALESCE({now_epoch_placeholder} - {latest_epoch}, 0) >= 900
                     THEN 1
                     ELSE 0
                 END DESC,
                 (COALESCE({latest_epoch}, 4102444800) - t.priority * 300) ASC,
                 t.id ASC
             LIMIT 1",
            query.where_clause()
        );
        let tx = self.db.begin().await?;
        let picked = tx
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                sql,
                query.into_values(),
            ))
            .await?;
        let Some(picked) = picked else {
            return Ok(None);
        };
        let attempts: i64 = picked.try_get("", "attempts")?;
        let require_proxy: i64 = picked.try_get("", "require_proxy")?;
        let task = LeasedTask {
            id: picked.try_get("", "id")?,
            task_type: picked.try_get("", "task_type")?,
            source: picked.try_get("", "source")?,
            payload_json: picked.try_get("", "payload_json")?,
            dedupe_key: picked.try_get("", "dedupe_key")?,
            credential_id: picked.try_get("", "credential_id")?,
            attempts: u32::try_from(attempts.max(0))
                .unwrap_or(0)
                .saturating_add(1),
            max_attempts: u32::try_from(picked.try_get::<i64>("", "max_attempts")?.max(0))
                .unwrap_or(0),
            lease_expires_at: expires_at.clone(),
            require_proxy: require_proxy != 0,
            created_at: picked.try_get("", "created_at")?,
        };
        let p = placeholders(backend, 5);
        tx.execute_raw(Statement::from_sql_and_values(
            backend,
            format!(
                "UPDATE tasks SET status = 'leased', lease_owner = {}, lease_at = {}, \
                 lease_expires_at = {}, attempts = {}, updated_at = {} WHERE id = {}",
                p[0], p[1], p[2], p[3], p[1], p[4]
            ),
            vec![
                worker_id.to_owned().into(),
                now.to_owned().into(),
                expires_at.into(),
                i64::from(task.attempts).into(),
                task.id.into(),
            ],
        ))
        .await?;
        if let Some(credential_id) = task.credential_id.as_ref() {
            let p = placeholders(backend, 3);
            tx.execute_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "INSERT INTO credential_bindings(
                        credential_id, worker_id, bound_at, last_heartbeat
                     ) VALUES ({}, {}, {}, {})
                     ON CONFLICT(credential_id) DO UPDATE SET
                        worker_id = excluded.worker_id,
                        bound_at = CASE
                            WHEN credential_bindings.worker_id = excluded.worker_id
                                THEN credential_bindings.bound_at
                            ELSE excluded.bound_at
                        END,
                        last_heartbeat = excluded.last_heartbeat",
                    p[0], p[1], p[2], p[2]
                ),
                vec![
                    credential_id.clone().into(),
                    worker_id.to_owned().into(),
                    now.to_owned().into(),
                ],
            ))
            .await?;
        }
        tx.commit().await?;
        Ok(Some(task))
    }

    /// Returns whether `task_id` is still leased by `worker_id`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn task_is_leased_by(
        &self,
        task_id: i64,
        worker_id: &str,
    ) -> Result<bool, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 2);
        let row = self
            .db
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT CAST(CASE WHEN EXISTS(
                         SELECT 1 FROM tasks
                         WHERE id = {} AND status = 'leased' AND lease_owner = {}
                     ) THEN 1 ELSE 0 END AS BIGINT) AS leased",
                    p[0], p[1]
                ),
                vec![task_id.into(), worker_id.to_owned().into()],
            ))
            .await?;
        Ok(row
            .map(|row| row.try_get::<i64>("", "leased"))
            .transpose()?
            .unwrap_or(0)
            != 0)
    }

    /// Marks a leased task as completed by its current lease owner.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn complete_task(
        &self,
        task_id: i64,
        worker_id: &str,
        duration_ms: u64,
        result_json: &str,
    ) -> Result<bool, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 5);
        let rows = self
            .exec(
                format!(
                    "UPDATE tasks SET status = 'completed', finished_at = {}, updated_at = {}, \
                     duration_ms = {}, result_json = {}, last_error = NULL \
                     WHERE id = {} AND status = 'leased' AND lease_owner = {}",
                    p[0], p[0], p[1], p[2], p[3], p[4]
                ),
                vec![
                    utc_now_str().into(),
                    i64::try_from(duration_ms).unwrap_or(i64::MAX).into(),
                    result_json.to_owned().into(),
                    task_id.into(),
                    worker_id.to_owned().into(),
                ],
            )
            .await?;
        Ok(rows > 0)
    }

    /// Cancels every `pending` task belonging to `source`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn cancel_pending_tasks_for_source(&self, source: &str) -> Result<usize, SeaDbError> {
        let p = placeholders(self.backend(), 2);
        let rows = self
            .exec(
                format!(
                    "UPDATE tasks SET status = 'cancelled', \
                     last_error = 'source disabled', updated_at = {} \
                     WHERE source = {} AND status = 'pending'",
                    p[0], p[1]
                ),
                vec![utc_now_str().into(), source.to_owned().into()],
            )
            .await?;
        Ok(usize::try_from(rows).unwrap_or(0))
    }

    /// Fails a leased task or requeues it while attempts remain.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn fail_or_requeue_task(
        &self,
        task_id: i64,
        worker_id: &str,
        error_msg: &str,
        not_before: Option<&str>,
    ) -> Result<TaskStatus, SeaDbError> {
        self.fail_or_requeue_task_with_context(task_id, worker_id, error_msg, not_before, None)
            .await
    }

    /// Fails or requeues a leased task while appending a diagnostic entry.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn fail_or_requeue_task_with_context(
        &self,
        task_id: i64,
        worker_id: &str,
        error_msg: &str,
        not_before: Option<&str>,
        error_entry: Option<&serde_json::Value>,
    ) -> Result<TaskStatus, SeaDbError> {
        let backend = self.backend();
        let now = utc_now_str();
        let tx = self.db.begin().await?;
        let p = placeholders(backend, 2);
        let row = tx
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT attempts AS attempts, max_attempts AS max_attempts, \
                     error_context_json AS error_context_json FROM tasks \
                     WHERE id = {} AND status = 'leased' AND lease_owner = {}",
                    p[0], p[1]
                ),
                vec![task_id.into(), worker_id.to_owned().into()],
            ))
            .await?;
        let Some(row) = row else {
            return Ok(TaskStatus::Cancelled);
        };
        let attempts = u32::try_from(row.try_get::<i64>("", "attempts")?.max(0)).unwrap_or(0);
        let max_attempts =
            u32::try_from(row.try_get::<i64>("", "max_attempts")?.max(0)).unwrap_or(0);
        let existing: Option<String> = row.try_get("", "error_context_json")?;
        let next_ctx = append_error_context_json(
            existing.as_deref(),
            attempts,
            &now,
            Some(worker_id),
            error_msg,
            error_entry,
        );
        let next_status = if attempts < max_attempts {
            let p = placeholders(backend, 5);
            tx.execute_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "UPDATE tasks SET status = 'pending', lease_owner = NULL, lease_at = NULL, \
                     lease_expires_at = NULL, not_before = {}, last_error = {}, \
                     error_context_json = {}, updated_at = {} WHERE id = {}",
                    p[0], p[1], p[2], p[3], p[4]
                ),
                vec![
                    not_before.map(str::to_owned).into(),
                    error_msg.to_owned().into(),
                    next_ctx.into(),
                    now.into(),
                    task_id.into(),
                ],
            ))
            .await?;
            TaskStatus::Pending
        } else {
            let p = placeholders(backend, 4);
            tx.execute_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "UPDATE tasks SET status = 'failed', finished_at = {}, updated_at = {}, \
                     last_error = {}, error_context_json = {} WHERE id = {}",
                    p[0], p[0], p[1], p[2], p[3]
                ),
                vec![
                    now.into(),
                    error_msg.to_owned().into(),
                    next_ctx.into(),
                    task_id.into(),
                ],
            ))
            .await?;
            TaskStatus::Failed
        };
        tx.commit().await?;
        Ok(next_status)
    }

    /// Requeues a block-blocked task without consuming an attempt.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn requeue_blocked_task(
        &self,
        task_id: i64,
        worker_id: &str,
        error_msg: &str,
        not_before: Option<&str>,
    ) -> Result<TaskStatus, SeaDbError> {
        self.requeue_blocked_task_with_context(task_id, worker_id, error_msg, not_before, None)
            .await
    }

    /// Requeues a blocked task while appending a diagnostic entry.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn requeue_blocked_task_with_context(
        &self,
        task_id: i64,
        worker_id: &str,
        error_msg: &str,
        not_before: Option<&str>,
        error_entry: Option<&serde_json::Value>,
    ) -> Result<TaskStatus, SeaDbError> {
        let backend = self.backend();
        let now = utc_now_str();
        let cutoff = add_seconds_utc(&now, -BLOCKED_TASK_MAX_AGE_SECS)?;
        let tx = self.db.begin().await?;
        let p = placeholders(backend, 2);
        let row = tx
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT created_at AS created_at, attempts AS attempts, \
                     error_context_json AS error_context_json FROM tasks \
                     WHERE id = {} AND status = 'leased' AND lease_owner = {}",
                    p[0], p[1]
                ),
                vec![task_id.into(), worker_id.to_owned().into()],
            ))
            .await?;
        let Some(row) = row else {
            return Ok(TaskStatus::Cancelled);
        };
        let created_at: String = row.try_get("", "created_at")?;
        let attempts = u32::try_from(row.try_get::<i64>("", "attempts")?.max(0)).unwrap_or(0);
        let existing: Option<String> = row.try_get("", "error_context_json")?;
        if created_at.as_str() <= cutoff.as_str() {
            let expired_msg = format!("{error_msg} (24h blocked TTL exceeded)");
            let next_ctx = append_error_context_json(
                existing.as_deref(),
                attempts,
                &now,
                Some(worker_id),
                &expired_msg,
                error_entry,
            );
            let p = placeholders(backend, 3);
            tx.execute_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "UPDATE tasks SET status = 'failed', finished_at = {}, updated_at = {}, \
                     last_error = {}, error_context_json = {} \
                     WHERE id = {} AND status = 'leased' AND lease_owner = {}",
                    p[0], p[0], p[1], p[2], p[3], p[4]
                ),
                vec![
                    now.into(),
                    expired_msg.into(),
                    next_ctx.into(),
                    task_id.into(),
                    worker_id.to_owned().into(),
                ],
            ))
            .await?;
            tx.commit().await?;
            return Ok(TaskStatus::Failed);
        }
        let next_ctx = append_error_context_json(
            existing.as_deref(),
            attempts,
            &now,
            Some(worker_id),
            error_msg,
            error_entry,
        );
        let p = placeholders(backend, 6);
        let rows = tx
            .execute_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "UPDATE tasks SET status = 'pending', lease_owner = NULL, lease_at = NULL, \
                     lease_expires_at = NULL, \
                     attempts = CASE WHEN attempts > 0 THEN attempts - 1 ELSE 0 END, \
                     not_before = {}, last_error = {}, error_context_json = {}, updated_at = {} \
                     WHERE id = {} AND status = 'leased' AND lease_owner = {}",
                    p[0], p[1], p[2], p[3], p[4], p[5]
                ),
                vec![
                    not_before.map(str::to_owned).into(),
                    error_msg.to_owned().into(),
                    next_ctx.into(),
                    now.into(),
                    task_id.into(),
                    worker_id.to_owned().into(),
                ],
            ))
            .await?
            .rows_affected();
        tx.commit().await?;
        if rows == 0 {
            Ok(TaskStatus::Cancelled)
        } else {
            Ok(TaskStatus::Pending)
        }
    }

    /// Returns whether the worker owns a lease or binding for `credential_id`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn worker_holds_credential(
        &self,
        worker_id: &str,
        credential_id: &str,
    ) -> Result<bool, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 2);
        let row = self
            .db
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT CAST(CASE WHEN EXISTS(
                         SELECT 1 FROM tasks
                         WHERE status = 'leased' AND lease_owner = {} AND credential_id = {}
                     ) OR EXISTS(
                         SELECT 1 FROM credential_bindings
                         WHERE worker_id = {} AND credential_id = {}
                     ) THEN 1 ELSE 0 END AS BIGINT) AS held",
                    p[0], p[1], p[0], p[1]
                ),
                vec![worker_id.to_owned().into(), credential_id.to_owned().into()],
            ))
            .await?;
        Ok(row
            .map(|row| row.try_get::<i64>("", "held"))
            .transpose()?
            .unwrap_or(0)
            != 0)
    }

    /// Reclaims expired leases and prunes stale credential bindings.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn reclaim_expired_leases(&self, now: &str) -> Result<usize, SeaDbError> {
        let backend = self.backend();
        let stale_cutoff = add_seconds_utc(now, -CREDENTIAL_STALE_BINDING_SECS)?;
        let tx = self.db.begin().await?;
        let p = placeholders(backend, 1);
        let rows = tx
            .query_all_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT id AS id, attempts AS attempts, max_attempts AS max_attempts, \
                     lease_owner AS lease_owner, error_context_json AS error_context_json \
                     FROM tasks WHERE status = 'leased' AND lease_expires_at <= {}",
                    p[0]
                ),
                vec![now.to_owned().into()],
            ))
            .await?;
        let extra = serde_json::json!({
            "error_kind": "lease_expired",
            "phase": "lease",
            "outcome": "lease_expired",
        });
        let mut touched = 0usize;
        for row in &rows {
            let task_id: i64 = row.try_get("", "id")?;
            let attempts = u32::try_from(row.try_get::<i64>("", "attempts")?.max(0)).unwrap_or(0);
            let max_attempts =
                u32::try_from(row.try_get::<i64>("", "max_attempts")?.max(0)).unwrap_or(0);
            let lease_owner: Option<String> = row.try_get("", "lease_owner")?;
            let existing: Option<String> = row.try_get("", "error_context_json")?;
            let is_dead = attempts >= max_attempts;
            let msg = if is_dead {
                "lease expired (max attempts reached)"
            } else {
                "lease expired"
            };
            let next_ctx = append_error_context_json(
                existing.as_deref(),
                attempts,
                now,
                lease_owner.as_deref(),
                msg,
                Some(&extra),
            );
            if is_dead {
                let p = placeholders(backend, 4);
                touched += usize::try_from(
                    tx.execute_raw(Statement::from_sql_and_values(
                        backend,
                        format!(
                            "UPDATE tasks SET status = 'failed', finished_at = {}, \
                             last_error = {}, error_context_json = {}, updated_at = {} \
                             WHERE id = {} AND status = 'leased'",
                            p[0], p[1], p[2], p[0], p[3]
                        ),
                        vec![
                            now.to_owned().into(),
                            msg.to_owned().into(),
                            next_ctx.into(),
                            task_id.into(),
                        ],
                    ))
                    .await?
                    .rows_affected(),
                )
                .unwrap_or(0);
            } else {
                let p = placeholders(backend, 4);
                touched += usize::try_from(
                    tx.execute_raw(Statement::from_sql_and_values(
                        backend,
                        format!(
                            "UPDATE tasks SET status = 'pending', lease_owner = NULL, \
                             lease_at = NULL, lease_expires_at = NULL, last_error = {}, \
                             error_context_json = {}, updated_at = {} \
                             WHERE id = {} AND status = 'leased'",
                            p[0], p[1], p[2], p[3]
                        ),
                        vec![
                            msg.to_owned().into(),
                            next_ctx.into(),
                            now.to_owned().into(),
                            task_id.into(),
                        ],
                    ))
                    .await?
                    .rows_affected(),
                )
                .unwrap_or(0);
            }
        }
        let p = placeholders(backend, 1);
        tx.execute_raw(Statement::from_sql_and_values(
            backend,
            format!(
                "DELETE FROM credential_bindings WHERE last_heartbeat <= {}",
                p[0]
            ),
            vec![stale_cutoff.into()],
        ))
        .await?;
        tx.commit().await?;
        Ok(touched)
    }

    /// Records a block signal with exponential backoff and returns the cooldown.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn record_block_cooldown(
        &self,
        source: &str,
        retry_after_hint_secs: u64,
        now: &str,
    ) -> Result<String, SeaDbError> {
        let backend = self.backend();
        let tx = self.db.begin().await?;
        let p = placeholders(backend, 1);
        let current_blocks = tx
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT consecutive_blocks AS consecutive_blocks FROM block_cooldowns \
                     WHERE source = {}",
                    p[0]
                ),
                vec![source.to_owned().into()],
            ))
            .await?
            .map(|row| row.try_get::<i64>("", "consecutive_blocks"))
            .transpose()?
            .unwrap_or(0);
        let next_blocks = u32::try_from(current_blocks.max(0))
            .unwrap_or(0)
            .saturating_add(1);
        let exp_shift = next_blocks.saturating_sub(1).min(7);
        let exp_backoff = 30u64.saturating_mul(1u64 << exp_shift);
        let duration_secs = exp_backoff
            .max(retry_after_hint_secs)
            .min(MAX_COOLDOWN_SECS);
        let candidate_until = add_seconds_utc(
            now,
            i64::try_from(duration_secs).unwrap_or(MAX_COOLDOWN_SECS as i64),
        )?;
        let p = placeholders(backend, 4);
        let cooldown = greatest2(
            backend,
            "block_cooldowns.cooldown_until",
            "excluded.cooldown_until",
        );
        let last_blocked = greatest2(
            backend,
            "block_cooldowns.last_blocked_at",
            "excluded.last_blocked_at",
        );
        let row = tx
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "INSERT INTO block_cooldowns(
                        source, consecutive_blocks, cooldown_until, last_blocked_at
                     ) VALUES ({}, {}, {}, {})
                     ON CONFLICT(source) DO UPDATE SET
                        consecutive_blocks = excluded.consecutive_blocks,
                        cooldown_until = {cooldown},
                        last_blocked_at = {last_blocked}
                     RETURNING cooldown_until",
                    p[0], p[1], p[2], p[3]
                ),
                vec![
                    source.to_owned().into(),
                    i64::from(next_blocks).into(),
                    candidate_until.into(),
                    now.to_owned().into(),
                ],
            ))
            .await?;
        tx.commit().await?;
        let Some(row) = row else {
            return Err(SeaDbError::Db(sea_orm::DbErr::RecordNotFound(
                "block cooldown upsert returned no row".to_owned(),
            )));
        };
        Ok(row.try_get("", "cooldown_until")?)
    }

    /// Records an egress-scoped block with a fixed short cooldown.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn record_egress_block(
        &self,
        source: &str,
        cooldown_secs: u64,
        now: &str,
    ) -> Result<(), SeaDbError> {
        let backend = self.backend();
        let cooldown_until = add_seconds_utc(
            now,
            i64::try_from(cooldown_secs).unwrap_or(MAX_COOLDOWN_SECS as i64),
        )?;
        let p = placeholders(backend, 3);
        let cooldown = greatest2(
            backend,
            "block_cooldowns.cooldown_until",
            "excluded.cooldown_until",
        );
        let last_blocked = greatest2(
            backend,
            "block_cooldowns.last_blocked_at",
            "excluded.last_blocked_at",
        );
        self.exec(
            format!(
                "INSERT INTO block_cooldowns(
                    source, consecutive_blocks, cooldown_until, last_blocked_at
                 ) VALUES ({}, 0, {}, {})
                 ON CONFLICT(source) DO UPDATE SET
                    cooldown_until = {cooldown},
                    last_blocked_at = {last_blocked}",
                p[0], p[1], p[2]
            ),
            vec![
                source.to_owned().into(),
                cooldown_until.into(),
                now.to_owned().into(),
            ],
        )
        .await?;
        Ok(())
    }

    /// Returns `(task_type, payload_json, attempts)` for `task_id`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn task_info(
        &self,
        task_id: i64,
    ) -> Result<Option<(String, String, i64)>, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 1);
        let row = self
            .db
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT task_type AS task_type, payload_json AS payload_json, \
                     attempts AS attempts FROM tasks WHERE id = {}",
                    p[0]
                ),
                vec![task_id.into()],
            ))
            .await?;
        row.map(|row| {
            Ok((
                row.try_get("", "task_type")?,
                row.try_get("", "payload_json")?,
                row.try_get("", "attempts")?,
            ))
        })
        .transpose()
    }

    /// Returns the credential id and proxy requirement recorded on `task_id`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn task_binding(
        &self,
        task_id: i64,
    ) -> Result<Option<(Option<String>, bool)>, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 1);
        let row = self
            .db
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT credential_id AS credential_id, require_proxy AS require_proxy \
                     FROM tasks WHERE id = {}",
                    p[0]
                ),
                vec![task_id.into()],
            ))
            .await?;
        row.map(|row| {
            Ok((
                row.try_get("", "credential_id")?,
                row.try_get::<i64>("", "require_proxy")? != 0,
            ))
        })
        .transpose()
    }

    /// Returns the dedupe key of a task, if set.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn task_dedupe_key(&self, task_id: i64) -> Result<Option<String>, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 1);
        let row = self
            .db
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT dedupe_key AS dedupe_key FROM tasks WHERE id = {}",
                    p[0]
                ),
                vec![task_id.into()],
            ))
            .await?;
        Ok(row
            .map(|row| row.try_get("", "dedupe_key"))
            .transpose()?
            .flatten())
    }

    /// Returns the source slug of a task.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn task_source(&self, task_id: i64) -> Result<Option<String>, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 1);
        let row = self
            .db
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!("SELECT source AS source FROM tasks WHERE id = {}", p[0]),
                vec![task_id.into()],
            ))
            .await?;
        Ok(row.map(|row| row.try_get("", "source")).transpose()?)
    }

    /// Returns the task-type string (`list`, `detail_batch`, ...).
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn task_type(&self, task_id: i64) -> Result<Option<String>, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 1);
        let row = self
            .db
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT task_type AS task_type FROM tasks WHERE id = {}",
                    p[0]
                ),
                vec![task_id.into()],
            ))
            .await?;
        Ok(row.map(|row| row.try_get("", "task_type")).transpose()?)
    }

    /// Returns the latest `finished_at` among completed tasks with `dedupe_key`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn last_completed_at(&self, dedupe_key: &str) -> Result<Option<String>, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 1);
        let row = self
            .db
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT MAX(finished_at) AS last_finished FROM tasks \
                     WHERE dedupe_key = {} AND status = 'completed'",
                    p[0]
                ),
                vec![dedupe_key.to_owned().into()],
            ))
            .await?;
        Ok(row
            .map(|row| row.try_get("", "last_finished"))
            .transpose()?
            .flatten())
    }

    /// Clears block cooldown state after a source succeeds cleanly.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn clear_block_cooldown(&self, source: &str) -> Result<(), SeaDbError> {
        let p = placeholders(self.backend(), 1);
        self.exec(
            format!("DELETE FROM block_cooldowns WHERE source = {}", p[0]),
            vec![source.to_owned().into()],
        )
        .await?;
        Ok(())
    }

    /// Returns whether `source` is inside a block cooldown window at `now`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn is_source_in_cooldown(&self, source: &str, now: &str) -> Result<bool, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 2);
        let row = self
            .db
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT cooldown_until AS cooldown_until FROM block_cooldowns \
                     WHERE source = {} AND cooldown_until > {}",
                    p[0], p[1]
                ),
                vec![source.to_owned().into(), now.to_owned().into()],
            ))
            .await?;
        Ok(row.is_some())
    }

    /// Lists recent tasks without filtering.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn list_recent_tasks(&self, limit: usize) -> Result<Vec<TaskListItem>, SeaDbError> {
        self.list_recent_tasks_filtered(limit, None, None).await
    }

    /// Lists recent tasks filtered by status and source slug.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn list_recent_tasks_filtered(
        &self,
        limit: usize,
        status: Option<&str>,
        source: Option<&str>,
    ) -> Result<Vec<TaskListItem>, SeaDbError> {
        let backend = self.backend();
        let mut query = AccountQuery::new(backend);
        if let Some(status) = normalize_task_status_filter(status) {
            query.push_eq("status", status.to_owned());
        }
        if let Some(source) = source
            .map(str::trim)
            .filter(|source| *source != "all" && !source.is_empty())
        {
            query.push_eq("source", source.to_owned());
        }
        let limit_placeholder = query.bind(i64::try_from(limit.clamp(1, 500)).unwrap_or(100));
        let sql = format!(
            "SELECT id AS id, task_type AS task_type, source AS source, status AS status,
                    attempts AS attempts, duration_ms AS duration_ms, last_error AS last_error,
                    error_context_json AS error_context_json, lease_owner AS lease_owner,
                    created_at AS created_at, updated_at AS updated_at,
                    payload_json AS payload_json
             FROM tasks{} ORDER BY id DESC LIMIT {limit_placeholder}",
            query.where_clause()
        );
        let stmt = Statement::from_sql_and_values(backend, sql, query.into_values());
        let rows = self.db.query_all_raw(stmt).await?;
        rows.iter().map(map_task_list_item).collect()
    }

    /// Lists all recorded source block cooldown rows ordered by source.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn list_block_cooldowns(&self) -> Result<Vec<BlockCooldownRow>, SeaDbError> {
        let stmt = Statement::from_string(
            self.backend(),
            "SELECT source AS source, consecutive_blocks AS consecutive_blocks, \
             cooldown_until AS cooldown_until, last_blocked_at AS last_blocked_at \
             FROM block_cooldowns ORDER BY source ASC"
                .to_owned(),
        );
        let rows = self.db.query_all_raw(stmt).await?;
        rows.iter()
            .map(|row| {
                Ok(BlockCooldownRow {
                    source: row.try_get("", "source")?,
                    consecutive_blocks: row.try_get("", "consecutive_blocks")?,
                    cooldown_until: row.try_get("", "cooldown_until")?,
                    last_blocked_at: row.try_get("", "last_blocked_at")?,
                })
            })
            .collect()
    }

    /// Aggregates 1-hour crawl event counts and p50/p95 latencies per source.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn source_risk_stats_1h(
        &self,
    ) -> Result<BTreeMap<String, SourceRiskStats>, SeaDbError> {
        let since = add_seconds_utc(&utc_now_str(), -3_600)?;
        let backend = self.backend();
        let p = placeholders(backend, 1);
        let rows = self
            .db
            .query_all_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT source AS source, outcome AS outcome, \
                     duration_ms AS duration_ms, items_count AS items_count \
                     FROM crawl_events WHERE created_at >= {}",
                    p[0]
                ),
                vec![since.into()],
            ))
            .await?;
        let mut acc: BTreeMap<String, (SourceRiskStats, Vec<f64>)> = BTreeMap::new();
        for row in &rows {
            let source: String = row.try_get("", "source")?;
            let outcome: String = row.try_get("", "outcome")?;
            let duration_ms: i64 = row.try_get("", "duration_ms")?;
            let items_count: i64 = row.try_get("", "items_count")?;
            let entry = acc.entry(source).or_default();
            match outcome.as_str() {
                "ok" => entry.0.ok += 1,
                "blocked" => entry.0.blocked += 1,
                _ => entry.0.errors += 1,
            }
            entry.0.items += u64::try_from(items_count.max(0)).unwrap_or(0);
            if duration_ms > 0 {
                #[allow(clippy::cast_precision_loss)]
                entry.1.push(duration_ms as f64);
            }
        }
        let mut out = BTreeMap::new();
        for (source, (mut stats, mut durations)) in acc {
            if !durations.is_empty() {
                durations.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                let mid = durations.len() / 2;
                let p50 = if durations.len().is_multiple_of(2) {
                    0.5 * (durations[mid - 1] + durations[mid])
                } else {
                    durations[mid]
                };
                let idx95 = (durations.len() * 95)
                    .div_ceil(100)
                    .saturating_sub(1)
                    .min(durations.len() - 1);
                stats.p50_ms = (p50 * 10.0).round() / 10.0;
                stats.p95_ms = (durations[idx95] * 10.0).round() / 10.0;
            }
            out.insert(source, stats);
        }
        Ok(out)
    }
}
