//! Synthetic marketplace adapter used by the open-source demo.
//!
//! It serves hand-written fixtures embedded at compile time and never touches the
//! network. Implement [`Marketplace`](super::Marketplace) to add a real source.

use std::time::{Duration, Instant};

use glass_proto::Source;
use serde_json::Value;

use super::CrawlError;
use super::marketplace::{CrawlContext, Marketplace, PhaseTiming};

const DEMO_MARKET_LIST: &str = include_str!("../../fixtures/demo-market/list.json");
const DEMO_MARKET_DETAILS: &str = include_str!("../../fixtures/demo-market/details.json");
const DEMO_EXCHANGE_LIST: &str = include_str!("../../fixtures/demo-exchange/list.json");
const DEMO_EXCHANGE_DETAILS: &str = include_str!("../../fixtures/demo-exchange/details.json");

/// Fixture-backed marketplace adapter.
#[derive(Debug, Clone, Copy)]
pub struct DemoMarketplace {
    source: Source,
}

impl DemoMarketplace {
    /// Creates an adapter for one demo source.
    #[must_use]
    pub const fn new(source: Source) -> Self {
        Self { source }
    }

    fn fixtures(self) -> (&'static str, &'static str) {
        match self.source {
            Source::DemoMarket => (DEMO_MARKET_LIST, DEMO_MARKET_DETAILS),
            Source::DemoExchange => (DEMO_EXCHANGE_LIST, DEMO_EXCHANGE_DETAILS),
            _ => (DEMO_MARKET_LIST, DEMO_MARKET_DETAILS),
        }
    }
}

impl Marketplace for DemoMarketplace {
    fn source(&self) -> Source {
        self.source
    }

    fn fetch_list<'a>(
        &'a self,
        _ctx: &'a CrawlContext<'a>,
        _game_id: &'a str,
        _platform: &'a str,
        page: u32,
    ) -> super::marketplace::BoxFuture<'a, Result<(Vec<Value>, PhaseTiming), CrawlError>> {
        Box::pin(async move {
            let started = Instant::now();
            let (list, _) = self.fixtures();
            let document: Value = serde_json::from_str(list).map_err(|error| {
                CrawlError::Fatal(format!("invalid demo list fixture: {error}"))
            })?;
            let items = if page <= 1 {
                document
                    .get("items")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            Ok((
                items,
                PhaseTiming {
                    warm: Duration::ZERO,
                    fetch: started.elapsed(),
                },
            ))
        })
    }

    fn fetch_detail<'a>(
        &'a self,
        _ctx: &'a CrawlContext<'a>,
        _game_id: &'a str,
        product_id: &'a str,
        _platform: &'a str,
    ) -> super::marketplace::BoxFuture<'a, Result<(Option<Value>, PhaseTiming), CrawlError>> {
        Box::pin(async move {
            let started = Instant::now();
            let (_, details) = self.fixtures();
            let document: Value = serde_json::from_str(details).map_err(|error| {
                CrawlError::Fatal(format!("invalid demo detail fixture: {error}"))
            })?;
            Ok((
                document.get(product_id).cloned(),
                PhaseTiming {
                    warm: Duration::ZERO,
                    fetch: started.elapsed(),
                },
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> CrawlContext<'static> {
        CrawlContext {
            worker_key: "test",
            proxy: None,
            egress_id: "direct",
            cred: None,
        }
    }

    #[tokio::test]
    async fn demo_market_serves_pages_and_details() {
        let marketplace = DemoMarketplace::new(Source::DemoMarket);
        let ctx = context();
        let (items, _) = marketplace
            .fetch_list(&ctx, "demo", "", 1)
            .await
            .expect("list");
        assert_eq!(items.len(), 40);
        let (empty, _) = marketplace
            .fetch_list(&ctx, "demo", "", 2)
            .await
            .expect("empty page");
        assert!(empty.is_empty());

        let (detail, _) = marketplace
            .fetch_detail(&ctx, "demo", "1001", "")
            .await
            .expect("detail");
        assert_eq!(
            detail.and_then(|value| value.get("title").cloned()),
            Some(Value::String("Demo Market listing 1001".to_owned()))
        );
    }

    #[tokio::test]
    async fn demo_exchange_serves_its_own_fixtures() {
        let marketplace = DemoMarketplace::new(Source::DemoExchange);
        let ctx = context();
        let (items, _) = marketplace
            .fetch_list(&ctx, "demo", "", 1)
            .await
            .expect("list");
        assert_eq!(items.len(), 40);
        let (missing, _) = marketplace
            .fetch_detail(&ctx, "demo", "missing", "")
            .await
            .expect("missing detail");
        assert!(missing.is_none());
    }
}
