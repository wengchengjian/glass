//! Portable SQL fragment builder for the accounts list filter DSL.
//!
//! The dynamic accounts query has too many shapes (LIKE fan-out, team
//! subqueries, JSON dimensions, computed expressions) to be clearer as a
//! SeaQuery expression tree. This builder keeps one SQL template and only
//! varies the dialect pieces: placeholders, case-insensitive LIKE, JSON
//! extraction, and NULL ordering.

use std::collections::BTreeMap;

use sea_orm::{DbBackend, Value};

use super::catalog::SeaListAccountsParams;

pub(super) struct AccountQuery {
    backend: DbBackend,
    clauses: Vec<String>,
    values: Vec<Value>,
}

impl AccountQuery {
    pub(super) fn new(backend: DbBackend) -> Self {
        Self {
            backend,
            clauses: Vec::new(),
            values: Vec::new(),
        }
    }

    pub(super) fn bind(&mut self, value: impl Into<Value>) -> String {
        self.values.push(value.into());
        match self.backend {
            DbBackend::Postgres => format!("${}", self.values.len()),
            _ => format!("?{}", self.values.len()),
        }
    }

    pub(super) fn push_raw(&mut self, clause: impl Into<String>) {
        self.clauses.push(clause.into());
    }

    pub(super) fn push_eq(&mut self, column: &str, value: impl Into<Value>) {
        let placeholder = self.bind(value);
        self.push_raw(format!("{column} = {placeholder}"));
    }

    pub(super) fn push_ge(&mut self, column: &str, value: impl Into<Value>) {
        let placeholder = self.bind(value);
        self.push_raw(format!("{column} >= {placeholder}"));
    }

    pub(super) fn push_le(&mut self, column: &str, value: impl Into<Value>) {
        let placeholder = self.bind(value);
        self.push_raw(format!("{column} <= {placeholder}"));
    }

    fn push_non_empty(&mut self, column: &str, value: Option<&str>) {
        if let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) {
            self.push_eq(column, value.to_owned());
        }
    }

    pub(super) fn like_op(&self) -> &'static str {
        if self.backend == DbBackend::Postgres {
            "ILIKE"
        } else {
            "LIKE"
        }
    }

    pub(super) fn where_clause(&self) -> String {
        if self.clauses.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", self.clauses.join(" AND "))
        }
    }

    pub(super) fn values(&self) -> &[Value] {
        &self.values
    }

    pub(super) fn into_values(self) -> Vec<Value> {
        self.values
    }

    pub(super) fn needs_details(&self) -> bool {
        self.clauses.iter().any(|clause| clause.contains("d."))
    }
}

/// UTC cutoff formatted like the stored timestamps.
pub(super) fn cutoff_days(days: u32) -> String {
    (chrono::Utc::now() - chrono::Duration::days(i64::from(days)))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

fn safe_json_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

pub(super) fn json_number(backend: DbBackend, column: &str, key: &str) -> String {
    match backend {
        DbBackend::Postgres => {
            format!("(({column})::jsonb ->> '{key}')::double precision")
        }
        _ => format!("CAST(json_extract({column}, '$.{key}') AS REAL)"),
    }
}

/// Maps a numeric dimension key to its SQL expression over `accounts`/`d`.
fn numeric_expr(
    backend: DbBackend,
    field: &str,
    computed: Option<&BTreeMap<String, String>>,
) -> Option<String> {
    if let Some(sql) = computed.and_then(|map| map.get(field)) {
        return Some(format!("({sql})"));
    }
    crate::search_schema::numeric_label(field)
        .filter(|_| safe_json_key(field))
        .map(|_| json_number(backend, "d.parsed_data", field))
}

pub(super) fn push_game_filter(query: &mut AccountQuery, column: &str, input: &str) {
    let trimmed = input.trim();
    let canonical =
        crate::games::resolve_game_key(trimmed).map_or_else(|| trimmed.to_owned(), str::to_owned);
    query.push_eq(column, canonical);
}

pub(super) fn push_like(query: &mut AccountQuery, needle: &str) {
    let pattern = format!("%{needle}%");
    let title = query.bind(pattern.clone());
    let tags = query.bind(pattern.clone());
    let details = query.bind(pattern);
    let op = query.like_op();
    query.push_raw(format!(
        "(listings.title {op} {title} OR listings.title_tags {op} {tags} OR d.detail_tags {op} {details})"
    ));
}

fn as_f64(value: &serde_json::Value) -> Option<f64> {
    match value {
        serde_json::Value::Number(number) => number.as_f64(),
        serde_json::Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

/// Translates one `{field, op, value}` condition into SQL.
fn push_condition(
    query: &mut AccountQuery,
    field: &str,
    op: &str,
    value: &serde_json::Value,
    parts: &mut Vec<String>,
    computed: Option<&BTreeMap<String, String>>,
) -> bool {
    if value.is_null() || value.as_str().is_some_and(str::is_empty) {
        return false;
    }
    if field == "tags" || field == "tag" {
        if let Some(needle) = value.as_str() {
            push_like(query, needle);
            return true;
        }
        return false;
    }
    let Some(expr) = numeric_expr(query.backend, field, computed) else {
        return false;
    };
    let sql_op = match op {
        ">=" => ">=",
        "<=" => "<=",
        "=" => "=",
        "!=" => "!=",
        ">" => ">",
        "<" => "<",
        _ => return false,
    };
    let Some(number) = as_f64(value) else {
        return false;
    };
    let placeholder = query.bind(number);
    parts.push(format!("{expr} {sql_op} {placeholder}"));
    true
}

/// Applies the accounts `filters` JSON to the query.
pub(super) fn apply_filters(
    query: &mut AccountQuery,
    filters: Option<&serde_json::Value>,
    computed: Option<&BTreeMap<String, String>>,
) {
    let Some(raw) = filters.and_then(serde_json::Value::as_object) else {
        return;
    };
    if let Some(conditions) = raw.get("conditions").and_then(serde_json::Value::as_array) {
        let mut parts: Vec<String> = Vec::new();
        for condition in conditions {
            let Some(obj) = condition.as_object() else {
                continue;
            };
            let field = obj
                .get("field")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let op = obj
                .get("op")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(">=");
            let value = obj.get("value").cloned().unwrap_or(serde_json::Value::Null);
            push_condition(query, field, op, &value, &mut parts, computed);
        }
        if !parts.is_empty() {
            let any = raw
                .get("mode")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|mode| mode.eq_ignore_ascii_case("any"));
            query.push_raw(format!(
                "({})",
                parts.join(if any { " OR " } else { " AND " })
            ));
        }
    }
    for (key, value) in raw {
        if key == "conditions" || key == "mode" {
            continue;
        }
        if key == "first_seen_day" {
            if let Some(day) = value.as_str().map(str::trim).filter(|day| !day.is_empty()) {
                let placeholder = query.bind(day.to_owned());
                query.push_raw(format!(
                    "substr(listings.first_seen_at, 1, 10) = {placeholder}"
                ));
            }
            continue;
        }
        if key == "first_seen_days" {
            if let Some(days) = value.as_i64().filter(|days| *days > 0) {
                let cutoff = cutoff_days(u32::try_from(days).unwrap_or(3650));
                let placeholder = query.bind(cutoff);
                query.push_raw(format!("listings.first_seen_at >= {placeholder}"));
            }
            continue;
        }
        if key == "tags"
            && let Some(items) = value.as_array()
        {
            for tag in items
                .iter()
                .filter_map(serde_json::Value::as_str)
                .filter(|tag| !tag.is_empty())
            {
                push_like(query, tag);
            }
            continue;
        }
        if let Some(field) = key.strip_suffix("_min") {
            if let Some(expr) = numeric_expr(query.backend, field, computed)
                && let Some(number) = as_f64(value)
            {
                let placeholder = query.bind(number);
                query.push_raw(format!("{expr} >= {placeholder}"));
            }
            continue;
        }
        if let Some(field) = key.strip_suffix("_max")
            && let Some(expr) = numeric_expr(query.backend, field, computed)
            && let Some(number) = as_f64(value)
        {
            let placeholder = query.bind(number);
            query.push_raw(format!("{expr} <= {placeholder}"));
        }
    }
}

/// Builds the shared `WHERE` clause and bind values for account list/ID queries.
pub(super) fn build_account_query(
    backend: DbBackend,
    p: &SeaListAccountsParams<'_>,
) -> AccountQuery {
    let mut query = AccountQuery::new(backend);
    if let Some(raw) = p.query.map(str::trim).filter(|query| !query.is_empty()) {
        let pattern = format!("%{raw}%");
        if backend == DbBackend::Postgres {
            let title = query.bind(pattern.clone());
            let tags = query.bind(pattern);
            query.push_raw(format!(
                "(listings.title ILIKE {title} OR d.detail_tags ILIKE {tags})"
            ));
        } else {
            let fts = query.bind(format!("\"{}\"", raw.replace('"', "\"\"")));
            let tags = query.bind(pattern);
            query.push_raw(format!(
                "(listings.id IN (SELECT rowid FROM listings_fts \
                 WHERE listings_fts MATCH {fts}) OR d.detail_tags LIKE {tags})"
            ));
        }
    }
    if let Some(game) = p.game_id.map(str::trim).filter(|game| !game.is_empty()) {
        push_game_filter(&mut query, "listings.game_slug", game);
    }
    query.push_non_empty("listings.source", p.source);
    if p.active_only {
        query.push_raw("listings.is_active = 1");
    }
    if let Some(days) = p.window_days {
        let cutoff = cutoff_days(days.clamp(1, 3650));
        let placeholder = query.bind(cutoff);
        query.push_raw(format!("listings.first_seen_at >= {placeholder}"));
    }
    if let Some(min_price) = p.min_price {
        query.push_ge("listings.price", min_price);
    }
    if let Some(max_price) = p.max_price {
        query.push_le("listings.price", max_price);
    }
    if let Some(user_id) = p.favorite_user_id {
        let placeholder = query.bind(user_id);
        query.push_raw(format!(
            "listings.id IN (SELECT listing_id FROM user_favorites WHERE user_id = {placeholder})"
        ));
    }
    apply_filters(&mut query, p.filters, p.computed);
    query
}

/// Returns whether the SQLite dashboard fast path should force the composite index.
pub(super) fn force_created_index(backend: DbBackend, p: &SeaListAccountsParams<'_>) -> bool {
    if backend == DbBackend::Postgres {
        return false;
    }
    let sort_key = p.sort.map(str::trim).filter(|sort| !sort.is_empty());
    let created_desc = sort_key.is_none_or(|sort| sort.eq_ignore_ascii_case("created_at_desc"));
    created_desc && p.query.map(str::trim).is_none_or(str::is_empty) && p.filters.is_none()
}

/// Maps a `sort` parameter to a safe `ORDER BY` clause, NULLs last on both dialects.
pub(super) fn account_order_clause(
    backend: DbBackend,
    sort: Option<&str>,
    computed: Option<&BTreeMap<String, String>>,
) -> String {
    const ALLOWED: &[(&str, &str)] = &[
        ("id", "listings.id"),
        ("price", "listings.price"),
        ("first_price", "listings.first_price"),
        ("created_at", "listings.last_seen_at"),
        ("first_seen_at", "listings.first_seen_at"),
        ("title", "listings.title"),
        ("game_id", "listings.source_game_id"),
        ("source", "listings.source"),
        ("value", "d.value"),
        ("score", "d.score"),
        ("value_ratio", "d.value_ratio"),
    ];
    let mut parts: Vec<String> = Vec::new();
    if let Some(raw) = sort {
        for token in raw
            .split(',')
            .map(str::trim)
            .filter(|token| !token.is_empty())
        {
            let (field, dir) = token
                .rsplit_once('_')
                .filter(|(_, direction)| matches!(*direction, "asc" | "desc"))
                .map_or((token, "desc"), |(field, direction)| (field, direction));
            let expr = ALLOWED
                .iter()
                .find(|(name, _)| *name == field)
                .map(|(_, column)| (*column).to_owned())
                .or_else(|| numeric_expr(backend, field, computed));
            if let Some(expr) = expr {
                let direction = dir.to_ascii_uppercase();
                if backend == DbBackend::Postgres {
                    parts.push(format!("{expr} {direction} NULLS LAST"));
                } else {
                    // SQLite sorts NULL lowest; DESC already leaves NULLs last.
                    if dir.eq_ignore_ascii_case("asc") {
                        parts.push(format!("CASE WHEN {expr} IS NULL THEN 1 ELSE 0 END"));
                    }
                    parts.push(format!("{expr} {direction}"));
                }
            }
        }
    }
    if parts.is_empty() {
        if backend == DbBackend::Postgres {
            "listings.last_seen_at DESC NULLS LAST, listings.id DESC".to_owned()
        } else {
            "listings.last_seen_at DESC, listings.id DESC".to_owned()
        }
    } else {
        parts.push("listings.id DESC".to_owned());
        parts.join(", ")
    }
}
