//! Typed YAML configuration loader for `glass-master` and `glass-host`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Error returned while loading or parsing `config.yaml`.
#[derive(Debug, Error)]
pub enum ConfigError {
    /// Failed to read configuration file from disk.
    #[error("failed to read config file {path}: {source}")]
    Io {
        /// Config file path.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// YAML syntax or type deserialization error.
    #[error("invalid YAML config: {0}")]
    Yaml(#[from] serde_yaml_ng::Error),
}

/// Top-level configuration loaded by `glass-master` and `glass-host`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct GlassConfig {
    /// Local SQLite storage paths.
    pub storage: StorageConfig,
    /// Control-plane (`glass-master`) settings.
    pub master: MasterConfig,
    /// Execution host (`glass-host`) settings.
    pub host: HostConfig,
    /// Proxy and short-lived proxy pool settings.
    pub proxy: ProxyConfig,
    /// Signed self-update release settings.
    pub update: UpdateConfig,
}

impl GlassConfig {
    /// Parses configuration from a YAML string, applying defaults for omitted keys.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::Yaml`] if the YAML fails to parse.
    pub fn from_yaml_str(raw: &str) -> Result<Self, ConfigError> {
        let cleaned = raw.trim_start_matches('\u{feff}');
        if cleaned.trim().is_empty() {
            return Ok(Self::default());
        }
        Ok(serde_yaml_ng::from_str(cleaned)?)
    }

    /// Loads and parses a YAML configuration file from disk.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::Io`] or [`ConfigError::Yaml`].
    pub fn load_file(path: &Path) -> Result<Self, ConfigError> {
        let raw = std::fs::read_to_string(path).map_err(|source| ConfigError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Self::from_yaml_str(&raw)
    }

    /// Returns the effective WebSocket read timeout in seconds (`max(60, 3 * heartbeat)` unless overridden).
    #[must_use]
    pub fn effective_ws_read_timeout_secs(&self) -> u64 {
        if self.master.ws_read_timeout_secs > 0 {
            self.master.ws_read_timeout_secs
        } else {
            self.host.heartbeat_interval_secs.saturating_mul(3).max(60)
        }
    }
}

/// Normalizes `master.cookie_samesite` into canonical `"Lax"`, `"Strict"`, or `"None"`.
#[must_use]
pub fn normalize_cookie_samesite(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "lax" => Some("Lax"),
        "strict" => Some("Strict"),
        "none" => Some("None"),
        _ => None,
    }
}

/// Validates startup security invariants for `glass-master` before opening databases or binding sockets.
///
/// Empty `cors_origins` is intentionally permitted in production (no `CorsLayer` is mounted, enforcing
/// strict same-origin). Outside `--dev` mode, non-empty `cluster_token` and `credential_key` are ALWAYS
/// required regardless of bind address (e.g. `127.0.0.1` behind Nginx), and invalid `cookie_samesite` fails closed.
///
/// # Errors
///
/// Returns a diagnostic message when security invariants are violated.
pub fn validate_master_startup(cfg: &GlassConfig, dev_mode: bool) -> Result<(), String> {
    if normalize_cookie_samesite(&cfg.master.cookie_samesite).is_none() {
        return Err(format!(
            "invalid master.cookie_samesite {:?}: expected Lax, Strict, or None",
            cfg.master.cookie_samesite
        ));
    }
    for raw in &cfg.master.cors_origins {
        parse_cors_origin(raw).map_err(|err| format!("invalid master.cors_origins: {err}"))?;
    }
    if !dev_mode {
        if cfg.master.cluster_token.trim().is_empty() {
            return Err("master.cluster_token must not be empty without --dev".to_owned());
        }
        if cfg.master.credential_key.trim().is_empty() {
            return Err("master.credential_key must not be empty without --dev".to_owned());
        }
    }
    Ok(())
}

/// Parses and normalizes one `master.cors_origins` entry.
///
/// # Errors
///
/// Returns a diagnostic message when the origin is not an absolute `http(s)` origin
/// without userinfo, path, query, fragment, or wildcard.
pub fn parse_cors_origin(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("origin is empty".to_owned());
    }
    if trimmed.contains('*') {
        return Err(format!(
            "invalid origin {trimmed:?}: wildcards are not allowed with credentialed CORS"
        ));
    }
    let parsed =
        url::Url::parse(trimmed).map_err(|err| format!("invalid origin {trimmed:?}: {err}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!(
            "invalid origin {trimmed:?}: scheme must be http or https"
        ));
    }
    if parsed.host_str().is_none() {
        return Err(format!("invalid origin {trimmed:?}: host is required"));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(format!(
            "invalid origin {trimmed:?}: userinfo is not allowed"
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(format!(
            "invalid origin {trimmed:?}: query and fragment are not allowed"
        ));
    }
    if parsed.path() != "/" {
        return Err(format!("invalid origin {trimmed:?}: path is not allowed"));
    }
    Ok(parsed.origin().ascii_serialization())
}

/// Storage directory and dual SQLite file paths (`ADR-0006`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StorageConfig {
    /// Root data directory.
    pub data_dir: String,
    /// Path to persistent asset catalog SQLite database.
    pub catalog_db: String,
    /// Path to high-churn runtime queue/lease SQLite database.
    pub runtime_db: String,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            data_dir: "data".to_owned(),
            catalog_db: "data/catalog.db".to_owned(),
            runtime_db: "data/runtime.db".to_owned(),
        }
    }
}

/// Control-plane (`glass-master`) settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MasterConfig {
    /// Human-plane HTTP/WS bind address (`host:port`), normally loopback behind Cloudflare Tunnel.
    pub bind_addr: String,
    /// Machine-plane HTTP/WS bind address (`host:port`), reachable from loopback + tailnet only.
    pub machine_bind_addr: String,
    /// Extra human-plane listeners (e.g. `127.0.0.1:8083` behind `tailscale serve`).
    pub extra_human_binds: Vec<String>,
    /// Extra machine-plane listeners (e.g. `<tailnet-ip>:8082`).
    pub extra_machine_binds: Vec<String>,
    /// Optional TLS machine-plane bind address (`host:port`); empty disables the TLS listener.
    pub tls_machine_bind_addr: String,
    /// PEM certificate chain for the TLS machine plane (leaf first, then intermediates).
    pub tls_cert_path: String,
    /// PEM private key for the TLS machine plane.
    pub tls_key_path: String,
    /// Shared bearer token authenticating `glass-host` connections.
    pub cluster_token: String,
    /// Accept the shared cluster token on the machine plane during the per-host rollout.
    pub accept_shared_cluster_token: bool,
    /// Secret passphrase or key material protecting stored credentials.
    pub credential_key: String,
    /// Default visible query window in days (`CONTEXT.md`).
    pub query_window_days: u32,
    /// Default task lease duration in seconds.
    pub lease_ttl_secs: u64,
    /// Minimum seconds between two forward list tasks for the same target (`0` = every pass).
    pub list_interval_secs: u64,
    /// Allowed HTTP CORS origins (empty enforces strict same-origin unless `--dev` is enabled).
    pub cors_origins: Vec<String>,
    /// Set `Secure` flag on issued `glass_session` cookies.
    pub cookie_secure: bool,
    /// `SameSite` cookie policy (`Lax`, `Strict`, or `None`).
    pub cookie_samesite: String,
    /// Trust reverse-proxy headers (`X-Forwarded-For`, `X-Real-Ip`, `X-Forwarded-Proto`).
    pub trust_proxy_headers: bool,
    /// Force admins without TOTP to finish setup before using the API.
    pub require_totp_for_admin: bool,
    /// Require `X-Glass-Sig` on human-plane API requests (ship the frontend wrapper first).
    pub require_signature: bool,
    /// Absolute session lifetime in days.
    pub session_ttl_days: u32,
    /// Session idle timeout in hours (`0` = no idle expiry).
    pub session_idle_hours: u32,
    /// Sustained viewer API quota (requests per minute per account).
    pub viewer_rpm: u32,
    /// Viewer API burst allowance.
    pub viewer_burst: u32,
    /// Sustained tenant API quota (requests per minute per account).
    pub tenant_rpm: u32,
    /// Tenant API burst allowance.
    pub tenant_burst: u32,
    /// Maximum page size a tenant may request from the account list (0 = no cap).
    pub tenant_max_page_size: u32,
    /// Maximum account rows a tenant may read per UTC day (0 = unlimited).
    pub tenant_daily_rows: u64,
    /// Consecutive sequential pages that trigger a scan-pattern alert (0 = disabled).
    pub tenant_scan_sequential_limit: u32,
    /// Cooldown applied after a scan-pattern alert, in seconds (0 = no throttle).
    pub tenant_scan_cooldown_secs: u64,
    /// Audit retention in days.
    pub audit_retention_days: u32,
    /// Secret used for tenant tie-break watermarking (empty = reuse `credential_key`).
    pub wm_secret: String,
    /// Maximum active devices per account (0 = unlimited).
    pub max_devices_per_user: u32,
    /// Allow public invite-code registration (target state: false; admin creates tenants).
    pub allow_registration: bool,
    /// Force tenant accounts to finish TOTP setup before using the API.
    pub require_totp_for_tenant: bool,
    /// Enforce passive browser-fingerprint consistency on dashboard sessions.
    pub fingerprint_enforce: bool,
    /// Decoy rows per tenant page (0 = disabled pending business confirmation).
    pub tenant_canary_rows: u32,
    /// Explicit WebSocket read timeout in seconds (`0` = `max(60, 3 * host.heartbeat_interval_secs)`).
    pub ws_read_timeout_secs: u64,
    /// Automatic catalog snapshot interval in hours (`0` = disabled).
    pub backup_auto_hours: u64,
}

impl Default for MasterConfig {
    fn default() -> Self {
        Self {
            bind_addr: "127.0.0.1:8081".to_owned(),
            machine_bind_addr: "127.0.0.1:8082".to_owned(),
            extra_human_binds: Vec::new(),
            extra_machine_binds: Vec::new(),
            tls_machine_bind_addr: String::new(),
            tls_cert_path: String::new(),
            tls_key_path: String::new(),
            cluster_token: String::new(),
            accept_shared_cluster_token: true,
            credential_key: String::new(),
            query_window_days: 30,
            lease_ttl_secs: 180,
            list_interval_secs: 240,
            cors_origins: Vec::new(),
            cookie_secure: false,
            cookie_samesite: "Lax".to_owned(),
            trust_proxy_headers: false,
            require_totp_for_admin: false,
            require_signature: false,
            session_ttl_days: 7,
            session_idle_hours: 8,
            viewer_rpm: 120,
            viewer_burst: 40,
            tenant_rpm: 30,
            tenant_burst: 10,
            tenant_max_page_size: 50,
            tenant_daily_rows: 20_000,
            tenant_scan_sequential_limit: 40,
            tenant_scan_cooldown_secs: 300,
            audit_retention_days: 90,
            wm_secret: String::new(),
            max_devices_per_user: 3,
            allow_registration: true,
            require_totp_for_tenant: true,
            fingerprint_enforce: true,
            tenant_canary_rows: 0,
            ws_read_timeout_secs: 0,
            backup_auto_hours: 24,
        }
    }
}

/// Host daemon (`glass-host`) settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HostConfig {
    /// Unique identifier of this host.
    pub host_id: String,
    /// Display name of this host.
    pub name: String,
    /// Control-plane WebSocket endpoint URL (`ws://...` or `wss://...`).
    pub master_url: String,
    /// PEM CA bundle used to verify `wss://` master certificates; empty uses public roots.
    pub master_ca_pem_path: String,
    /// Shared cluster bearer token.
    pub cluster_token: String,
    /// Minimum logical workers hosted inside this process.
    pub min_workers: u32,
    /// Maximum logical workers hosted inside this process.
    pub max_workers: u32,
    /// Fixed concurrency slots per logical worker (`0` = dynamic between `capacity_min` and `capacity_max`).
    pub capacity: u32,
    /// Lower bound for dynamic concurrency slots per logical worker.
    pub capacity_min: u32,
    /// Upper bound for dynamic concurrency slots per logical worker.
    pub capacity_max: u32,
    /// Memory budget per concurrency slot in MiB.
    pub mem_per_slot_mb: u32,
    /// Memory kept free on the host before assigning slots, in MiB.
    pub mem_reserve_mb: u32,
    /// Heartbeat transmission interval in seconds.
    pub heartbeat_interval_secs: u64,
    /// Seconds to wait for in-flight tasks on graceful shutdown (`0` = no drain).
    pub shutdown_drain_secs: u64,
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            host_id: "host-local".to_owned(),
            name: "Local Host".to_owned(),
            master_url: "ws://127.0.0.1:8080/ws/host".to_owned(),
            master_ca_pem_path: String::new(),
            cluster_token: String::new(),
            min_workers: 1,
            max_workers: 2,
            capacity: 0,
            capacity_min: 4,
            capacity_max: 8,
            mem_per_slot_mb: 64,
            mem_reserve_mb: 512,
            heartbeat_interval_secs: 15,
            shutdown_drain_secs: 30,
        }
    }
}

/// Static or dynamic short-lived proxy configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ProxyConfig {
    /// Static proxy URL (`http://user:pass@host:port` or `socks5://...`).
    pub url: String,
}

/// Ed25519-signed release bundle update configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateConfig {
    /// GitHub repository (`owner/name`) publishing signed release bundles.
    pub github_repo: String,
    /// Token used to read releases from a private repository.
    pub github_token: String,
    /// Hex-encoded 32-byte Ed25519 verifying public key.
    pub public_key_hex: String,
    /// Hex-encoded ML-DSA-65 (FIPS 204) verifying public key as SubjectPublicKeyInfo DER.
    ///
    /// Empty keeps the legacy Ed25519-only verification. Once set, every release
    /// notice must also carry a valid `ml_dsa_sig_hex`.
    pub ml_dsa_public_key_hex: String,
    /// Update polling interval in seconds.
    pub check_interval_secs: u64,
}

impl Default for UpdateConfig {
    fn default() -> Self {
        Self {
            github_repo: String::new(),
            github_token: String::new(),
            public_key_hex: String::new(),
            ml_dsa_public_key_hex: String::new(),
            check_interval_secs: 300,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_yaml_uses_sane_defaults() {
        let cfg = GlassConfig::from_yaml_str("").expect("empty yaml");
        assert_eq!(cfg.storage.catalog_db, "data/catalog.db");
        assert_eq!(cfg.storage.runtime_db, "data/runtime.db");
        assert_eq!(cfg.master.query_window_days, 30);
        assert_eq!(cfg.master.lease_ttl_secs, 180);
        assert_eq!(cfg.host.min_workers, 1);
        assert_eq!(cfg.host.capacity, 0);
        assert_eq!(cfg.host.capacity_min, 4);
        assert_eq!(cfg.host.capacity_max, 8);
        assert_eq!(cfg.host.mem_per_slot_mb, 64);
        assert_eq!(cfg.host.mem_reserve_mb, 512);
        assert_eq!(cfg.host.shutdown_drain_secs, 30);
    }

    #[test]
    fn partial_yaml_overrides_fields_preserving_defaults() {
        let yaml = r#"
master:
  bind_addr: "127.0.0.1:9090"
  query_window_days: 14
host:
  host_id: "android-poco-1"
  max_workers: 4
  capacity_min: 2
  capacity_max: 6
  mem_per_slot_mb: 96
"#;
        let cfg = GlassConfig::from_yaml_str(yaml).expect("partial yaml");
        assert_eq!(cfg.master.bind_addr, "127.0.0.1:9090");
        assert_eq!(cfg.master.query_window_days, 14);
        assert_eq!(cfg.master.lease_ttl_secs, 180);
        assert_eq!(cfg.host.host_id, "android-poco-1");
        assert_eq!(cfg.host.max_workers, 4);
        assert_eq!(cfg.host.capacity_min, 2);
        assert_eq!(cfg.host.capacity_max, 6);
        assert_eq!(cfg.host.mem_per_slot_mb, 96);
        assert_eq!(cfg.storage.catalog_db, "data/catalog.db");
    }

    #[test]
    fn startup_validation_enforces_tokens_whenever_not_dev() {
        let mut cfg = GlassConfig::default();
        assert!(validate_master_startup(&cfg, false).is_err());
        assert!(validate_master_startup(&cfg, true).is_ok());

        // Even 127.0.0.1 behind Nginx must fail without --dev if tokens are missing
        cfg.master.bind_addr = "127.0.0.1:8080".to_owned();
        assert!(validate_master_startup(&cfg, false).is_err());

        cfg.master.cluster_token = "tok".to_owned();
        assert!(validate_master_startup(&cfg, false).is_err());
        cfg.master.credential_key = "key".to_owned();
        assert!(validate_master_startup(&cfg, false).is_ok());

        cfg.master.cookie_samesite = "Bogus".to_owned();
        assert!(validate_master_startup(&cfg, true).is_err());
        cfg.master.cookie_samesite = "None".to_owned();
        assert!(validate_master_startup(&cfg, false).is_ok());

        assert_eq!(cfg.effective_ws_read_timeout_secs(), 60);
        cfg.host.heartbeat_interval_secs = 25;
        assert_eq!(cfg.effective_ws_read_timeout_secs(), 75);
        cfg.master.ws_read_timeout_secs = 15;
        assert_eq!(cfg.effective_ws_read_timeout_secs(), 15);
    }

    #[test]
    fn cors_origins_are_validated_and_normalized() {
        let mut cfg = GlassConfig::default();
        cfg.master.cluster_token = "tok".to_owned();
        cfg.master.credential_key = "key".to_owned();

        for bad in [
            "*",
            "https://example.com/path",
            "ftp://example.com",
            "https://user:pass@example.com",
            "https://example.com?x=1",
            "https://example.com#frag",
            "",
        ] {
            cfg.master.cors_origins = vec![bad.to_owned()];
            assert!(
                validate_master_startup(&cfg, false).is_err(),
                "expected {bad:?} to fail"
            );
        }

        cfg.master.cors_origins = vec![
            "https://example.com/".to_owned(),
            "http://localhost:5173".to_owned(),
        ];
        assert!(validate_master_startup(&cfg, false).is_ok());
        assert_eq!(
            parse_cors_origin("https://example.com/").unwrap(),
            "https://example.com"
        );
    }
}
