//! Mirrors the latest GitHub release into the local release directory and tells
//! hosts to install it.
//!
//! The repository is private, so the leader authenticates with a token, downloads
//! the signed bundles once, and re-serves them over `/api/release/file/<name>`.
//! Hosts therefore never need GitHub credentials.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use glass_proto::ReleaseNotice;
use serde_json::Value;
use tokio::sync::watch;
use tracing::{info, warn};

use crate::state::MasterState;

/// Polls the configured repository until shutdown, pushing any release it has not
/// pushed yet.
pub async fn run(
    state: Arc<MasterState>,
    repo: String,
    token: String,
    interval_secs: u64,
    mut shutdown: watch::Receiver<bool>,
) {
    let repo = repo.trim().to_owned();
    if repo.is_empty() {
        warn!("release watcher disabled: update.github_repo is empty");
        return;
    }
    info!(%repo, interval_secs, has_token = !token.trim().is_empty(), "release watcher started");
    let interval = Duration::from_secs(interval_secs.max(30));
    let Ok(client) = wreq::Client::builder()
        .timeout(Duration::from_secs(120))
        // GitHub serves assets as a 302 to objects.githubusercontent.com.
        .redirect(wreq::redirect::Policy::limited(10))
        .build()
    else {
        warn!("release watcher disabled: HTTP client unavailable");
        return;
    };
    let releases_dir = PathBuf::from(&state.config.storage.data_dir).join("releases");

    loop {
        if *shutdown.borrow() {
            return;
        }
        match sync_release(&client, &repo, &token, &releases_dir).await {
            Ok(Some((version, notices))) => {
                let current = state
                    .last_release
                    .read()
                    .await
                    .as_ref()
                    .map(|release| release.notice.version.clone());
                if current.as_deref() != Some(version.as_str()) {
                    let fallback = notices
                        .get("linux-x86_64")
                        .or_else(|| notices.values().next())
                        .cloned();
                    if let Some(fallback) = fallback {
                        let sent = state
                            .broadcast_update_for_platforms(Some(&fallback), &notices)
                            .await;
                        info!(%version, hosts = sent.len(), "pushed release to cluster");
                        state
                            .record_release_with_platforms(fallback, notices, sent, true)
                            .await;
                    }
                }
            }
            Ok(None) => {}
            Err(err) => warn!(error = %err, "release poll failed"),
        }

        tokio::select! {
            () = tokio::time::sleep(interval) => {}
            result = shutdown.changed() => {
                if result.is_err() || *shutdown.borrow() {
                    return;
                }
            }
        }
    }
}

/// Downloads the latest release's host bundles and returns their notices.
///
/// Returns `Ok(None)` when the repository has no published release yet.
async fn sync_release(
    client: &wreq::Client,
    repo: &str,
    token: &str,
    releases_dir: &Path,
) -> Result<Option<(String, HashMap<String, ReleaseNotice>)>, String> {
    let release = github_get(
        client,
        token,
        &format!("https://api.github.com/repos/{repo}/releases/latest"),
    )
    .await?;
    let Some(version) = release.get("tag_name").and_then(Value::as_str) else {
        return Ok(None);
    };
    let version = version.to_owned();
    let Some(assets) = release.get("assets").and_then(Value::as_array) else {
        return Ok(None);
    };
    let Some(manifest_asset) = assets
        .iter()
        .find(|asset| asset.get("name").and_then(Value::as_str) == Some("manifest.json"))
    else {
        return Err(format!("release {version} has no manifest.json asset"));
    };
    let Some(manifest_url) = manifest_asset.get("url").and_then(Value::as_str) else {
        return Err("manifest asset has no API url".to_owned());
    };
    let manifest_text = github_text(client, token, manifest_url).await?;
    let manifest: Value =
        serde_json::from_str(&manifest_text).map_err(|err| format!("malformed manifest: {err}"))?;

    let artifacts = manifest
        .get("artifacts")
        .and_then(Value::as_object)
        .ok_or_else(|| "manifest missing artifacts".to_owned())?;

    let mut notices = HashMap::new();
    for (platform, entry) in artifacts {
        let (Some(file), Some(sha256_hex), Some(ed25519_sig_hex)) = (
            entry.get("file").and_then(Value::as_str),
            entry.get("sha256_hex").and_then(Value::as_str),
            entry.get("ed25519_sig_hex").and_then(Value::as_str),
        ) else {
            continue;
        };
        let compressed = entry
            .get("compressed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let asset_name = if compressed {
            entry
                .get("compressed_file")
                .and_then(Value::as_str)
                .unwrap_or(file)
        } else {
            file
        };
        let Some(asset) = assets
            .iter()
            .find(|asset| asset.get("name").and_then(Value::as_str) == Some(asset_name))
        else {
            warn!(%platform, %asset_name, "release asset missing; skipping platform");
            continue;
        };
        let Some(asset_url) = asset.get("url").and_then(Value::as_str) else {
            continue;
        };
        let expected_asset_sha = if compressed {
            entry
                .get("compressed_sha256_hex")
                .and_then(Value::as_str)
                .unwrap_or(sha256_hex)
        } else {
            sha256_hex
        };
        cache_asset(
            client,
            token,
            asset_url,
            &releases_dir.join(file),
            sha256_hex,
            expected_asset_sha,
            compressed,
        )
        .await?;
        notices.insert(
            platform.clone(),
            ReleaseNotice {
                version: version.clone(),
                download_url: format!("/api/release/file/{file}"),
                sha256_hex: sha256_hex.to_owned(),
                ed25519_sig_hex: ed25519_sig_hex.to_owned(),
                ml_dsa_sig_hex: entry
                    .get("ml_dsa_sig_hex")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            },
        );
    }
    if notices.is_empty() {
        return Err(format!("release {version} has no usable host artifacts"));
    }
    Ok(Some((version, notices)))
}

/// Downloads a release asset as text (the asset API returns metadata for JSON accepts).
async fn github_text(client: &wreq::Client, token: &str, url: &str) -> Result<String, String> {
    let mut request = client
        .get(url)
        .header("Accept", "application/octet-stream")
        .header("User-Agent", "glass-master");
    if !token.trim().is_empty() {
        request = request.header("Authorization", format!("Bearer {}", token.trim()));
    }
    let response = request.send().await.map_err(|err| err.to_string())?;
    let status = response.status().as_u16();
    if status != 200 {
        return Err(format!("GitHub asset {status} for {url}"));
    }
    response.text().await.map_err(|err| err.to_string())
}

/// Fetches JSON from the GitHub API using the leader's token.
async fn github_get(client: &wreq::Client, token: &str, url: &str) -> Result<Value, String> {
    let mut request = client
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", "glass-master");
    if !token.trim().is_empty() {
        request = request.header("Authorization", format!("Bearer {}", token.trim()));
    }
    let response = request.send().await.map_err(|err| err.to_string())?;
    let status = response.status().as_u16();
    if status != 200 {
        return Err(format!("GitHub API {status} for {url}"));
    }
    let text = response.text().await.map_err(|err| err.to_string())?;
    serde_json::from_str(&text).map_err(|err| format!("malformed GitHub payload: {err}"))
}

/// Downloads one release asset into `dest` unless an identical copy already exists.
///
/// When the asset is gzip-compressed, `expected_sha` is the raw digest the host verifies
/// against after installation, so the decoded bytes are checked here and the file on disk
/// is always the installable binary.
async fn cache_asset(
    client: &wreq::Client,
    token: &str,
    asset_url: &str,
    dest: &Path,
    expected_sha: &str,
    asset_sha: &str,
    compressed: bool,
) -> Result<(), String> {
    if dest.is_file()
        && let Ok(bytes) = tokio::fs::read(dest).await
        && glass_core::crypto::sha256_hex(&bytes) == expected_sha
    {
        return Ok(());
    }
    let mut request = client
        .get(asset_url)
        .header("Accept", "application/octet-stream")
        .header("User-Agent", "glass-master");
    if !token.trim().is_empty() {
        request = request.header("Authorization", format!("Bearer {}", token.trim()));
    }
    let response = request.send().await.map_err(|err| err.to_string())?;
    let status = response.status().as_u16();
    if status != 200 {
        return Err(format!("asset download HTTP {status} for {asset_url}"));
    }
    let bytes = response.bytes().await.map_err(|err| err.to_string())?;
    let asset_digest = glass_core::crypto::sha256_hex(&bytes);
    if asset_digest != asset_sha {
        return Err(format!(
            "asset digest mismatch: expected {asset_sha}, got {asset_digest}"
        ));
    }
    let bytes = decode_asset(bytes.to_vec(), compressed)?;
    let digest = glass_core::crypto::sha256_hex(&bytes);
    if digest != expected_sha {
        return Err(format!(
            "asset payload digest mismatch: expected {expected_sha}, got {digest}"
        ));
    }
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|err| err.to_string())?;
    }
    tokio::fs::write(dest, &bytes)
        .await
        .map_err(|err| err.to_string())?;
    info!(path = %dest.display(), bytes = bytes.len(), "cached release asset");
    Ok(())
}

/// Decompresses a gzip-packed release asset; plain assets pass through unchanged.
fn decode_asset(bytes: Vec<u8>, compressed: bool) -> Result<Vec<u8>, String> {
    if !compressed {
        return Ok(bytes);
    }
    use std::io::Read;
    let mut decoder = flate2::read::GzDecoder::new(bytes.as_slice());
    let mut decoded = Vec::new();
    decoder
        .read_to_end(&mut decoded)
        .map_err(|err| format!("gzip decode failed: {err}"))?;
    Ok(decoded)
}

#[cfg(test)]
mod tests {
    use super::decode_asset;

    #[test]
    fn gzip_assets_are_decoded_and_plain_assets_pass_through() {
        use std::io::Write;
        let raw = b"glass-host-binary".to_vec();
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&raw).unwrap();
        let packed = encoder.finish().unwrap();

        assert_eq!(decode_asset(packed, true).unwrap(), raw);
        assert_eq!(decode_asset(raw.clone(), false).unwrap(), raw);
        assert!(decode_asset(b"not gzip".to_vec(), true).is_err());
    }
}
