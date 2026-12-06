//! Generic detail/list parsing extension points.
//!
//! The open-source shell ships a single [`DefaultDetailParser`] that understands a
//! neutral JSON shape:
//!
//! ```json
//! {"product_id":"1001","title":"Demo listing","price":120.0,
//!  "status":"active","attributes":{"level":60},"tags":["featured"]}
//! ```
//!
//! A real marketplace adapter implements [`DetailParser`] and returns the same
//! [`ParsedDetail`] shape, so the control plane and storage layer stay unchanged.

use glass_proto::Source;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// One normalized listing card extracted from a marketplace list payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListedItem {
    /// Marketplace product identifier.
    pub product_id: String,
    /// Listing title.
    pub title: Option<String>,
    /// Listed price.
    pub price: Option<f64>,
    /// Adapter-defined attributes.
    #[serde(default)]
    pub attributes: Map<String, Value>,
    /// Adapter-defined tags.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Whether the listing is currently on sale.
    pub active: Option<bool>,
}

/// Unified parsed detail returned by a [`DetailParser`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ParsedDetail {
    /// Canonical game/category identifier.
    pub game_id: String,
    /// Listing title.
    pub title: Option<String>,
    /// Listed price.
    pub price: Option<f64>,
    /// Adapter-defined attributes.
    #[serde(default)]
    pub attributes: Map<String, Value>,
    /// Adapter-defined tags.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Whether the listing is still active (`None` = unknown).
    pub active: Option<bool>,
}

impl ParsedDetail {
    /// Canonical game/category identifier.
    #[must_use]
    pub fn game_slug(&self) -> &str {
        &self.game_id
    }

    /// Serializes to the canonical `listing_details.parsed_data` JSON representation.
    #[must_use]
    pub fn to_storage_json(&self) -> Value {
        json!({
            "game_id": self.game_id,
            "title": self.title,
            "price": self.price,
            "attributes": self.attributes,
            "tags": self.tags,
            "active": self.active,
        })
    }

    /// Newline-separated tag block stored in `listing_details.detail_tags`.
    #[must_use]
    pub fn detail_tags(&self) -> Option<String> {
        (!self.tags.is_empty()).then(|| self.tags.join("\n"))
    }
}

/// Parses one marketplace payload into the generic [`ParsedDetail`] shape.
pub trait DetailParser: Send + Sync {
    /// Stable parser identifier for logs and diagnostics.
    fn id(&self) -> &'static str;

    /// Parses one detail payload.
    fn parse(&self, source: Source, game_id: &str, raw: &Value) -> ParsedDetail;

    /// Returns `true` when the payload explicitly proves the listing is inactive.
    fn is_inactive(&self, raw: &Value) -> bool {
        raw.get("status")
            .and_then(Value::as_str)
            .is_some_and(|status| !status.eq_ignore_ascii_case("active"))
    }

    /// Parses one list record.
    fn parse_list_record(&self, raw: &Value) -> Option<ListedItem> {
        let object = raw.as_object()?;
        let product_id = object
            .get("product_id")
            .or_else(|| object.get("id"))
            .and_then(value_as_id)?;
        let title = object
            .get("title")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let price = object
            .get("price")
            .and_then(|value| value.as_f64().or_else(|| value.as_str()?.parse().ok()));
        let attributes = object
            .get("attributes")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let tags = object
            .get("tags")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let active = object
            .get("status")
            .and_then(Value::as_str)
            .map(|status| status.eq_ignore_ascii_case("active"));
        Some(ListedItem {
            product_id,
            title,
            price,
            attributes,
            tags,
            active,
        })
    }
}

fn value_as_id(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => {
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// Default parser for the neutral demo payload shape.
#[derive(Debug, Default, Clone, Copy)]
pub struct DefaultDetailParser;

impl DetailParser for DefaultDetailParser {
    fn id(&self) -> &'static str {
        "default"
    }

    fn parse(&self, _source: Source, game_id: &str, raw: &Value) -> ParsedDetail {
        let object = raw.as_object();
        ParsedDetail {
            game_id: game_id.to_owned(),
            title: object
                .and_then(|object| object.get("title"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            price: object
                .and_then(|object| object.get("price"))
                .and_then(|value| value.as_f64().or_else(|| value.as_str()?.parse().ok())),
            attributes: object
                .and_then(|object| object.get("attributes"))
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
            tags: object
                .and_then(|object| object.get("tags"))
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
            active: object
                .and_then(|object| object.get("status"))
                .and_then(Value::as_str)
                .map(|status| status.eq_ignore_ascii_case("active")),
        }
    }
}

/// Global default parser used by the control plane.
#[must_use]
pub fn default_parser() -> &'static DefaultDetailParser {
    static PARSER: DefaultDetailParser = DefaultDetailParser;
    &PARSER
}

/// Parses a detail payload with the default parser.
#[must_use]
pub fn parse_detail(source: Source, raw: &Value, game_id: &str) -> ParsedDetail {
    default_parser().parse(source, game_id, raw)
}

/// Compatibility helper for call sites that also have a listing title.
#[must_use]
pub fn parse_detail_with_title(
    source: Source,
    raw: &Value,
    game_id: &str,
    _title: Option<&str>,
) -> ParsedDetail {
    parse_detail(source, raw, game_id)
}

/// Returns `true` when the payload explicitly marks the listing inactive.
#[must_use]
pub fn listing_inactive(_source: &str, raw: &Value) -> bool {
    default_parser().is_inactive(raw)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn default_parser_reads_neutral_payload() {
        let raw = json!({
            "product_id": "1001",
            "title": "Demo listing",
            "price": 120.0,
            "status": "active",
            "attributes": {"level": 60},
            "tags": ["featured"]
        });
        let item = default_parser()
            .parse_list_record(&raw)
            .expect("listed item");
        assert_eq!(item.product_id, "1001");
        assert_eq!(item.title.as_deref(), Some("Demo listing"));
        assert_eq!(item.price, Some(120.0));

        let parsed = parse_detail(Source::DemoMarket, &raw, "demo");
        assert_eq!(parsed.game_id, "demo");
        assert_eq!(parsed.attributes["level"], 60);
        assert_eq!(parsed.detail_tags().as_deref(), Some("featured"));
        assert!(!listing_inactive("demo-market", &raw));
    }

    #[test]
    fn inactive_requires_explicit_status() {
        assert!(!listing_inactive("demo-market", &json!({})));
        assert!(!listing_inactive(
            "demo-market",
            &json!({"status": "active"})
        ));
        assert!(listing_inactive("demo-market", &json!({"status": "sold"})));
    }
}
