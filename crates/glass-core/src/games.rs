//! Canonical game/category registry shared by the control plane and the UI.
//!
//! The open-source shell ships one neutral `demo` game. A real deployment extends
//! [`GAMES`] with its own slug, display name, marketplace ids, parser, and search
//! schema. The registry stays the single source of truth for `/api/mappings`, the
//! account filter, and task target seeding.

use glass_proto::Source;
use serde_json::{Map, Value};

use crate::parser::{ParsedDetail, parse_detail};
use crate::search_schema::GameSchema;

/// Parses one marketplace detail payload into a [`ParsedDetail`].
pub type GameParseFn = fn(Source, &Value) -> ParsedDetail;

/// One supported game/category: identity, marketplace ids, parser, and search schema.
#[derive(Debug, Clone, Copy)]
pub struct GameDef {
    /// Canonical slug used by the API, task payloads, and model files.
    pub slug: &'static str,
    /// Display name rendered by the UI.
    pub name: &'static str,
    /// Other spellings that keep resolving here.
    pub aliases: &'static [&'static str],
    /// `(source, platform game id)` pairs, one per marketplace.
    pub ids: &'static [(Source, &'static str)],
    /// Detail parser.
    pub parse: GameParseFn,
    /// Filters, sorts, fields, and roster capability for this game.
    pub schema: &'static GameSchema,
}

impl GameDef {
    fn matches_exact(&self, raw: &str) -> bool {
        self.slug == raw
            || self.name == raw
            || self.aliases.contains(&raw)
            || self.ids.iter().any(|(_, id)| *id == raw)
    }

    fn matches_substring(&self, raw: &str) -> bool {
        raw.contains(self.name) || self.aliases.iter().any(|alias| raw.contains(alias))
    }

    fn matches_identity(&self, raw: &str) -> bool {
        self.slug == raw
            || self.name == raw
            || self.aliases.contains(&raw)
            || self.slug.eq_ignore_ascii_case(raw)
    }

    fn supports(&self, source: Source) -> bool {
        self.ids.iter().any(|(candidate, _)| *candidate == source)
    }
}

fn parse_demo(source: Source, raw: &Value) -> ParsedDetail {
    parse_detail(source, raw, "demo")
}

/// Every supported game/category, in UI order.
pub const GAMES: &[GameDef] = &[GameDef {
    slug: "demo",
    name: "Demo Game",
    aliases: &["demo-game"],
    ids: &[(Source::DemoMarket, "1"), (Source::DemoExchange, "1")],
    parse: parse_demo,
    schema: &crate::search_schema::DEMO_SCHEMA,
}];

/// Looks up a game by canonical slug.
#[must_use]
pub fn game_by_slug(slug: &str) -> Option<&'static GameDef> {
    GAMES.iter().find(|game| game.slug == slug)
}

/// Looks up a game by exact display name (no substring fallback).
#[must_use]
pub fn game_by_name(name: &str) -> Option<&'static GameDef> {
    GAMES.iter().find(|game| game.name == name)
}

/// Resolves a raw `game_id` for one source to its game definition.
#[must_use]
pub fn game_by_source(source: Source, key: &str) -> Option<&'static GameDef> {
    let key = key.trim();
    GAMES
        .iter()
        .find(|game| {
            game.ids
                .iter()
                .any(|(candidate, id)| *candidate == source && *id == key)
        })
        .or_else(|| {
            GAMES
                .iter()
                .find(|game| game.supports(source) && game.matches_identity(key))
        })
}

/// Returns the display name for a canonical game slug, falling back to the slug itself.
#[must_use]
pub fn game_display_name(slug: &str) -> String {
    game_by_slug(slug).map_or_else(|| slug.to_owned(), |game| game.name.to_owned())
}

/// Maps a display name, alias, canonical slug, or platform `game_id` to its slug.
#[must_use]
pub fn resolve_game_key(game_or_id: &str) -> Option<&'static str> {
    let trimmed = game_or_id.trim();
    if let Some(game) = GAMES.iter().find(|game| game.matches_exact(trimmed)) {
        return Some(game.slug);
    }
    if let Some(game) = GAMES.iter().find(|game| game.matches_substring(trimmed)) {
        return Some(game.slug);
    }
    let lowered = trimmed.to_ascii_lowercase();
    GAMES
        .iter()
        .find(|game| game.slug == lowered)
        .map(|game| game.slug)
}

/// Source-scoped SQL match predicates for a game filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameSqlMatch {
    /// Canonical slug (or raw trimmed input when unrecognized).
    pub canonical: String,
    /// `(source, platform_game_id)` pairs belonging to this game.
    pub by_source: Vec<(&'static str, &'static str)>,
}

/// Resolves `input` into canonical + source-scoped `(source, game_id)` SQL predicates.
#[must_use]
pub fn game_sql_match(input: &str) -> GameSqlMatch {
    let trimmed = input.trim();
    let Some(game) = resolve_game_key(trimmed).and_then(game_by_slug) else {
        return GameSqlMatch {
            canonical: trimmed.to_owned(),
            by_source: Vec::new(),
        };
    };
    GameSqlMatch {
        canonical: game.slug.to_owned(),
        by_source: game
            .ids
            .iter()
            .map(|(source, id)| (source.as_str(), *id))
            .collect(),
    }
}

/// Resolves `(source, raw_game_id)` to its canonical game slug for storage.
#[must_use]
pub fn canonical_game_slug_for_storage(source: &str, raw_game_id: &str) -> String {
    let trimmed = raw_game_id.trim();
    if let Ok(src) = Source::parse_str(source.trim())
        && let Some(game) = game_by_source(src, trimmed)
    {
        return game.slug.to_owned();
    }
    if let Some(game) = GAMES.iter().find(|game| game.matches_identity(trimmed)) {
        return game.slug.to_owned();
    }
    trimmed.to_owned()
}

/// Returns every raw `game_id` value that belongs to `input`.
#[must_use]
pub fn game_id_variants(input: &str) -> Vec<String> {
    let trimmed = input.trim();
    let Some(game) = resolve_game_key(trimmed).and_then(game_by_slug) else {
        return vec![trimmed.to_owned()];
    };
    let mut variants = vec![game.slug.to_owned()];
    for (_, id) in game.ids {
        if !variants.iter().any(|variant| variant == id) {
            variants.push((*id).to_owned());
        }
    }
    variants
}

/// Builds the `games` payload of `GET /api/mappings` (`{name: {source: game_id}}`).
#[must_use]
pub fn games_mapping() -> Value {
    let mut games = Map::new();
    for game in GAMES {
        let by_source = game
            .ids
            .iter()
            .map(|(source, id)| (source.as_str().to_owned(), Value::String((*id).to_owned())))
            .collect::<Map<String, Value>>();
        games.insert(game.name.to_owned(), Value::Object(by_source));
    }
    Value::Object(games)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn resolves_demo_names_aliases_slugs_and_ids() {
        assert_eq!(resolve_game_key("Demo Game"), Some("demo"));
        assert_eq!(resolve_game_key("demo"), Some("demo"));
        assert_eq!(resolve_game_key("demo-game"), Some("demo"));
        assert_eq!(resolve_game_key("1"), Some("demo"));
        assert_eq!(resolve_game_key("unknown"), None);
    }

    #[test]
    fn variants_cover_demo_sources() {
        assert_eq!(game_id_variants("demo"), vec!["demo", "1"]);
    }

    #[test]
    fn parses_through_the_registry() {
        let raw = json!({"title": "Demo", "price": 10.0, "attributes": {"level": 1}});
        let parsed = (game_by_slug("demo").expect("demo game").parse)(Source::DemoMarket, &raw);
        assert_eq!(parsed.title.as_deref(), Some("Demo"));
        assert_eq!(parsed.attributes["level"], 1);
    }
}
