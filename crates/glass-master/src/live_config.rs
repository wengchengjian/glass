//! Live master policy: autoscaling, host capacity heuristics, and crawl limits that
//! apply without restarting the master (`GET/PUT /api/config/live`).
//!
//! Host-side knobs that the Rust architecture does not own (cloud burst, worker
//! fallback, host rate limiting) are present in the payload for the settings UI but
//! rejected on save, so the panel can never claim behavior the master does not have.

use glass_core::db_sea::{SeaCatalog, SeaDbError};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `settings` key holding the live config JSON.
pub const SETTINGS_KEY: &str = "live_config";

/// Autoscaling policy for logical workers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutoscaleConfig {
    /// Whether the controller may spawn/stop workers.
    pub enabled: bool,
    /// Pending tasks per online worker above which another worker is spawned.
    pub scale_up_ratio: f64,
    /// Minimum seconds between two spawns.
    pub scale_up_cooldown: u64,
    /// Seconds a worker must stay idle before it is stopped.
    pub idle_down_seconds: u64,
    /// Hosts with less available memory are not scaled up.
    pub min_host_avail_mb: f64,
    /// Never scale below this many workers.
    pub min_workers: u32,
    /// Never scale above this many workers.
    pub max_workers: u32,
}

/// Host capacity heuristics used by the autoscale controller.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ElasticConfig {
    /// Idle browser sleep hint (also the minimum worker idle-down grace).
    pub browser_idle_sleep_seconds: u64,
    /// Hosts below this battery percentage (while discharging) are not scaled up.
    pub low_battery_sleep_pct: u8,
    /// Minimum workers per host the controller keeps when possible.
    pub capacity_min: u32,
    /// Maximum workers per host.
    pub capacity_max: u32,
    /// Memory budget per logical worker (MiB).
    pub mem_per_slot_mb: f64,
    /// Memory kept free on a host (MiB).
    pub mem_reserve_mb: f64,
    /// Hosts above this CPU percentage are not scaled up.
    pub cpu_high_pct: f64,
}

/// Crawl limits enforced by the master scheduler/WS layer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CrawlPolicy {
    /// Maximum list pages followed per pagination chain.
    pub max_pages: u32,
    /// Minimum seconds between detail-lane enqueues (`0` = every pass).
    pub detail_interval_seconds: u64,
    /// Host-side rate limiting; not honored by the master.
    pub rate_limit_enabled: bool,
    /// Host-side rate limit (requests per second).
    pub rate_limit_rps: f64,
    /// Host-side burst allowance.
    pub rate_limit_burst: f64,
    /// Host-side jitter fraction.
    pub rate_limit_jitter: f64,
    /// Minimum block cooldown the master records (seconds).
    pub block_cooldown_base: u64,
    /// Maximum block cooldown the master records (seconds).
    pub block_cooldown_max: u64,
    /// Worker fallback mode; host-local and not honored by the master.
    pub fallback_worker: bool,
    /// Always fall back; host-local and not honored by the master.
    pub fallback_always: bool,
    /// Fallback worker capacity; host-local and not honored by the master.
    pub fallback_capacity: u32,
    /// Rendezvous-hashing worker shard width per source (`0` disables sharding).
    #[serde(default)]
    pub shard_width: u32,
    /// Shard epoch rotation cadence in minutes (`0` disables periodic rotation).
    #[serde(default)]
    pub shard_rotation_minutes: u64,
    /// Manual shard generation bump to reshuffle shards on demand.
    #[serde(default)]
    pub shard_generation: u64,
}

/// Cloud burst provider settings; not available in the Rust master.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BurstConfig {
    /// Whether burst spawning is requested (rejected on save).
    pub enabled: bool,
    /// Provider slug (`webhook`, `fly`).
    pub provider: String,
    /// Maximum burst instances.
    pub max_instances: u32,
    /// Cooldown between burst actions (seconds).
    pub cooldown_seconds: u64,
    /// Tasks each burst instance can run.
    pub worker_capacity: u32,
    /// Webhook that spawns an instance.
    pub spawn_url: String,
    /// Webhook that destroys an instance.
    pub destroy_url: String,
    /// Fly.io application name.
    pub fly_app: String,
}

/// Full live-config payload returned by `GET /api/config/live`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveConfig {
    /// Autoscaling policy.
    pub autoscale: AutoscaleConfig,
    /// Host capacity heuristics.
    pub elastic: ElasticConfig,
    /// Crawl limits.
    pub crawl: CrawlPolicy,
    /// Cloud burst settings (not available).
    pub burst: BurstConfig,
}

impl Default for LiveConfig {
    fn default() -> Self {
        Self {
            autoscale: AutoscaleConfig {
                enabled: true,
                scale_up_ratio: 4.0,
                scale_up_cooldown: 60,
                idle_down_seconds: 600,
                min_host_avail_mb: 256.0,
                min_workers: 1,
                max_workers: 8,
            },
            elastic: ElasticConfig {
                browser_idle_sleep_seconds: 300,
                low_battery_sleep_pct: 20,
                capacity_min: 1,
                capacity_max: 4,
                mem_per_slot_mb: 512.0,
                mem_reserve_mb: 512.0,
                cpu_high_pct: 85.0,
            },
            crawl: CrawlPolicy {
                max_pages: 10,
                detail_interval_seconds: 0,
                rate_limit_enabled: false,
                rate_limit_rps: 1.0,
                rate_limit_burst: 3.0,
                rate_limit_jitter: 0.2,
                block_cooldown_base: 60,
                block_cooldown_max: 900,
                fallback_worker: false,
                fallback_always: false,
                fallback_capacity: 1,
                shard_width: 0,
                shard_rotation_minutes: 0,
                shard_generation: 0,
            },
            burst: BurstConfig {
                enabled: false,
                provider: String::new(),
                max_instances: 0,
                cooldown_seconds: 0,
                worker_capacity: 1,
                spawn_url: String::new(),
                destroy_url: String::new(),
                fly_app: String::new(),
            },
        }
    }
}

impl LiveConfig {
    /// Loads the stored config, filling missing fields from [`Self::default`].
    #[must_use]
    pub async fn load(catalog: &SeaCatalog) -> Self {
        let Ok(Some(raw)) = catalog.get_setting(SETTINGS_KEY).await else {
            return Self::default();
        };
        let Ok(stored) = serde_json::from_str::<Value>(&raw) else {
            return Self::default();
        };
        let mut merged = serde_json::to_value(Self::default()).unwrap_or_default();
        merge(&mut merged, stored);
        serde_json::from_value(merged).unwrap_or_default()
    }

    /// Validates and persists the config.
    ///
    /// # Errors
    ///
    /// Returns a human-readable reason for invalid bounds or for enabling features
    /// the Rust master does not implement, and [`SeaDbError`] when the settings row
    /// cannot be written.
    pub async fn save(&self, catalog: &SeaCatalog) -> Result<(), SaveError> {
        self.validate()?;
        let raw = serde_json::to_string(self).map_err(|e| SaveError::Db(e.to_string()))?;
        catalog
            .set_setting(SETTINGS_KEY, &raw)
            .await
            .map_err(|e: SeaDbError| SaveError::Db(e.to_string()))
    }

    /// Rejects values the controller cannot honor.
    ///
    /// # Errors
    ///
    /// Returns a human-readable reason for the first violated bound.
    pub fn validate(&self) -> Result<(), String> {
        let a = &self.autoscale;
        if a.scale_up_ratio <= 0.0 || !a.scale_up_ratio.is_finite() {
            return Err("autoscale.scale_up_ratio must be > 0".to_owned());
        }
        if a.min_workers > a.max_workers {
            return Err("autoscale.min_workers must be <= autoscale.max_workers".to_owned());
        }
        if a.max_workers == 0 {
            return Err("autoscale.max_workers must be >= 1".to_owned());
        }
        let e = &self.elastic;
        if e.capacity_min == 0 || e.capacity_min > e.capacity_max {
            return Err("elastic.capacity_min must be >= 1 and <= capacity_max".to_owned());
        }
        if e.mem_per_slot_mb <= 0.0 || e.mem_reserve_mb < 0.0 {
            return Err("elastic memory budgets must be positive".to_owned());
        }
        let c = &self.crawl;
        if !(1..=100).contains(&c.max_pages) {
            return Err("crawl.max_pages must be within 1..=100".to_owned());
        }
        if c.block_cooldown_base > c.block_cooldown_max {
            return Err("crawl.block_cooldown_base must be <= block_cooldown_max".to_owned());
        }
        if c.rate_limit_enabled {
            return Err(
                "host rate limiting is configured in each host's config.yaml; the master cannot apply it"
                    .to_owned(),
            );
        }
        if c.fallback_worker || c.fallback_always {
            return Err(
                "worker fallback is host-local in the Rust host; the master cannot apply it"
                    .to_owned(),
            );
        }
        if self.burst.enabled {
            return Err(
                "cloud burst is not available in the Rust master; attach more hosts instead"
                    .to_owned(),
            );
        }
        Ok(())
    }

    /// block cooldown clamped to the configured base/max bounds.
    #[must_use]
    pub fn clamp_block_cooldown(&self, retry_after_secs: u64) -> u64 {
        retry_after_secs.max(self.crawl.block_cooldown_base).min(
            self.crawl
                .block_cooldown_max
                .max(self.crawl.block_cooldown_base),
        )
    }
}

/// Save failure: a validation message or a storage error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveError {
    /// The config violates bounds or requests unsupported behavior.
    Invalid(String),
    /// The settings row could not be written.
    Db(String),
}

impl std::fmt::Display for SaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(msg) | Self::Db(msg) => f.write_str(msg),
        }
    }
}

impl From<String> for SaveError {
    fn from(value: String) -> Self {
        Self::Invalid(value)
    }
}

/// Recursively overlays stored values onto the default JSON (objects merge, arrays replace).
fn merge(base: &mut Value, overlay: Value) {
    match (base.as_object_mut(), overlay) {
        (Some(base_map), Value::Object(overlay_map)) => {
            for (key, value) in overlay_map {
                match base_map.get_mut(&key) {
                    Some(slot) => merge(slot, value),
                    None => {
                        base_map.insert(key, value);
                    }
                }
            }
        }
        (_, overlay) => *base = overlay,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn defaults_and_partial_overrides_merge() {
        let catalog = SeaCatalog::open("sqlite::memory:").await.unwrap();
        catalog.migrate().await.unwrap();
        assert_eq!(LiveConfig::load(&catalog).await, LiveConfig::default());
        catalog
            .set_setting(SETTINGS_KEY, r#"{"autoscale":{"enabled":true}}"#)
            .await
            .unwrap();
        let loaded = LiveConfig::load(&catalog).await;
        assert!(loaded.autoscale.enabled);
        assert_eq!(loaded.autoscale.max_workers, 8);
        assert_eq!(loaded.crawl.max_pages, 10);

        let mut cfg = loaded.clone();
        cfg.crawl.max_pages = 3;
        cfg.save(&catalog).await.unwrap();
        assert_eq!(LiveConfig::load(&catalog).await.crawl.max_pages, 3);
    }

    #[test]
    fn validation_rejects_unsupported_features_and_bad_bounds() {
        let mut cfg = LiveConfig::default();
        cfg.burst.enabled = true;
        assert!(cfg.validate().is_err());
        cfg.burst.enabled = false;
        cfg.crawl.rate_limit_enabled = true;
        assert!(cfg.validate().is_err());
        cfg.crawl.rate_limit_enabled = false;
        cfg.autoscale.max_workers = 0;
        assert!(cfg.validate().is_err());
        cfg.autoscale.max_workers = 2;
        cfg.crawl.max_pages = 0;
        assert!(cfg.validate().is_err());
        cfg.crawl.max_pages = 10;
        assert!(cfg.validate().is_ok());

        assert_eq!(cfg.clamp_block_cooldown(5), 60);
        assert_eq!(cfg.clamp_block_cooldown(5000), 900);
    }
}
