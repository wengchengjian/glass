//! Global daily proxy-IP budget.
//!
//! The budget paces provider extractions at `limit / 24h` and also enforces the
//! daily total. A small burst (ten minutes of refill) absorbs scheduler jitter;
//! cached lease reuse never consumes a token.

use std::sync::Mutex;

use chrono::{DateTime, Duration, TimeZone, Utc};
use glass_core::clock::Clock;
use serde::Serialize;

const DAY_SECS: u64 = 86_400;
const SHANGHAI_OFFSET_SECS: i64 = 8 * 3600;
/// Ten minutes of refill at the daily limit (2000 -> 13 tokens).
const BURST_DIVISOR: u64 = 144;

/// Outcome of asking the budget for one extraction slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reserve {
    /// The budget is disabled (`limit == 0`); extraction is always allowed.
    Disabled,
    /// One token was reserved; the caller must `commit` or `release` it.
    Reserved,
    /// No token is available right now.
    Denied,
}

/// Serializable budget snapshot for `/api/proxy-pool`, diagnostics, and the dashboard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BudgetStatus {
    /// Configured daily limit (`0` = disabled).
    pub limit: u64,
    /// Confirmed successful extractions today.
    pub used: u64,
    /// Reservations in flight (not yet confirmed).
    pub reserved: u64,
    /// `limit - used`, saturating at zero.
    pub remaining_today: u64,
    /// Cumulative extractions allowed by the pacing schedule right now.
    pub allowed_now: u64,
    /// Tokens added per hour at the current limit.
    pub refill_per_hour: u64,
    /// Ten-minute burst allowance.
    pub burst: u64,
    /// Pacing says "wait", but the day still has budget.
    pub paced_out: bool,
    /// The whole day's budget is spent.
    pub exhausted: bool,
    /// Next Shanghai-midnight reset (`YYYY-MM-DD HH:MM:SS` UTC).
    pub resets_at: String,
}

struct BudgetInner {
    limit: u64,
    used: u64,
    reserved: u64,
    /// UTC timestamp of the current Shanghai day's start.
    day_start: i64,
}

/// Thread-safe daily budget shared by the claim gate and the broker route.
pub struct DailyBudget {
    inner: Mutex<BudgetInner>,
}

impl DailyBudget {
    /// Creates a budget with `used_today` already consumed.
    #[must_use]
    pub fn new(limit: u64, used_today: u64, now: DateTime<Utc>) -> Self {
        Self {
            inner: Mutex::new(BudgetInner {
                limit,
                used: used_today,
                reserved: 0,
                day_start: shanghai_day_start(now).timestamp(),
            }),
        }
    }

    /// Replaces the daily limit without touching today's usage.
    pub fn set_limit(&self, limit: u64) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.limit = limit;
    }

    /// Returns the configured daily limit.
    #[must_use]
    pub fn limit(&self) -> u64 {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).limit
    }

    /// Returns the number of in-flight reservations.
    #[must_use]
    pub fn reserved(&self) -> u64 {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reserved
    }

    /// Whether the claim gate may lease a proxy-required task right now.
    #[must_use]
    pub fn allow_claim(&self, now: DateTime<Utc>) -> bool {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        roll_day(&mut guard, now);
        if guard.limit == 0 {
            return true;
        }
        let elapsed = elapsed_secs(now, guard.day_start);
        guard.used.saturating_add(guard.reserved).saturating_add(1)
            <= allowed_at(guard.limit, elapsed)
    }

    /// Reserves one extraction slot.
    pub fn try_reserve(&self, now: DateTime<Utc>) -> Reserve {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        roll_day(&mut guard, now);
        if guard.limit == 0 {
            return Reserve::Disabled;
        }
        let elapsed = elapsed_secs(now, guard.day_start);
        if guard.used.saturating_add(guard.reserved) < allowed_at(guard.limit, elapsed) {
            guard.reserved = guard.reserved.saturating_add(1);
            Reserve::Reserved
        } else {
            Reserve::Denied
        }
    }

    /// Converts a reservation into a confirmed extraction.
    pub fn commit(&self, reservation: Reserve, now: DateTime<Utc>) {
        if reservation != Reserve::Reserved {
            return;
        }
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        roll_day(&mut guard, now);
        guard.reserved = guard.reserved.saturating_sub(1);
        guard.used = guard.used.saturating_add(1);
    }

    /// Drops a reservation whose extraction did not happen.
    pub fn release(&self, reservation: Reserve, now: DateTime<Utc>) {
        if reservation != Reserve::Reserved {
            return;
        }
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        roll_day(&mut guard, now);
        guard.reserved = guard.reserved.saturating_sub(1);
    }

    /// Returns the current budget snapshot.
    #[must_use]
    pub fn status(&self, now: DateTime<Utc>) -> BudgetStatus {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        roll_day(&mut guard, now);
        let elapsed = elapsed_secs(now, guard.day_start);
        let allowed = allowed_at(guard.limit, elapsed);
        let used_and_reserved = guard.used.saturating_add(guard.reserved);
        BudgetStatus {
            limit: guard.limit,
            used: guard.used,
            reserved: guard.reserved,
            remaining_today: guard.limit.saturating_sub(guard.used),
            allowed_now: allowed,
            refill_per_hour: guard.limit / 24,
            burst: burst_for(guard.limit),
            paced_out: guard.limit > 0 && guard.used < guard.limit && used_and_reserved >= allowed,
            exhausted: guard.limit > 0 && guard.used >= guard.limit,
            resets_at: (shanghai_day_start(now) + Duration::seconds(DAY_SECS as i64))
                .format("%Y-%m-%d %H:%M:%S")
                .to_string(),
        }
    }
}

fn roll_day(inner: &mut BudgetInner, now: DateTime<Utc>) {
    let start = shanghai_day_start(now).timestamp();
    if inner.day_start != start {
        inner.day_start = start;
        inner.used = 0;
        inner.reserved = 0;
    }
}

fn elapsed_secs(now: DateTime<Utc>, day_start: i64) -> u64 {
    u64::try_from((now.timestamp() - day_start).clamp(0, DAY_SECS as i64)).unwrap_or(0)
}

fn burst_for(limit: u64) -> u64 {
    if limit == 0 {
        return 0;
    }
    (limit / BURST_DIVISOR).max(1).min(limit)
}

/// Cumulative extractions allowed after `elapsed_secs` of the Shanghai day.
fn allowed_at(limit: u64, elapsed_secs: u64) -> u64 {
    if limit == 0 {
        return 0;
    }
    let paced = limit.saturating_mul(elapsed_secs.min(DAY_SECS)) / DAY_SECS;
    paced.saturating_add(burst_for(limit)).min(limit)
}

/// Wall-clock time from an injected [`Clock`] (simulation tests advance it manually).
#[must_use]
pub fn now_from_clock(clock: &dyn Clock) -> DateTime<Utc> {
    DateTime::from_timestamp(clock.unix_now(), 0).unwrap_or_else(Utc::now)
}

/// Start of the current Asia/Shanghai day, expressed in UTC.
#[must_use]
pub fn shanghai_day_start(now: DateTime<Utc>) -> DateTime<Utc> {
    let shifted = now + Duration::seconds(SHANGHAI_OFFSET_SECS);
    let start = shifted
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .expect("midnight is always valid");
    Utc.from_utc_datetime(&start) - Duration::seconds(SHANGHAI_OFFSET_SECS)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(value: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(value)
            .expect("valid timestamp")
            .with_timezone(&Utc)
    }

    #[test]
    fn allowed_at_paces_from_burst_to_limit() {
        assert_eq!(allowed_at(2000, 0), 13);
        assert_eq!(allowed_at(2000, 43_200), 1013);
        assert_eq!(allowed_at(2000, 86_400), 2000);
        assert_eq!(allowed_at(2000, 99_999), 2000);
        assert_eq!(allowed_at(0, 43_200), 0);
    }

    #[test]
    fn shanghai_day_start_handles_utc_evening() {
        let start = shanghai_day_start(at("2026-12-05T16:30:00Z"));
        assert_eq!(
            start,
            at("2026-12-05T16:00:00Z"),
            "16:30Z is 00:30 Shanghai on the next day"
        );
        assert_eq!(
            shanghai_day_start(at("2026-12-05T15:59:59Z")),
            at("2026-12-04T16:00:00Z")
        );
    }

    #[test]
    fn reservations_commit_and_release() {
        let now = at("2026-12-05T16:00:00Z");
        let budget = DailyBudget::new(10, 0, now);
        // Ten-minute burst at limit=10 is one token.
        assert_eq!(budget.try_reserve(now), Reserve::Reserved);
        assert_eq!(budget.try_reserve(now), Reserve::Denied);
        budget.release(Reserve::Reserved, now);
        assert_eq!(budget.try_reserve(now), Reserve::Reserved);
        budget.commit(Reserve::Reserved, now);
        let status = budget.status(now);
        assert_eq!(status.used, 1);
        assert_eq!(status.reserved, 0);
        assert!(status.paced_out);
        assert!(!status.exhausted);
    }

    #[test]
    fn day_rollover_resets_usage() {
        let before = at("2026-12-05T15:59:00Z");
        let after = at("2026-12-05T16:01:00Z");
        let budget = DailyBudget::new(2000, 1500, before);
        assert_eq!(budget.status(before).remaining_today, 500);
        let status = budget.status(after);
        assert_eq!(status.used, 0);
        assert_eq!(status.remaining_today, 2000);
    }

    #[test]
    fn zero_limit_disables_enforcement() {
        let now = at("2026-12-05T16:00:00Z");
        let budget = DailyBudget::new(0, 0, now);
        assert!(budget.allow_claim(now));
        assert_eq!(budget.try_reserve(now), Reserve::Disabled);
        assert!(!budget.status(now).exhausted);
    }

    #[test]
    fn lowering_the_limit_takes_effect_immediately() {
        let now = at("2026-12-05T16:00:00Z");
        let budget = DailyBudget::new(2000, 100, now);
        budget.set_limit(50);
        let status = budget.status(now);
        assert_eq!(status.limit, 50);
        assert_eq!(status.remaining_today, 0);
        assert!(status.exhausted);
        assert!(!budget.allow_claim(now));
    }

    #[test]
    fn allow_claim_keeps_one_slot_of_headroom() {
        let now = at("2026-12-05T16:00:00Z");
        let budget = DailyBudget::new(1, 0, now);
        // limit=1 -> burst=1; one slot is available.
        assert!(budget.allow_claim(now));
        assert_eq!(budget.try_reserve(now), Reserve::Reserved);
        budget.commit(Reserve::Reserved, now);
        assert!(!budget.allow_claim(now));
    }
}
