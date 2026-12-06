//! Demo product-page links so the UI can jump back to a listing.
//!
//! Real deployments replace these templates with their marketplace's URL shape.

use glass_proto::Source;

/// Builds the original product URL for a demo listing.
///
/// Returns `None` for unknown sources or an empty product id. The `game_id` and
/// `platform` arguments are adapter-defined and ignored by the demo templates.
#[must_use]
pub fn original_url(
    source: &str,
    _game_id: Option<&str>,
    product_id: Option<&str>,
    _platform: &str,
) -> Option<String> {
    let product_id = product_id.map(str::trim).filter(|id| !id.is_empty())?;
    let source = Source::parse_str(source).ok()?;
    let host = match source {
        Source::DemoMarket => "demo-market.example",
        Source::DemoExchange => "demo-exchange.example",
        _ => return None,
    };
    Some(format!("https://{host}/listing/{product_id}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_demo_links() {
        assert_eq!(
            original_url("demo-market", Some("1"), Some("1001"), "").as_deref(),
            Some("https://demo-market.example/listing/1001")
        );
        assert_eq!(
            original_url("demo-exchange", None, Some(" 2002 "), "").as_deref(),
            Some("https://demo-exchange.example/listing/2002")
        );
        assert_eq!(original_url("unknown", None, Some("1"), ""), None);
        assert_eq!(original_url("demo-market", None, Some("  "), ""), None);
    }
}
