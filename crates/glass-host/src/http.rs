//! Minimal HTTP client used for signed release downloads.
//!
//! It supports an optional proxy and an optional private CA bundle for the
//! machine plane. It deliberately carries no browser-emulation profiles.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use thiserror::Error;
use wreq::header::{HeaderMap, HeaderName, HeaderValue};
use wreq::tls::trust::CertStore;
use wreq::{Client, Proxy};

/// Error returned by [`HttpClient`].
#[derive(Debug, Error)]
pub enum HttpError {
    /// Underlying `wreq` transport or TLS failure.
    #[error("HTTP transport error: {0}")]
    Transport(#[from] wreq::Error),
    /// Header name or value could not be parsed.
    #[error("invalid header {name}: {reason}")]
    InvalidHeader {
        /// Header name.
        name: String,
        /// Validation failure reason.
        reason: String,
    },
    /// Invalid proxy URL.
    #[error("invalid proxy URL: {0}")]
    InvalidProxy(String),
    /// A PEM CA bundle could not be read or parsed.
    #[error("invalid CA bundle: {0}")]
    InvalidCertificate(String),
}

/// Response snapshot returned by [`HttpClient`] text helpers.
#[derive(Debug, Clone)]
pub struct HttpResponse {
    /// HTTP status code.
    pub status: u16,
    /// Final response URL after redirects.
    pub url: String,
    /// Decoded UTF-8 response body.
    pub text: String,
}

/// HTTP client with an optional proxy and private CA bundle.
pub struct HttpClient {
    client: Client,
}

impl HttpClient {
    /// Builds a client for release downloads.
    ///
    /// # Errors
    ///
    /// Returns [`HttpError`] if proxy configuration or TLS setup fails.
    pub fn new_with_ca(
        proxy: Option<&str>,
        timeout: Duration,
        ca_pem_path: Option<&Path>,
    ) -> Result<Self, HttpError> {
        let mut builder = Client::builder().timeout(timeout);
        if let Some(path) = ca_pem_path.filter(|path| !path.as_os_str().is_empty()) {
            let pem = std::fs::read(path).map_err(|err| {
                HttpError::InvalidCertificate(format!("read {}: {err}", path.display()))
            })?;
            let store = CertStore::builder()
                .add_stack_pem_certs(&pem)
                .build()
                .map_err(|err| {
                    HttpError::InvalidCertificate(format!("{}: {err}", path.display()))
                })?;
            builder = builder.tls_cert_store(store);
        }
        if let Some(proxy_url) = proxy.filter(|url| !url.trim().is_empty()) {
            let parsed = Proxy::all(proxy_url)
                .map_err(|error| HttpError::InvalidProxy(format!("{proxy_url}: {error}")))?;
            builder = builder.proxy(parsed);
        }
        let client = builder.build()?;
        Ok(Self { client })
    }

    /// Performs a GET request and returns status and raw bytes.
    ///
    /// # Errors
    ///
    /// Returns [`HttpError`] on transport or body-read failure.
    pub async fn get_bytes(&self, url: &str) -> Result<(u16, Vec<u8>), HttpError> {
        let response = self.client.get(url).send().await?;
        let status = response.status().as_u16();
        let bytes = response.bytes().await?.to_vec();
        Ok((status, bytes))
    }

    /// Performs a GET request and returns status, final URL, and body text.
    ///
    /// # Errors
    ///
    /// Returns [`HttpError`] on header conversion, transport, or body-read failure.
    pub async fn get_text(
        &self,
        url: &str,
        extra_headers: &HashMap<String, String>,
    ) -> Result<HttpResponse, HttpError> {
        let headers = to_header_map(extra_headers)?;
        let response = self.client.get(url).headers(headers).send().await?;
        let status = response.status().as_u16();
        let final_url = response.uri().to_string();
        let text = response.text().await?;
        Ok(HttpResponse {
            status,
            url: final_url,
            text,
        })
    }

    /// Performs a POST request with a raw JSON body.
    ///
    /// # Errors
    ///
    /// Returns [`HttpError`] on header conversion, transport, or body-read failure.
    pub async fn post_raw(
        &self,
        url: &str,
        body: String,
        extra_headers: &HashMap<String, String>,
    ) -> Result<HttpResponse, HttpError> {
        let headers = to_header_map(extra_headers)?;
        let response = self
            .client
            .post(url)
            .headers(headers)
            .body(body)
            .send()
            .await?;
        let status = response.status().as_u16();
        let final_url = response.uri().to_string();
        let text = response.text().await?;
        Ok(HttpResponse {
            status,
            url: final_url,
            text,
        })
    }

    /// Performs a GET request with additional headers.
    ///
    /// # Errors
    ///
    /// Returns [`HttpError`] on header conversion, transport, or body-read failure.
    pub async fn get_bytes_with_headers(
        &self,
        url: &str,
        extra_headers: &HashMap<String, String>,
    ) -> Result<(u16, Vec<u8>), HttpError> {
        let headers = to_header_map(extra_headers)?;
        let response = self.client.get(url).headers(headers).send().await?;
        let status = response.status().as_u16();
        let bytes = response.bytes().await?.to_vec();
        Ok((status, bytes))
    }
}

fn to_header_map(map: &HashMap<String, String>) -> Result<HeaderMap, HttpError> {
    let mut out = HeaderMap::new();
    for (key, value) in map {
        let lower = key.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "host" | "content-length" | "connection" | "cookie"
        ) || lower.starts_with(':')
        {
            continue;
        }
        let name =
            HeaderName::from_bytes(key.as_bytes()).map_err(|error| HttpError::InvalidHeader {
                name: key.clone(),
                reason: error.to_string(),
            })?;
        let value = HeaderValue::from_str(value).map_err(|error| HttpError::InvalidHeader {
            name: key.clone(),
            reason: error.to_string(),
        })?;
        out.insert(name, value);
    }
    Ok(out)
}
