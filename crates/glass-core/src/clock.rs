//! Injectable time source shared by the master, the host, and deterministic tests.
//!
//! Production code calls [`SystemClock`]; simulation tests install a manual clock so
//! lease TTLs, quarantine windows, and session expiry can be advanced without sleeping.

use std::fmt::Debug;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Time source used by lease, quarantine, and session state machines.
pub trait Clock: Send + Sync + Debug {
    /// Monotonic time used for in-process TTLs.
    fn now(&self) -> Instant;

    /// Unix seconds used for persisted timestamps.
    fn unix_now(&self) -> i64;
}

/// Wall-clock implementation backed by the operating system.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn unix_now(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| {
                i64::try_from(duration.as_secs()).unwrap_or(i64::MAX)
            })
    }
}

/// Deterministic clock for simulation tests: time only moves when a test calls
/// [`ManualClock::advance`], so lease TTLs and cooldowns never race the scheduler.
#[derive(Debug)]
pub struct ManualClock {
    instant: Mutex<Instant>,
    unix: AtomicI64,
}

impl ManualClock {
    /// Creates a manual clock pinned to `unix_base` (seconds since the epoch).
    #[must_use]
    pub fn new(unix_base: i64) -> Self {
        Self {
            instant: Mutex::new(Instant::now()),
            unix: AtomicI64::new(unix_base),
        }
    }

    /// Moves the clock forward by `secs` seconds (negative values are ignored).
    pub fn advance(&self, secs: i64) {
        let step = secs.max(0);
        let step_u64 = u64::try_from(step).expect("non-negative");
        *self.instant.lock().unwrap_or_else(|e| e.into_inner()) += Duration::from_secs(step_u64);
        self.unix.fetch_add(step, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Instant {
        *self.instant.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn unix_now(&self) -> i64 {
        self.unix.load(Ordering::SeqCst)
    }
}
