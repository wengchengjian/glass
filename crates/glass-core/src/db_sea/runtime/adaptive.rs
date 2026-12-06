//! Rolling crawl outcomes used by the adaptive pacing controller.

use std::collections::BTreeMap;

use sea_orm::{ConnectionTrait, Statement};

use super::SeaRuntime;
use crate::db_sea::{SeaDbError, placeholders};

/// One source's crawl outcomes in a rolling window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct AdaptiveWindowStats {
    /// Crawl attempts (one per finished task row).
    pub attempts: u64,
    /// Raw pages fetched across those attempts.
    pub requests: u64,
    /// Records accepted by ingest plus inactive status updates.
    pub valid_pages: u64,
    /// Attempts classified as rate-limit blocks.
    pub blocked: u64,
    /// Distinct egresses that produced a block.
    pub blocked_egress: u64,
    /// Distinct broker leases used.
    pub leases: u64,
}

impl AdaptiveWindowStats {
    /// Blocked attempts divided by all attempts.
    #[must_use]
    pub fn block_rate(&self) -> f64 {
        if self.attempts == 0 {
            0.0
        } else {
            self.blocked as f64 / self.attempts as f64
        }
    }

    /// Valid pages divided by distinct leases.
    #[must_use]
    pub fn pages_per_lease(&self) -> f64 {
        if self.leases == 0 {
            0.0
        } else {
            self.valid_pages as f64 / self.leases as f64
        }
    }
}

/// A/B arm outcomes for one source in a rolling window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct AdaptiveArmStats {
    /// Attempts in this arm.
    pub attempts: u64,
    /// Raw pages fetched by this arm.
    pub requests: u64,
    /// Valid pages produced by this arm.
    pub valid_pages: u64,
    /// Blocked attempts in this arm.
    pub blocked: u64,
    /// Distinct leases used by this arm.
    pub leases: u64,
    /// Provider IPs extracted for this arm (proxy cost).
    pub extractions: u64,
    /// `adaptive` or `fixed`.
    pub arm: &'static str,
}

impl AdaptiveArmStats {
    /// Blocked attempts divided by all attempts.
    #[must_use]
    pub fn block_rate(&self) -> f64 {
        if self.attempts == 0 {
            0.0
        } else {
            self.blocked as f64 / self.attempts as f64
        }
    }

    /// Valid pages divided by distinct leases.
    #[must_use]
    pub fn pages_per_lease(&self) -> f64 {
        if self.leases == 0 {
            0.0
        } else {
            self.valid_pages as f64 / self.leases as f64
        }
    }

    /// Provider IPs spent per 1,000 valid pages (lower is better).
    #[must_use]
    pub fn cost_per_1k_valid_pages(&self) -> f64 {
        if self.valid_pages == 0 {
            0.0
        } else {
            self.extractions as f64 * 1_000.0 / self.valid_pages as f64
        }
    }
}

fn count_u64(row: &sea_orm::QueryResult, name: &str) -> Result<u64, SeaDbError> {
    let value = row.try_get::<i64>("", name)?.max(0);
    Ok(u64::try_from(value).unwrap_or(0))
}

impl SeaRuntime {
    /// Returns adaptive pacing inputs for one source since `cutoff`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn adaptive_window_stats(
        &self,
        source: &str,
        cutoff: &str,
    ) -> Result<AdaptiveWindowStats, SeaDbError> {
        let db = self.connection();
        let backend = db.get_database_backend();
        let p = placeholders(backend, 2);
        let rows = db
            .query_all_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT CAST(COUNT(*) AS BIGINT) AS attempts, \
                            CAST(COALESCE(SUM(raw_pages), 0) AS BIGINT) AS requests, \
                            CAST(COALESCE(SUM(valid_pages), 0) AS BIGINT) AS valid_pages, \
                            CAST(COALESCE(SUM(CASE WHEN outcome = 'blocked' THEN 1 ELSE 0 END), 0) AS BIGINT) AS blocked, \
                            CAST(COUNT(DISTINCT CASE WHEN outcome = 'blocked' THEN egress END) AS BIGINT) AS blocked_egress, \
                            CAST(COUNT(DISTINCT lease_id) AS BIGINT) AS leases \
                     FROM crawl_events \
                     WHERE source = {} AND created_at >= {}",
                    p[0], p[1]
                ),
                vec![source.to_owned().into(), cutoff.to_owned().into()],
            ))
            .await?;
        let Some(row) = rows.first() else {
            return Ok(AdaptiveWindowStats::default());
        };
        Ok(AdaptiveWindowStats {
            attempts: count_u64(row, "attempts")?,
            requests: count_u64(row, "requests")?,
            valid_pages: count_u64(row, "valid_pages")?,
            blocked: count_u64(row, "blocked")?,
            blocked_egress: count_u64(row, "blocked_egress")?,
            leases: count_u64(row, "leases")?,
        })
    }

    /// Returns per-arm A/B outcomes for one source since `cutoff`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn adaptive_arm_stats(
        &self,
        source: &str,
        cutoff: &str,
    ) -> Result<Vec<AdaptiveArmStats>, SeaDbError> {
        let db = self.connection();
        let backend = db.get_database_backend();
        let p = placeholders(backend, 2);
        let rows = db
            .query_all_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT experiment_arm, \
                            CAST(COUNT(*) AS BIGINT) AS attempts, \
                            CAST(COALESCE(SUM(raw_pages), 0) AS BIGINT) AS requests, \
                            CAST(COALESCE(SUM(valid_pages), 0) AS BIGINT) AS valid_pages, \
                            CAST(COALESCE(SUM(CASE WHEN outcome = 'blocked' THEN 1 ELSE 0 END), 0) AS BIGINT) AS blocked, \
                            CAST(COUNT(DISTINCT lease_id) AS BIGINT) AS leases \
                     FROM crawl_events \
                     WHERE source = {} AND created_at >= {} AND experiment_arm IS NOT NULL \
                     GROUP BY experiment_arm",
                    p[0], p[1]
                ),
                vec![source.to_owned().into(), cutoff.to_owned().into()],
            ))
            .await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            let arm: String = row.try_get("", "experiment_arm")?;
            out.push(AdaptiveArmStats {
                arm: if arm == "adaptive" {
                    "adaptive"
                } else {
                    "fixed"
                },
                attempts: count_u64(row, "attempts")?,
                requests: count_u64(row, "requests")?,
                valid_pages: count_u64(row, "valid_pages")?,
                blocked: count_u64(row, "blocked")?,
                leases: count_u64(row, "leases")?,
                extractions: 0,
            });
        }
        Ok(out)
    }

    /// Returns provider extraction counts per A/B arm since `cutoff`.
    ///
    /// Only broker extraction rows carry an arm; host-local fallback rows are
    /// intentionally excluded from the per-arm cost comparison.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn adaptive_arm_extractions(
        &self,
        source: &str,
        cutoff: &str,
    ) -> Result<BTreeMap<String, u64>, SeaDbError> {
        let db = self.connection();
        let backend = db.get_database_backend();
        let p = placeholders(backend, 2);
        let rows = db
            .query_all_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT arm, CAST(COALESCE(SUM(count), 0) AS BIGINT) AS extractions \
                     FROM proxy_fetch_events \
                     WHERE source = {} AND kind = 'extract' AND created_at >= {} \
                       AND arm IN ('adaptive', 'fixed') \
                     GROUP BY arm",
                    p[0], p[1]
                ),
                vec![source.to_owned().into(), cutoff.to_owned().into()],
            ))
            .await?;
        rows.iter()
            .map(|row| {
                Ok((
                    row.try_get::<String>("", "arm")?,
                    count_u64(row, "extractions")?,
                ))
            })
            .collect()
    }
}
