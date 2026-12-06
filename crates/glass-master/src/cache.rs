//! Bounded in-memory TTL response cache for read-heavy control-plane API handlers.

use std::collections::HashMap;
use std::sync::RwLock;
use std::time::{Duration, Instant};

use serde_json::Value;

#[derive(Debug, Clone)]
struct CacheEntry {
    value: Value,
    expires_at: Instant,
}

/// Thread-safe bounded TTL cache keyed by route cache keys.
#[derive(Debug)]
pub struct ResponseCache {
    max_entries: usize,
    entries: RwLock<HashMap<String, CacheEntry>>,
}

impl Default for ResponseCache {
    fn default() -> Self {
        Self::new(256)
    }
}

impl ResponseCache {
    /// Creates a cache holding at most `max_entries` live entries.
    #[must_use]
    pub fn new(max_entries: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            entries: RwLock::new(HashMap::new()),
        }
    }

    /// Returns a cloned cached JSON payload if the entry exists and has not expired.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<Value> {
        let now = Instant::now();
        let guard = self.entries.read().unwrap_or_else(|e| e.into_inner());
        guard
            .get(key)
            .filter(|entry| now < entry.expires_at)
            .map(|entry| entry.value.clone())
    }

    /// Returns a cloned payload even if its TTL has elapsed.
    ///
    /// Stale-while-revalidate callers serve this value immediately and refresh the entry
    /// in the background, so a slow aggregate never lands on the request path twice.
    #[must_use]
    pub fn get_stale(&self, key: &str) -> Option<Value> {
        let guard = self.entries.read().unwrap_or_else(|e| e.into_inner());
        guard.get(key).map(|entry| entry.value.clone())
    }

    /// Inserts or replaces a cached payload with the specified `ttl`.
    pub fn insert(&self, key: impl Into<String>, value: Value, ttl: Duration) {
        if ttl.is_zero() {
            return;
        }
        let now = Instant::now();
        let key = key.into();
        let mut guard = self.entries.write().unwrap_or_else(|e| e.into_inner());
        if !guard.contains_key(&key) && guard.len() >= self.max_entries {
            guard.retain(|_, entry| now < entry.expires_at);
            if guard.len() >= self.max_entries
                && let Some(evict_key) = guard
                    .iter()
                    .min_by_key(|(_, entry)| entry.expires_at)
                    .map(|(k, _)| k.clone())
            {
                guard.remove(&evict_key);
            }
        }
        guard.insert(
            key,
            CacheEntry {
                value,
                expires_at: now + ttl,
            },
        );
    }

    /// Removes all cached entries whose keys start with `prefix`.
    pub fn invalidate_prefix(&self, prefix: &str) {
        let mut guard = self.entries.write().unwrap_or_else(|e| e.into_inner());
        guard.retain(|k, _| !k.starts_with(prefix));
    }

    /// Clears all entries from the cache.
    pub fn clear(&self) {
        self.entries
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn cache_hits_expires_invalidates_and_evicts() {
        let cache = ResponseCache::new(2);
        cache.insert("stats:30", json!({"total": 10}), Duration::from_secs(30));
        cache.insert("stats_trend:7", json!([1, 2]), Duration::from_secs(30));
        assert_eq!(cache.get("stats:30"), Some(json!({"total": 10})));

        // Evicts oldest/earliest entry when exceeding max_entries=2.
        cache.insert("other:1", json!(true), Duration::from_secs(60));
        assert_eq!(cache.get("other:1"), Some(json!(true)));

        // Prefix invalidation clears stats* keys only.
        cache.invalidate_prefix("stats");
        assert_eq!(cache.get("stats:30"), None);
        assert_eq!(cache.get("stats_trend:7"), None);
        assert_eq!(cache.get("other:1"), Some(json!(true)));

        // Short TTL expiry.
        cache.insert("ephemeral", json!(42), Duration::from_millis(15));
        assert_eq!(cache.get("ephemeral"), Some(json!(42)));
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(cache.get("ephemeral"), None);
        assert_eq!(cache.get_stale("ephemeral"), Some(json!(42)));
    }
}
