//! SeaORM catalog facade: the read paths ported in Phase 2.

use std::collections::{BTreeMap, HashMap};

use glass_db_migration::entity::catalog::{listings, price_snapshots};
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseConnection, DbBackend, EntityTrait, QueryFilter,
    QueryOrder, QueryResult, Statement,
};

use super::filter::{
    AccountQuery, account_order_clause, build_account_query, cutoff_days, force_created_index,
};
use super::{
    SeaDbError, TIME_FORMAT, add_seconds_utc, connect, floor_timeline_bucket, parse_utc_str,
    placeholders, timeline_bucket_minutes, timeline_label, utc_now_str,
};

/// Account row returned by the SeaORM catalog facade.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct SeaAccountRow {
    /// Auto-increment primary key.
    pub id: i64,
    /// Marketplace source slug.
    pub source: String,
    /// Game slug.
    pub game_id: String,
    /// Marketplace product identifier.
    pub product_id: String,
    /// Listing title.
    pub title: Option<String>,
    /// Current price.
    pub price: Option<f64>,
    /// First observed price.
    pub first_price: Option<f64>,
    /// Whether the listing is active.
    pub is_active: bool,
    /// First observation timestamp.
    pub first_seen_at: String,
    /// Last update timestamp.
    pub created_at: String,
}

/// Account listing joined with optional detail columns.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct SeaAccountListRow {
    /// Base account columns.
    pub account: SeaAccountRow,
    /// Newline-separated detail tags.
    pub detail_tags: Option<String>,
    /// Predicted intrinsic value.
    pub value: Option<f64>,
    /// Composite ranking score.
    pub score: Option<f64>,
    /// Optional computed ratio.
    pub value_ratio: Option<f64>,
    /// Parsed detail JSON.
    pub parsed_data: Option<String>,
    /// Accounts-level tags.
    pub account_tags: Option<String>,
}

/// Account row exported for CSV/JSON download.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct SeaAccountExportRow {
    /// Auto-increment primary key.
    pub id: i64,
    /// Marketplace source slug.
    pub source: String,
    /// Game slug.
    pub game_id: String,
    /// Marketplace product identifier.
    pub product_id: String,
    /// Listing title.
    pub title: Option<String>,
    /// Current price.
    pub price: Option<f64>,
    /// Detail tags (newline separated).
    pub tags: Option<String>,
    /// Whether the listing is currently active.
    pub is_active: bool,
    /// First observation timestamp.
    pub first_seen_at: String,
    /// Last update timestamp.
    pub created_at: String,
    /// Last detail check timestamp.
    pub last_detail_check: Option<String>,
    /// Parsed detail JSON.
    pub parsed_data: Option<serde_json::Value>,
}

/// Parameters for [`SeaCatalog::list_accounts`].
pub struct SeaListAccountsParams<'a> {
    /// Canonical game slug filter.
    pub game_id: Option<&'a str>,
    /// Marketplace source filter.
    pub source: Option<&'a str>,
    /// Restrict to currently active listings.
    pub active_only: bool,
    /// Only listings first seen within this many days.
    pub window_days: Option<u32>,
    /// Full-text title query.
    pub query: Option<&'a str>,
    /// Structured `filters` JSON from the accounts page.
    pub filters: Option<&'a serde_json::Value>,
    /// Computed dimension id -> SQL expression.
    pub computed: Option<&'a BTreeMap<String, String>>,
    /// Minimum current price.
    pub min_price: Option<f64>,
    /// Maximum current price.
    pub max_price: Option<f64>,
    /// Restrict to this user's favorites.
    pub favorite_user_id: Option<i64>,
    /// `field_dir` list, e.g. `price_asc,created_at_desc`.
    pub sort: Option<&'a str>,
    /// Page size (clamped to 500).
    pub limit: usize,
    /// Row offset.
    pub offset: usize,
}

/// Per source/game detail coverage.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct SeaDetailProgressRow {
    /// Marketplace source slug.
    pub source: String,
    /// Game slug.
    pub game_id: String,
    /// Active listings for this source/game.
    pub active_total: u64,
    /// Active listings with a detail row.
    pub detail_done: u64,
    /// Active listings without a detail row.
    pub detail_missing: u64,
}

/// Account count grouped by source.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SeaSourceCount {
    /// Marketplace source slug.
    pub source: String,
    /// Total accounts from this source.
    pub count: u64,
}

/// Account count grouped by `(source, game_id)`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SeaGameCount {
    /// Marketplace source slug.
    pub source: String,
    /// Game slug.
    pub game_id: String,
    /// Listing count.
    pub count: u64,
}

/// Daily account observation count.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SeaDayCount {
    /// Beijing local date (`YYYY-MM-DD`).
    pub day: String,
    /// Newly seen accounts on this day.
    pub count: u64,
}

/// One time bucket of newly observed accounts for a scheduler window.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SeaNewAccountsBucket {
    /// Beijing-time axis label (`HH:MM`, `MM-DD HH:MM`, or `MM-DD`).
    pub label: String,
    /// Bucket start as a stored UTC timestamp (`YYYY-MM-DD HH:MM:SS`).
    pub ts: String,
    /// Accounts first seen inside this bucket.
    pub count: u64,
    /// Per-source counts inside this bucket.
    pub by_source: BTreeMap<String, u64>,
}

/// Aggregated catalog metrics.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SeaCatalogStats {
    /// Total listings.
    pub total: u64,
    /// Currently active listings.
    pub active: u64,
    /// Inactive / sold listings.
    pub sold: u64,
    /// Counts grouped by source.
    pub by_source: Vec<SeaSourceCount>,
    /// Counts grouped by `(source, game_id)`.
    pub by_game: Vec<SeaGameCount>,
    /// Daily counts over the window.
    pub trend: Vec<SeaDayCount>,
    /// Daily counts grouped by source.
    pub trend_by_source: BTreeMap<String, BTreeMap<String, u64>>,
}

/// SeaORM-backed handle to the catalog database.
pub struct SeaCatalog {
    pub(super) db: DatabaseConnection,
    pub(super) url: String,
}

fn map_account_row(row: &QueryResult) -> Result<SeaAccountRow, SeaDbError> {
    Ok(SeaAccountRow {
        id: row.try_get("", "id")?,
        source: row.try_get("", "source")?,
        game_id: row.try_get("", "game_id")?,
        product_id: row.try_get("", "product_id")?,
        title: row.try_get("", "title")?,
        price: row.try_get("", "price")?,
        first_price: row.try_get("", "first_price")?,
        is_active: row.try_get::<Option<i64>>("", "is_active")?.unwrap_or(1) != 0,
        first_seen_at: row
            .try_get::<Option<String>>("", "first_seen_at")?
            .unwrap_or_default(),
        created_at: row
            .try_get::<Option<String>>("", "created_at")?
            .unwrap_or_default(),
    })
}

fn map_list_row(row: &QueryResult) -> Result<SeaAccountListRow, SeaDbError> {
    Ok(SeaAccountListRow {
        account: map_account_row(row)?,
        detail_tags: row.try_get("", "detail_tags")?,
        value: row.try_get("", "value")?,
        score: row.try_get("", "score")?,
        value_ratio: row.try_get("", "value_ratio")?,
        parsed_data: row.try_get("", "parsed_data")?,
        account_tags: row.try_get("", "account_tags")?,
    })
}

const ACCOUNT_COLUMNS: &str = "listings.id AS id, listings.source AS source, \
    listings.source_game_id AS game_id, listings.product_id AS product_id, \
    listings.title AS title, listings.price AS price, listings.first_price AS first_price, \
    listings.is_active AS is_active, listings.first_seen_at AS first_seen_at, \
    listings.last_seen_at AS created_at";

fn map_account_export(row: &QueryResult) -> Result<SeaAccountExportRow, SeaDbError> {
    Ok(SeaAccountExportRow {
        id: row.try_get("", "id")?,
        source: row.try_get("", "source")?,
        game_id: row.try_get("", "game_id")?,
        product_id: row.try_get("", "product_id")?,
        title: row.try_get("", "title")?,
        price: row.try_get("", "price")?,
        tags: row.try_get("", "tags")?,
        is_active: row.try_get::<Option<i64>>("", "is_active")?.unwrap_or(1) != 0,
        first_seen_at: row
            .try_get::<Option<String>>("", "first_seen_at")?
            .unwrap_or_default(),
        created_at: row
            .try_get::<Option<String>>("", "created_at")?
            .unwrap_or_default(),
        last_detail_check: row.try_get("", "last_detail_check")?,
        parsed_data: row
            .try_get::<Option<String>>("", "parsed_data")?
            .and_then(|text| serde_json::from_str(&text).ok()),
    })
}

impl SeaCatalog {
    /// Opens the catalog database from a URL or filesystem path.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] when the URL is invalid or the connection fails.
    pub async fn open(raw: &str) -> Result<Self, SeaDbError> {
        Ok(Self {
            db: connect(raw).await?,
            url: super::normalize_database_url(raw)?,
        })
    }

    /// Opens a migrated in-memory catalog (tests and local simulation).
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] when the connection or migration fails.
    pub async fn open_in_memory() -> Result<Self, SeaDbError> {
        let catalog = Self::open("sqlite::memory:").await?;
        catalog.migrate().await?;
        Ok(catalog)
    }

    /// Writes a consistent snapshot of the catalog to `path`.
    ///
    /// SQLite uses `VACUUM INTO`; PostgreSQL requires `pg_dump` on `PATH`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError::Backup`] when the snapshot cannot be produced.
    pub async fn backup_to(&self, path: &std::path::Path) -> Result<(), SeaDbError> {
        super::backup_database(&self.db, &self.url, path).await
    }

    /// Applies the catalog schema migrations.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] when a migration fails.
    pub async fn migrate(&self) -> Result<(), SeaDbError> {
        glass_db_migration::migrate_catalog(&self.db).await?;
        Ok(())
    }

    /// Returns the underlying connection.
    #[must_use]
    pub fn connection(&self) -> &DatabaseConnection {
        &self.db
    }

    /// Sets the SQLite busy timeout for this connection pool (no-op on other backends).
    ///
    /// Long-running offline jobs (identity backfill, reparse) share `catalog.db` with
    /// the live master; the SQLx default 5s wait is too short for those batched writes.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn set_sqlite_busy_timeout(&self, millis: u64) -> Result<(), SeaDbError> {
        if self.backend() != DbBackend::Sqlite {
            return Ok(());
        }
        self.db
            .execute_unprepared(&format!("PRAGMA busy_timeout = {millis}"))
            .await?;
        Ok(())
    }

    /// Returns the SQL dialect of the open connection.
    #[must_use]
    pub fn backend(&self) -> DbBackend {
        self.db.get_database_backend()
    }

    /// Looks up one listing by `(source, product_id)`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn get_account(
        &self,
        source: &str,
        product_id: &str,
    ) -> Result<Option<SeaAccountRow>, SeaDbError> {
        let model = listings::Entity::find()
            .filter(listings::Column::Source.eq(source))
            .filter(listings::Column::ProductId.eq(product_id))
            .one(&self.db)
            .await?;
        Ok(model.map(|m| SeaAccountRow {
            id: m.id,
            source: m.source,
            game_id: m.source_game_id,
            product_id: m.product_id,
            title: m.title,
            price: m.price,
            first_price: m.first_price,
            is_active: m.is_active.unwrap_or(1) != 0,
            first_seen_at: m.first_seen_at.unwrap_or_default(),
            created_at: m.last_seen_at.unwrap_or_default(),
        }))
    }

    /// Queries paginated account listings with the shared filter DSL.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn list_accounts(
        &self,
        p: &SeaListAccountsParams<'_>,
    ) -> Result<(Vec<SeaAccountListRow>, u64), SeaDbError> {
        let backend = self.backend();
        let mut query = build_account_query(backend, p);
        let where_sql = query.where_clause();
        let join_sql = "LEFT JOIN listing_details d ON d.listing_id = listings.id";
        let count_sql = if query.needs_details() {
            format!("SELECT COUNT(*) AS total FROM listings {join_sql}{where_sql}")
        } else {
            format!("SELECT COUNT(*) AS total FROM listings{where_sql}")
        };
        let count_stmt =
            Statement::from_sql_and_values(backend, count_sql, query.values().to_vec());
        let total = self
            .db
            .query_one_raw(count_stmt)
            .await?
            .map(|row| row.try_get::<i64>("", "total"))
            .transpose()?
            .unwrap_or(0);

        let limit = i64::try_from(p.limit.clamp(1, 500)).unwrap_or(50);
        let offset = i64::try_from(p.offset).unwrap_or(0);
        let limit_placeholder = query.bind(limit);
        let offset_placeholder = query.bind(offset);
        let listings_table = if force_created_index(backend, p) {
            "listings INDEXED BY idx_listings_active_last_seen_id"
        } else {
            "listings"
        };
        let order_sql = account_order_clause(backend, p.sort, p.computed);
        let data_sql = format!(
            "SELECT {ACCOUNT_COLUMNS},
                    d.detail_tags AS detail_tags, d.value AS value, d.score AS score,
                    d.value_ratio AS value_ratio, d.parsed_data AS parsed_data,
                    listings.title_tags AS account_tags
             FROM {listings_table} {join_sql}{where_sql}
             ORDER BY {order_sql}
             LIMIT {limit_placeholder} OFFSET {offset_placeholder}"
        );
        let data_stmt = Statement::from_sql_and_values(backend, data_sql, query.into_values());
        let rows = self.db.query_all_raw(data_stmt).await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            out.push(map_list_row(row)?);
        }
        Ok((out, u64::try_from(total.max(0)).unwrap_or(0)))
    }

    /// Returns every account id matching the same filters as [`Self::list_accounts`].
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn list_filtered_account_ids(
        &self,
        p: &SeaListAccountsParams<'_>,
    ) -> Result<Vec<i64>, SeaDbError> {
        let backend = self.backend();
        let query = build_account_query(backend, p);
        let where_sql = query.where_clause();
        let join_sql = if query.needs_details() {
            " LEFT JOIN listing_details d ON d.listing_id = listings.id"
        } else {
            ""
        };
        let sql = format!("SELECT listings.id AS id FROM listings{join_sql}{where_sql}");
        let stmt = Statement::from_sql_and_values(backend, sql, query.into_values());
        let rows = self.db.query_all_raw(stmt).await?;
        rows.iter()
            .map(|row| row.try_get::<i64>("", "id").map_err(SeaDbError::from))
            .collect()
    }

    /// Full-text searches active listings by title.
    ///
    /// SQLite uses FTS5. PostgreSQL uses a case-insensitive substring match,
    /// which is a superset of the FTS token match.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn search_listings_fts(
        &self,
        fts_query: &str,
        limit: usize,
    ) -> Result<Vec<SeaAccountRow>, SeaDbError> {
        let backend = self.backend();
        let limit = i64::try_from(limit).unwrap_or(100);
        let (sql, values) = if backend == DbBackend::Postgres {
            let needle = fts_query
                .trim_matches('"')
                .trim_end_matches('*')
                .replace("\"\"", "\"");
            (
                format!(
                    "SELECT {ACCOUNT_COLUMNS} FROM listings
                     WHERE listings.title ILIKE $1 AND listings.is_active = 1
                     ORDER BY listings.id DESC LIMIT $2"
                ),
                vec![sea_orm::Value::from(format!("%{needle}%")), limit.into()],
            )
        } else {
            (
                format!(
                    "SELECT {ACCOUNT_COLUMNS} FROM listings
                     JOIN listings_fts f ON f.rowid = listings.id
                     WHERE listings_fts MATCH ?1 AND listings.is_active = 1
                     ORDER BY listings.id DESC LIMIT ?2"
                ),
                vec![sea_orm::Value::from(fts_query.to_owned()), limit.into()],
            )
        };
        let stmt = Statement::from_sql_and_values(backend, sql, values);
        let rows = self.db.query_all_raw(stmt).await?;
        rows.iter().map(map_account_row).collect()
    }

    /// Returns `account_id -> title` for a batch of account ids.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn account_titles(
        &self,
        account_ids: &[i64],
    ) -> Result<HashMap<i64, String>, SeaDbError> {
        let mut map = HashMap::with_capacity(account_ids.len());
        for chunk in account_ids.chunks(500) {
            let rows = listings::Entity::find()
                .filter(listings::Column::Id.is_in(chunk.to_vec()))
                .all(&self.db)
                .await?;
            for model in rows {
                if let Some(title) = model.title.filter(|title| !title.trim().is_empty()) {
                    map.insert(model.id, title);
                }
            }
        }
        Ok(map)
    }

    /// Resolves `product_id -> account_id` for a batch of listings on `source`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn get_account_ids_by_product_ids(
        &self,
        source: &str,
        product_ids: &[&str],
    ) -> Result<HashMap<String, i64>, SeaDbError> {
        let mut map = HashMap::with_capacity(product_ids.len());
        for chunk in product_ids.chunks(500) {
            let ids: Vec<String> = chunk.iter().map(|id| (*id).to_owned()).collect();
            let rows = listings::Entity::find()
                .filter(listings::Column::Source.eq(source))
                .filter(listings::Column::ProductId.is_in(ids))
                .all(&self.db)
                .await?;
            for model in rows {
                map.insert(model.product_id, model.id);
            }
        }
        Ok(map)
    }

    /// Returns active listing counts as `(source, game_id, active)` triples.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn active_counts(&self) -> Result<Vec<(String, String, u64)>, SeaDbError> {
        let stmt = Statement::from_string(
            self.backend(),
            "SELECT source AS source, source_game_id AS game_id, COUNT(*) AS active
             FROM listings WHERE is_active = 1 GROUP BY source, source_game_id"
                .to_owned(),
        );
        let rows = self.db.query_all_raw(stmt).await?;
        rows.iter()
            .map(|row| {
                Ok((
                    row.try_get::<String>("", "source")?,
                    row.try_get::<String>("", "game_id")?,
                    u64::try_from(row.try_get::<i64>("", "active")?.max(0)).unwrap_or(0),
                ))
            })
            .collect()
    }

    /// Returns per-source counts of active listings whose detail was captured
    /// since `cutoff`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn valid_detail_counts_since(
        &self,
        cutoff: &str,
    ) -> Result<BTreeMap<String, u64>, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 1);
        let rows = self
            .db
            .query_all_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT a.source AS source, COUNT(*) AS valid_details \
                     FROM listing_details d JOIN listings a ON a.id = d.listing_id \
                     WHERE a.is_active = 1 AND d.captured_at >= {} \
                     GROUP BY a.source",
                    p[0]
                ),
                vec![cutoff.to_owned().into()],
            ))
            .await?;
        rows.iter()
            .map(|row| {
                Ok((
                    row.try_get::<String>("", "source")?,
                    u64::try_from(row.try_get::<i64>("", "valid_details")?.max(0)).unwrap_or(0),
                ))
            })
            .collect()
    }

    /// Returns per source/game detail coverage for active listings.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn detail_progress(
        &self,
        window_days: Option<u32>,
    ) -> Result<Vec<SeaDetailProgressRow>, SeaDbError> {
        let backend = self.backend();
        let mut clauses = vec!["a.is_active = 1".to_owned()];
        let mut values = Vec::new();
        if let Some(days) = window_days {
            let placeholder = if backend == DbBackend::Postgres {
                "$1"
            } else {
                "?1"
            };
            clauses.push(format!("a.first_seen_at >= {placeholder}"));
            values.push(sea_orm::Value::from(super::filter::cutoff_days(
                days.clamp(1, 3650),
            )));
        }
        let sql = format!(
            "SELECT a.source AS source, a.source_game_id AS game_id, COUNT(*) AS active_total,
                    SUM(CASE WHEN d.listing_id IS NULL THEN 0 ELSE 1 END) AS detail_done,
                    SUM(CASE WHEN d.listing_id IS NULL THEN 1 ELSE 0 END) AS detail_missing
             FROM listings a
             LEFT JOIN listing_details d ON a.id = d.listing_id
             WHERE {}
             GROUP BY a.source, a.source_game_id
             ORDER BY detail_missing DESC, active_total DESC",
            clauses.join(" AND ")
        );
        let stmt = Statement::from_sql_and_values(backend, sql, values);
        let rows = self.db.query_all_raw(stmt).await?;
        rows.iter()
            .map(|row| {
                Ok(SeaDetailProgressRow {
                    source: row.try_get("", "source")?,
                    game_id: row.try_get("", "game_id")?,
                    active_total: u64::try_from(row.try_get::<i64>("", "active_total")?.max(0))
                        .unwrap_or(0),
                    detail_done: u64::try_from(row.try_get::<i64>("", "detail_done")?.max(0))
                        .unwrap_or(0),
                    detail_missing: u64::try_from(row.try_get::<i64>("", "detail_missing")?.max(0))
                        .unwrap_or(0),
                })
            })
            .collect()
    }

    /// Computes live aggregate counts and daily ingestion trends over `window_days`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn catalog_stats(&self, window_days: u32) -> Result<SeaCatalogStats, SeaDbError> {
        let backend = self.backend();
        let source_stmt = Statement::from_string(
            backend,
            "SELECT source AS source, COUNT(*) AS total,
                    COALESCE(SUM(CASE WHEN is_active != 0 THEN 1 ELSE 0 END), 0) AS active
             FROM listings GROUP BY source ORDER BY COUNT(*) DESC"
                .to_owned(),
        );
        let source_rows = self.db.query_all_raw(source_stmt).await?;
        let mut total_i: i64 = 0;
        let mut active_i: i64 = 0;
        let mut by_source = Vec::with_capacity(source_rows.len());
        for row in &source_rows {
            let source: String = row.try_get("", "source")?;
            let count: i64 = row.try_get("", "total")?;
            let active: i64 = row.try_get("", "active")?;
            total_i = total_i.saturating_add(count);
            active_i = active_i.saturating_add(active);
            by_source.push(SeaSourceCount {
                source,
                count: u64::try_from(count.max(0)).unwrap_or(0),
            });
        }
        let sold_i = total_i.saturating_sub(active_i);

        let game_stmt = Statement::from_string(
            backend,
            "SELECT source AS source, source_game_id AS game_id, COUNT(*) AS total
             FROM listings GROUP BY source, source_game_id ORDER BY COUNT(*) DESC LIMIT 50"
                .to_owned(),
        );
        let game_rows = self.db.query_all_raw(game_stmt).await?;
        let mut by_game = Vec::with_capacity(game_rows.len());
        for row in &game_rows {
            let count: i64 = row.try_get("", "total")?;
            by_game.push(SeaGameCount {
                source: row.try_get("", "source")?,
                game_id: row.try_get("", "game_id")?,
                count: u64::try_from(count.max(0)).unwrap_or(0),
            });
        }

        let days = window_days.clamp(1, 365);
        let since = (chrono::Utc::now() - chrono::Duration::days(i64::from(days)))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        let day_expr = cst_day_expr(backend);
        let placeholder = if backend == DbBackend::Postgres {
            "$1"
        } else {
            "?1"
        };
        let trend_sql = format!(
            "SELECT source AS source,
                    COALESCE({day_expr}, substr(first_seen_at, 1, 10)) AS day,
                    COUNT(*) AS total
             FROM listings WHERE first_seen_at >= {placeholder}
             GROUP BY source, day ORDER BY source ASC, day ASC"
        );
        let trend_stmt =
            Statement::from_sql_and_values(backend, trend_sql, vec![sea_orm::Value::from(since)]);
        let trend_rows = self.db.query_all_raw(trend_stmt).await?;
        let mut trend_by_source: BTreeMap<String, BTreeMap<String, u64>> = BTreeMap::new();
        let mut trend_totals: BTreeMap<String, u64> = BTreeMap::new();
        for row in &trend_rows {
            let source: String = row.try_get("", "source")?;
            let Some(day) = row.try_get::<Option<String>>("", "day")? else {
                continue;
            };
            let count: i64 = row.try_get("", "total")?;
            let count = u64::try_from(count.max(0)).unwrap_or(0);
            *trend_totals.entry(day.clone()).or_default() += count;
            trend_by_source
                .entry(source)
                .or_default()
                .insert(day, count);
        }
        let trend = trend_totals
            .into_iter()
            .map(|(day, count)| SeaDayCount { day, count })
            .collect();

        Ok(SeaCatalogStats {
            total: u64::try_from(total_i.max(0)).unwrap_or(0),
            active: u64::try_from(active_i.max(0)).unwrap_or(0),
            sold: u64::try_from(sold_i.max(0)).unwrap_or(0),
            by_source,
            by_game,
            trend,
            trend_by_source,
        })
    }

    /// Buckets newly observed accounts for one scheduler window.
    ///
    /// Shares bucket boundaries and Beijing-time labels with
    /// [`SeaRuntime::scheduler_metrics`](super::SeaRuntime::scheduler_metrics)
    /// so the dashboard draws both trends on one x-axis.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure or an invalid stored timestamp.
    pub async fn new_accounts_timeline(
        &self,
        window_minutes: u32,
    ) -> Result<Vec<SeaNewAccountsBucket>, SeaDbError> {
        let backend = self.backend();
        let window_minutes = window_minutes.clamp(5, 30 * 24 * 60);
        let bucket_minutes = timeline_bucket_minutes(window_minutes);
        let now = utc_now_str();
        let cutoff = add_seconds_utc(&now, -i64::from(window_minutes) * 60)?;
        let now_dt = parse_utc_str(&now)?;
        let cutoff_dt = parse_utc_str(&cutoff)?;

        let p = placeholders(backend, 1);
        // `replace(..., 'T', ' ')` matches the legacy-tolerant day grouping in
        // `catalog_stats`; migrated rows may carry an ISO `T` separator.
        let sql = format!(
            "SELECT substr(replace(first_seen_at, 'T', ' '), 1, 16) AS minute_ts,
                    source AS source, COUNT(*) AS total
             FROM listings WHERE replace(first_seen_at, 'T', ' ') >= {}
             GROUP BY 1, source",
            p[0]
        );
        let rows = self
            .db
            .query_all_raw(Statement::from_sql_and_values(
                backend,
                sql,
                vec![sea_orm::Value::from(cutoff)],
            ))
            .await?;

        let mut timeline: Vec<SeaNewAccountsBucket> = Vec::new();
        let mut bucket_index: BTreeMap<String, usize> = BTreeMap::new();
        let mut cursor = floor_timeline_bucket(cutoff_dt.naive_utc(), bucket_minutes);
        let end = floor_timeline_bucket(now_dt.naive_utc(), bucket_minutes);
        while cursor <= end {
            let ts = cursor.format(TIME_FORMAT).to_string();
            bucket_index.insert(ts.clone(), timeline.len());
            timeline.push(SeaNewAccountsBucket {
                label: timeline_label(bucket_minutes, cursor),
                ts,
                count: 0,
                by_source: BTreeMap::new(),
            });
            cursor += chrono::Duration::minutes(bucket_minutes);
        }
        for row in &rows {
            let minute_ts: String = row.try_get("", "minute_ts")?;
            let source: String = row.try_get("", "source")?;
            let count = u64::try_from(row.try_get::<i64>("", "total")?.max(0)).unwrap_or(0);
            let Ok(minute_dt) =
                chrono::NaiveDateTime::parse_from_str(&format!("{minute_ts}:00"), TIME_FORMAT)
            else {
                continue;
            };
            let key = floor_timeline_bucket(minute_dt, bucket_minutes)
                .format(TIME_FORMAT)
                .to_string();
            let Some(&idx) = bucket_index.get(&key) else {
                continue;
            };
            let Some(bucket) = timeline.get_mut(idx) else {
                continue;
            };
            bucket.count += count;
            if count > 0 {
                *bucket.by_source.entry(source).or_insert(0) += count;
            }
        }
        Ok(timeline)
    }

    /// Lists recorded historical price snapshots for a `(source, product_id)`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn list_price_snapshots(
        &self,
        source: &str,
        product_id: &str,
    ) -> Result<Vec<(f64, String)>, SeaDbError> {
        let models = price_snapshots::Entity::find()
            .filter(price_snapshots::Column::Source.eq(source))
            .filter(price_snapshots::Column::ProductId.eq(product_id))
            .order_by_asc(price_snapshots::Column::Id)
            .all(&self.db)
            .await?;
        Ok(models
            .into_iter()
            .map(|model| (model.price, model.observed_at))
            .collect())
    }

    /// Exports accounts (joined with parsed detail JSON) for CSV/JSON download.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    #[allow(clippy::too_many_arguments)]
    pub async fn export_account_rows(
        &self,
        source: Option<&str>,
        game_id: Option<&str>,
        keyword: Option<&str>,
        active_only: bool,
        min_price: Option<f64>,
        max_price: Option<f64>,
    ) -> Result<Vec<SeaAccountExportRow>, SeaDbError> {
        let backend = self.backend();
        let mut query = AccountQuery::new(backend);
        if let Some(keyword) = keyword.map(str::trim).filter(|value| !value.is_empty()) {
            if backend == DbBackend::Postgres {
                let pattern = query.bind(format!("%{keyword}%"));
                query.push_raw(format!("a.title ILIKE {pattern}"));
            } else {
                let fts = query.bind(keyword.to_owned());
                query.push_raw(format!(
                    "a.id IN (SELECT rowid FROM listings_fts WHERE listings_fts MATCH {fts})"
                ));
            }
        }
        if let Some(source) = source.map(str::trim).filter(|value| !value.is_empty()) {
            query.push_eq("a.source", source.to_owned());
        }
        if let Some(game) = game_id.map(str::trim).filter(|value| !value.is_empty()) {
            let canonical = crate::games::resolve_game_key(game)
                .unwrap_or(game)
                .to_owned();
            query.push_eq("a.game_slug", canonical);
        }
        if active_only {
            query.push_raw("a.is_active = 1");
        }
        if let Some(min) = min_price {
            query.push_ge("a.price", min);
        }
        if let Some(max) = max_price {
            query.push_le("a.price", max);
        }
        let sql = format!(
            "SELECT a.id AS id, a.source AS source, a.source_game_id AS game_id,
                    a.product_id AS product_id, a.title AS title, a.price AS price,
                    a.title_tags AS tags, a.is_active AS is_active, a.first_seen_at AS first_seen_at,
                    a.last_seen_at AS created_at, a.last_checked_at AS last_detail_check,
                    d.parsed_data AS parsed_data
             FROM listings a
             LEFT JOIN listing_details d ON d.listing_id = a.id{}
             ORDER BY a.id DESC",
            query.where_clause()
        );
        let stmt = Statement::from_sql_and_values(backend, sql, query.into_values());
        let rows = self.db.query_all_raw(stmt).await?;
        rows.iter().map(map_account_export).collect()
    }

    /// Returns `(source, game_id, product_id)` triples for active accounts lacking details.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn list_missing_detail_products(
        &self,
        window_days: u32,
        limit: usize,
        allowed_targets: Option<&[(String, String)]>,
    ) -> Result<Vec<(String, String, String)>, SeaDbError> {
        if matches!(allowed_targets, Some([])) {
            return Ok(Vec::new());
        }
        let backend = self.backend();
        let mut query = AccountQuery::new(backend);
        query.push_raw("a.is_active != 0");
        query.push_raw("d.id IS NULL");
        let cutoff = cutoff_days(window_days.clamp(1, 3650));
        let cutoff_placeholder = query.bind(cutoff);
        query.push_raw(format!("a.first_seen_at >= {cutoff_placeholder}"));
        let now_placeholder = query.bind(super::utc_now_str());
        query.push_raw(format!(
            "(a.detail_retry_after IS NULL OR a.detail_retry_after <= {now_placeholder})"
        ));
        if let Some(targets) = allowed_targets {
            push_allowed_targets(&mut query, targets);
        }
        let row_limit = i64::try_from(limit.clamp(1, 500)).unwrap_or(100);
        let limit_placeholder = query.bind(row_limit);
        let sql = format!(
            "SELECT a.source AS source, a.source_game_id AS game_id, a.product_id AS product_id
             FROM listings a
             LEFT JOIN listing_details d ON d.listing_id = a.id{}
             ORDER BY a.id DESC LIMIT {limit_placeholder}",
            query.where_clause()
        );
        let stmt = Statement::from_sql_and_values(backend, sql, query.into_values());
        let rows = self.db.query_all_raw(stmt).await?;
        rows.iter()
            .map(|row| {
                Ok((
                    row.try_get("", "source")?,
                    row.try_get("", "game_id")?,
                    row.try_get("", "product_id")?,
                ))
            })
            .collect()
    }

    /// Returns active `product_id`s for a source + game, optionally bounded by a
    /// product-id range. `product_id` is TEXT, so `id_from`/`id_to` compare
    /// lexicographically; a range and an explicit `ids` set intersect.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure, or when `ids` exceeds
    /// [`MAX_ID_FILTER_SIZE`].
    // The parameter list mirrors the SQLite implementation so both stay
    // signature-compatible for the equivalence tests.
    #[allow(clippy::too_many_arguments)]
    pub async fn list_active_product_ids_by_game(
        &self,
        source: &str,
        game_slug: &str,
        platform_game_id: &str,
        limit: Option<usize>,
        id_from: Option<&str>,
        id_to: Option<&str>,
        ids: Option<&[String]>,
    ) -> Result<Vec<String>, SeaDbError> {
        if let Some(ids) = ids.filter(|ids| ids.len() > super::MAX_ID_FILTER_SIZE) {
            return Err(SeaDbError::Other(format!(
                "id filter too large: {} exceeds MAX_ID_FILTER_SIZE ({})",
                ids.len(),
                super::MAX_ID_FILTER_SIZE
            )));
        }
        let backend = self.backend();
        let mut query = AccountQuery::new(backend);
        query.push_eq("source", source.to_owned());
        query.push_raw("is_active != 0");
        let slug_placeholder = query.bind(game_slug.to_owned());
        let platform_placeholder = query.bind(platform_game_id.to_owned());
        query.push_raw(format!(
            "(game_slug = {slug_placeholder} OR source_game_id = {slug_placeholder} \
             OR source_game_id = {platform_placeholder})"
        ));
        if let Some(id_from) = id_from.map(str::trim).filter(|v| !v.is_empty()) {
            query.push_ge("product_id", id_from.to_owned());
        }
        if let Some(id_to) = id_to.map(str::trim).filter(|v| !v.is_empty()) {
            query.push_le("product_id", id_to.to_owned());
        }
        if let Some(ids) = ids.filter(|ids| !ids.is_empty()) {
            // `bind` both reserves a placeholder (numbered in insertion order) and
            // pushes the value, so the IN clause stays aligned with the values.
            let placeholders: Vec<String> = ids.iter().map(|id| query.bind(id.clone())).collect();
            query.push_raw(format!("product_id IN ({})", placeholders.join(", ")));
        }
        let mut sql = format!(
            "SELECT l.product_id AS product_id FROM listings l \
             LEFT JOIN listing_details d ON d.listing_id = l.id{} ORDER BY l.id DESC",
            query.where_clause()
        );
        if let Some(limit) = limit {
            let row_limit = i64::try_from(limit).unwrap_or(i64::MAX);
            let limit_placeholder = query.bind(row_limit);
            sql.push_str(&format!(" LIMIT {limit_placeholder}"));
        }
        let stmt = Statement::from_sql_and_values(backend, sql, query.into_values());
        let rows = self.db.query_all_raw(stmt).await?;
        rows.iter()
            .map(|row| {
                row.try_get::<String>("", "product_id")
                    .map_err(SeaDbError::from)
            })
            .collect()
    }

    /// Returns triples for active accounts due for an activity recheck.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn list_stale_active_products(
        &self,
        stale_before: &str,
        window_days: u32,
        limit: usize,
        allowed_targets: Option<&[(String, String)]>,
    ) -> Result<Vec<(String, String, String)>, SeaDbError> {
        if matches!(allowed_targets, Some([])) {
            return Ok(Vec::new());
        }
        let backend = self.backend();
        let mut query = AccountQuery::new(backend);
        query.push_raw("a.is_active != 0");
        let stale_placeholder = query.bind(stale_before.to_owned());
        query.push_raw(format!(
            "(a.last_checked_at IS NULL OR a.last_checked_at <= {stale_placeholder})"
        ));
        let cutoff = cutoff_days(window_days.clamp(1, 3650));
        let cutoff_placeholder = query.bind(cutoff);
        query.push_raw(format!("a.first_seen_at >= {cutoff_placeholder}"));
        let now_placeholder = query.bind(super::utc_now_str());
        query.push_raw(format!(
            "(a.check_retry_after IS NULL OR a.check_retry_after <= {now_placeholder})"
        ));
        if let Some(targets) = allowed_targets {
            push_allowed_targets(&mut query, targets);
        }
        let row_limit = i64::try_from(limit.clamp(1, 500)).unwrap_or(100);
        let limit_placeholder = query.bind(row_limit);
        let sql = format!(
            "SELECT a.source AS source, a.source_game_id AS game_id, a.product_id AS product_id
             FROM listings a{}
             ORDER BY COALESCE(a.last_checked_at, '') ASC, a.id ASC
             LIMIT {limit_placeholder}",
            query.where_clause()
        );
        let stmt = Statement::from_sql_and_values(backend, sql, query.into_values());
        let rows = self.db.query_all_raw(stmt).await?;
        rows.iter()
            .map(|row| {
                Ok((
                    row.try_get("", "source")?,
                    row.try_get("", "game_id")?,
                    row.try_get("", "product_id")?,
                ))
            })
            .collect()
    }
}

fn push_allowed_targets(query: &mut AccountQuery, targets: &[(String, String)]) {
    if targets.is_empty() {
        return;
    }
    let mut parts = Vec::with_capacity(targets.len());
    for (source, game_id) in targets {
        let source_placeholder = query.bind(source.clone());
        let game_placeholder = query.bind(game_id.clone());
        parts.push(format!(
            "(a.source = {source_placeholder} AND a.source_game_id = {game_placeholder})"
        ));
    }
    query.push_raw(format!("({})", parts.join(" OR ")));
}

fn cst_day_expr(backend: DbBackend) -> &'static str {
    if backend == DbBackend::Postgres {
        "to_char(((replace(substr(first_seen_at, 1, 19), 'T', ' ')::timestamp) + interval '8 hours'), 'YYYY-MM-DD')"
    } else {
        "date(datetime(replace(substr(first_seen_at, 1, 19), 'T', ' '), '+8 hours'))"
    }
}
