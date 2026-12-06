//! Per-source crawlability health persisted in `runtime.db`.

use sea_orm::{ConnectionTrait, Statement, TransactionTrait};

use super::super::{SeaDbError, add_seconds_utc, placeholders};
use super::SeaRuntime;
use crate::runtime_models::{
    BROKEN_WINDOW_SECS, SourceHealthRow, SourceHealthSignal, SourceHealthState, next_source_health,
};

const SELECT_SOURCE_HEALTH: &str = "SELECT source AS source, state AS state, reason AS reason, \
    consecutive_failures AS consecutive_failures, state_since AS state_since, \
    first_failure_at AS first_failure_at, last_failure_at AS last_failure_at, \
    last_success_at AS last_success_at, updated_at AS updated_at FROM source_health";

fn map_source_health(row: &sea_orm::QueryResult) -> Result<SourceHealthRow, SeaDbError> {
    Ok(SourceHealthRow {
        source: row.try_get("", "source")?,
        state: SourceHealthState::from_db(&row.try_get::<String>("", "state")?),
        reason: row.try_get("", "reason")?,
        consecutive_failures: u32::try_from(row.try_get::<i64>("", "consecutive_failures")?.max(0))
            .unwrap_or(0),
        state_since: row.try_get("", "state_since")?,
        first_failure_at: row.try_get("", "first_failure_at")?,
        last_failure_at: row.try_get("", "last_failure_at")?,
        last_success_at: row.try_get("", "last_success_at")?,
        updated_at: row.try_get("", "updated_at")?,
    })
}

impl SeaRuntime {
    /// Reads one source health row.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn source_health(&self, source: &str) -> Result<Option<SourceHealthRow>, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 1);
        let row = self
            .db
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!("{SELECT_SOURCE_HEALTH} WHERE source = {}", p[0]),
                vec![source.to_owned().into()],
            ))
            .await?;
        row.as_ref().map(map_source_health).transpose()
    }

    /// Lists all source health rows.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn list_source_health(&self) -> Result<Vec<SourceHealthRow>, SeaDbError> {
        let stmt = Statement::from_string(
            self.backend(),
            format!("{SELECT_SOURCE_HEALTH} ORDER BY source"),
        );
        let rows = self.db.query_all_raw(stmt).await?;
        rows.iter().map(map_source_health).collect()
    }

    /// Applies one crawl signal to a source and returns the persisted row.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn record_source_health(
        &self,
        source: &str,
        signal: &SourceHealthSignal,
        now: &str,
    ) -> Result<SourceHealthRow, SeaDbError> {
        let window_cutoff = add_seconds_utc(now, -BROKEN_WINDOW_SECS)?;
        let backend = self.backend();
        let tx = self.db.begin().await?;
        let p = placeholders(backend, 1);
        let current = tx
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!("{SELECT_SOURCE_HEALTH} WHERE source = {}", p[0]),
                vec![source.to_owned().into()],
            ))
            .await?;
        let current = current.as_ref().map(map_source_health).transpose()?;
        let row = next_source_health(source, current.as_ref(), signal, now, &window_cutoff);
        upsert_source_health(&tx, &row).await?;
        tx.commit().await?;
        Ok(row)
    }

    /// Clears an auto-pause so real tasks can run again.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn resume_source_health(
        &self,
        source: &str,
        now: &str,
    ) -> Result<SourceHealthRow, SeaDbError> {
        let backend = self.backend();
        let tx = self.db.begin().await?;
        let p = placeholders(backend, 1);
        let current = tx
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!("{SELECT_SOURCE_HEALTH} WHERE source = {}", p[0]),
                vec![source.to_owned().into()],
            ))
            .await?;
        let current = current.as_ref().map(map_source_health).transpose()?;
        let row = SourceHealthRow {
            source: source.to_owned(),
            state: SourceHealthState::Unknown,
            reason: String::new(),
            consecutive_failures: 0,
            state_since: now.to_owned(),
            first_failure_at: None,
            last_failure_at: current.as_ref().and_then(|row| row.last_failure_at.clone()),
            last_success_at: current.as_ref().and_then(|row| row.last_success_at.clone()),
            updated_at: now.to_owned(),
        };
        upsert_source_health(&tx, &row).await?;
        tx.commit().await?;
        Ok(row)
    }
}

async fn upsert_source_health(
    tx: &sea_orm::DatabaseTransaction,
    row: &SourceHealthRow,
) -> Result<(), SeaDbError> {
    let backend = tx.get_database_backend();
    let p = placeholders(backend, 9);
    tx.execute_raw(Statement::from_sql_and_values(
        backend,
        format!(
            "INSERT INTO source_health(
                source, state, reason, consecutive_failures, state_since,
                first_failure_at, last_failure_at, last_success_at, updated_at
             ) VALUES ({}, {}, {}, {}, {}, {}, {}, {}, {})
             ON CONFLICT(source) DO UPDATE SET
                state = excluded.state,
                reason = excluded.reason,
                consecutive_failures = excluded.consecutive_failures,
                state_since = excluded.state_since,
                first_failure_at = excluded.first_failure_at,
                last_failure_at = excluded.last_failure_at,
                last_success_at = excluded.last_success_at,
                updated_at = excluded.updated_at",
            p[0], p[1], p[2], p[3], p[4], p[5], p[6], p[7], p[8]
        ),
        vec![
            row.source.clone().into(),
            row.state.as_str().to_owned().into(),
            row.reason.clone().into(),
            i64::from(row.consecutive_failures).into(),
            row.state_since.clone().into(),
            row.first_failure_at.clone().into(),
            row.last_failure_at.clone().into(),
            row.last_success_at.clone().into(),
            row.updated_at.clone().into(),
        ],
    ))
    .await?;
    Ok(())
}
