//! SeaORM catalog facade: account and detail write paths.

use glass_db_migration::entity::catalog::{listings, price_snapshots};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, Set, Statement,
    TransactionTrait,
};

use super::catalog::SeaCatalog;
use super::filter::AccountQuery;
use super::{SeaDbError, placeholders, utc_now_str};
use crate::price::is_sane_listing_price;

/// Input payload for [`SeaCatalog::upsert_account`].
#[derive(Debug, Clone)]
pub struct SeaAccountUpsert {
    /// Marketplace source slug.
    pub source: String,
    /// Marketplace game identifier.
    pub game_id: String,
    /// Marketplace product identifier.
    pub product_id: String,
    /// Listing title.
    pub title: Option<String>,
    /// Current listed price.
    pub price: Option<f64>,
    /// Raw scraped JSON payload.
    pub raw_data: String,
    /// Tags extracted from the listing.
    pub tags: Option<String>,
}

/// Input payload for [`SeaCatalog::upsert_detail`].
#[derive(Debug, Clone)]
pub struct SeaDetailUpsert {
    /// Foreign key referencing `listings.id`.
    pub account_id: i64,
    /// Parsed structured JSON.
    pub parsed_data: String,
    /// Normalized display tags.
    pub tags: Option<String>,
}

/// Input payload for [`SeaCatalog::batch_upsert_detail_raw`].
///
/// `payload` is the zstd-compressed, projected detail JSON; `raw_len` is its
/// decompressed length.
#[derive(Debug, Clone)]
pub struct SeaDetailRawUpsert {
    /// Foreign key referencing `listings.id`.
    pub account_id: i64,
    /// zstd-compressed projected detail JSON.
    pub payload: Vec<u8>,
    /// Decompressed payload length.
    pub raw_len: i64,
}

async fn upsert_account_in(
    conn: &impl ConnectionTrait,
    input: &SeaAccountUpsert,
    now: &str,
) -> Result<i64, SeaDbError> {
    let game_slug = crate::games::canonical_game_slug_for_storage(&input.source, &input.game_id);
    let existing = listings::Entity::find()
        .filter(listings::Column::Source.eq(input.source.as_str()))
        .filter(listings::Column::ProductId.eq(input.product_id.as_str()))
        .one(conn)
        .await?;

    let (id, prev_price) = if let Some(existing) = existing {
        let prev_price = existing.price;
        listings::ActiveModel {
            id: Set(existing.id),
            source_game_id: Set(input.game_id.clone()),
            game_slug: Set(game_slug),
            title: Set(input.title.clone()),
            price: Set(input.price),
            list_raw: Set(input.raw_data.clone()),
            title_tags: Set(input.tags.clone()),
            is_active: Set(Some(1)),
            sold_status: Set(None),
            inactive_at: Set(None),
            first_price: Set(existing.first_price.or(input.price)),
            last_seen_at: Set(Some(now.to_owned())),
            ..Default::default()
        }
        .update(conn)
        .await?;
        (existing.id, prev_price)
    } else {
        let model = listings::ActiveModel {
            id: sea_orm::ActiveValue::NotSet,
            source: Set(input.source.clone()),
            source_game_id: Set(input.game_id.clone()),
            game_slug: Set(game_slug),
            product_id: Set(input.product_id.clone()),
            title: Set(input.title.clone()),
            price: Set(input.price),
            list_raw: Set(input.raw_data.clone()),
            title_tags: Set(input.tags.clone()),
            void_hunter_count: Set(None),
            encrypted_tapes: Set(None),
            polychrome: Set(None),
            void_gold: Set(None),
            is_active: Set(Some(1)),
            sold_status: Set(None),
            inactive_at: Set(None),
            first_price: Set(input.price),
            last_checked_at: Set(None),
            last_seen_at: Set(Some(now.to_owned())),
            first_seen_at: Set(Some(now.to_owned())),
            detail_retry_after: Set(None),
            check_retry_after: Set(None),
            is_low_value: Set(Some(0)),
        }
        .insert(conn)
        .await?;
        (model.id, None)
    };

    if let Some(new_price) = input.price {
        let changed = prev_price.is_none_or(|old| (old - new_price).abs() > 1e-6);
        if changed {
            price_snapshots::ActiveModel {
                id: sea_orm::ActiveValue::NotSet,
                source: Set(input.source.clone()),
                product_id: Set(input.product_id.clone()),
                price: Set(new_price),
                observed_at: Set(now.to_owned()),
            }
            .insert(conn)
            .await?;
        }
    }
    Ok(id)
}

async fn upsert_detail_in(
    conn: &impl ConnectionTrait,
    detail: &SeaDetailUpsert,
    now: &str,
) -> Result<(), SeaDbError> {
    let backend = conn.get_database_backend();
    let p = placeholders(backend, 4);
    let sql = format!(
        "INSERT INTO listing_details(
            listing_id, parsed_data, features, detail_tags, computed_at, captured_at
         ) VALUES ({}, {}, '{{}}', {}, {}, {})
         ON CONFLICT(listing_id) DO UPDATE SET
            parsed_data = excluded.parsed_data,
            detail_tags = excluded.detail_tags,
            computed_at = excluded.computed_at,
            captured_at = excluded.captured_at",
        p[0], p[1], p[2], p[3], p[3]
    );
    let stmt = Statement::from_sql_and_values(
        backend,
        sql,
        vec![
            detail.account_id.into(),
            detail.parsed_data.clone().into(),
            detail.tags.clone().into(),
            now.to_owned().into(),
            now.to_owned().into(),
        ],
    );
    conn.execute_raw(stmt).await?;
    Ok(())
}

/// Upper bound on a decompressed detail payload (guards against decompression bombs).
const MAX_DETAIL_RAW_BYTES: usize = 32 * 1024 * 1024;

/// zstd-compresses a projected detail payload.
///
/// # Errors
///
/// Returns [`SeaDbError::Other`] when compression fails.
pub fn compress_detail_payload(bytes: &[u8]) -> Result<Vec<u8>, SeaDbError> {
    zstd::bulk::compress(bytes, 3).map_err(|e| SeaDbError::Other(format!("zstd compress: {e}")))
}

/// zstd-decompresses a stored detail payload, rejecting oversized output.
///
/// # Errors
///
/// Returns [`SeaDbError::Other`] when decompression fails or exceeds the cap.
pub fn decompress_detail_payload(blob: &[u8], raw_len: usize) -> Result<Vec<u8>, SeaDbError> {
    if raw_len > MAX_DETAIL_RAW_BYTES {
        return Err(SeaDbError::Other(format!(
            "detail payload too large: {raw_len} > {MAX_DETAIL_RAW_BYTES}"
        )));
    }
    let capacity = raw_len.max(1);
    zstd::bulk::decompress(blob, capacity)
        .map_err(|e| SeaDbError::Other(format!("zstd decompress: {e}")))
}

async fn upsert_detail_raw_in(
    conn: &impl ConnectionTrait,
    raw: &SeaDetailRawUpsert,
    now: &str,
) -> Result<(), SeaDbError> {
    let backend = conn.get_database_backend();
    let p = placeholders(backend, 4);
    let sql = format!(
        "INSERT INTO listing_raw(
            listing_id, payload, raw_len, captured_at
         ) VALUES ({}, {}, {}, {})
         ON CONFLICT(listing_id) DO UPDATE SET
            payload = excluded.payload,
            raw_len = excluded.raw_len,
            captured_at = excluded.captured_at",
        p[0], p[1], p[2], p[3]
    );
    let stmt = Statement::from_sql_and_values(
        backend,
        sql,
        vec![
            raw.account_id.into(),
            raw.payload.clone().into(),
            raw.raw_len.into(),
            now.to_owned().into(),
        ],
    );
    conn.execute_raw(stmt).await?;
    Ok(())
}

impl SeaCatalog {
    /// Upserts a crawled listing and appends a price snapshot on price change.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError::ImplausiblePrice`] for sentinel or non-finite prices.
    pub async fn upsert_account(&self, input: &SeaAccountUpsert) -> Result<i64, SeaDbError> {
        if let Some(price) = input.price
            && !is_sane_listing_price(price)
        {
            return Err(SeaDbError::ImplausiblePrice {
                marketplace: input.source.clone(),
                product_id: input.product_id.clone(),
                price,
            });
        }
        let now = utc_now_str();
        let tx = self.db.begin().await?;
        let id = upsert_account_in(&tx, input, &now).await?;
        tx.commit().await?;
        Ok(id)
    }

    /// Upserts a batch of listings in one transaction.
    ///
    /// Implausible prices are dropped before the transaction; ids cover accepted rows.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn batch_upsert_accounts(
        &self,
        inputs: &[SeaAccountUpsert],
    ) -> Result<Vec<i64>, SeaDbError> {
        let accepted: Vec<&SeaAccountUpsert> = inputs
            .iter()
            .filter(|input| input.price.is_none_or(is_sane_listing_price))
            .collect();
        if accepted.is_empty() {
            return Ok(Vec::new());
        }
        let now = utc_now_str();
        let tx = self.db.begin().await?;
        let mut ids = Vec::with_capacity(accepted.len());
        for input in accepted {
            ids.push(upsert_account_in(&tx, input, &now).await?);
        }
        tx.commit().await?;
        Ok(ids)
    }

    /// Inserts or updates parsed detail payloads.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn upsert_detail(&self, detail: &SeaDetailUpsert) -> Result<(), SeaDbError> {
        let now = utc_now_str();
        let tx = self.db.begin().await?;
        upsert_detail_in(&tx, detail, &now).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Inserts or updates details for a batch in one transaction and touches accounts.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn batch_upsert_details(
        &self,
        details: &[SeaDetailUpsert],
    ) -> Result<usize, SeaDbError> {
        if details.is_empty() {
            return Ok(0);
        }
        let backend = self.backend();
        let now = utc_now_str();
        let p = placeholders(backend, 2);
        let tx = self.db.begin().await?;
        let mut written = 0usize;
        for detail in details {
            upsert_detail_in(&tx, detail, &now).await?;
            written += 1;
            let stmt = Statement::from_sql_and_values(
                backend,
                format!(
                    "UPDATE listings SET last_checked_at = {}, \
                     check_retry_after = NULL, detail_retry_after = NULL WHERE id = {}",
                    p[0], p[1]
                ),
                vec![now.clone().into(), detail.account_id.into()],
            );
            tx.execute_raw(stmt).await?;
        }
        tx.commit().await?;
        Ok(written)
    }

    /// Inserts or updates a batch of projected detail payloads in one transaction.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn batch_upsert_detail_raw(
        &self,
        raws: &[SeaDetailRawUpsert],
    ) -> Result<usize, SeaDbError> {
        if raws.is_empty() {
            return Ok(0);
        }
        let now = utc_now_str();
        let tx = self.db.begin().await?;
        let mut written = 0usize;
        for raw in raws {
            upsert_detail_raw_in(&tx, raw, &now).await?;
            written += 1;
        }
        tx.commit().await?;
        Ok(written)
    }

    /// Inserts or updates a single projected detail payload.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn upsert_detail_raw(&self, raw: &SeaDetailRawUpsert) -> Result<(), SeaDbError> {
        let now = utc_now_str();
        let tx = self.db.begin().await?;
        upsert_detail_raw_in(&tx, raw, &now).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Marks listings inactive after detail/activity verification fails.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn mark_accounts_inactive(
        &self,
        source: &str,
        product_ids: &[String],
    ) -> Result<usize, SeaDbError> {
        if product_ids.is_empty() {
            return Ok(0);
        }
        let backend = self.backend();
        let now = utc_now_str();
        let mut query = AccountQuery::new(backend);
        let now_placeholder = query.bind(now);
        query.push_eq("source", source.to_owned());
        let placeholders: Vec<String> = product_ids
            .iter()
            .map(|id| query.bind(id.clone()))
            .collect();
        query.push_raw(format!("product_id IN ({})", placeholders.join(", ")));
        let stmt = Statement::from_sql_and_values(
            backend,
            format!(
                "UPDATE listings SET is_active = 0, \
                 inactive_at = COALESCE(inactive_at, {now_placeholder}), \
                 last_checked_at = {now_placeholder}{}",
                query.where_clause()
            ),
            query.into_values(),
        );
        Ok(usize::try_from(self.db.execute_raw(stmt).await?.rows_affected()).unwrap_or(0))
    }

    /// Flags listings as low-value (few star characters + low price) without deleting them.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn mark_accounts_low_value(
        &self,
        source: &str,
        product_ids: &[String],
        low: bool,
    ) -> Result<usize, SeaDbError> {
        if product_ids.is_empty() {
            return Ok(0);
        }
        let backend = self.backend();
        let mut query = AccountQuery::new(backend);
        let flag_placeholder = query.bind(i64::from(low));
        query.push_eq("source", source.to_owned());
        let placeholders: Vec<String> = product_ids
            .iter()
            .map(|id| query.bind(id.clone()))
            .collect();
        query.push_raw(format!("product_id IN ({})", placeholders.join(", ")));
        let stmt = Statement::from_sql_and_values(
            backend,
            format!(
                "UPDATE listings SET is_low_value = {flag_placeholder}{}",
                query.where_clause()
            ),
            query.into_values(),
        );
        Ok(usize::try_from(self.db.execute_raw(stmt).await?.rows_affected()).unwrap_or(0))
    }

    /// Retires active listings whose stored price is outside the sane band.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn mark_implausible_prices_inactive(
        &self,
        max_price: f64,
    ) -> Result<usize, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 2);
        let stmt = Statement::from_sql_and_values(
            backend,
            format!(
                "UPDATE listings SET is_active = 0, \
                 inactive_at = COALESCE(inactive_at, {p0}), last_checked_at = {p0} \
                 WHERE is_active != 0 AND price > {p1}",
                p0 = p[0],
                p1 = p[1]
            ),
            vec![utc_now_str().into(), max_price.into()],
        );
        Ok(usize::try_from(self.db.execute_raw(stmt).await?.rows_affected()).unwrap_or(0))
    }

    /// Records a successful activity recheck for still-active listings.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn mark_accounts_checked(
        &self,
        source: &str,
        product_ids: &[String],
    ) -> Result<usize, SeaDbError> {
        if product_ids.is_empty() {
            return Ok(0);
        }
        let backend = self.backend();
        let mut query = AccountQuery::new(backend);
        let now_placeholder = query.bind(utc_now_str());
        query.push_eq("source", source.to_owned());
        let placeholders: Vec<String> = product_ids
            .iter()
            .map(|id| query.bind(id.clone()))
            .collect();
        query.push_raw(format!(
            "product_id IN ({}) AND is_active != 0",
            placeholders.join(", ")
        ));
        let stmt = Statement::from_sql_and_values(
            backend,
            format!(
                "UPDATE listings SET last_checked_at = {now_placeholder}, \
                 check_retry_after = NULL{}",
                query.where_clause()
            ),
            query.into_values(),
        );
        Ok(usize::try_from(self.db.execute_raw(stmt).await?.rows_affected()).unwrap_or(0))
    }

    /// Defers detail capture for `product_ids` until `retry_after`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn defer_detail_retry(
        &self,
        source: &str,
        product_ids: &[String],
        retry_after: Option<&str>,
    ) -> Result<(), SeaDbError> {
        self.set_retry_column("detail_retry_after", source, product_ids, retry_after)
            .await
    }

    /// Defers activity rechecks for `product_ids` until `retry_after`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn defer_check_retry(
        &self,
        source: &str,
        product_ids: &[String],
        retry_after: Option<&str>,
    ) -> Result<(), SeaDbError> {
        self.set_retry_column("check_retry_after", source, product_ids, retry_after)
            .await
    }

    async fn set_retry_column(
        &self,
        column: &str,
        source: &str,
        product_ids: &[String],
        retry_after: Option<&str>,
    ) -> Result<(), SeaDbError> {
        if product_ids.is_empty() {
            return Ok(());
        }
        let backend = self.backend();
        let p = placeholders(backend, 3);
        let tx = self.db.begin().await?;
        for product_id in product_ids {
            let stmt = Statement::from_sql_and_values(
                backend,
                format!(
                    "UPDATE listings SET {column} = {} WHERE source = {} AND product_id = {}",
                    p[0], p[1], p[2]
                ),
                vec![
                    retry_after.map(str::to_owned).into(),
                    source.to_owned().into(),
                    product_id.clone().into(),
                ],
            );
            tx.execute_raw(stmt).await?;
        }
        tx.commit().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{compress_detail_payload, decompress_detail_payload};

    #[test]
    fn detail_payload_compression_roundtrips() {
        let raw = br#"{"groups":[{"group":"role","items":[{"name":"kazuha"}]}]}"#;
        let compressed = compress_detail_payload(raw).expect("compress");
        let restored = decompress_detail_payload(&compressed, raw.len()).expect("decompress");
        assert_eq!(restored, raw);
    }

    #[test]
    fn detail_payload_rejects_oversized_capacity() {
        let compressed = compress_detail_payload(b"x").expect("compress");
        assert!(decompress_detail_payload(&compressed, 64 * 1024 * 1024).is_err());
    }
}
