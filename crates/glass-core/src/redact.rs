//! Proxy credential and literal URL redaction for logs and persisted error messages (`glass/redact.py` parity).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use regex::Regex;
use url::Url;

/// Replacement token substituted for sensitive proxy URLs and `host:port` literals.
pub const PROXY_PLACEHOLDER: &str = "<proxy>";
const GRACE_PERIOD: Duration = Duration::from_secs(60);
const MAX_RETIRED: usize = 4096;

static CREDENTIAL_PROXY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:https?|socks4a?|socks5h?)://[^\s/@:]+:[^\s/@]+@[^\s/]+")
        .expect("valid credential proxy regex")
});

#[derive(Default)]
struct ProxyLiteralRegistry {
    active: HashMap<String, usize>,
    retired: HashMap<String, Instant>,
    retired_order: VecDeque<String>,
}

impl ProxyLiteralRegistry {
    fn trim(&mut self, now: Instant) {
        self.retired.retain(|_, expires| *expires > now);
        while self.retired.len() > MAX_RETIRED {
            if let Some(oldest) = self.retired_order.pop_front() {
                self.retired.remove(&oldest);
            } else {
                break;
            }
        }
        self.retired_order.retain(|k| self.retired.contains_key(k));
    }
}

static REGISTRY: LazyLock<Mutex<ProxyLiteralRegistry>> =
    LazyLock::new(|| Mutex::new(ProxyLiteralRegistry::default()));

fn extract_literals(url: &str) -> Vec<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut literals = vec![trimmed.to_owned()];
    if let Ok(parsed) = Url::parse(trimmed)
        && let (Some(host), Some(port)) = (parsed.host_str(), parsed.port_or_known_default())
    {
        literals.push(format!("{host}:{port}"));
    }
    literals
}

/// Registers an active proxy URL and its `host:port` literal for reference-counted redaction.
pub fn register_proxy(url: &str) {
    let literals = extract_literals(url);
    if literals.is_empty() {
        return;
    }
    let mut guard = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    for lit in literals {
        *guard.active.entry(lit.clone()).or_insert(0) += 1;
        guard.retired.remove(&lit);
    }
}

/// Releases one reference to `url`, keeping its literals in a 60-second grace set before expiry.
pub fn unregister_proxy(url: &str) {
    let literals = extract_literals(url);
    if literals.is_empty() {
        return;
    }
    let now = Instant::now();
    let mut guard = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    for lit in literals {
        if let Some(count) = guard.active.get_mut(&lit) {
            if *count > 1 {
                *count -= 1;
                continue;
            }
            guard.active.remove(&lit);
        }
        guard.retired.insert(lit.clone(), now + GRACE_PERIOD);
        guard.retired_order.push_back(lit);
    }
    guard.trim(now);
}

/// Replaces credentialed proxy URLs and any registered proxy literals with `<proxy>`.
#[must_use]
pub fn redact_proxy(text: &str) -> String {
    let mut redacted = CREDENTIAL_PROXY_RE
        .replace_all(text, PROXY_PLACEHOLDER)
        .into_owned();
    let now = Instant::now();
    let mut literals: Vec<String> = {
        let mut guard = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        guard.trim(now);
        let uniq: HashSet<&String> = guard.active.keys().chain(guard.retired.keys()).collect();
        uniq.into_iter().cloned().collect()
    };
    literals.sort_by_key(|lit| std::cmp::Reverse(lit.len()));
    for lit in literals {
        if !lit.is_empty() {
            redacted = redacted.replace(&lit, PROXY_PLACEHOLDER);
        }
    }
    redacted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_credential_urls_and_registered_literals_only() {
        let clean = "transient timeout connecting to target";
        assert_eq!(redact_proxy(clean), clean);

        let url_msg = "connect socks5h://alice:s3cr3t@10.20.30.40:1080 failed";
        assert_eq!(redact_proxy(url_msg), "connect <proxy> failed");

        register_proxy("http://bob:pw@203.0.113.9:9999");
        assert_eq!(
            redact_proxy("upstream rejected egress 203.0.113.9:9999"),
            "upstream rejected egress <proxy>"
        );
        unregister_proxy("http://bob:pw@203.0.113.9:9999");
        // Grace period keeps bare host:port redacted briefly after unregister.
        assert_eq!(
            redact_proxy("stale log 203.0.113.9:9999"),
            "stale log <proxy>"
        );
    }
}
