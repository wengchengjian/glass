//! Per-marketplace crawler abstraction shared by `LiveCrawlExecutor`.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use glass_proto::{CredentialPayload, Source};
use serde_json::Value;

use super::CrawlError;

/// Boxed `Send` future returned by async [`Marketplace`] methods.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Borrowed execution context passed from `LiveCrawlExecutor` into a [`Marketplace`].
pub struct CrawlContext<'a> {
    /// Logical worker or on-demand caller key used to scope cached clients.
    pub worker_key: &'a str,
    /// Optional leased proxy URL.
    pub proxy: Option<&'a str>,
    /// Canonical egress identifier for rate limiting.
    pub egress_id: &'a str,
    /// Optional decrypted credential material.
    pub cred: Option<&'a CredentialPayload>,
}

/// Wall-time breakdown returned by [`Marketplace`] fetch operations.
#[derive(Debug, Default, Clone, Copy)]
pub struct PhaseTiming {
    /// Time spent warming/acquiring a client session.
    pub warm: Duration,
    /// Time spent performing the fetch.
    pub fetch: Duration,
}

/// Marketplace execution and session lifecycle policy.
pub trait Marketplace: Send + Sync {
    /// Canonical marketplace source handled by this implementation.
    fn source(&self) -> Source;

    /// Whether blocks on this source apply only to the current egress IP.
    fn egress_scoped_block(&self) -> bool {
        false
    }

    /// Evicts any cached client for `worker_key`.
    fn drop_client<'a>(&'a self, _worker_key: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    /// Warms up a session or verifies connectivity for this marketplace.
    fn warmup<'a>(
        &'a self,
        _ctx: &'a CrawlContext<'a>,
    ) -> BoxFuture<'a, Result<(u32, String), CrawlError>> {
        Box::pin(async { Ok((0, "ok".to_owned())) })
    }

    /// Fetches one listing page for `(game_id, platform, page)`.
    fn fetch_list<'a>(
        &'a self,
        ctx: &'a CrawlContext<'a>,
        game_id: &'a str,
        platform: &'a str,
        page: u32,
    ) -> BoxFuture<'a, Result<(Vec<Value>, PhaseTiming), CrawlError>>;

    /// Fetches one listing detail payload (`None` when the listing is gone/inactive).
    fn fetch_detail<'a>(
        &'a self,
        ctx: &'a CrawlContext<'a>,
        game_id: &'a str,
        product_id: &'a str,
        platform: &'a str,
    ) -> BoxFuture<'a, Result<(Option<Value>, PhaseTiming), CrawlError>>;
}
