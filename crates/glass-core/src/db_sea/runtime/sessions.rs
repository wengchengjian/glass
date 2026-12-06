//! Runtime sessions, tenant scan quotas, and audit events.

use sea_orm::{ConnectionTrait, DbBackend, Statement};

use super::super::filter::AccountQuery;
use super::super::{SeaDbError, add_seconds_utc, parse_utc_str, placeholders, utc_now_str};
use super::SeaRuntime;
use crate::runtime_models::{
    AuditEventRow, NewAuditEvent, RuntimeSessionRow, TenantActivityRow, TenantScanOutcome,
};

fn map_session(row: &sea_orm::QueryResult) -> Result<RuntimeSessionRow, SeaDbError> {
    Ok(RuntimeSessionRow {
        token_hash: row.try_get("", "token_hash")?,
        user_id: row.try_get("", "user_id")?,
        expires_at: row.try_get("", "expires_at")?,
        last_seen_at: row.try_get("", "last_seen_at")?,
        fingerprint_hash: row.try_get("", "fingerprint_hash")?,
    })
}

fn map_audit_event(row: &sea_orm::QueryResult) -> Result<AuditEventRow, SeaDbError> {
    let meta: String = row.try_get("", "meta")?;
    Ok(AuditEventRow {
        id: row.try_get("", "id")?,
        ts: row.try_get("", "ts")?,
        actor_id: row.try_get("", "actor_id")?,
        actor: row.try_get("", "actor")?,
        role: row.try_get("", "role")?,
        action: row.try_get("", "action")?,
        target: row.try_get("", "target")?,
        ip: row.try_get("", "ip")?,
        device_record: row.try_get("", "device_record")?,
        result: row.try_get("", "result")?,
        meta: serde_json::from_str(&meta).unwrap_or(serde_json::Value::String(meta)),
    })
}

const AUDIT_COLUMNS: &str = "id AS id, ts AS ts, actor_id AS actor_id, actor AS actor, \
    role AS role, action AS action, target AS target, ip AS ip, \
    device_record AS device_record, result AS result, meta AS meta";

impl SeaRuntime {
    /// Persists an HttpOnly session token digest.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn create_session(
        &self,
        token_hash: &str,
        user_id: i64,
        expires_at: &str,
        ip: Option<&str>,
        user_agent: Option<&str>,
    ) -> Result<(), SeaDbError> {
        let p = placeholders(self.backend(), 6);
        self.exec(
            format!(
                "INSERT INTO user_sessions(
                    token_hash, user_id, expires_at, ip, user_agent, created_at, last_seen_at
                 ) VALUES ({}, {}, {}, {}, {}, {}, {})",
                p[0], p[1], p[2], p[3], p[4], p[5], p[5]
            ),
            vec![
                token_hash.to_owned().into(),
                user_id.into(),
                expires_at.to_owned().into(),
                ip.map(str::to_owned).into(),
                user_agent.map(str::to_owned).into(),
                utc_now_str().into(),
            ],
        )
        .await?;
        Ok(())
    }

    /// Resolves a live session as of `now`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn resolve_session_at(
        &self,
        token_hash: &str,
        idle_secs: i64,
        now: &str,
    ) -> Result<Option<RuntimeSessionRow>, SeaDbError> {
        let backend = self.backend();
        let cutoff = add_seconds_utc(now, -idle_secs.max(0))?;
        let p = placeholders(backend, 3);
        let row = self
            .db
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT token_hash AS token_hash, user_id AS user_id, \
                     expires_at AS expires_at, last_seen_at AS last_seen_at, \
                     fingerprint_hash AS fingerprint_hash FROM user_sessions \
                     WHERE token_hash = {} AND expires_at > {} AND last_seen_at > {}",
                    p[0], p[1], p[2]
                ),
                vec![
                    token_hash.to_owned().into(),
                    now.to_owned().into(),
                    cutoff.into(),
                ],
            ))
            .await?;
        row.as_ref().map(map_session).transpose()
    }

    /// Refreshes `last_seen_at` at most once per `stale_secs`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn touch_session(
        &self,
        token_hash: &str,
        stale_secs: i64,
    ) -> Result<bool, SeaDbError> {
        let now = utc_now_str();
        let cutoff = add_seconds_utc(&now, -stale_secs.max(0))?;
        let p = placeholders(self.backend(), 3);
        let rows = self
            .exec(
                format!(
                    "UPDATE user_sessions SET last_seen_at = {} \
                     WHERE token_hash = {} AND last_seen_at < {}",
                    p[0], p[1], p[2]
                ),
                vec![now.into(), token_hash.to_owned().into(), cutoff.into()],
            )
            .await?;
        Ok(rows > 0)
    }

    /// Binds a passive browser fingerprint to a session that has none.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn bind_session_fingerprint(
        &self,
        token_hash: &str,
        fingerprint_hash: &str,
    ) -> Result<bool, SeaDbError> {
        let p = placeholders(self.backend(), 2);
        let rows = self
            .exec(
                format!(
                    "UPDATE user_sessions SET fingerprint_hash = {} \
                     WHERE token_hash = {} AND (fingerprint_hash IS NULL OR fingerprint_hash = '')",
                    p[0], p[1]
                ),
                vec![
                    fingerprint_hash.to_owned().into(),
                    token_hash.to_owned().into(),
                ],
            )
            .await?;
        Ok(rows > 0)
    }

    /// Replaces the fingerprint bound to a session.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn update_session_fingerprint(
        &self,
        token_hash: &str,
        fingerprint_hash: &str,
    ) -> Result<usize, SeaDbError> {
        let p = placeholders(self.backend(), 2);
        let rows = self
            .exec(
                format!(
                    "UPDATE user_sessions SET fingerprint_hash = {} WHERE token_hash = {}",
                    p[0], p[1]
                ),
                vec![
                    fingerprint_hash.to_owned().into(),
                    token_hash.to_owned().into(),
                ],
            )
            .await?;
        Ok(usize::try_from(rows).unwrap_or(0))
    }

    /// Deletes a session token hash on logout.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn delete_session(&self, token_hash: &str) -> Result<(), SeaDbError> {
        let p = placeholders(self.backend(), 1);
        self.exec(
            format!("DELETE FROM user_sessions WHERE token_hash = {}", p[0]),
            vec![token_hash.to_owned().into()],
        )
        .await?;
        Ok(())
    }

    /// Deletes all expired sessions.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn purge_expired_sessions(&self) -> Result<usize, SeaDbError> {
        let p = placeholders(self.backend(), 1);
        let rows = self
            .exec(
                format!("DELETE FROM user_sessions WHERE expires_at <= {}", p[0]),
                vec![utc_now_str().into()],
            )
            .await?;
        Ok(usize::try_from(rows).unwrap_or(0))
    }

    /// Appends one audit row and returns its primary key.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn insert_audit_event(&self, event: &NewAuditEvent<'_>) -> Result<i64, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 10);
        let row = self
            .db
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "INSERT INTO audit_events(
                        ts, actor_id, actor, role, action, target, ip, device_record,
                        result, meta
                     ) VALUES ({}, {}, {}, {}, {}, {}, {}, {}, {}, {}) RETURNING id",
                    p[0], p[1], p[2], p[3], p[4], p[5], p[6], p[7], p[8], p[9]
                ),
                vec![
                    utc_now_str().into(),
                    event.actor_id.into(),
                    event.actor.to_owned().into(),
                    event.role.to_owned().into(),
                    event.action.to_owned().into(),
                    event.target.to_owned().into(),
                    event.ip.to_owned().into(),
                    event.device_record.into(),
                    event.result.to_owned().into(),
                    event.meta.to_owned().into(),
                ],
            ))
            .await?;
        let Some(row) = row else {
            return Err(SeaDbError::Db(sea_orm::DbErr::RecordNotFound(
                "audit insert returned no row".to_owned(),
            )));
        };
        row.try_get("", "id").map_err(Into::into)
    }

    /// Lists newest-first audit rows with optional filters.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn list_audit_events(
        &self,
        limit: usize,
        before_id: Option<i64>,
        action: Option<&str>,
        actor: Option<&str>,
    ) -> Result<Vec<AuditEventRow>, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 4);
        let rows = self
            .db
            .query_all_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT {AUDIT_COLUMNS} FROM audit_events
                     WHERE ({} IS NULL OR id < {0})
                       AND ({} IS NULL OR action = {1})
                       AND ({} IS NULL OR actor = {2})
                     ORDER BY id DESC LIMIT {3}",
                    p[0], p[1], p[2], p[3]
                ),
                vec![
                    before_id.into(),
                    action.map(str::to_owned).into(),
                    actor.map(str::to_owned).into(),
                    i64::try_from(limit.clamp(1, 500)).unwrap_or(100).into(),
                ],
            ))
            .await?;
        rows.iter().map(map_audit_event).collect()
    }

    /// Aggregates tenant-role audit events per actor/action for the last `days`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn tenant_activity(&self, days: i64) -> Result<Vec<TenantActivityRow>, SeaDbError> {
        let cutoff = add_seconds_utc(&utc_now_str(), -86_400 * days.clamp(1, 365))?;
        let backend = self.backend();
        let p = placeholders(backend, 1);
        let rows = self
            .db
            .query_all_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT actor AS actor, action AS action, COUNT(*) AS count, \
                     MAX(ts) AS last_ts FROM audit_events \
                     WHERE role = 'tenant' AND ts >= {} \
                     GROUP BY actor, action ORDER BY COUNT(*) DESC, actor ASC",
                    p[0]
                ),
                vec![cutoff.into()],
            ))
            .await?;
        rows.iter()
            .map(|row| {
                Ok(TenantActivityRow {
                    actor: row.try_get("", "actor")?,
                    action: row.try_get("", "action")?,
                    count: row.try_get("", "count")?,
                    last_ts: row.try_get("", "last_ts")?,
                })
            })
            .collect()
    }

    /// Deletes audit rows older than `retention_days`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn purge_audit_events(&self, retention_days: i64) -> Result<usize, SeaDbError> {
        let cutoff = add_seconds_utc(&utc_now_str(), -86_400 * retention_days.max(1))?;
        let p = placeholders(self.backend(), 1);
        let rows = self
            .exec(
                format!("DELETE FROM audit_events WHERE ts < {}", p[0]),
                vec![cutoff.into()],
            )
            .await?;
        Ok(usize::try_from(rows).unwrap_or(0))
    }

    /// Deletes every session belonging to `user_id`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn delete_user_sessions(&self, user_id: i64) -> Result<usize, SeaDbError> {
        let p = placeholders(self.backend(), 1);
        let rows = self
            .exec(
                format!("DELETE FROM user_sessions WHERE user_id = {}", p[0]),
                vec![user_id.into()],
            )
            .await?;
        Ok(usize::try_from(rows).unwrap_or(0))
    }

    /// Lists audit rows newest-first with offset pagination and multi-field filters.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    #[allow(clippy::too_many_arguments)]
    pub async fn list_audit_events_page(
        &self,
        limit: usize,
        offset: usize,
        actions: &[String],
        actor: Option<&str>,
        role: Option<&str>,
        keyword: Option<&str>,
        days: Option<i64>,
    ) -> Result<(Vec<AuditEventRow>, i64), SeaDbError> {
        let backend = self.backend();
        let mut query = AccountQuery::new(backend);
        if !actions.is_empty() {
            let placeholders: Vec<String> = actions
                .iter()
                .map(|action| query.bind(action.clone()))
                .collect();
            query.push_raw(format!("action IN ({})", placeholders.join(", ")));
        }
        if let Some(actor) = actor.map(str::trim).filter(|value| !value.is_empty()) {
            query.push_eq("actor", actor.to_owned());
        }
        if let Some(role) = role.map(str::trim).filter(|value| !value.is_empty()) {
            query.push_eq("role", role.to_owned());
        }
        if let Some(keyword) = keyword.map(str::trim).filter(|value| !value.is_empty()) {
            let op = query.like_op();
            let pattern = query.bind(format!("%{keyword}%"));
            query.push_raw(format!("(actor {op} {pattern} OR target {op} {pattern})"));
        }
        if let Some(days) = days.filter(|days| *days > 0) {
            let cutoff = add_seconds_utc(&utc_now_str(), -86_400 * days.clamp(1, 3650))?;
            let placeholder = query.bind(cutoff);
            query.push_raw(format!("ts >= {placeholder}"));
        }
        let where_sql = query.where_clause();
        let count_stmt = Statement::from_sql_and_values(
            backend,
            format!("SELECT COUNT(*) AS total FROM audit_events{where_sql}"),
            query.values().to_vec(),
        );
        let total = self
            .db
            .query_one_raw(count_stmt)
            .await?
            .map(|row| row.try_get::<i64>("", "total"))
            .transpose()?
            .unwrap_or(0);
        let limit_placeholder = query.bind(i64::try_from(limit.clamp(1, 500)).unwrap_or(100));
        let offset_placeholder = query.bind(i64::try_from(offset).unwrap_or(0));
        let sql = format!(
            "SELECT {AUDIT_COLUMNS} FROM audit_events{where_sql} \
             ORDER BY id DESC LIMIT {limit_placeholder} OFFSET {offset_placeholder}"
        );
        let stmt = Statement::from_sql_and_values(backend, sql, query.into_values());
        let rows = self.db.query_all_raw(stmt).await?;
        let items: Vec<AuditEventRow> =
            rows.iter().map(map_audit_event).collect::<Result<_, _>>()?;
        Ok((items, total))
    }

    /// Returns the most recent successful `login` audit timestamp per username.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn latest_login_times(
        &self,
        actors: &[String],
    ) -> Result<std::collections::HashMap<String, String>, SeaDbError> {
        if actors.is_empty() {
            return Ok(std::collections::HashMap::new());
        }
        let backend = self.backend();
        let mut query = AccountQuery::new(backend);
        query.push_raw("action = 'login' AND result = 'ok'");
        let placeholders: Vec<String> = actors
            .iter()
            .map(|actor| query.bind(actor.clone()))
            .collect();
        query.push_raw(format!("actor IN ({})", placeholders.join(", ")));
        let sql = format!(
            "SELECT actor AS actor, MAX(ts) AS last_ts FROM audit_events{} GROUP BY actor",
            query.where_clause()
        );
        let stmt = Statement::from_sql_and_values(backend, sql, query.into_values());
        let rows = self.db.query_all_raw(stmt).await?;
        let mut out = std::collections::HashMap::with_capacity(rows.len());
        for row in &rows {
            out.insert(
                row.try_get("", "actor")?,
                row.try_get::<Option<String>>("", "last_ts")?
                    .unwrap_or_default(),
            );
        }
        Ok(out)
    }

    /// Counts live sessions per user.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn active_session_counts(
        &self,
        now: &str,
        idle_secs: i64,
    ) -> Result<Vec<(i64, i64)>, SeaDbError> {
        let cutoff = add_seconds_utc(now, -idle_secs.max(0))?;
        let backend = self.backend();
        let p = placeholders(backend, 2);
        let rows = self
            .db
            .query_all_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT user_id AS user_id, COUNT(*) AS total FROM user_sessions \
                     WHERE expires_at > {} AND last_seen_at > {} GROUP BY user_id",
                    p[0], p[1]
                ),
                vec![now.to_owned().into(), cutoff.into()],
            ))
            .await?;
        rows.iter()
            .map(|row| Ok((row.try_get("", "user_id")?, row.try_get("", "total")?)))
            .collect()
    }

    /// Resolves a live session row via the current time.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn resolve_session(
        &self,
        token_hash: &str,
        idle_secs: i64,
    ) -> Result<Option<RuntimeSessionRow>, SeaDbError> {
        self.resolve_session_at(token_hash, idle_secs, &utc_now_str())
            .await
    }

    /// Records tenant row consumption, rejecting requests that exceed `budget`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn add_tenant_rows(
        &self,
        user_id: i64,
        day: &str,
        rows: i64,
        budget: i64,
    ) -> Result<bool, SeaDbError> {
        if budget <= 0 || rows <= 0 {
            return Ok(true);
        }
        let backend = self.backend();
        let p = placeholders(backend, 4);
        let sql = if backend == DbBackend::Postgres {
            format!(
                "INSERT INTO tenant_row_usage(user_id, day, rows)
                 SELECT {0}::bigint, {1}::text, {2}::bigint WHERE {2} <= {3}
                 ON CONFLICT(user_id, day) DO UPDATE
                 SET rows = tenant_row_usage.rows + excluded.rows
                 WHERE tenant_row_usage.rows + excluded.rows <= {3}",
                p[0], p[1], p[2], p[3]
            )
        } else {
            format!(
                "INSERT INTO tenant_row_usage(user_id, day, rows)
                 SELECT {0}, {1}, {2} WHERE {2} <= {3}
                 ON CONFLICT(user_id, day) DO UPDATE
                 SET rows = tenant_row_usage.rows + excluded.rows
                 WHERE tenant_row_usage.rows + excluded.rows <= {3}",
                p[0], p[1], p[2], p[3]
            )
        };
        let changed = self
            .exec(
                sql,
                vec![
                    user_id.into(),
                    day.to_owned().into(),
                    rows.into(),
                    budget.into(),
                ],
            )
            .await?;
        Ok(changed > 0)
    }

    /// Returns the remaining scan-pattern cooldown for a tenant.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn tenant_scan_cooldown(
        &self,
        user_id: i64,
        day: &str,
    ) -> Result<Option<i64>, SeaDbError> {
        let now = utc_now_str();
        let now_epoch = parse_utc_str(&now)?.timestamp();
        let backend = self.backend();
        let p = placeholders(backend, 3);
        let row = self
            .db
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT cooldown_until AS cooldown_until FROM tenant_scan_stats \
                     WHERE user_id = {} AND day = {} AND cooldown_until IS NOT NULL \
                       AND cooldown_until > {}",
                    p[0], p[1], p[2]
                ),
                vec![user_id.into(), day.to_owned().into(), now.into()],
            ))
            .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let cooldown_until: String = row.try_get("", "cooldown_until")?;
        let remaining = parse_utc_str(&cooldown_until)?.timestamp() - now_epoch;
        Ok((remaining > 0).then_some(remaining))
    }

    /// Updates tenant scan heuristics and flags a sustained sequential-page burst.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    #[allow(clippy::too_many_arguments)]
    pub async fn record_tenant_scan(
        &self,
        user_id: i64,
        day: &str,
        offset: i64,
        size: i64,
        rows: i64,
        sequential_limit: i64,
        cooldown_secs: i64,
    ) -> Result<TenantScanOutcome, SeaDbError> {
        let backend = self.backend();
        let now = utc_now_str();
        let window_cutoff = add_seconds_utc(&now, -120)?;
        let p = placeholders(backend, 3);
        let existing = self
            .db
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT pages AS pages, rows AS rows, sequential AS sequential, \
                     max_offset AS max_offset, last_offset AS last_offset, \
                     last_size AS last_size, \
                     CAST(CASE WHEN last_seen >= {} THEN 1 ELSE 0 END AS BIGINT) AS recent \
                     FROM tenant_scan_stats WHERE user_id = {} AND day = {}",
                    p[0], p[1], p[2]
                ),
                vec![window_cutoff.into(), user_id.into(), day.to_owned().into()],
            ))
            .await?;
        let (pages, total_rows, sequential, max_offset, last_offset, last_size, recent) =
            match &existing {
                Some(row) => (
                    row.try_get::<i64>("", "pages")?,
                    row.try_get::<i64>("", "rows")?,
                    row.try_get::<i64>("", "sequential")?,
                    row.try_get::<i64>("", "max_offset")?,
                    row.try_get::<i64>("", "last_offset")?,
                    row.try_get::<i64>("", "last_size")?,
                    row.try_get::<i64>("", "recent")? != 0,
                ),
                None => (0, 0, 0, 0, -1, 0, false),
            };
        let fresh = existing.is_none() || !recent;
        let pages = pages + 1;
        let total_rows = total_rows + rows;
        let max_offset = max_offset.max(offset);
        let sequential = if fresh {
            1
        } else if offset > last_offset && offset == last_offset + last_size.max(1) {
            sequential + 1
        } else {
            0
        };
        let flagged = sequential_limit > 0 && sequential == sequential_limit;
        let cooldown_until = if flagged {
            Some(add_seconds_utc(&now, cooldown_secs.max(0))?)
        } else {
            None
        };
        let p = placeholders(backend, 10);
        self.exec(
            format!(
                "INSERT INTO tenant_scan_stats(
                    user_id, day, pages, rows, sequential, max_offset,
                    last_offset, last_size, last_seen, cooldown_until
                 ) VALUES ({}, {}, {}, {}, {}, {}, {}, {}, {}, {})
                 ON CONFLICT(user_id, day) DO UPDATE SET
                    pages = excluded.pages,
                    rows = excluded.rows,
                    sequential = excluded.sequential,
                    max_offset = excluded.max_offset,
                    last_offset = excluded.last_offset,
                    last_size = excluded.last_size,
                    last_seen = excluded.last_seen,
                    cooldown_until = CASE
                        WHEN excluded.cooldown_until IS NOT NULL THEN excluded.cooldown_until
                        ELSE tenant_scan_stats.cooldown_until END",
                p[0], p[1], p[2], p[3], p[4], p[5], p[6], p[7], p[8], p[9]
            ),
            vec![
                user_id.into(),
                day.to_owned().into(),
                pages.into(),
                total_rows.into(),
                sequential.into(),
                max_offset.into(),
                offset.into(),
                size.into(),
                now.into(),
                cooldown_until.into(),
            ],
        )
        .await?;
        Ok(TenantScanOutcome {
            flagged,
            cooldown_secs: if flagged { cooldown_secs.max(0) } else { 0 },
            pages,
            rows: total_rows,
            max_offset,
        })
    }
}
