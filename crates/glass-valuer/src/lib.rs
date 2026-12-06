//! Valuation extension point.
//!
//! The open-source shell ships [`DemoValuer`], a transparent formula over the
//! neutral `level` / `rarity` attributes. A real deployment implements
//! [`GameValuer`] with its own model and returns the same [`Valuation`] shape.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// Everything a valuer may use to price one listing.
#[derive(Debug, Clone, Copy)]
pub struct ValuationInput<'a> {
    /// Canonical game/category identifier.
    pub game_id: &'a str,
    /// Marketplace source slug.
    pub source: &'a str,
    /// Listed price, when known.
    pub price: Option<f64>,
    /// Adapter-defined parsed attributes.
    pub attributes: &'a Map<String, Value>,
}

/// One explainable component of a valuation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ValuationComponent {
    /// Human-readable label.
    pub label: String,
    /// Component value.
    pub value: f64,
}

/// Valuation result returned by a [`GameValuer`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Valuation {
    /// Fair-value 25th percentile.
    pub fair_p25: f64,
    /// Fair-value median.
    pub fair_p50: f64,
    /// Fair-value 75th percentile.
    pub fair_p75: f64,
    /// Deal score in `0..=100`.
    pub score: f64,
    /// `fair_p50 / price`.
    pub value_ratio: f64,
    /// Explainable components.
    pub components: Vec<ValuationComponent>,
    /// Human-readable highlight badges.
    pub highlights: Vec<String>,
    /// Human-readable risk badges.
    pub risk_flags: Vec<String>,
}

impl Valuation {
    /// Serializes the valuation into the API JSON shape.
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "fair_p25": self.fair_p25,
            "fair_p50": self.fair_p50,
            "fair_p75": self.fair_p75,
            "score": self.score,
            "value_ratio": self.value_ratio,
            "components": self.components,
            "highlights": self.highlights,
            "risk_flags": self.risk_flags,
        })
    }
}

/// One game/category valuation implementation.
pub trait GameValuer: Send + Sync {
    /// Stable valuer identifier.
    fn id(&self) -> &'static str;

    /// Whether this valuer handles the given game slug.
    fn supports(&self, game_id: &str) -> bool;

    /// Prices one listing.
    fn estimate(&self, input: &ValuationInput<'_>) -> Valuation;
}

/// Transparent demo valuation over `level` and `rarity`.
#[derive(Debug, Default, Clone, Copy)]
pub struct DemoValuer;

impl GameValuer for DemoValuer {
    fn id(&self) -> &'static str {
        "demo"
    }

    fn supports(&self, game_id: &str) -> bool {
        game_id == "demo"
    }

    fn estimate(&self, input: &ValuationInput<'_>) -> Valuation {
        let level = numeric_attribute(input.attributes, "level");
        let rarity = numeric_attribute(input.attributes, "rarity");
        let fair_p50 = 100.0 + 25.0 * level + 10.0 * rarity;
        let fair_p25 = fair_p50 * 0.85;
        let fair_p75 = fair_p50 * 1.15;
        let price = input.price.filter(|price| *price > 0.0).unwrap_or(fair_p50);
        let value_ratio = fair_p50 / price;
        let score = (50.0 + 50.0 * (value_ratio - 1.0)).clamp(0.0, 100.0);

        let mut highlights = Vec::new();
        if value_ratio >= 1.1 {
            highlights.push("Below fair value".to_owned());
        }
        if level >= 50.0 {
            highlights.push("High level".to_owned());
        }
        if rarity >= 5.0 {
            highlights.push("High rarity".to_owned());
        }

        let mut risk_flags = Vec::new();
        if input.price.is_none_or(|price| price <= 0.0) {
            risk_flags.push("Missing price".to_owned());
        }
        if input.attributes.is_empty() {
            risk_flags.push("Sparse attributes".to_owned());
        }

        Valuation {
            fair_p25,
            fair_p50,
            fair_p75,
            score,
            value_ratio,
            components: vec![
                ValuationComponent {
                    label: "Base".to_owned(),
                    value: 100.0,
                },
                ValuationComponent {
                    label: "Level".to_owned(),
                    value: 25.0 * level,
                },
                ValuationComponent {
                    label: "Rarity".to_owned(),
                    value: 10.0 * rarity,
                },
            ],
            highlights,
            risk_flags,
        }
    }
}

fn numeric_attribute(attributes: &Map<String, Value>, key: &str) -> f64 {
    attributes
        .get(key)
        .and_then(|value| value.as_f64().or_else(|| value.as_str()?.parse().ok()))
        .filter(|value| value.is_finite())
        .unwrap_or(0.0)
}

/// Global demo valuer used by the shell.
#[must_use]
pub fn valuator() -> &'static dyn GameValuer {
    static VALUER: DemoValuer = DemoValuer;
    &VALUER
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_formula_is_transparent_and_finite() {
        let attributes = Map::from_iter([
            ("level".to_owned(), json!(60)),
            ("rarity".to_owned(), json!(5)),
        ]);
        let input = ValuationInput {
            game_id: "demo",
            source: "demo-market",
            price: Some(1000.0),
            attributes: &attributes,
        };
        let valuation = valuator().estimate(&input);
        assert!(valuation.fair_p50 > 0.0);
        assert!(valuation.score.is_finite());
        assert!(valuation.value_ratio.is_finite());
        assert!(valuator().supports("demo"));
        assert!(!valuator().supports("other"));
    }

    #[test]
    fn missing_price_and_attributes_are_flagged() {
        let attributes = Map::new();
        let valuation = valuator().estimate(&ValuationInput {
            game_id: "demo",
            source: "demo-market",
            price: None,
            attributes: &attributes,
        });
        assert!(valuation.risk_flags.contains(&"Missing price".to_owned()));
        assert!(
            valuation
                .risk_flags
                .contains(&"Sparse attributes".to_owned())
        );
    }
}
