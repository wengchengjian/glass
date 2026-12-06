//! Ed25519 + ML-DSA-65 + SHA-256 verified atomic binary self-updater (`ADR-0005`, `ADR-0018`).

use std::cmp::Ordering;
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::time::Duration;

use thiserror::Error;
use url::Url;

use glass_core::crypto::{CryptoError, verify_release_bundle, verify_release_bundle_hybrid};
use glass_proto::ReleaseNotice;

use crate::http::{HttpClient, HttpError};

/// Errors raised while downloading, verifying, or swapping a release binary.
#[derive(Debug, Error)]
pub enum UpdateError {
    /// Cryptographic digest or Ed25519 signature check failed.
    #[error("release verification failed: {0}")]
    Crypto(#[from] CryptoError),
    /// HTTP download error.
    #[error("release download HTTP error: {0}")]
    Http(#[from] HttpError),
    /// Unexpected non-200 HTTP status while downloading release binary.
    #[error("release download failed with HTTP {0}")]
    HttpStatus(u16),
    /// Release or running version string could not be parsed as semantic version.
    #[error("invalid release version string: {0}")]
    InvalidVersion(String),
    /// Target release version is strictly older than the running version.
    #[error("refusing downgrade from {current} to {target}")]
    DowngradeRejected {
        /// Currently running version string.
        current: String,
        /// Rejected older version string from release notice.
        target: String,
    },
    /// Local filesystem staging or atomic swap error.
    #[error("release filesystem error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PreReleaseId {
    Numeric(u64),
    Alphanumeric(String),
}

impl Ord for PreReleaseId {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
            (Self::Numeric(_), Self::Alphanumeric(_)) => Ordering::Less,
            (Self::Alphanumeric(_), Self::Numeric(_)) => Ordering::Greater,
            (Self::Alphanumeric(a), Self::Alphanumeric(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PreReleaseId {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SemVer {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Vec<PreReleaseId>,
}

impl SemVer {
    fn parse(raw: &str) -> Result<Self, UpdateError> {
        let trimmed = raw.trim();
        let without_v = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);

        let (core_and_pre, build_opt) = match without_v.split_once('+') {
            Some((left, build)) => (left, Some(build)),
            None => (without_v, None),
        };
        if let Some(build) = build_opt
            && (build.is_empty()
                || build.split('.').any(|seg| {
                    seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                }))
        {
            return Err(UpdateError::InvalidVersion(raw.to_owned()));
        }

        let (core, pre_opt) = match core_and_pre.split_once('-') {
            Some((left, pre)) => (left, Some(pre)),
            None => (core_and_pre, None),
        };

        let mut parts = core.split('.');
        let (Some(maj_s), Some(min_s), Some(pat_s), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(UpdateError::InvalidVersion(raw.to_owned()));
        };

        let parse_core_num = |s: &str| -> Result<u64, UpdateError> {
            if s.is_empty()
                || (s.len() > 1 && s.starts_with('0'))
                || !s.bytes().all(|b| b.is_ascii_digit())
            {
                return Err(UpdateError::InvalidVersion(raw.to_owned()));
            }
            s.parse::<u64>()
                .map_err(|_| UpdateError::InvalidVersion(raw.to_owned()))
        };

        let major = parse_core_num(maj_s)?;
        let minor = parse_core_num(min_s)?;
        let patch = parse_core_num(pat_s)?;

        let pre = match pre_opt {
            None => Vec::new(),
            Some(pre_str) => {
                if pre_str.is_empty() {
                    return Err(UpdateError::InvalidVersion(raw.to_owned()));
                }
                let mut ids = Vec::new();
                for seg in pre_str.split('.') {
                    if seg.is_empty()
                        || !seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    {
                        return Err(UpdateError::InvalidVersion(raw.to_owned()));
                    }
                    if seg.bytes().all(|b| b.is_ascii_digit()) {
                        if seg.len() > 1 && seg.starts_with('0') {
                            return Err(UpdateError::InvalidVersion(raw.to_owned()));
                        }
                        let num = seg
                            .parse::<u64>()
                            .map_err(|_| UpdateError::InvalidVersion(raw.to_owned()))?;
                        ids.push(PreReleaseId::Numeric(num));
                    } else {
                        ids.push(PreReleaseId::Alphanumeric(seg.to_owned()));
                    }
                }
                ids
            }
        };

        Ok(Self {
            major,
            minor,
            patch,
            pre,
        })
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                // Normal release > pre-release per SemVer 2.0.0 §11.3.
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => self.pre.cmp(&other.pre),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Outcome of processing a [`ReleaseNotice`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateOutcome {
    /// Target version matches the running version; nothing to do.
    SkippedSameVersion,
    /// Self-update public key is not configured.
    Disabled,
    /// Verified payload was written atomically to `binary_path`.
    Applied {
        /// Installed version string.
        version: String,
        /// Final executable path on disk.
        binary_path: PathBuf,
    },
}

/// Verifies signed release bundles and performs an atomic on-disk binary swap.
#[derive(Debug, Clone)]
pub struct SelfUpdater {
    /// Hex-encoded 32-byte Ed25519 verifying public key.
    pub public_key_hex: String,
    /// Hex-encoded ML-DSA-65 verifying public key as SubjectPublicKeyInfo DER.
    ///
    /// Empty keeps legacy Ed25519-only verification. When set, `ReleaseNotice`
    /// must also carry a valid `ml_dsa_sig_hex`.
    pub ml_dsa_public_key_hex: String,
    /// Currently running `glass-host` version string.
    pub current_version: String,
    /// Destination binary path to atomically replace.
    pub target_binary: PathBuf,
    /// Optional HTTP base URL derived from `host.master_url` (`http://host:port`) for relative downloads.
    pub master_http_base: String,
    /// Optional cluster bearer token sent via `X-Cluster-Token` when downloading from the master.
    pub cluster_token: String,
    /// Optional PEM CA bundle trusting a private-CA master (`wss://` machine plane).
    pub master_ca_pem_path: String,
}

impl SelfUpdater {
    /// Creates an updater targeting the currently running executable path.
    ///
    /// # Errors
    ///
    /// Returns [`UpdateError::Io`] if `std::env::current_exe` cannot be resolved.
    pub fn for_current_exe(
        public_key_hex: String,
        current_version: String,
    ) -> Result<Self, UpdateError> {
        Ok(Self {
            public_key_hex,
            ml_dsa_public_key_hex: String::new(),
            current_version,
            target_binary: std::env::current_exe()?,
            master_http_base: String::new(),
            master_ca_pem_path: String::new(),
            cluster_token: String::new(),
        })
    }

    /// Enables mandatory ML-DSA-65 verification alongside Ed25519.
    #[must_use]
    pub fn with_ml_dsa_public_key(mut self, ml_dsa_public_key_hex: String) -> Self {
        self.ml_dsa_public_key_hex = ml_dsa_public_key_hex;
        self
    }

    /// Attaches master HTTP base derivation and `X-Cluster-Token` authentication for Leader-proxied downloads.
    #[must_use]
    pub fn with_master_auth(mut self, master_ws_url: &str, cluster_token: String) -> Self {
        self.master_http_base = ws_url_to_http_base(master_ws_url);
        self.cluster_token = cluster_token;
        self
    }

    /// Trusts a private CA when downloading release files from the master over `https://`.
    #[must_use]
    pub fn with_master_ca(mut self, ca_pem_path: String) -> Self {
        self.master_ca_pem_path = ca_pem_path;
        self
    }

    /// Sidecar file path recording the installed OTA release tag next to `exe`.
    #[must_use]
    pub fn version_sidecar_path(exe: &Path) -> PathBuf {
        let mut s: OsString = exe.as_os_str().to_os_string();
        s.push(".version");
        PathBuf::from(s)
    }

    /// Returns the installed OTA version sidecar next to `exe`, or `fallback` when absent/empty.
    #[must_use]
    pub fn effective_version_for_exe(exe: &Path, fallback: &str) -> String {
        if let Ok(raw) = fs::read_to_string(Self::version_sidecar_path(exe)) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
        fallback.to_owned()
    }

    /// Resolves a relative `/api/release/file/...` URL against `master_http_base` when configured.
    #[must_use]
    pub fn resolve_download_url(&self, raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.starts_with('/') && !self.master_http_base.is_empty() {
            format!("{}{}", self.master_http_base.trim_end_matches('/'), trimmed)
        } else {
            trimmed.to_owned()
        }
    }

    fn check_version_progression(
        &self,
        target_raw: &str,
    ) -> Result<Option<UpdateOutcome>, UpdateError> {
        let current = SemVer::parse(&self.current_version)?;
        let target = SemVer::parse(target_raw)?;
        match target.cmp(&current) {
            Ordering::Equal => Ok(Some(UpdateOutcome::SkippedSameVersion)),
            Ordering::Less => Err(UpdateError::DowngradeRejected {
                current: self.current_version.trim().to_owned(),
                target: target_raw.trim().to_owned(),
            }),
            Ordering::Greater => Ok(None),
        }
    }

    /// Downloads, verifies, and atomically installs the bundle referenced by `notice`.
    ///
    /// # Errors
    ///
    /// Returns [`UpdateError`] on invalid/downgraded versions, HTTP, verification, or filesystem failure.
    pub async fn download_and_apply(
        &self,
        notice: &ReleaseNotice,
        proxy: Option<&str>,
    ) -> Result<UpdateOutcome, UpdateError> {
        if let Some(outcome) = self.check_version_progression(&notice.version)? {
            return Ok(outcome);
        }
        if self.public_key_hex.trim().is_empty() {
            return Ok(UpdateOutcome::Disabled);
        }
        let url = self.resolve_download_url(&notice.download_url);
        let from_master =
            !self.master_http_base.is_empty() && url.starts_with(&self.master_http_base);
        let effective_proxy = if from_master { None } else { proxy };
        let ca_pem_path = if from_master && !self.master_ca_pem_path.trim().is_empty() {
            Some(Path::new(&self.master_ca_pem_path))
        } else {
            None
        };
        let client =
            HttpClient::new_with_ca(effective_proxy, Duration::from_secs(120), ca_pem_path)?;
        let (status, bytes) = if from_master && !self.cluster_token.trim().is_empty() {
            let mut headers = HashMap::new();
            headers.insert(
                "X-Cluster-Token".to_owned(),
                self.cluster_token.trim().to_owned(),
            );
            client.get_bytes_with_headers(&url, &headers).await?
        } else {
            client.get_bytes(&url).await?
        };
        if status != 200 {
            return Err(UpdateError::HttpStatus(status));
        }
        self.verify_and_apply_bytes(notice, &bytes)
    }

    /// Verifies `payload` against SHA-256 + Ed25519 signature and atomically replaces `target_binary`.
    ///
    /// # Errors
    ///
    /// Returns [`UpdateError`] if version checks fail, verification fails, or staging/renaming fails.
    pub fn verify_and_apply_bytes(
        &self,
        notice: &ReleaseNotice,
        payload: &[u8],
    ) -> Result<UpdateOutcome, UpdateError> {
        if let Some(outcome) = self.check_version_progression(&notice.version)? {
            return Ok(outcome);
        }
        if self.public_key_hex.trim().is_empty() {
            return Ok(UpdateOutcome::Disabled);
        }

        if self.ml_dsa_public_key_hex.trim().is_empty() {
            verify_release_bundle(
                &self.public_key_hex,
                &notice.ed25519_sig_hex,
                &notice.sha256_hex,
                payload,
            )?;
        } else {
            if notice.ml_dsa_sig_hex.trim().is_empty() {
                return Err(UpdateError::Crypto(CryptoError::InvalidMlDsaSignature));
            }
            verify_release_bundle_hybrid(
                &self.public_key_hex,
                &self.ml_dsa_public_key_hex,
                &notice.ed25519_sig_hex,
                &notice.ml_dsa_sig_hex,
                &notice.sha256_hex,
                payload,
            )?;
        }

        let parent = self
            .target_binary
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)?;

        let file_name = self
            .target_binary
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("glass-host");
        let pid = std::process::id();
        let tmp_path = parent.join(format!("{file_name}.new.{pid}"));

        {
            let mut f = File::create(&tmp_path)?;
            f.write_all(payload)?;
            f.sync_all()?;
        }

        let sidecar_path = Self::version_sidecar_path(&self.target_binary);
        let sidecar_tmp = parent.join(format!("{file_name}.version.new.{pid}"));
        if let Err(err) = (|| -> std::io::Result<()> {
            let mut f = File::create(&sidecar_tmp)?;
            f.write_all(notice.version.trim().as_bytes())?;
            f.sync_all()?;
            Ok(())
        })() {
            let _ = fs::remove_file(&tmp_path);
            let _ = fs::remove_file(&sidecar_tmp);
            return Err(UpdateError::Io(err));
        }

        let seq = BACKUP_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
        let backup_path = parent.join(format!("{file_name}.old.{pid}.{seq}"));
        let had_existing = self.target_binary.exists();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = match fs::metadata(&tmp_path) {
                Ok(meta) => meta.permissions(),
                Err(err) => {
                    let _ = fs::remove_file(&tmp_path);
                    let _ = fs::remove_file(&sidecar_tmp);
                    return Err(UpdateError::Io(err));
                }
            };
            perms.set_mode(0o755);
            if let Err(err) = fs::set_permissions(&tmp_path, perms) {
                let _ = fs::remove_file(&tmp_path);
                let _ = fs::remove_file(&sidecar_tmp);
                return Err(UpdateError::Io(err));
            }
            if had_existing
                && let Err(err) = fs::hard_link(&self.target_binary, &backup_path)
                    .or_else(|_| fs::copy(&self.target_binary, &backup_path).map(|_| ()))
            {
                let _ = fs::remove_file(&tmp_path);
                let _ = fs::remove_file(&sidecar_tmp);
                let _ = fs::remove_file(&backup_path);
                return Err(UpdateError::Io(err));
            }
            if let Err(err) = fs::rename(&tmp_path, &self.target_binary) {
                let _ = fs::remove_file(&tmp_path);
                let _ = fs::remove_file(&sidecar_tmp);
                if had_existing {
                    let _ = fs::remove_file(&backup_path);
                }
                return Err(UpdateError::Io(err));
            }
            if let Err(err) = fs::rename(&sidecar_tmp, &sidecar_path) {
                if had_existing {
                    let _ = fs::rename(&backup_path, &self.target_binary);
                } else {
                    let _ = fs::remove_file(&self.target_binary);
                }
                let _ = fs::remove_file(&sidecar_tmp);
                return Err(UpdateError::Io(err));
            }
            if had_existing {
                let _ = fs::remove_file(&backup_path);
            }
        }

        #[cfg(windows)]
        {
            // A running Windows image cannot be deleted, only renamed. Never reuse a
            // fixed `.old` name: a stale backup may itself be the running image and
            // would make every later `rename(target, backup)` fail.
            if had_existing && let Err(err) = fs::rename(&self.target_binary, &backup_path) {
                let _ = fs::remove_file(&tmp_path);
                let _ = fs::remove_file(&sidecar_tmp);
                return Err(UpdateError::Io(err));
            }
            if let Err(err) = fs::rename(&tmp_path, &self.target_binary) {
                if had_existing && backup_path.exists() {
                    let _ = fs::rename(&backup_path, &self.target_binary);
                }
                let _ = fs::remove_file(&tmp_path);
                let _ = fs::remove_file(&sidecar_tmp);
                return Err(UpdateError::Io(err));
            }
            if let Err(err) = fs::rename(&sidecar_tmp, &sidecar_path) {
                let _ = fs::remove_file(&self.target_binary);
                if had_existing && backup_path.exists() {
                    let _ = fs::rename(&backup_path, &self.target_binary);
                }
                let _ = fs::remove_file(&sidecar_tmp);
                return Err(UpdateError::Io(err));
            }
            cleanup_update_leftovers(parent, file_name, &backup_path);
        }

        Ok(UpdateOutcome::Applied {
            version: notice.version.clone(),
            binary_path: self.target_binary.clone(),
        })
    }
}

static BACKUP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Best-effort removal of staging/backup leftovers from earlier update attempts.
#[cfg(windows)]
fn cleanup_update_leftovers(parent: &Path, file_name: &str, keep: &Path) {
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(rest) = name.strip_prefix(file_name) else {
            continue;
        };
        if rest == ".old"
            || rest.starts_with(".old.")
            || rest.starts_with(".new.")
            || rest.starts_with(".version.new.")
        {
            let path = entry.path();
            if path != keep {
                let _ = fs::remove_file(path);
            }
        }
    }
}

/// Converts `ws(s)://host:port/ws/host` into its `http(s)://host:port` origin base URL.
#[must_use]
pub fn ws_url_to_http_base(ws_url: &str) -> String {
    let Ok(parsed) = Url::parse(ws_url.trim()) else {
        return String::new();
    };
    let scheme = match parsed.scheme() {
        "wss" | "https" => "https",
        "ws" | "http" => "http",
        _ => return String::new(),
    };
    let Some(host) = parsed.host_str() else {
        return String::new();
    };
    match parsed.port() {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    }
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::{Signer, SigningKey};
    use glass_core::crypto::sha256_hex;

    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("glass-updater-test-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    #[test]
    fn ml_dsa_key_requires_a_hybrid_signature() {
        use ml_dsa::{Generate, Keypair, MlDsa65, Signer as MlDsaSigner, pkcs8::EncodePublicKey};

        let dir = temp_dir("hybrid");
        let target = dir.join("glass-host.bin");
        fs::write(&target, b"old-binary-v0.1.0").expect("seed old");

        let payload = b"new-binary-v0.2.0";
        let ed = SigningKey::from_bytes(&[0x55u8; 32]);
        let ml = ml_dsa::SigningKey::<MlDsa65>::generate();
        let ed_pk_hex = hex::encode(ed.verifying_key().to_bytes());
        let ml_pk_hex = hex::encode(
            ml.verifying_key()
                .to_public_key_der()
                .expect("ml-dsa public key der")
                .as_bytes(),
        );
        let notice = ReleaseNotice {
            version: "0.2.0".to_owned(),
            download_url: "https://cdn.example.invalid/glass-host".to_owned(),
            sha256_hex: sha256_hex(payload),
            ed25519_sig_hex: hex::encode(ed.sign(payload).to_bytes()),
            ml_dsa_sig_hex: hex::encode(ml.sign(payload).encode()),
        };

        let updater = SelfUpdater {
            public_key_hex: ed_pk_hex.clone(),
            ml_dsa_public_key_hex: ml_pk_hex.clone(),
            current_version: "0.1.0".to_owned(),
            target_binary: target.clone(),
            master_http_base: String::new(),
            master_ca_pem_path: String::new(),
            cluster_token: String::new(),
        };

        // Once an ML-DSA key is pinned, an Ed25519-only notice is rejected.
        let legacy_only = ReleaseNotice {
            ml_dsa_sig_hex: String::new(),
            ..notice.clone()
        };
        let err = updater
            .verify_and_apply_bytes(&legacy_only, payload)
            .expect_err("legacy-only notice must be rejected");
        assert!(matches!(
            err,
            UpdateError::Crypto(CryptoError::InvalidMlDsaSignature)
        ));

        // Dual-signed notice applies.
        let outcome = updater
            .verify_and_apply_bytes(&notice, payload)
            .expect("hybrid apply");
        assert!(matches!(outcome, UpdateOutcome::Applied { .. }));
        assert_eq!(fs::read(&target).expect("read new"), payload);

        // A host with no ML-DSA key keeps accepting legacy Ed25519-only notices.
        let legacy_target = dir.join("glass-host-legacy.bin");
        fs::write(&legacy_target, b"old-binary-v0.1.0").expect("seed legacy");
        let legacy_updater = SelfUpdater {
            ml_dsa_public_key_hex: String::new(),
            target_binary: legacy_target.clone(),
            ..updater
        };
        let outcome = legacy_updater
            .verify_and_apply_bytes(&legacy_only, payload)
            .expect("legacy apply");
        assert!(matches!(outcome, UpdateOutcome::Applied { .. }));
        assert_eq!(fs::read(&legacy_target).expect("read legacy"), payload);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_and_apply_swaps_binary_atomically() {
        let dir = temp_dir("swap");
        let target = dir.join("glass-host.bin");
        fs::write(&target, b"old-binary-v0.1.0").expect("seed old");

        let signing = SigningKey::from_bytes(&[0x55u8; 32]);
        let pk_hex = hex::encode(signing.verifying_key().to_bytes());
        let new_bytes = b"new-binary-v0.2.0";
        let notice = ReleaseNotice {
            version: "0.2.0".to_owned(),
            download_url: "https://cdn.example.invalid/glass-host".to_owned(),
            sha256_hex: sha256_hex(new_bytes),
            ed25519_sig_hex: hex::encode(signing.sign(new_bytes).to_bytes()),
            ml_dsa_sig_hex: String::new(),
        };

        let updater = SelfUpdater {
            public_key_hex: pk_hex,
            ml_dsa_public_key_hex: String::new(),
            current_version: "0.1.0".to_owned(),
            target_binary: target.clone(),
            master_http_base: String::new(),
            master_ca_pem_path: String::new(),
            cluster_token: String::new(),
        };

        let outcome = updater
            .verify_and_apply_bytes(&notice, new_bytes)
            .expect("apply");
        assert_eq!(
            outcome,
            UpdateOutcome::Applied {
                version: "0.2.0".to_owned(),
                binary_path: target.clone(),
            }
        );
        assert_eq!(fs::read(&target).expect("read new"), new_bytes);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_bad_digest_and_forged_signature_without_modifying_target() {
        let dir = temp_dir("reject");
        let target = dir.join("glass-host.bin");
        fs::write(&target, b"untouched-binary").expect("seed");

        let signing = SigningKey::from_bytes(&[0x11u8; 32]);
        let wrong_signing = SigningKey::from_bytes(&[0x22u8; 32]);
        let pk_hex = hex::encode(signing.verifying_key().to_bytes());
        let payload = b"payload-v0.2.0";

        let updater = SelfUpdater {
            public_key_hex: pk_hex,
            ml_dsa_public_key_hex: String::new(),
            current_version: "0.1.0".to_owned(),
            target_binary: target.clone(),
            master_http_base: String::new(),
            master_ca_pem_path: String::new(),
            cluster_token: String::new(),
        };

        let bad_digest = ReleaseNotice {
            version: "0.2.0".to_owned(),
            download_url: "https://cdn.example.invalid/glass-host".to_owned(),
            sha256_hex: sha256_hex(b"other"),
            ed25519_sig_hex: hex::encode(signing.sign(payload).to_bytes()),
            ml_dsa_sig_hex: String::new(),
        };
        assert!(matches!(
            updater.verify_and_apply_bytes(&bad_digest, payload),
            Err(UpdateError::Crypto(CryptoError::DigestMismatch { .. }))
        ));

        let bad_sig = ReleaseNotice {
            version: "0.2.0".to_owned(),
            download_url: "https://cdn.example.invalid/glass-host".to_owned(),
            sha256_hex: sha256_hex(payload),
            ed25519_sig_hex: hex::encode(wrong_signing.sign(payload).to_bytes()),
            ml_dsa_sig_hex: String::new(),
        };
        assert!(matches!(
            updater.verify_and_apply_bytes(&bad_sig, payload),
            Err(UpdateError::Crypto(CryptoError::InvalidSignature))
        ));

        assert_eq!(fs::read(&target).expect("read"), b"untouched-binary");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn skips_same_version_or_empty_key() {
        let updater = SelfUpdater {
            public_key_hex: String::new(),
            ml_dsa_public_key_hex: String::new(),
            current_version: "0.1.0".to_owned(),
            target_binary: PathBuf::from("unused"),
            master_http_base: String::new(),
            master_ca_pem_path: String::new(),
            cluster_token: String::new(),
        };
        let same = ReleaseNotice {
            version: "0.1.0".to_owned(),
            download_url: String::new(),
            sha256_hex: String::new(),
            ed25519_sig_hex: String::new(),
            ml_dsa_sig_hex: String::new(),
        };
        assert_eq!(
            updater.verify_and_apply_bytes(&same, b"").expect("same"),
            UpdateOutcome::SkippedSameVersion
        );
        let newer = ReleaseNotice {
            version: "0.2.0".to_owned(),
            ..same
        };
        assert_eq!(
            updater
                .verify_and_apply_bytes(&newer, b"")
                .expect("disabled"),
            UpdateOutcome::Disabled
        );
    }

    #[test]
    fn release_manifest_json_matches_updater_byte_contract() {
        // Shape emitted by `tools/build_rust_release.py`: lowercase hex digest and
        // Ed25519 signature over the raw executable bytes.
        let dir = temp_dir("manifest-format");
        let target = dir.join("glass-host");
        let signing = SigningKey::from_bytes(&[0x77u8; 32]);
        let payload = b"generated-glass-host-binary-v0.3.0";
        let manifest_json = serde_json::json!({
            "version": "0.3.0",
            "download_url": "https://cdn.example.invalid/glass-host-0.3.0-linux-x86_64",
            "sha256_hex": sha256_hex(payload),
            "ed25519_sig_hex": hex::encode(signing.sign(payload).to_bytes()),
        });
        let notice: ReleaseNotice =
            serde_json::from_value(manifest_json).expect("manifest deserializes");
        let updater = SelfUpdater {
            public_key_hex: hex::encode(signing.verifying_key().to_bytes()),
            ml_dsa_public_key_hex: String::new(),
            current_version: "0.2.0".to_owned(),
            target_binary: target.clone(),
            master_http_base: String::new(),
            master_ca_pem_path: String::new(),
            cluster_token: String::new(),
        };
        assert_eq!(
            updater
                .verify_and_apply_bytes(&notice, payload)
                .expect("generated manifest verifies"),
            UpdateOutcome::Applied {
                version: "0.3.0".to_owned(),
                binary_path: target.clone(),
            }
        );
        assert_eq!(fs::read(&target).expect("read installed"), payload);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn windows_update_replaces_existing_old_backup() {
        let dir = temp_dir("windows-old");
        let target = dir.join("glass-host.exe");
        fs::write(&target, b"running-binary-v0.1.0").expect("seed target");
        fs::write(dir.join("glass-host.exe.old"), b"stale-backup").expect("seed legacy backup");
        fs::write(dir.join("glass-host.exe.new.999999"), b"stale-staging")
            .expect("seed stale staging");

        let signing = SigningKey::from_bytes(&[0x33u8; 32]);
        let payload = b"new-binary-v0.2.0";
        let notice = ReleaseNotice {
            version: "0.2.0".to_owned(),
            download_url: "https://cdn.example.invalid/glass-host.exe".to_owned(),
            sha256_hex: sha256_hex(payload),
            ed25519_sig_hex: hex::encode(signing.sign(payload).to_bytes()),
            ml_dsa_sig_hex: String::new(),
        };
        let updater = SelfUpdater {
            public_key_hex: hex::encode(signing.verifying_key().to_bytes()),
            ml_dsa_public_key_hex: String::new(),
            current_version: "0.1.0".to_owned(),
            target_binary: target.clone(),
            master_http_base: String::new(),
            master_ca_pem_path: String::new(),
            cluster_token: String::new(),
        };
        updater
            .verify_and_apply_bytes(&notice, payload)
            .expect("apply on windows");

        assert_eq!(fs::read(&target).expect("read new"), payload);
        let backup = dir
            .read_dir()
            .expect("read dir")
            .flatten()
            .map(|entry| entry.path())
            .find(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("glass-host.exe.old."))
            })
            .expect("backup file created");
        assert_eq!(
            fs::read(&backup).expect("read backup"),
            b"running-binary-v0.1.0"
        );
        assert!(
            !dir.join("glass-host.exe.old").exists(),
            "legacy backup must be reclaimed"
        );
        assert!(
            !dir.join("glass-host.exe.new.999999").exists(),
            "stale staging file must be reclaimed"
        );
        let staging = dir.join(format!("glass-host.exe.new.{}", std::process::id()));
        assert!(
            !staging.exists(),
            "temporary staging file must be renamed away"
        );
        assert_eq!(
            SelfUpdater::effective_version_for_exe(&target, "0.1.0"),
            "0.2.0"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn windows_update_succeeds_when_legacy_old_backup_is_locked() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = temp_dir("windows-old-locked");
        let target = dir.join("glass-host.exe");
        let legacy_backup = dir.join("glass-host.exe.old");
        fs::write(&target, b"running-binary-v0.1.0").expect("seed target");
        fs::write(&legacy_backup, b"locked-running-image").expect("seed locked backup");
        // Deny delete/rename sharing, mimicking the running image that was renamed to `.old`.
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&legacy_backup)
            .expect("open locked backup");

        let signing = SigningKey::from_bytes(&[0x44u8; 32]);
        let payload = b"new-binary-v0.2.0";
        let notice = ReleaseNotice {
            version: "0.2.0".to_owned(),
            download_url: "https://cdn.example.invalid/glass-host.exe".to_owned(),
            sha256_hex: sha256_hex(payload),
            ed25519_sig_hex: hex::encode(signing.sign(payload).to_bytes()),
            ml_dsa_sig_hex: String::new(),
        };
        let updater = SelfUpdater {
            public_key_hex: hex::encode(signing.verifying_key().to_bytes()),
            ml_dsa_public_key_hex: String::new(),
            current_version: "0.1.0".to_owned(),
            target_binary: target.clone(),
            master_http_base: String::new(),
            master_ca_pem_path: String::new(),
            cluster_token: String::new(),
        };
        updater
            .verify_and_apply_bytes(&notice, payload)
            .expect("apply must not depend on deleting the locked legacy backup");

        assert_eq!(fs::read(&target).expect("read new"), payload);
        assert!(
            legacy_backup.exists(),
            "locked legacy backup must be left in place"
        );
        drop(lock);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn master_ws_url_converts_and_resolves_relative_download_url() {
        let updater = SelfUpdater {
            public_key_hex: "aa".repeat(32),
            ml_dsa_public_key_hex: String::new(),
            current_version: "0.1.0".to_owned(),
            target_binary: PathBuf::from("glass-host"),
            master_http_base: String::new(),
            master_ca_pem_path: String::new(),
            cluster_token: String::new(),
        }
        .with_master_auth("wss://glass.example.com/ws/host", "secret-tok".to_owned());
        assert_eq!(updater.master_http_base, "https://glass.example.com");
        assert_eq!(
            updater.resolve_download_url("/api/release/file/glass-host-v1-linux-x86_64"),
            "https://glass.example.com/api/release/file/glass-host-v1-linux-x86_64"
        );
        assert_eq!(
            ws_url_to_http_base("ws://127.0.0.1:8080/ws/host"),
            "http://127.0.0.1:8080"
        );
    }

    #[test]
    fn rejects_downgrade_and_invalid_versions_without_modifying_target() {
        let dir = temp_dir("semver-monotonic");
        let target = dir.join("glass-host.bin");
        fs::write(&target, b"untouched-binary").expect("seed");

        let signing = SigningKey::from_bytes(&[0x66u8; 32]);
        let pk_hex = hex::encode(signing.verifying_key().to_bytes());
        let payload = b"signed-payload";
        let make_notice = |version: &str| ReleaseNotice {
            version: version.to_owned(),
            download_url: "https://cdn.example.invalid/glass-host".to_owned(),
            sha256_hex: sha256_hex(payload),
            ed25519_sig_hex: hex::encode(signing.sign(payload).to_bytes()),
            ml_dsa_sig_hex: String::new(),
        };

        let updater_020 = SelfUpdater {
            public_key_hex: pk_hex.clone(),
            ml_dsa_public_key_hex: String::new(),
            current_version: "0.2.0".to_owned(),
            target_binary: target.clone(),
            master_http_base: String::new(),
            master_ca_pem_path: String::new(),
            cluster_token: String::new(),
        };

        // Older versions must be rejected even with a valid signature.
        for older in ["0.1.0", "v0.1.99", "0.2.0-rc.1"] {
            assert!(
                matches!(
                    updater_020.verify_and_apply_bytes(&make_notice(older), payload),
                    Err(UpdateError::DowngradeRejected { .. })
                ),
                "expected downgrade rejection for {older} < 0.2.0"
            );
        }

        // Equivalent versions (including v/V prefix and +build metadata) skip cleanly.
        for same in ["v0.2.0", "V0.2.0+build.42"] {
            assert_eq!(
                updater_020
                    .verify_and_apply_bytes(&make_notice(same), payload)
                    .expect("same version skips"),
                UpdateOutcome::SkippedSameVersion
            );
        }

        // Invalid versions fail with InvalidVersion before touching disk.
        for invalid in ["", "1.2", "not-a-semver", "01.0.0", "0.2.0-", "0.2.0+"] {
            assert!(
                matches!(
                    updater_020.verify_and_apply_bytes(&make_notice(invalid), payload),
                    Err(UpdateError::InvalidVersion(_))
                ),
                "expected InvalidVersion for {invalid:?}"
            );
        }

        assert_eq!(fs::read(&target).expect("read"), b"untouched-binary");

        // Multi-digit numeric comparison: 0.10.0 > 0.2.0 (would fail under lexicographical compare).
        let outcome = updater_020
            .verify_and_apply_bytes(&make_notice("v0.10.0"), payload)
            .expect("0.10.0 > 0.2.0 upgrades");
        assert_eq!(
            outcome,
            UpdateOutcome::Applied {
                version: "v0.10.0".to_owned(),
                binary_path: target.clone(),
            }
        );
        assert_eq!(fs::read(&target).expect("read upgraded"), payload);

        // Now running 0.10.0: 0.2.0 and v0.9.9 must be rejected as downgrades.
        let updater_0100 = SelfUpdater {
            current_version: "0.10.0".to_owned(),
            ..updater_020
        };
        for older in ["0.2.0", "v0.9.9", "0.10.0-alpha.1"] {
            assert!(matches!(
                updater_0100.verify_and_apply_bytes(&make_notice(older), payload),
                Err(UpdateError::DowngradeRejected { .. })
            ));
        }

        // Pre-release ordering: 1.0.0-alpha.1 < 1.0.0-alpha.beta < 1.0.0.
        let updater_pre = SelfUpdater {
            current_version: "1.0.0-alpha.beta".to_owned(),
            ..updater_0100
        };
        assert!(matches!(
            updater_pre.verify_and_apply_bytes(&make_notice("1.0.0-alpha.1"), payload),
            Err(UpdateError::DowngradeRejected { .. })
        ));
        assert!(matches!(
            updater_pre.verify_and_apply_bytes(&make_notice("1.0.0"), payload),
            Ok(UpdateOutcome::Applied { .. })
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rolls_back_swapped_binary_when_version_sidecar_write_fails() {
        let dir = temp_dir("sidecar-rollback");
        let target = dir.join("glass-host.bin");
        fs::write(&target, b"old-binary-v0.1.0").expect("seed old");

        // Pre-create `.version` as a directory so renaming the staged sidecar over it fails
        // deterministically on both Windows and Unix.
        let sidecar = SelfUpdater::version_sidecar_path(&target);
        fs::create_dir_all(&sidecar).expect("create blocking sidecar dir");

        let signing = SigningKey::from_bytes(&[0x88u8; 32]);
        let payload = b"new-binary-v0.2.0";
        let notice = ReleaseNotice {
            version: "0.2.0".to_owned(),
            download_url: "https://cdn.example.invalid/glass-host".to_owned(),
            sha256_hex: sha256_hex(payload),
            ed25519_sig_hex: hex::encode(signing.sign(payload).to_bytes()),
            ml_dsa_sig_hex: String::new(),
        };
        let updater = SelfUpdater {
            public_key_hex: hex::encode(signing.verifying_key().to_bytes()),
            ml_dsa_public_key_hex: String::new(),
            current_version: "0.1.0".to_owned(),
            target_binary: target.clone(),
            master_http_base: String::new(),
            master_ca_pem_path: String::new(),
            cluster_token: String::new(),
        };

        let err = updater
            .verify_and_apply_bytes(&notice, payload)
            .expect_err("sidecar rename failure must return Err");
        assert!(matches!(err, UpdateError::Io(_)));
        assert_eq!(
            fs::read(&target).expect("read rolled back binary"),
            b"old-binary-v0.1.0"
        );

        let leftovers: Vec<String> = fs::read_dir(&dir)
            .expect("read dir")
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|name| name.contains(".new.") || name.contains(".version.new."))
            .collect();
        assert!(
            leftovers.is_empty(),
            "staging files must be cleaned up on rollback: {leftovers:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn download_and_apply_rejects_downgrade_before_network_io() {
        let updater = SelfUpdater {
            public_key_hex: "aa".repeat(32),
            ml_dsa_public_key_hex: String::new(),
            current_version: "0.10.0".to_owned(),
            target_binary: PathBuf::from("unused-target"),
            master_http_base: String::new(),
            master_ca_pem_path: String::new(),
            cluster_token: String::new(),
        };
        let notice = ReleaseNotice {
            version: "0.2.0".to_owned(),
            download_url: "http://127.0.0.1:1/never".to_owned(),
            sha256_hex: String::new(),
            ed25519_sig_hex: String::new(),
            ml_dsa_sig_hex: String::new(),
        };
        let err = updater
            .download_and_apply(&notice, None)
            .await
            .expect_err("downgrade must fail before HTTP request");
        assert!(matches!(
            err,
            UpdateError::DowngradeRejected {
                ref current,
                ref target,
            } if current == "0.10.0" && target == "0.2.0"
        ));
    }
}
