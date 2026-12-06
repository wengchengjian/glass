//! Glue between the live master's budget tracker and the shared diagnostics builder.

use chrono::{DateTime, Utc};
use glass_core::db_sea::{
    BudgetReport, CrawlDiagnostics, SeaCatalog, SeaDbError, SeaRuntime, crawl_diagnostics,
};

/// Parses `1h` / `6h` / `24h` (or a raw minute count) into a clamped window.
#[must_use]
pub fn parse_window(value: Option<&str>) -> u32 {
    match value.unwrap_or("1h").trim() {
        "" | "1h" | "60" => 60,
        "6h" | "360" => 360,
        "24h" | "1440" => 1440,
        other => other
            .parse::<u32>()
            .map(|minutes| minutes.clamp(5, 24 * 60))
            .unwrap_or(60),
    }
}

/// Builds diagnostics from the live budget status (HTTP route) or a reconstructed
/// status (CLI).
///
/// # Errors
///
/// Returns [`SeaDbError`] when a runtime query fails.
pub async fn build(
    catalog: &SeaCatalog,
    runtime: &SeaRuntime,
    window_minutes: u32,
    budget: crate::budget::BudgetStatus,
    now: DateTime<Utc>,
) -> Result<CrawlDiagnostics, SeaDbError> {
    let report = BudgetReport {
        limit: budget.limit,
        used: budget.used,
        reserved: budget.reserved,
        remaining_today: budget.remaining_today,
        allowed_now: budget.allowed_now,
        refill_per_hour: budget.refill_per_hour,
        burst: budget.burst,
        paced_out: budget.paced_out,
        exhausted: budget.exhausted,
        resets_at: budget.resets_at,
        last_hour_extractions: 0,
        projected_exhaustion_at: None,
    };
    crawl_diagnostics(catalog, runtime, window_minutes, report, now).await
}
