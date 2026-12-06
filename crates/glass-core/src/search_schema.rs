//! Per-game search schema (filter/sort dimensions) shared by `/api/mappings` and
//! the accounts query.
//!
//! The open-source shell exposes a small set of neutral numeric dimensions. A real
//! deployment extends [`DEMO_SCHEMA`] (or registers a game-specific schema) with its
//! own attribute keys and labels.

use serde_json::{Value, json};

/// Numeric fields stored in `listing_details.parsed_data` with their display labels.
pub const NUMERIC_FIELDS: &[(&str, &str)] = &[("level", "Level"), ("rarity", "Rarity")];

/// Returns the display label for a numeric dimension key.
#[must_use]
pub fn numeric_label(key: &str) -> Option<&'static str> {
    NUMERIC_FIELDS
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, label)| *label)
}

/// One filter entry rendered by the accounts page and understood by the query builder.
#[derive(Debug, Clone, Copy)]
pub struct FilterDef {
    /// Dimension key (`level`, `rarity`, `tag`, ...).
    pub key: &'static str,
    /// Display label shown in the filter dropdown.
    pub label: &'static str,
    /// `num` | `tag` | `toggle`.
    pub kind: &'static str,
    /// Fixed tag matched by a `toggle` filter.
    pub tag: Option<&'static str>,
    /// Placeholder for the free-text `tag` filter.
    pub placeholder: Option<&'static str>,
}

impl FilterDef {
    /// Numeric range filter.
    #[must_use]
    pub const fn num(key: &'static str, label: &'static str) -> Self {
        Self {
            key,
            label,
            kind: "num",
            tag: None,
            placeholder: None,
        }
    }

    /// Free-text tag filter.
    #[must_use]
    pub const fn tag_filter(
        key: &'static str,
        label: &'static str,
        placeholder: Option<&'static str>,
    ) -> Self {
        Self {
            key,
            label,
            kind: "tag",
            tag: None,
            placeholder,
        }
    }

    /// Toggle chip matching one fixed tag.
    #[must_use]
    pub const fn toggle(key: &'static str, label: &'static str, tag: &'static str) -> Self {
        Self {
            key,
            label,
            kind: "toggle",
            tag: Some(tag),
            placeholder: None,
        }
    }
}

/// One explicit sort option (price sorts are appended by the serializer).
#[derive(Debug, Clone, Copy)]
pub struct SortDef {
    /// Sort key understood by the query builder.
    pub value: &'static str,
    /// Display label.
    pub label: &'static str,
}

impl SortDef {
    /// Creates a sort option.
    #[must_use]
    pub const fn new(value: &'static str, label: &'static str) -> Self {
        Self { value, label }
    }
}

/// Per-game search schema owned by the game module and referenced by `GameDef`.
#[derive(Debug, Clone, Copy)]
pub struct GameSchema {
    /// Numeric/tag filters.
    pub filters: &'static [FilterDef],
    /// Explicit sort options.
    pub sorts: &'static [SortDef],
    /// Numeric attribute keys exposed as fields.
    pub fields: &'static [&'static str],
    /// Character-roster filtering capability.
    pub agents: AgentCapability,
}

const PRICE_SORTS: &[SortDef] = &[
    SortDef::new("price_desc", "Price ↓"),
    SortDef::new("price_asc", "Price ↑"),
    SortDef::new("created_at_desc", "Newest"),
    SortDef::new("value_ratio_desc", "Value ratio ↓"),
];

fn filter_json(filter: &FilterDef) -> Value {
    let mut map = serde_json::Map::new();
    map.insert("key".to_owned(), json!(filter.key));
    map.insert("label".to_owned(), json!(filter.label));
    map.insert("kind".to_owned(), json!(filter.kind));
    if let Some(tag) = filter.tag {
        map.insert("tag".to_owned(), json!(tag));
    }
    if let Some(placeholder) = filter.placeholder {
        map.insert("placeholder".to_owned(), json!(placeholder));
    }
    Value::Object(map)
}

fn agent_json(agent: AgentCapability) -> Value {
    json!({
        "enabled": agent.enabled,
        "progression": agent.progression,
        "constellation": agent.constellation,
        "refinement": agent.refinement,
        "c_max": agent.c_max,
        "r_max": agent.r_max,
    })
}

/// Serializes one game schema into the `/api/mappings.schemas` shape.
#[must_use]
pub fn game_schema_json(schema: &GameSchema) -> Value {
    let mut sorts: Vec<Value> = schema
        .sorts
        .iter()
        .map(|sort| json!({ "value": sort.value, "label": sort.label }))
        .collect();
    sorts.extend(
        PRICE_SORTS
            .iter()
            .map(|sort| json!({ "value": sort.value, "label": sort.label })),
    );
    let fields: Vec<Value> = schema
        .fields
        .iter()
        .filter_map(|key| numeric_label(key).map(|label| json!({ "key": key, "label": label })))
        .collect();
    json!({
        "filters": schema.filters.iter().map(filter_json).collect::<Vec<_>>(),
        "sorts": sorts,
        "fields": fields,
        "agent": agent_json(schema.agents),
    })
}

/// Per-character filtering support for one game.
#[derive(Debug, Clone, Copy)]
pub struct AgentCapability {
    /// Whether listings carry a roster worth filtering by name.
    pub enabled: bool,
    /// Whether detail tags encode `<name> <constellation>+<refinement>`.
    pub progression: bool,
    /// Display label for the constellation dimension.
    pub constellation: &'static str,
    /// Display label for the refinement dimension.
    pub refinement: &'static str,
    /// Maximum constellation level.
    pub c_max: i64,
    /// Maximum refinement level.
    pub r_max: i64,
}

/// Capability used by games without roster filtering.
pub const NO_AGENTS: AgentCapability = AgentCapability {
    enabled: false,
    progression: false,
    constellation: "",
    refinement: "",
    c_max: 0,
    r_max: 0,
};

/// Schema used for games that do not register their own entry.
pub const DEFAULT_SCHEMA: GameSchema = GameSchema {
    filters: &[FilterDef::tag_filter("tag", "Tag", None)],
    sorts: &[],
    fields: &[],
    agents: NO_AGENTS,
};

/// Schema for the bundled demo game.
pub const DEMO_SCHEMA: GameSchema = GameSchema {
    filters: &[
        FilterDef::num("level", "Level"),
        FilterDef::num("rarity", "Rarity"),
        FilterDef::tag_filter("tag", "Tag", None),
    ],
    sorts: &[SortDef::new("score_desc", "Score ↓")],
    fields: &["level", "rarity"],
    agents: NO_AGENTS,
};

/// Returns the per-character capability for a game display name.
#[must_use]
pub fn agent_capability(game: &str) -> AgentCapability {
    crate::games::game_by_name(game).map_or(NO_AGENTS, |game| game.schema.agents)
}

/// Builds the `schemas` payload for `GET /api/mappings` from the game registry.
#[must_use]
pub fn search_schema() -> Value {
    let mut schema = serde_json::Map::new();
    for game in crate::games::GAMES {
        schema.insert(game.name.to_owned(), game_schema_json(game.schema));
    }
    schema.insert("_default".to_owned(), game_schema_json(&DEFAULT_SCHEMA));
    Value::Object(schema)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn demo_schema_exposes_neutral_dimensions() {
        let schema = super::search_schema();
        let demo = &schema["Demo Game"];
        assert!(
            demo["filters"]
                .as_array()
                .unwrap()
                .iter()
                .any(|filter| filter["key"] == "level")
        );
        assert!(demo["fields"].as_array().unwrap().iter().all(|field| {
            field["label"]
                .as_str()
                .is_some_and(|label| !label.is_empty())
        }));
        assert_eq!(
            super::numeric_label("rarity"),
            Some("Rarity"),
            "demo field label"
        );
        assert_eq!(super::numeric_label("unknown"), None);
        assert!(!super::agent_capability("Demo Game").enabled);
        assert_eq!(json!(super::DEMO_SCHEMA.fields), json!(["level", "rarity"]));
    }
}
