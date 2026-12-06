//! Stable machine fingerprint shared by `glass-master` and `glass-host`.

use std::env;
use std::fs;

use crate::crypto::sha256_hex;

/// Returns the raw machine identifier before hashing.
///
/// Checks `GLASS_MACHINE_ID` first, then standard Linux `/etc/machine-id` paths,
/// and falls back to hostname + OS/arch so containers/hosts remain uniquely identified.
#[must_use]
pub fn raw_machine_id() -> String {
    if let Ok(override_id) = env::var("GLASS_MACHINE_ID") {
        let trimmed = override_id.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }

    for path in [
        "/etc/machine-id",
        "/var/lib/dbus/machine-id",
        "/sys/class/dmi/id/product_uuid",
    ] {
        if let Ok(text) = fs::read_to_string(path) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
    }

    let host = env::var("COMPUTERNAME")
        .or_else(|_| env::var("HOSTNAME"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            fs::read_to_string("/etc/hostname")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "unknown-host".to_owned());

    format!("{host}:{}:{}", env::consts::OS, env::consts::ARCH)
}

/// Stable, non-reversible 16-hex machine fingerprint.
#[must_use]
pub fn machine_id() -> String {
    let digest = sha256_hex(raw_machine_id().as_bytes());
    digest.chars().take(16).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn machine_id_is_deterministic_and_16_hex() {
        let id1 = machine_id();
        let id2 = machine_id();
        assert_eq!(id1, id2);
        assert_eq!(id1.len(), 16);
        assert!(
            id1.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
    }
}
