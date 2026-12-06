//! Runtime hosts, workers, proxy leases, telemetry, and scheduler metrics.

use glass_proto::{
    HostHeartbeat, HostRegistration, NodeStatus, TaskStatus, WorkerHeartbeat, WorkerRegistration,
};
use sea_orm::{ConnectionTrait, DbBackend, Statement, TransactionTrait};

use super::super::{
    SeaDbError, add_seconds_utc, floor_timeline_bucket, parse_utc_str, placeholders,
    timeline_bucket_minutes, timeline_label, utc_now_str,
};
use super::{SeaRuntime, greatest2};
use crate::runtime_models::{CrawlEventRow, HostRow, ProxyLeaseRow, QueueSummary, WorkerRow};

/// Truncates a `YYYY-MM-DD HH:MM:SS` timestamp to its minute bucket.
fn minute_bucket(created_at: &str) -> String {
    if created_at.len() >= 16 {
        format!("{}:00", &created_at[..16])
    } else {
        created_at.to_owned()
    }
}

/// Folds missing attribution to `unknown`; the aggregate key must never be NULL.
fn minute_key(value: Option<&str>) -> &str {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("unknown")
}

fn map_host(row: &sea_orm::QueryResult) -> Result<HostRow, SeaDbError> {
    Ok(HostRow {
        host_id: row.try_get("", "host_id")?,
        name: row.try_get("", "name")?,
        platform: row.try_get("", "platform")?,
        version: row.try_get("", "version")?,
        min_workers: u32::try_from(row.try_get::<i64>("", "min_workers")?.max(0)).unwrap_or(0),
        max_workers: u32::try_from(row.try_get::<i64>("", "max_workers")?.max(0)).unwrap_or(0),
        active_workers: u32::try_from(row.try_get::<i64>("", "active_workers")?.max(0))
            .unwrap_or(0),
        cpu_percent: row.try_get("", "cpu_percent")?,
        mem_used_mb: row.try_get("", "mem_used_mb")?,
        mem_total_mb: row.try_get("", "mem_total_mb")?,
        mem_avail_mb: row.try_get("", "mem_avail_mb")?,
        disk_percent: row.try_get("", "disk_percent")?,
        battery_level: row
            .try_get::<Option<i64>>("", "battery_level")?
            .and_then(|level| u8::try_from(level.clamp(0, 100)).ok()),
        battery_charging: row
            .try_get::<Option<i64>>("", "battery_charging")?
            .map(|value| value != 0),
        status: row.try_get("", "status")?,
        last_heartbeat: row.try_get("", "last_heartbeat")?,
        machine_id: row.try_get("", "machine_id")?,
    })
}

fn map_worker(row: &sea_orm::QueryResult) -> Result<WorkerRow, SeaDbError> {
    Ok(WorkerRow {
        worker_id: row.try_get("", "worker_id")?,
        host_id: row.try_get("", "host_id")?,
        name: row.try_get("", "name")?,
        platform: row.try_get("", "platform")?,
        version: row.try_get("", "version")?,
        supported_sources_json: row.try_get("", "supported_sources_json")?,
        capacity: u32::try_from(row.try_get::<i64>("", "capacity")?.max(0)).unwrap_or(0),
        max_capacity: u32::try_from(row.try_get::<i64>("", "max_capacity")?.max(0)).unwrap_or(0),
        active_tasks: u32::try_from(row.try_get::<i64>("", "active_tasks")?.max(0)).unwrap_or(0),
        cpu_percent: row.try_get("", "cpu_percent")?,
        mem_used_mb: row.try_get("", "mem_used_mb")?,
        mem_total_mb: row.try_get("", "mem_total_mb")?,
        mem_avail_mb: row.try_get("", "mem_avail_mb")?,
        proc_cpu: row.try_get("", "proc_cpu")?,
        proc_mem_mb: row.try_get("", "proc_mem_mb")?,
        browser_awake: row.try_get::<i64>("", "browser_awake")? != 0,
        status: row.try_get("", "status")?,
        node_type: row.try_get("", "node_type")?,
        ephemeral: row.try_get::<i64>("", "ephemeral")? != 0,
        last_heartbeat: row.try_get("", "last_heartbeat")?,
    })
}

impl SeaRuntime {
    /// Reads a worker's persisted role (`worker`/`storage`).
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn worker_node_type(&self, worker_id: &str) -> Result<Option<String>, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 1);
        let row = self
            .db
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT node_type AS node_type FROM workers WHERE worker_id = {}",
                    p[0]
                ),
                vec![worker_id.to_owned().into()],
            ))
            .await?;
        Ok(row.map(|row| row.try_get("", "node_type")).transpose()?)
    }

    /// Sets a worker's role; returns whether the worker exists.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn set_worker_node_type(
        &self,
        worker_id: &str,
        node_type: &str,
    ) -> Result<bool, SeaDbError> {
        let p = placeholders(self.backend(), 2);
        let rows = self
            .exec(
                format!(
                    "UPDATE workers SET node_type = {} WHERE worker_id = {}",
                    p[0], p[1]
                ),
                vec![node_type.to_owned().into(), worker_id.to_owned().into()],
            )
            .await?;
        Ok(rows > 0)
    }

    /// Updates a worker's availability status.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn set_worker_status(
        &self,
        worker_id: &str,
        status: NodeStatus,
    ) -> Result<(), SeaDbError> {
        let p = placeholders(self.backend(), 2);
        self.exec(
            format!(
                "UPDATE workers SET status = {} WHERE worker_id = {}",
                p[0], p[1]
            ),
            vec![
                status.as_str().to_owned().into(),
                worker_id.to_owned().into(),
            ],
        )
        .await?;
        Ok(())
    }

    /// Updates a worker's status only when `conn_id` still owns the row.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn set_worker_status_if_conn(
        &self,
        worker_id: &str,
        status: NodeStatus,
        conn_id: &str,
    ) -> Result<bool, SeaDbError> {
        let p = placeholders(self.backend(), 3);
        let rows = self
            .exec(
                format!(
                    "UPDATE workers SET status = {} WHERE worker_id = {} AND conn_id = {}",
                    p[0], p[1], p[2]
                ),
                vec![
                    status.as_str().to_owned().into(),
                    worker_id.to_owned().into(),
                    conn_id.to_owned().into(),
                ],
            )
            .await?;
        Ok(rows > 0)
    }

    /// Updates a host's availability status.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn set_host_status(
        &self,
        host_id: &str,
        status: NodeStatus,
    ) -> Result<(), SeaDbError> {
        let p = placeholders(self.backend(), 2);
        self.exec(
            format!(
                "UPDATE hosts SET status = {} WHERE host_id = {}",
                p[0], p[1]
            ),
            vec![status.as_str().to_owned().into(), host_id.to_owned().into()],
        )
        .await?;
        Ok(())
    }

    /// Updates a host's status only when `conn_id` still owns the row.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn set_host_status_if_conn(
        &self,
        host_id: &str,
        status: NodeStatus,
        conn_id: &str,
    ) -> Result<bool, SeaDbError> {
        let p = placeholders(self.backend(), 3);
        let rows = self
            .exec(
                format!(
                    "UPDATE hosts SET status = {} WHERE host_id = {} AND conn_id = {}",
                    p[0], p[1], p[2]
                ),
                vec![
                    status.as_str().to_owned().into(),
                    host_id.to_owned().into(),
                    conn_id.to_owned().into(),
                ],
            )
            .await?;
        Ok(rows > 0)
    }

    /// Lists all known host daemons ordered by `host_id`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn list_hosts(&self) -> Result<Vec<HostRow>, SeaDbError> {
        let stmt = Statement::from_string(
            self.backend(),
            "SELECT host_id AS host_id, name AS name, platform AS platform, \
             version AS version, min_workers AS min_workers, max_workers AS max_workers, \
             active_workers AS active_workers, cpu_percent AS cpu_percent, \
             mem_used_mb AS mem_used_mb, mem_total_mb AS mem_total_mb, \
             mem_avail_mb AS mem_avail_mb, disk_percent AS disk_percent, \
             battery_level AS battery_level, battery_charging AS battery_charging, \
             status AS status, last_heartbeat AS last_heartbeat, machine_id AS machine_id \
             FROM hosts ORDER BY host_id ASC"
                .to_owned(),
        );
        let rows = self.db.query_all_raw(stmt).await?;
        rows.iter().map(map_host).collect()
    }

    /// Lists all known logical workers ordered by `worker_id`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn list_workers(&self) -> Result<Vec<WorkerRow>, SeaDbError> {
        let stmt = Statement::from_string(
            self.backend(),
            "SELECT worker_id AS worker_id, host_id AS host_id, name AS name, \
             platform AS platform, version AS version, \
             supported_sources_json AS supported_sources_json, capacity AS capacity, \
             max_capacity AS max_capacity, active_tasks AS active_tasks, \
             cpu_percent AS cpu_percent, mem_used_mb AS mem_used_mb, \
             mem_total_mb AS mem_total_mb, mem_avail_mb AS mem_avail_mb, \
             proc_cpu AS proc_cpu, proc_mem_mb AS proc_mem_mb, \
             browser_awake AS browser_awake, status AS status, node_type AS node_type, \
             ephemeral AS ephemeral, last_heartbeat AS last_heartbeat \
             FROM workers ORDER BY worker_id ASC"
                .to_owned(),
        );
        let rows = self.db.query_all_raw(stmt).await?;
        rows.iter().map(map_worker).collect()
    }

    /// Lists proxy leases that have not expired yet.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn list_proxy_leases(&self) -> Result<Vec<ProxyLeaseRow>, SeaDbError> {
        let backend = self.backend();
        let now = utc_now_str();
        let now_epoch = parse_utc_str(&now)?.timestamp();
        let p = placeholders(backend, 1);
        let rows = self
            .db
            .query_all_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT proxy_key AS proxy_key, worker_id AS worker_id, source AS source, \
                     leased_at AS leased_at, expires_at AS expires_at, ttl_secs AS ttl_secs, \
                     exclusive AS exclusive FROM proxy_leases \
                     WHERE expires_at > {} ORDER BY source, worker_id",
                    p[0]
                ),
                vec![now.into()],
            ))
            .await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            let expires_at: String = row.try_get("", "expires_at")?;
            let remaining = parse_utc_str(&expires_at)?.timestamp() - now_epoch;
            out.push(ProxyLeaseRow {
                proxy_key: row.try_get("", "proxy_key")?,
                worker_id: row.try_get("", "worker_id")?,
                source: row.try_get("", "source")?,
                leased_at: row.try_get("", "leased_at")?,
                expires_at,
                ttl_secs: u32::try_from(row.try_get::<i64>("", "ttl_secs")?.max(0)).unwrap_or(60),
                remaining_secs: remaining,
                exclusive: row.try_get::<i64>("", "exclusive")? != 0,
            });
        }
        Ok(out)
    }

    /// Drops every proxy lease using `egress`; returns removed rows.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn delete_proxy_leases_by_egress(&self, egress: &str) -> Result<usize, SeaDbError> {
        let backend = self.backend();
        let op = if backend == DbBackend::Postgres {
            "ILIKE"
        } else {
            "LIKE"
        };
        let p = placeholders(backend, 1);
        let rows = self
            .exec(
                format!("DELETE FROM proxy_leases WHERE proxy_key {op} {}", p[0]),
                vec![format!("%:{egress}").into()],
            )
            .await?;
        Ok(usize::try_from(rows).unwrap_or(0))
    }

    /// Registers or refreshes a host row.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn upsert_host(&self, host: &HostRegistration) -> Result<(), SeaDbError> {
        self.upsert_host_with_conn(host, "").await
    }

    /// Registers or refreshes a host row and records its connection id.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn upsert_host_with_conn(
        &self,
        host: &HostRegistration,
        conn_id: &str,
    ) -> Result<(), SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 9);
        let now = utc_now_str();
        self.exec(
            format!(
                "INSERT INTO hosts(
                    host_id, name, platform, version, min_workers, max_workers,
                    active_workers, status, last_heartbeat, registered_at, machine_id, conn_id
                 ) VALUES ({}, {}, {}, {}, {}, {}, 0, 'online', {}, {}, {}, {})
                 ON CONFLICT(host_id) DO UPDATE SET
                    name = excluded.name,
                    platform = excluded.platform,
                    version = excluded.version,
                    min_workers = excluded.min_workers,
                    max_workers = excluded.max_workers,
                    status = 'online',
                    last_heartbeat = excluded.last_heartbeat,
                    machine_id = excluded.machine_id,
                    conn_id = excluded.conn_id",
                p[0], p[1], p[2], p[3], p[4], p[5], p[6], p[6], p[7], p[8]
            ),
            vec![
                host.host_id.as_str().to_owned().into(),
                host.name.clone().into(),
                host.platform.clone().into(),
                host.version.clone().into(),
                i64::from(host.min_workers).into(),
                i64::from(host.max_workers).into(),
                now.clone().into(),
                host.machine_id.clone().into(),
                conn_id.to_owned().into(),
            ],
        )
        .await?;
        Ok(())
    }

    /// Registers or refreshes a logical worker.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn upsert_worker(&self, worker: &WorkerRegistration) -> Result<(), SeaDbError> {
        self.upsert_worker_with_conn(worker, "").await
    }

    /// Registers or refreshes a worker and records its connection id.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn upsert_worker_with_conn(
        &self,
        worker: &WorkerRegistration,
        conn_id: &str,
    ) -> Result<(), SeaDbError> {
        let backend = self.backend();
        let now = utc_now_str();
        let sources_json =
            serde_json::to_string(&worker.supported_sources).unwrap_or_else(|_| "[]".to_owned());
        let p = placeholders(backend, 11);
        let tx = self.db.begin().await?;
        tx.execute_raw(Statement::from_sql_and_values(
            backend,
            format!(
                "INSERT INTO workers(
                    worker_id, host_id, name, platform, version, supported_sources_json,
                    capacity, max_capacity, active_tasks, browser_awake, node_type,
                    ephemeral, status, last_heartbeat, registered_at, conn_id
                 ) VALUES ({}, {}, {}, {}, {}, {}, {}, {}, 0, 0, 'worker', {}, 'online', {}, {}, {})
                 ON CONFLICT(worker_id) DO UPDATE SET
                    host_id = excluded.host_id,
                    name = excluded.name,
                    platform = excluded.platform,
                    version = excluded.version,
                    supported_sources_json = excluded.supported_sources_json,
                    capacity = excluded.capacity,
                    max_capacity = excluded.max_capacity,
                    ephemeral = excluded.ephemeral,
                    status = 'online',
                    last_heartbeat = excluded.last_heartbeat,
                    conn_id = excluded.conn_id",
                p[0], p[1], p[2], p[3], p[4], p[5], p[6], p[7], p[8], p[9], p[9], p[10]
            ),
            vec![
                worker.worker_id.as_str().to_owned().into(),
                worker.host_id.as_str().to_owned().into(),
                worker.name.clone().into(),
                worker.platform.clone().into(),
                worker.version.clone().into(),
                sources_json.into(),
                i64::from(worker.capacity).into(),
                i64::from(worker.max_capacity).into(),
                i64::from(worker.ephemeral).into(),
                now.clone().into(),
                conn_id.to_owned().into(),
            ],
        ))
        .await?;
        let p = placeholders(backend, 2);
        tx.execute_raw(Statement::from_sql_and_values(
            backend,
            format!(
                "UPDATE credential_bindings SET last_heartbeat = {} WHERE worker_id = {}",
                p[0], p[1]
            ),
            vec![now.into(), worker.worker_id.as_str().to_owned().into()],
        ))
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Deletes a worker row plus its credential bindings and proxy leases.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn delete_worker(&self, worker_id: &str) -> Result<bool, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 1);
        let tx = self.db.begin().await?;
        for table in ["credential_bindings", "proxy_leases"] {
            tx.execute_raw(Statement::from_sql_and_values(
                backend,
                format!("DELETE FROM {table} WHERE worker_id = {}", p[0]),
                vec![worker_id.to_owned().into()],
            ))
            .await?;
        }
        let removed = tx
            .execute_raw(Statement::from_sql_and_values(
                backend,
                format!("DELETE FROM workers WHERE worker_id = {}", p[0]),
                vec![worker_id.to_owned().into()],
            ))
            .await?
            .rows_affected();
        tx.commit().await?;
        Ok(removed > 0)
    }

    /// Deletes a host with all workers, bindings, and leases it owns.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn delete_host(&self, host_id: &str) -> Result<bool, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 1);
        let tx = self.db.begin().await?;
        for statement in [
            "DELETE FROM credential_bindings WHERE worker_id IN \
             (SELECT worker_id FROM workers WHERE host_id = {0})",
            "DELETE FROM proxy_leases WHERE worker_id IN \
             (SELECT worker_id FROM workers WHERE host_id = {0})",
            "DELETE FROM workers WHERE host_id = {0}",
        ] {
            tx.execute_raw(Statement::from_sql_and_values(
                backend,
                statement.replace("{0}", &p[0]),
                vec![host_id.to_owned().into()],
            ))
            .await?;
        }
        let removed = tx
            .execute_raw(Statement::from_sql_and_values(
                backend,
                format!("DELETE FROM hosts WHERE host_id = {}", p[0]),
                vec![host_id.to_owned().into()],
            ))
            .await?
            .rows_affected();
        tx.commit().await?;
        Ok(removed > 0)
    }

    /// Updates host heartbeat telemetry.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn update_host_heartbeat(&self, hb: &HostHeartbeat) -> Result<(), SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 10);
        self.exec(
            format!(
                "UPDATE hosts SET active_workers = {}, cpu_percent = {}, mem_used_mb = {}, \
                 mem_total_mb = {}, mem_avail_mb = {}, disk_percent = {}, battery_level = {}, \
                 battery_charging = {}, status = 'online', last_heartbeat = {} \
                 WHERE host_id = {}",
                p[0], p[1], p[2], p[3], p[4], p[5], p[6], p[7], p[8], p[9]
            ),
            vec![
                i64::from(hb.active_workers).into(),
                hb.metrics.cpu_percent.map(f64::from).into(),
                hb.metrics.mem_used_mb.map(f64::from).into(),
                hb.metrics.mem_total_mb.map(f64::from).into(),
                hb.metrics.mem_avail_mb.map(f64::from).into(),
                hb.disk_percent.map(f64::from).into(),
                hb.battery_level.map(i64::from).into(),
                hb.battery_charging.map(i64::from).into(),
                utc_now_str().into(),
                hb.host_id.as_str().to_owned().into(),
            ],
        )
        .await?;
        Ok(())
    }

    /// Updates worker heartbeat telemetry, bindings, and proxy leases.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn update_worker_heartbeat(&self, hb: &WorkerHeartbeat) -> Result<(), SeaDbError> {
        let backend = self.backend();
        let now = utc_now_str();
        let tx = self.db.begin().await?;
        let p = placeholders(backend, 10);
        tx.execute_raw(Statement::from_sql_and_values(
            backend,
            format!(
                "UPDATE workers SET capacity = {}, max_capacity = {}, active_tasks = {}, \
                 cpu_percent = {}, mem_used_mb = {}, mem_total_mb = {}, mem_avail_mb = {}, \
                 browser_awake = {}, \
                 status = CASE WHEN status = 'draining' THEN status ELSE 'online' END, \
                 last_heartbeat = {} WHERE worker_id = {}",
                p[0], p[1], p[2], p[3], p[4], p[5], p[6], p[7], p[8], p[9]
            ),
            vec![
                i64::from(hb.metrics.capacity).into(),
                i64::from(hb.metrics.max_capacity).into(),
                i64::from(hb.metrics.active_tasks).into(),
                hb.metrics.cpu_percent.map(f64::from).into(),
                hb.metrics.mem_used_mb.map(f64::from).into(),
                hb.metrics.mem_total_mb.map(f64::from).into(),
                hb.metrics.mem_avail_mb.map(f64::from).into(),
                i64::from(hb.browser_awake).into(),
                now.clone().into(),
                hb.worker_id.as_str().to_owned().into(),
            ],
        ))
        .await?;
        let p = placeholders(backend, 2);
        tx.execute_raw(Statement::from_sql_and_values(
            backend,
            format!(
                "UPDATE credential_bindings SET last_heartbeat = {} WHERE worker_id = {}",
                p[0], p[1]
            ),
            vec![now.clone().into(), hb.worker_id.as_str().to_owned().into()],
        ))
        .await?;
        let dp = placeholders(backend, 1);
        tx.execute_raw(Statement::from_sql_and_values(
            backend,
            format!("DELETE FROM proxy_leases WHERE worker_id = {}", dp[0]),
            vec![hb.worker_id.as_str().to_owned().into()],
        ))
        .await?;
        if !hb.proxy_leases.is_empty() {
            let p = placeholders(backend, 7);
            for lease in &hb.proxy_leases {
                let expires_at = add_seconds_utc(
                    &now,
                    i64::try_from(lease.remaining_secs).unwrap_or(i64::MAX),
                )?;
                tx.execute_raw(Statement::from_sql_and_values(
                    backend,
                    format!(
                        "INSERT INTO proxy_leases(
                            proxy_key, worker_id, source, leased_at, expires_at, ttl_secs, exclusive
                         ) VALUES ({}, {}, {}, {}, {}, {}, {})
                         ON CONFLICT(proxy_key) DO UPDATE SET
                            worker_id = excluded.worker_id,
                            source = excluded.source,
                            leased_at = excluded.leased_at,
                            expires_at = excluded.expires_at,
                            ttl_secs = excluded.ttl_secs,
                            exclusive = excluded.exclusive",
                        p[0], p[1], p[2], p[3], p[4], p[5], p[6]
                    ),
                    vec![
                        format!("{}:{}", lease.source, lease.egress).into(),
                        hb.worker_id.as_str().to_owned().into(),
                        lease.source.clone().into(),
                        now.clone().into(),
                        expires_at.into(),
                        i64::try_from(lease.ttl_secs).unwrap_or(i64::MAX).into(),
                        i64::from(lease.exclusive).into(),
                    ],
                ))
                .await?;
            }
        }
        tx.commit().await?;
        Ok(())
    }

    /// Flushes coalesced heartbeats, worker metrics, and crawl events in one transaction.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn flush_telemetry_batch(
        &self,
        host_hbs: &[HostHeartbeat],
        worker_hbs: &[WorkerHeartbeat],
        events: &[CrawlEventRow],
        proxy_events: &[crate::runtime_models::ProxyFetchEvent],
    ) -> Result<usize, SeaDbError> {
        if host_hbs.is_empty()
            && worker_hbs.is_empty()
            && events.is_empty()
            && proxy_events.is_empty()
        {
            return Ok(0);
        }
        let backend = self.backend();
        let now = utc_now_str();
        let tx = self.db.begin().await?;
        let mut applied = 0usize;
        if !host_hbs.is_empty() {
            let p = placeholders(backend, 10);
            for hb in host_hbs {
                applied += usize::try_from(
                    tx.execute_raw(Statement::from_sql_and_values(
                        backend,
                        format!(
                            "UPDATE hosts SET active_workers = {}, cpu_percent = {}, \
                             mem_used_mb = {}, mem_total_mb = {}, mem_avail_mb = {}, \
                             disk_percent = {}, battery_level = {}, battery_charging = {}, \
                             last_heartbeat = {} WHERE host_id = {} AND status != 'offline'",
                            p[0], p[1], p[2], p[3], p[4], p[5], p[6], p[7], p[8], p[9]
                        ),
                        vec![
                            i64::from(hb.active_workers).into(),
                            hb.metrics.cpu_percent.map(f64::from).into(),
                            hb.metrics.mem_used_mb.map(f64::from).into(),
                            hb.metrics.mem_total_mb.map(f64::from).into(),
                            hb.metrics.mem_avail_mb.map(f64::from).into(),
                            hb.disk_percent.map(f64::from).into(),
                            hb.battery_level.map(i64::from).into(),
                            hb.battery_charging.map(i64::from).into(),
                            now.clone().into(),
                            hb.host_id.as_str().to_owned().into(),
                        ],
                    ))
                    .await?
                    .rows_affected(),
                )
                .unwrap_or(0);
            }
        }
        if !worker_hbs.is_empty() {
            let wp = placeholders(backend, 12);
            let bp = placeholders(backend, 2);
            let mp = placeholders(backend, 6);
            let lp = placeholders(backend, 7);
            for hb in worker_hbs {
                applied += usize::try_from(
                    tx.execute_raw(Statement::from_sql_and_values(
                        backend,
                        format!(
                            "UPDATE workers SET capacity = {}, max_capacity = {}, \
                             active_tasks = {}, cpu_percent = {}, mem_used_mb = {}, \
                             mem_total_mb = {}, mem_avail_mb = {}, proc_cpu = {}, \
                             proc_mem_mb = {}, browser_awake = {}, last_heartbeat = {} \
                             WHERE worker_id = {} AND status != 'offline'",
                            wp[0],
                            wp[1],
                            wp[2],
                            wp[3],
                            wp[4],
                            wp[5],
                            wp[6],
                            wp[7],
                            wp[8],
                            wp[9],
                            wp[10],
                            wp[11]
                        ),
                        vec![
                            i64::from(hb.metrics.capacity).into(),
                            i64::from(hb.metrics.max_capacity).into(),
                            i64::from(hb.metrics.active_tasks).into(),
                            hb.metrics.cpu_percent.map(f64::from).into(),
                            hb.metrics.mem_used_mb.map(f64::from).into(),
                            hb.metrics.mem_total_mb.map(f64::from).into(),
                            hb.metrics.mem_avail_mb.map(f64::from).into(),
                            hb.metrics.proc_cpu.map(f64::from).into(),
                            hb.metrics.proc_mem_mb.map(f64::from).into(),
                            i64::from(hb.browser_awake).into(),
                            now.clone().into(),
                            hb.worker_id.as_str().to_owned().into(),
                        ],
                    ))
                    .await?
                    .rows_affected(),
                )
                .unwrap_or(0);
                tx.execute_raw(Statement::from_sql_and_values(
                    backend,
                    format!(
                        "UPDATE credential_bindings SET last_heartbeat = {} WHERE worker_id = {}",
                        bp[0], bp[1]
                    ),
                    vec![now.clone().into(), hb.worker_id.as_str().to_owned().into()],
                ))
                .await?;
                applied += usize::try_from(
                    tx.execute_raw(Statement::from_sql_and_values(
                        backend,
                        format!(
                            "INSERT INTO worker_metrics(
                                worker_id, cpu_percent, mem_used_mb, mem_total_mb,
                                active_tasks, created_at
                             ) VALUES ({}, {}, {}, {}, {}, {})",
                            mp[0], mp[1], mp[2], mp[3], mp[4], mp[5]
                        ),
                        vec![
                            hb.worker_id.as_str().to_owned().into(),
                            hb.metrics.cpu_percent.map(f64::from).into(),
                            hb.metrics.mem_used_mb.map(f64::from).into(),
                            hb.metrics.mem_total_mb.map(f64::from).into(),
                            i64::from(hb.metrics.active_tasks).into(),
                            now.clone().into(),
                        ],
                    ))
                    .await?
                    .rows_affected(),
                )
                .unwrap_or(0);
                let dp = placeholders(backend, 1);
                tx.execute_raw(Statement::from_sql_and_values(
                    backend,
                    format!("DELETE FROM proxy_leases WHERE worker_id = {}", dp[0]),
                    vec![hb.worker_id.as_str().to_owned().into()],
                ))
                .await?;
                for lease in &hb.proxy_leases {
                    let expires_at = add_seconds_utc(
                        &now,
                        i64::try_from(lease.remaining_secs).unwrap_or(i64::MAX),
                    )?;
                    tx.execute_raw(Statement::from_sql_and_values(
                        backend,
                        format!(
                            "INSERT INTO proxy_leases(
                                proxy_key, worker_id, source, leased_at, expires_at,
                                ttl_secs, exclusive
                             ) VALUES ({}, {}, {}, {}, {}, {}, {})
                             ON CONFLICT(proxy_key) DO UPDATE SET
                                worker_id = excluded.worker_id,
                                source = excluded.source,
                                leased_at = excluded.leased_at,
                                expires_at = excluded.expires_at,
                                ttl_secs = excluded.ttl_secs,
                                exclusive = excluded.exclusive",
                            lp[0], lp[1], lp[2], lp[3], lp[4], lp[5], lp[6]
                        ),
                        vec![
                            format!("{}:{}", lease.source, lease.egress).into(),
                            hb.worker_id.as_str().to_owned().into(),
                            lease.source.clone().into(),
                            now.clone().into(),
                            expires_at.into(),
                            i64::try_from(lease.ttl_secs).unwrap_or(i64::MAX).into(),
                            i64::from(lease.exclusive).into(),
                        ],
                    ))
                    .await?;
                }
            }
        }
        if !events.is_empty() {
            let p = placeholders(backend, 15);
            for event in events {
                applied += usize::try_from(
                    tx.execute_raw(Statement::from_sql_and_values(
                        backend,
                        format!(
                            "INSERT INTO crawl_events(
                                source, task_type, game_id, worker_id, outcome,
                                duration_ms, items_count, retry_after_secs,
                                lease_id, egress, experiment_arm, ceiling_interval_ms,
                                raw_pages, valid_pages, created_at
                             ) VALUES ({}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {})",
                            p[0],
                            p[1],
                            p[2],
                            p[3],
                            p[4],
                            p[5],
                            p[6],
                            p[7],
                            p[8],
                            p[9],
                            p[10],
                            p[11],
                            p[12],
                            p[13],
                            p[14]
                        ),
                        vec![
                            event.source.clone().into(),
                            event.task_type.clone().into(),
                            event.game_id.clone().into(),
                            event.worker_id.clone().into(),
                            event.outcome.clone().into(),
                            i64::try_from(event.duration_ms).unwrap_or(i64::MAX).into(),
                            i64::from(event.items_count).into(),
                            i64::try_from(event.retry_after_secs)
                                .unwrap_or(i64::MAX)
                                .into(),
                            event.lease_id.clone().into(),
                            event.egress.clone().into(),
                            event.experiment_arm.clone().into(),
                            event
                                .ceiling_interval_ms
                                .map(|ms| i64::try_from(ms).unwrap_or(i64::MAX))
                                .into(),
                            i64::from(event.raw_pages).into(),
                            i64::from(event.valid_pages).into(),
                            now.clone().into(),
                        ],
                    ))
                    .await?
                    .rows_affected(),
                )
                .unwrap_or(0);
            }
        }
        for event in proxy_events {
            let count = event.count.max(0);
            if count == 0 {
                continue;
            }
            let ep = placeholders(backend, 14);
            applied += usize::try_from(
                tx.execute_raw(Statement::from_sql_and_values(
                    backend,
                    format!(
                        "INSERT INTO proxy_fetch_events(\
                            kind, origin, count, created_at, source, lane, task_type, \
                            game_id, worker_id, egress, lease_id, arm, task_id, ttl_secs\
                         ) VALUES ({})",
                        ep.join(", ")
                    ),
                    vec![
                        event.kind.to_owned().into(),
                        event.origin.to_owned().into(),
                        count.into(),
                        now.clone().into(),
                        event.source.clone().into(),
                        event.lane.clone().into(),
                        event.task_type.clone().into(),
                        event.game_id.clone().into(),
                        event.worker_id.clone().into(),
                        event.egress.clone().into(),
                        event.lease_id.clone().into(),
                        event.arm.clone().into(),
                        event.task_id.into(),
                        event.ttl_secs.into(),
                    ],
                ))
                .await?
                .rows_affected(),
            )
            .unwrap_or(0);

            // Long-lived 1-minute aggregate; NULL attribution is folded to `unknown`
            // so the composite primary key never sees NULL on PostgreSQL.
            let bucket_at = minute_bucket(&now);
            let mp = placeholders(backend, 8);
            tx.execute_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "INSERT INTO proxy_usage_minute(\
                        bucket_at, source, lane, task_type, game_id, kind, origin, count\
                     ) VALUES ({}) \
                     ON CONFLICT(bucket_at, source, lane, task_type, game_id, kind, origin) \
                     DO UPDATE SET count = proxy_usage_minute.count + excluded.count",
                    mp.join(", ")
                ),
                vec![
                    bucket_at.into(),
                    minute_key(event.source.as_deref()).into(),
                    minute_key(event.lane.as_deref()).into(),
                    minute_key(event.task_type.as_deref()).into(),
                    minute_key(event.game_id.as_deref()).into(),
                    event.kind.to_owned().into(),
                    event.origin.to_owned().into(),
                    count.into(),
                ],
            ))
            .await?;
        }
        tx.commit().await?;
        Ok(applied)
    }

    /// Aggregates durable proxy burn events over the last `window_minutes`.
    ///
    /// Returns `(extractions, failures)` summed across every `proxy_fetch_events`
    /// row in the window, so the dashboard survives master restarts.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn proxy_burn_window(&self, window_minutes: u32) -> Result<(u64, u64), SeaDbError> {
        let backend = self.backend();
        let now = utc_now_str();
        let cutoff = add_seconds_utc(&now, -i64::from(window_minutes.clamp(5, 30 * 24 * 60)) * 60)?;
        let p = placeholders(backend, 1);
        let stmt = Statement::from_sql_and_values(
            backend,
            format!(
                "SELECT kind AS kind, CAST(SUM(count) AS BIGINT) AS total
                 FROM proxy_fetch_events WHERE created_at >= {}
                 GROUP BY kind",
                p[0]
            ),
            vec![cutoff.into()],
        );
        let rows = self.db.query_all_raw(stmt).await?;
        let mut extractions = 0_u64;
        let mut failures = 0_u64;
        for row in &rows {
            let kind: String = row.try_get("", "kind")?;
            let total = u64::try_from(row.try_get::<i64>("", "total")?.max(0)).unwrap_or(0);
            match kind.as_str() {
                "extract" => extractions = extractions.saturating_add(total),
                "fail" => failures = failures.saturating_add(total),
                _ => {}
            }
        }
        Ok((extractions, failures))
    }

    /// Sums successful leader-broker extractions since `cutoff`.
    ///
    /// Host-origin rows are deliberately excluded: the host reports lease fetches, not
    /// provider extractions, so only `origin = 'broker'` is budget-grade data.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn proxy_extractions_since(&self, cutoff: &str) -> Result<u64, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 1);
        let stmt = Statement::from_sql_and_values(
            backend,
            format!(
                "SELECT CAST(COALESCE(SUM(count), 0) AS BIGINT) AS total \
                 FROM proxy_fetch_events \
                 WHERE kind = 'extract' AND origin = 'broker' AND created_at >= {}",
                p[0]
            ),
            vec![cutoff.to_owned().into()],
        );
        let row = self.db.query_one_raw(stmt).await?;
        let total = row
            .map(|row| row.try_get::<i64>("", "total"))
            .transpose()?
            .unwrap_or(0);
        Ok(u64::try_from(total.max(0)).unwrap_or(0))
    }

    /// Returns task counts grouped by lifecycle status.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn queue_summary(&self) -> Result<QueueSummary, SeaDbError> {
        let stmt = Statement::from_string(
            self.backend(),
            "SELECT status AS status, COUNT(*) AS total FROM tasks GROUP BY status".to_owned(),
        );
        let rows = self.db.query_all_raw(stmt).await?;
        let mut summary = QueueSummary::default();
        for row in &rows {
            let status: String = row.try_get("", "status")?;
            let count = u64::try_from(row.try_get::<i64>("", "total")?.max(0)).unwrap_or(0);
            if status == TaskStatus::Pending.as_str() {
                summary.pending = count;
            } else if status == TaskStatus::Leased.as_str() {
                summary.leased = count;
            } else if status == TaskStatus::Completed.as_str() {
                summary.completed = count;
            } else if status == TaskStatus::Failed.as_str() {
                summary.failed = count;
            }
        }
        Ok(summary)
    }

    /// Aggregates scheduler throughput, per-lane/per-source depth, and a timeline.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn scheduler_metrics(
        &self,
        window_minutes: u32,
    ) -> Result<serde_json::Value, SeaDbError> {
        use std::collections::BTreeMap;

        use chrono::{Duration as ChronoDuration, NaiveDateTime};

        #[derive(Default, Clone)]
        struct Agg {
            done: i64,
            dead: i64,
            leased: i64,
            pending: i64,
            deferred: i64,
            oldest_minutes: i64,
            dur_sum: i64,
            dur_cnt: i64,
        }

        struct Bucket {
            label: String,
            ts: String,
            done: i64,
            dead: i64,
            by_lane: BTreeMap<String, i64>,
        }

        const LANE_SQL: &str = "CASE \
            WHEN task_type = 'detail_batch' AND COALESCE(dedupe_key, '') LIKE 'hot-detail:%' THEN 'detail_hot' \
            WHEN task_type = 'detail_batch' AND COALESCE(dedupe_key, '') LIKE 'backfill:%' THEN 'backfill_detail' \
            WHEN task_type = 'list' AND COALESCE(dedupe_key, '') LIKE 'backfill:%' THEN 'backfill_list' \
            WHEN task_type = 'detail_batch' THEN 'detail' \
            ELSE task_type END";
        let window = i64::from(window_minutes.clamp(5, 30 * 24 * 60));
        let bucket_minutes = timeline_bucket_minutes(window_minutes);
        let now = utc_now_str();
        let cutoff = add_seconds_utc(&now, -window * 60)?;
        let now_dt = parse_utc_str(&now)?;
        let cutoff_dt = parse_utc_str(&cutoff)?;

        let backend = self.backend();
        let p = placeholders(backend, 1);
        let updated = "COALESCE(NULLIF(updated_at, ''), created_at)";
        let latest = if backend == DbBackend::Postgres {
            greatest2(
                backend,
                updated,
                &format!("COALESCE(not_before, {updated})"),
            )
        } else {
            greatest2(backend, updated, "COALESCE(not_before, '')")
        };
        let exec_sql = format!(
            "SELECT COALESCE(source, '') AS source, {LANE_SQL} AS lane,
                    CAST(SUM(CASE WHEN status = 'completed' THEN 1 ELSE 0 END) AS BIGINT) AS done,
                    CAST(SUM(CASE WHEN status = 'failed' THEN 1 ELSE 0 END) AS BIGINT) AS dead,
                    CAST(SUM(CASE WHEN duration_ms > 0 THEN duration_ms ELSE 0 END) AS BIGINT) AS dur_sum,
                    CAST(SUM(CASE WHEN duration_ms > 0 THEN 1 ELSE 0 END) AS BIGINT) AS dur_cnt
             FROM tasks
             WHERE status IN ('completed', 'failed')
               AND COALESCE(NULLIF(finished_at, ''), NULLIF(updated_at, ''), created_at) >= {}
             GROUP BY source, lane",
            p[0]
        );
        let leased_sql = format!(
            "SELECT COALESCE(source, '') AS source, {LANE_SQL} AS lane, COUNT(*) AS total
             FROM tasks WHERE status = 'leased'
             GROUP BY source, lane"
        );
        let pending_sql = format!(
            "SELECT COALESCE(source, '') AS source, {LANE_SQL} AS lane,
                    CAST(SUM(CASE WHEN not_before IS NULL OR not_before = '' OR not_before <= {0}
                             THEN 1 ELSE 0 END) AS BIGINT) AS depth,
                    CAST(SUM(CASE WHEN not_before IS NOT NULL AND not_before != '' AND not_before > {0}
                             THEN 1 ELSE 0 END) AS BIGINT) AS deferred,
                    MIN(CASE WHEN not_before IS NULL OR not_before = '' OR not_before <= {0}
                             THEN {1}
                        END) AS oldest
             FROM tasks WHERE status = 'pending'
             GROUP BY source, lane",
            p[0], latest
        );
        let timeline_sql = format!(
            "SELECT substr(COALESCE(NULLIF(finished_at, ''), NULLIF(updated_at, ''), created_at), 1, 16) AS minute_ts,
                    {LANE_SQL} AS lane,
                    CAST(SUM(CASE WHEN status = 'completed' THEN 1 ELSE 0 END) AS BIGINT) AS done,
                    CAST(SUM(CASE WHEN status = 'failed' THEN 1 ELSE 0 END) AS BIGINT) AS dead
             FROM tasks
             WHERE status IN ('completed', 'failed')
               AND COALESCE(NULLIF(finished_at, ''), NULLIF(updated_at, ''), created_at) >= {}
             GROUP BY 1, lane",
            p[0]
        );

        let exec_rows = self
            .db
            .query_all_raw(Statement::from_sql_and_values(
                backend,
                exec_sql,
                vec![cutoff.clone().into()],
            ))
            .await?;
        let leased_rows = self
            .db
            .query_all_raw(Statement::from_string(backend, leased_sql))
            .await?;
        let pending_rows = self
            .db
            .query_all_raw(Statement::from_sql_and_values(
                backend,
                pending_sql,
                vec![now.clone().into()],
            ))
            .await?;
        let timeline_rows = self
            .db
            .query_all_raw(Statement::from_sql_and_values(
                backend,
                timeline_sql,
                vec![cutoff.into()],
            ))
            .await?;

        let mut lanes: BTreeMap<String, Agg> = BTreeMap::new();
        let mut sources: BTreeMap<String, (Agg, BTreeMap<String, Agg>)> = BTreeMap::new();
        let mut total = Agg::default();
        let minutes_since = |oldest: &str| -> i64 {
            parse_utc_str(oldest)
                .map(|dt| (now_dt - dt).num_minutes().max(0))
                .unwrap_or(0)
        };

        for row in &exec_rows {
            let source: String = row.try_get("", "source")?;
            let lane: String = row.try_get("", "lane")?;
            let done: i64 = row.try_get("", "done")?;
            let dead: i64 = row.try_get("", "dead")?;
            let dur_sum: i64 = row.try_get("", "dur_sum")?;
            let dur_cnt: i64 = row.try_get("", "dur_cnt")?;
            total.done += done;
            total.dead += dead;
            total.dur_sum += dur_sum;
            total.dur_cnt += dur_cnt;
            let lane_agg = lanes.entry(lane.clone()).or_default();
            lane_agg.done += done;
            lane_agg.dead += dead;
            lane_agg.dur_sum += dur_sum;
            lane_agg.dur_cnt += dur_cnt;
            let (source_agg, source_lanes) = sources.entry(source).or_default();
            source_agg.done += done;
            source_agg.dead += dead;
            source_agg.dur_sum += dur_sum;
            source_agg.dur_cnt += dur_cnt;
            let source_lane = source_lanes.entry(lane).or_default();
            source_lane.done += done;
            source_lane.dead += dead;
        }
        for row in &leased_rows {
            let source: String = row.try_get("", "source")?;
            let lane: String = row.try_get("", "lane")?;
            let count: i64 = row.try_get("", "total")?;
            total.leased += count;
            lanes.entry(lane.clone()).or_default().leased += count;
            let (source_agg, source_lanes) = sources.entry(source).or_default();
            source_agg.leased += count;
            source_lanes.entry(lane).or_default().leased += count;
        }
        for row in &pending_rows {
            let source: String = row.try_get("", "source")?;
            let lane: String = row.try_get("", "lane")?;
            let depth: i64 = row.try_get("", "depth")?;
            let deferred: i64 = row.try_get("", "deferred")?;
            let oldest: Option<String> = row.try_get("", "oldest")?;
            total.pending += depth;
            total.deferred += deferred;
            let oldest_minutes = oldest.as_deref().map(minutes_since).unwrap_or(0);
            {
                let lane_agg = lanes.entry(lane.clone()).or_default();
                lane_agg.pending += depth;
                lane_agg.deferred += deferred;
                lane_agg.oldest_minutes = lane_agg.oldest_minutes.max(oldest_minutes);
            }
            total.oldest_minutes = total.oldest_minutes.max(oldest_minutes);
            let (source_agg, source_lanes) = sources.entry(source).or_default();
            source_agg.pending += depth;
            source_agg.deferred += deferred;
            source_agg.oldest_minutes = source_agg.oldest_minutes.max(oldest_minutes);
            let source_lane = source_lanes.entry(lane).or_default();
            source_lane.pending += depth;
            source_lane.deferred += deferred;
            source_lane.oldest_minutes = source_lane.oldest_minutes.max(oldest_minutes);
        }

        let mut timeline: Vec<Bucket> = Vec::new();
        let mut bucket_index: BTreeMap<String, usize> = BTreeMap::new();
        let mut cursor = floor_timeline_bucket(cutoff_dt.naive_utc(), bucket_minutes);
        let end = floor_timeline_bucket(now_dt.naive_utc(), bucket_minutes);
        while cursor <= end {
            let ts = cursor.format(super::super::TIME_FORMAT).to_string();
            bucket_index.insert(ts.clone(), timeline.len());
            let label = timeline_label(bucket_minutes, cursor);
            timeline.push(Bucket {
                label,
                ts,
                done: 0,
                dead: 0,
                by_lane: BTreeMap::new(),
            });
            cursor += ChronoDuration::minutes(bucket_minutes);
        }
        for row in &timeline_rows {
            let minute_ts: String = row.try_get("", "minute_ts")?;
            let lane: String = row.try_get("", "lane")?;
            let done: i64 = row.try_get("", "done")?;
            let dead: i64 = row.try_get("", "dead")?;
            let Ok(minute_dt) = NaiveDateTime::parse_from_str(
                &format!("{minute_ts}:00"),
                super::super::TIME_FORMAT,
            ) else {
                continue;
            };
            let key = floor_timeline_bucket(minute_dt, bucket_minutes)
                .format(super::super::TIME_FORMAT)
                .to_string();
            let Some(&idx) = bucket_index.get(&key) else {
                continue;
            };
            let Some(bucket) = timeline.get_mut(idx) else {
                continue;
            };
            bucket.done += done;
            bucket.dead += dead;
            if done > 0 {
                *bucket.by_lane.entry(lane).or_insert(0) += done;
            }
        }
        let timeline_json: Vec<serde_json::Value> = timeline
            .iter()
            .map(|bucket| {
                serde_json::json!({
                    "label": bucket.label,
                    "ts": bucket.ts,
                    "done": bucket.done,
                    "dead": bucket.dead,
                    "by_lane": bucket.by_lane,
                })
            })
            .collect();

        let avg = |agg: &Agg| -> i64 {
            if agg.dur_cnt > 0 {
                (agg.dur_sum as f64 / agg.dur_cnt as f64).round() as i64
            } else {
                0
            }
        };
        let canonical = [
            "detail_hot",
            "detail",
            "list",
            "backfill_list",
            "backfill_detail",
        ];
        let mut by_lane: Vec<serde_json::Value> = Vec::new();
        for lane in canonical.iter().map(|lane| (*lane).to_owned()).chain(
            lanes
                .keys()
                .filter(|lane| !canonical.contains(&lane.as_str()))
                .cloned(),
        ) {
            let Some(agg) = lanes.get(&lane) else {
                continue;
            };
            by_lane.push(serde_json::json!({
                "lane": lane,
                "done": agg.done,
                "dead": agg.dead,
                "leased": agg.leased,
                "pending": agg.pending,
                "deferred": agg.deferred,
                "oldest_minutes": agg.oldest_minutes,
                "avg_duration_ms": avg(agg),
                "total_duration_ms": agg.dur_sum,
            }));
        }

        let mut by_source: Vec<serde_json::Value> = sources
            .iter()
            .map(|(source, (agg, source_lanes))| {
                let lanes_json: serde_json::Map<String, serde_json::Value> = source_lanes
                    .iter()
                    .map(|(lane, lane_agg)| {
                        (
                            lane.clone(),
                            serde_json::json!({
                                "done": lane_agg.done,
                                "dead": lane_agg.dead,
                                "leased": lane_agg.leased,
                                "pending": lane_agg.pending,
                                "deferred": lane_agg.deferred,
                                "oldest_minutes": lane_agg.oldest_minutes,
                            }),
                        )
                    })
                    .collect();
                serde_json::json!({
                    "source": source,
                    "done": agg.done,
                    "dead": agg.dead,
                    "leased": agg.leased,
                    "pending": agg.pending,
                    "deferred": agg.deferred,
                    "oldest_minutes": agg.oldest_minutes,
                    "avg_duration_ms": avg(agg),
                    "lanes": lanes_json,
                })
            })
            .collect();
        by_source.sort_by(|a, b| {
            let key = |value: &serde_json::Value| {
                let int = |field: &str| {
                    value
                        .get(field)
                        .and_then(serde_json::Value::as_i64)
                        .unwrap_or(0)
                };
                (
                    std::cmp::Reverse(int("done") + int("dead")),
                    std::cmp::Reverse(int("leased") + int("pending") + int("deferred")),
                    value
                        .get("source")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                )
            };
            key(a).cmp(&key(b))
        });

        let finished = total.done + total.dead;
        Ok(serde_json::json!({
            "window_minutes": window,
            "bucket_minutes": bucket_minutes,
            "generated_at": now,
            "totals": {
                "done": total.done,
                "dead": total.dead,
                "leased": total.leased,
                "pending": total.pending,
                "deferred": total.deferred,
                "oldest_minutes": total.oldest_minutes,
                "avg_duration_ms": avg(&total),
                "throughput_per_min": ((total.done as f64 / window as f64) * 100.0).round() / 100.0,
                "error_rate": if finished > 0 {
                    ((total.dead as f64 / finished as f64) * 1000.0).round() / 10.0
                } else {
                    0.0
                },
            },
            "by_lane": by_lane,
            "by_source": by_source,
            "timeline": timeline_json,
        }))
    }
}
