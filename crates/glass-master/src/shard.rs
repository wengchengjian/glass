//! Source-level shuffle sharding via Rendezvous Hashing (`glass/shard.py` parity).
//!
//! Pins each source to a deterministic subset of workers of size `width` so
//! blocks or rate limits on one source stay isolated from unrelated sources.

use std::collections::{BTreeSet, HashMap, HashSet};

use glass_core::crypto::sha256_hex;

/// Minimum eligible sources before sharding provides meaningful blast-radius isolation.
pub const MIN_SOURCES: usize = 2;

/// Deterministic mapping of `source -> allowed worker_ids` plus exempt worker IDs.
#[derive(Debug, Clone, Default)]
pub struct ShardPlan {
    /// Allowed worker subset per sharded source.
    pub shards: HashMap<String, HashSet<String>>,
    /// Worker IDs that bypass sharding (e.g. ephemeral workers).
    pub exempt: HashSet<String>,
}

impl ShardPlan {
    /// Returns whether `worker_id` is permitted to claim tasks for `source`.
    #[must_use]
    pub fn allows(&self, source: &str, worker_id: &str) -> bool {
        if self.exempt.contains(worker_id) {
            return true;
        }
        match self.shards.get(source) {
            Some(allowed) => allowed.contains(worker_id),
            None => true,
        }
    }
}

/// Computes the deterministic shard epoch (`0` disables time-based rotation).
#[must_use]
pub const fn shard_epoch(now_secs: u64, rotation_minutes: u64) -> u64 {
    if rotation_minutes == 0 {
        return 0;
    }
    now_secs / (rotation_minutes * 60)
}

/// Selects the deterministic top-`width` workers for `source` using Rendezvous Hashing.
#[must_use]
pub fn shard_for(
    source: &str,
    workers: &[String],
    width: usize,
    epoch: u64,
    generation: u64,
) -> HashSet<String> {
    if width == 0 {
        return HashSet::new();
    }
    let unique: BTreeSet<&str> = workers.iter().map(String::as_str).collect();
    if unique.is_empty() {
        return HashSet::new();
    }
    let mut ranked: Vec<(String, String)> = unique
        .into_iter()
        .map(|wid| {
            let score = sha256_hex(format!("{epoch}:{generation}:{source}:{wid}").as_bytes());
            (score, wid.to_owned())
        })
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    ranked.into_iter().take(width).map(|(_, wid)| wid).collect()
}

/// Returns whether source sharding should activate for the current cluster topology.
#[must_use]
pub const fn sharding_enabled(
    configured_width: usize,
    eligible_source_count: usize,
    worker_count: usize,
) -> bool {
    configured_width > 0 && eligible_source_count >= MIN_SOURCES && worker_count > configured_width
}

/// Builds per-source shard sets across eligible sources.
#[must_use]
pub fn build_shards(
    eligible: &HashMap<String, Vec<String>>,
    width: usize,
    epoch: u64,
    generation: u64,
) -> HashMap<String, HashSet<String>> {
    eligible
        .iter()
        .map(|(source, workers)| {
            (
                source.clone(),
                shard_for(source, workers, width, epoch, generation),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rendezvous_hashing_is_deterministic_and_preserves_subset_on_scale() {
        let base_workers: Vec<String> = (1..=6).map(|i| format!("w-{i}")).collect();
        let a = shard_for("demo-market", &base_workers, 3, 10, 1);
        let b = shard_for("demo-market", &base_workers, 3, 10, 1);
        assert_eq!(a, b);
        assert_eq!(a.len(), 3);

        // Adding one worker disrupts at most one slot in top-k.
        let mut expanded = base_workers;
        expanded.push("w-7".to_owned());
        let c = shard_for("demo-market", &expanded, 3, 10, 1);
        assert!(a.intersection(&c).count() >= 2);
    }

    #[test]
    fn sharding_gates_and_exempts_workers() {
        assert!(!sharding_enabled(0, 3, 5));
        assert!(!sharding_enabled(2, 1, 5));
        assert!(!sharding_enabled(3, 3, 3));
        assert!(sharding_enabled(2, 2, 4));
        assert_eq!(shard_epoch(3600, 0), 0);
        assert_eq!(shard_epoch(3600, 30), 2);

        let plan = ShardPlan {
            shards: HashMap::from([("demo-market".to_owned(), HashSet::from(["w-1".to_owned()]))]),
            exempt: HashSet::from(["w-ephem".to_owned()]),
        };
        assert!(plan.allows("demo-market", "w-1"));
        assert!(!plan.allows("demo-market", "w-2"));
        assert!(plan.allows("demo-market", "w-ephem"));
        assert!(plan.allows("demo-exchange", "w-2"));
    }
}
