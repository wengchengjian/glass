//! Initial `runtime.db` schema for SQLite and PostgreSQL.

use sea_orm::{ConnectionTrait, Schema, SchemaBuilder};
use sea_orm_migration::prelude::*;

use crate::entity::runtime::{
    audit_events, block_cooldowns, crawl_events, credential_bindings, hosts, proxy_leases,
    source_health, tasks, tenant_row_usage, tenant_scan_stats, user_sessions, worker_metrics,
    workers,
};

pub struct Migration;

impl MigrationName for Migration {
    fn name(&self) -> &str {
        r"crates\glass-db-migration\src\migrator\m20261205_000002_runtime"
    }
}

/// Portable secondary indexes. Primary keys come from the entities.
const INDEXES: &[&str] = &[
    "CREATE INDEX IF NOT EXISTS idx_workers_host ON workers(host_id)",
    "CREATE INDEX IF NOT EXISTS idx_tasks_lease ON tasks(status, priority DESC, id ASC)",
    "CREATE INDEX IF NOT EXISTS idx_tasks_dedupe ON tasks(dedupe_key, status)",
    "CREATE INDEX IF NOT EXISTS idx_tasks_status_updated ON tasks(status, updated_at)",
    "CREATE INDEX IF NOT EXISTS idx_proxy_leases_expires ON proxy_leases(expires_at)",
    "CREATE INDEX IF NOT EXISTS idx_worker_metrics_time ON worker_metrics(worker_id, created_at)",
    "CREATE INDEX IF NOT EXISTS idx_worker_metrics_created ON worker_metrics(created_at)",
    "CREATE INDEX IF NOT EXISTS idx_crawl_events_source_time ON crawl_events(source, created_at)",
    "CREATE INDEX IF NOT EXISTS idx_crawl_events_created ON crawl_events(created_at)",
    "CREATE INDEX IF NOT EXISTS idx_user_sessions_user ON user_sessions(user_id)",
    "CREATE INDEX IF NOT EXISTS idx_user_sessions_expires ON user_sessions(expires_at)",
    "CREATE INDEX IF NOT EXISTS idx_audit_events_ts ON audit_events(ts)",
    "CREATE INDEX IF NOT EXISTS idx_audit_events_actor ON audit_events(actor_id, ts)",
];

/// Drop children before parents so foreign keys never block the rollback.
const DROP_ORDER: &[&str] = &[
    "audit_events",
    "crawl_events",
    "worker_metrics",
    "user_sessions",
    "tenant_scan_stats",
    "tenant_row_usage",
    "proxy_leases",
    "block_cooldowns",
    "source_health",
    "credential_bindings",
    "tasks",
    "workers",
    "hosts",
];

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        let backend = db.get_database_backend();
        let builder = SchemaBuilder::new(Schema::new(backend))
            .register(audit_events::Entity)
            .register(block_cooldowns::Entity)
            .register(crawl_events::Entity)
            .register(credential_bindings::Entity)
            .register(hosts::Entity)
            .register(proxy_leases::Entity)
            .register(source_health::Entity)
            .register(tasks::Entity)
            .register(tenant_row_usage::Entity)
            .register(tenant_scan_stats::Entity)
            .register(user_sessions::Entity)
            .register(worker_metrics::Entity)
            .register(workers::Entity);
        builder.apply(db).await?;

        for sql in INDEXES {
            db.execute_unprepared(sql).await?;
        }
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        for table in DROP_ORDER {
            db.execute_unprepared(&format!("DROP TABLE IF EXISTS {table}"))
                .await?;
        }
        Ok(())
    }
}
