//! Demo product-URL recognition for on-demand analysis.
//!
//! The shell accepts the two synthetic URL templates:
//! `https://demo-market.example/listing/{product_id}` and
//! `https://demo-exchange.example/listing/{product_id}`.

/// Recognized product URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedProductUrl {
    /// Marketplace slug (`demo-market` / `demo-exchange`).
    pub source: String,
    /// Marketplace product identifier.
    pub product_id: String,
    /// Marketplace game id when the URL carries one.
    pub game_id: String,
    /// Adapter-defined platform qualifier.
    pub platform: String,
    /// Adapter-defined product type.
    pub product_type: String,
    /// Normalized product URL.
    pub canonical_url: String,
}

/// Parses a demo product link.
///
/// # Errors
///
/// Returns a human-readable reason when the input is empty, unsupported, or missing
/// a product identifier.
pub fn parse_product_url(raw_input: &str) -> Result<ParsedProductUrl, String> {
    let text = raw_input.trim();
    if text.is_empty() {
        return Err("url is empty".to_owned());
    }
    for (host, source) in [
        ("demo-market.example", "demo-market"),
        ("demo-exchange.example", "demo-exchange"),
    ] {
        let prefix = format!("https://{host}/listing/");
        if let Some(rest) = text.strip_prefix(&prefix) {
            let product_id = rest
                .split(['?', '#', '/'])
                .next()
                .unwrap_or_default()
                .trim();
            if product_id.is_empty() {
                return Err("missing product id".to_owned());
            }
            return Ok(ParsedProductUrl {
                source: source.to_owned(),
                product_id: product_id.to_owned(),
                game_id: "1".to_owned(),
                platform: String::new(),
                product_type: "1".to_owned(),
                canonical_url: format!("https://{host}/listing/{product_id}"),
            });
        }
    }
    Err("unsupported product URL".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_demo_market_url() {
        let parsed =
            parse_product_url("https://demo-market.example/listing/1001").expect("demo url");
        assert_eq!(parsed.source, "demo-market");
        assert_eq!(parsed.product_id, "1001");
        assert_eq!(
            parsed.canonical_url,
            "https://demo-market.example/listing/1001"
        );
    }

    #[test]
    fn parses_demo_exchange_url_and_rejects_unknown() {
        let parsed =
            parse_product_url("https://demo-exchange.example/listing/2002?ref=x").expect("url");
        assert_eq!(parsed.source, "demo-exchange");
        assert_eq!(parsed.product_id, "2002");
        assert!(parse_product_url("https://example.invalid/listing/1").is_err());
        assert!(parse_product_url("").is_err());
    }
}
