//! TLS client setup for `wss://` master connections (`ADR-0019`).
//!
//! The machine plane is authenticated by a private CA carried on each host.
//! When `host.master_ca_pem_path` is set, that bundle *replaces* the public
//! roots: a host that pins the private CA must not silently fall back to a
//! public certificate for the master endpoint. An empty path keeps the
//! webpki public roots, so `wss://` against a public-CA endpoint still works.

use std::sync::Arc;

use anyhow::{Context, Result, bail};
use rustls::ClientConfig;
use rustls_pki_types::CertificateDer;
use rustls_pki_types::pem::PemObject;
use tokio_tungstenite::Connector;
use tracing::warn;

/// Builds the rustls config used for `wss://` master WebSocket connections.
pub fn master_tls_client_config(ca_pem_path: &str) -> Result<Arc<ClientConfig>> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = ClientConfig::builder_with_provider(provider)
        // TLS 1.3 only so the handshake always uses the hybrid PQ group list;
        // the master machine plane is first-party and publishes only 1.3.
        .with_protocol_versions(&[&rustls::version::TLS13])
        .context("configure TLS protocol versions")?;

    let mut roots = rustls::RootCertStore::empty();
    if ca_pem_path.trim().is_empty() {
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    } else {
        let certs = CertificateDer::pem_file_iter(ca_pem_path)
            .with_context(|| format!("open master CA bundle {ca_pem_path}"))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .with_context(|| format!("parse master CA bundle {ca_pem_path}"))?;
        let (added, ignored) = roots.add_parsable_certificates(certs);
        if added == 0 {
            bail!("master CA bundle {ca_pem_path} contains no usable certificates");
        }
        if ignored > 0 {
            warn!(
                ignored,
                ca_pem_path, "ignored unparsable certificates in master CA bundle"
            );
        }
    }

    let mut config = builder.with_root_certificates(roots).with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

/// Builds a tokio-tungstenite connector carrying the master TLS config.
pub fn master_tls_connector(ca_pem_path: &str) -> Result<Connector> {
    Ok(Connector::Rustls(master_tls_client_config(ca_pem_path)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_config_prefers_hybrid_pq() {
        let config = master_tls_client_config("").expect("client config");
        assert_eq!(
            config.crypto_provider().kx_groups[0].name(),
            rustls::NamedGroup::X25519MLKEM768
        );
        assert_eq!(config.alpn_protocols, vec![b"http/1.1".to_vec()]);
    }

    #[test]
    fn missing_ca_bundle_is_an_error() {
        let missing = std::env::temp_dir().join(format!(
            "glass-master-ca-missing-{}.pem",
            std::process::id()
        ));
        assert!(master_tls_client_config(missing.to_str().expect("utf8")).is_err());
    }
}
