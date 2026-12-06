//! Optional single-file distribution: serve `static/` compiled into the binary.
//!
//! Enabled with `--features embed-static`. When off, the master serves `static/`
//! from disk (the default) so a frontend-only change can ship without a rebuild.

use axum::body::Body;
use axum::http::{StatusCode, Uri, header};
use axum::response::Response;

/// The frontend bundle captured at compile time by `build.rs`.
///
/// Each entry is `(path relative to static/, file bytes)`, e.g.
/// `("index.html", …)`, `("assets/OverviewView-abc.js", …)`.
pub static ASSETS: &[(&str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/embedded_static.rs"));

/// Serves an embedded file, falling back to `index.html` for client-side routes.
pub fn serve(uri: &Uri) -> Response {
    let path = uri
        .path()
        .trim_start_matches("/static/")
        .trim_start_matches('/');
    let lookup = if path.is_empty() { "index.html" } else { path };
    if let Some(bytes) = find(lookup) {
        return build(lookup, bytes);
    }
    match find("index.html") {
        Some(index) => build("index.html", index),
        None => Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::empty())
            .expect("valid response"),
    }
}

/// Returns the embedded bytes for a path relative to `static/`.
pub fn find(path: &str) -> Option<&'static [u8]> {
    ASSETS
        .iter()
        .find(|(name, _)| *name == path)
        .map(|(_, bytes)| *bytes)
}

fn build(path: &str, bytes: &'static [u8]) -> Response {
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let cache = if path.starts_with("assets/") {
        // Hashed asset filenames never change content.
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime.as_ref())
        .header(header::CACHE_CONTROL, cache)
        .body(Body::from(bytes))
        .expect("valid response")
}

#[cfg(test)]
mod tests {
    use super::{ASSETS, find};

    #[test]
    fn embeds_index_and_hashed_assets() {
        let index = find("index.html").expect("index.html embedded");
        assert!(std::str::from_utf8(index).is_ok(), "index.html is utf-8");
        assert!(
            ASSETS.iter().any(|(name, _)| name.starts_with("assets/")),
            "hashed assets embedded"
        );
    }
}
