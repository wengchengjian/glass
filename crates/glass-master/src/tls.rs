//! TLS termination for the machine plane (`ADR-0019`).
//!
//! The human plane stays on loopback behind Cloudflare Tunnel. The machine
//! plane is exposed on the tailnet, so it is upgraded from plaintext
//! `ws://`/`http://` to `wss://`/`https://` with a private CA. Rustls is built
//! with `aws-lc-rs` and `prefer-post-quantum`, which puts the hybrid
//! `X25519MLKEM768` key-exchange group first; a TLS 1.3 client without PQ
//! support can still negotiate the classical `X25519`/`P-256` groups.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use rustls::ServerConfig;
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use tokio::net::TcpListener;
use tokio::sync::watch;

/// Loads a PEM chain/key pair into a rustls server config preferring hybrid PQ.
///
/// ALPN is pinned to `http/1.1`: the machine plane serves REST and WebSocket
/// upgrades, and axum-server does not negotiate HTTP/2 for either.
pub fn load_server_config(cert_path: &str, key_path: &str) -> Result<ServerConfig> {
    let certs = CertificateDer::pem_file_iter(cert_path)
        .with_context(|| format!("open TLS certificate {cert_path}"))?
        .collect::<std::result::Result<Vec<_>, _>>()
        .with_context(|| format!("parse TLS certificate {cert_path}"))?;
    if certs.is_empty() {
        bail!("TLS certificate {cert_path} contains no certificates");
    }
    let key = PrivateKeyDer::from_pem_file(key_path)
        .with_context(|| format!("parse TLS private key {key_path}"))?;

    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = ServerConfig::builder_with_provider(provider)
        // TLS 1.3 only: hybrid PQ key exchange exists only in 1.3, and both
        // endpoints are first-party so there is no legacy client to support.
        .with_protocol_versions(&[&rustls::version::TLS13])
        .context("configure TLS protocol versions")?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .context("load TLS certificate chain and key")?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}

/// Serves the machine router over TLS until the shared shutdown watch flips.
pub async fn serve_listener(
    listener: TcpListener,
    app: axum::Router,
    server_config: ServerConfig,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<()> {
    let std_listener = listener.into_std().context("take TLS machine listener")?;
    let handle = axum_server::Handle::<SocketAddr>::new();
    let shutdown_handle = handle.clone();
    tokio::spawn(async move {
        loop {
            if *shutdown_rx.borrow_and_update() {
                break;
            }
            if shutdown_rx.changed().await.is_err() {
                break;
            }
        }
        shutdown_handle.graceful_shutdown(Some(Duration::from_secs(30)));
    });

    let tls = axum_server::tls_rustls::RustlsConfig::from_config(Arc::new(server_config));
    axum_server::from_tcp_rustls(std_listener, tls)
        .context("create TLS machine listener")?
        .handle(handle)
        .serve(app.into_make_service_with_connect_info::<SocketAddr>())
        .await
        .context("TLS machine listener failed")
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::NamedGroup;
    use rustls::pki_types::ServerName;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const CA_PEM: &[u8] = include_bytes!("../tests/data/tls/ca.pem");
    const CERT_PEM: &[u8] = include_bytes!("../tests/data/tls/server.pem");
    const KEY_PEM: &[u8] = include_bytes!("../tests/data/tls/server.key");

    fn write_temp(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("glass-tls-{name}-{}", std::process::id()));
        std::fs::write(&path, bytes).expect("write temp PEM");
        path
    }

    fn test_client_config() -> Arc<rustls::ClientConfig> {
        let mut roots = rustls::RootCertStore::empty();
        let ca = CertificateDer::from_pem_slice(CA_PEM).expect("parse CA");
        roots.add(ca).expect("add CA");
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut config = rustls::ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .expect("versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Arc::new(config)
    }

    #[test]
    fn server_config_prefers_hybrid_key_exchange() {
        let cert = write_temp("server.pem", CERT_PEM);
        let key = write_temp("server.key", KEY_PEM);
        let config = load_server_config(
            cert.to_str().expect("utf8 cert path"),
            key.to_str().expect("utf8 key path"),
        )
        .expect("server config");
        let groups: Vec<_> = config
            .crypto_provider()
            .kx_groups
            .iter()
            .map(|group| group.name())
            .collect();
        assert_eq!(groups.first(), Some(&NamedGroup::X25519MLKEM768));
        assert_eq!(config.alpn_protocols, vec![b"http/1.1".to_vec()]);
        let _ = std::fs::remove_file(cert);
        let _ = std::fs::remove_file(key);
    }

    #[tokio::test]
    async fn handshake_negotiates_x25519_mlkem768() {
        let cert_path = write_temp("handshake.pem", CERT_PEM);
        let key_path = write_temp("handshake.key", KEY_PEM);
        let server_config = load_server_config(
            cert_path.to_str().expect("utf8 cert path"),
            key_path.to_str().expect("utf8 key path"),
        )
        .expect("server config");
        let _ = std::fs::remove_file(cert_path);
        let _ = std::fs::remove_file(key_path);

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let app = axum::Router::new().route("/", axum::routing::get(|| async { "ok" }));
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let server = tokio::spawn(serve_listener(listener, app, server_config, shutdown_rx));

        let tcp = tokio::net::TcpStream::connect(addr).await.expect("connect");
        let connector = tokio_rustls::TlsConnector::from(test_client_config());
        let server_name = ServerName::try_from("localhost").expect("server name");
        let mut tls = connector
            .connect(server_name, tcp)
            .await
            .expect("handshake");
        assert_eq!(
            tls.get_ref()
                .1
                .negotiated_key_exchange_group()
                .map(|group| group.name()),
            Some(NamedGroup::X25519MLKEM768)
        );
        tls.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .expect("write request");
        let mut response = String::new();
        tls.read_to_string(&mut response)
            .await
            .expect("read response");
        assert!(response.contains("ok"), "unexpected response: {response}");

        let _ = shutdown_tx.send(true);
        let _ = server.await;
    }

    async fn ws_handler(ws: axum::extract::WebSocketUpgrade) -> axum::response::Response {
        ws.on_upgrade(|mut socket| async move {
            let _ = socket
                .send(axum::extract::ws::Message::Text("hello".into()))
                .await;
        })
    }

    #[tokio::test]
    async fn wss_upgrade_completes_over_pq_tls() {
        use futures_util::StreamExt as _;

        let cert_path = write_temp("wss.pem", CERT_PEM);
        let key_path = write_temp("wss.key", KEY_PEM);
        let server_config = load_server_config(
            cert_path.to_str().expect("utf8 cert path"),
            key_path.to_str().expect("utf8 key path"),
        )
        .expect("server config");
        let _ = std::fs::remove_file(cert_path);
        let _ = std::fs::remove_file(key_path);

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let app = axum::Router::new().route("/ws", axum::routing::get(ws_handler));
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let server = tokio::spawn(serve_listener(listener, app, server_config, shutdown_rx));

        let connector = tokio_tungstenite::Connector::Rustls(test_client_config());
        let (mut ws, response) = tokio_tungstenite::connect_async_tls_with_config(
            format!("wss://127.0.0.1:{port}/ws"),
            None,
            false,
            Some(connector),
        )
        .await
        .expect("wss connect");
        assert_eq!(response.status(), 101);
        let frame = ws.next().await.expect("frame").expect("decoded frame");
        assert_eq!(
            frame,
            tokio_tungstenite::tungstenite::Message::Text("hello".into())
        );

        ws.close(None).await.expect("close frame");
        drop(ws);
        let _ = shutdown_tx.send(true);
        let _ = server.await;
    }
}
