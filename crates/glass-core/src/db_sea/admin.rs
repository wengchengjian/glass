//! SeaORM catalog facade: users, credentials, crawl config, and admin reads.

use std::collections::HashSet;

use glass_db_migration::entity::catalog::{
    backfill_jobs, crawl_sources, crawl_targets, credentials, host_tokens, invite_codes, settings,
    tenant_canaries, user_devices, user_recovery_codes, users,
};
use sea_orm::{
    ActiveModelTrait, ActiveValue::NotSet, ColumnTrait, ConnectionTrait, DbBackend, EntityTrait,
    PaginatorTrait, QueryFilter, QueryOrder, Set, Statement, TransactionTrait,
};

use super::catalog::SeaCatalog;
use super::filter::AccountQuery;
use super::{SeaDbError, placeholders, utc_now_str};

/// User row returned by the SeaORM catalog facade.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SeaUserRow {
    /// User primary key.
    pub id: i64,
    /// Unique username.
    pub username: String,
    /// Display name.
    pub display_name: String,
    /// Scrypt password hash.
    pub password_hash: String,
    /// Role (`admin`, `member`, etc.).
    pub role: String,
    /// Whether the account is enabled.
    pub is_active: bool,
    /// Monotonic token invalidation version.
    pub token_version: i64,
    /// Whether TOTP two-factor authentication is enabled.
    pub totp_enabled: bool,
}

/// Encrypted platform credential row.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SeaCredentialRow {
    /// Unique credential identifier.
    pub credential_id: String,
    /// Source slug.
    pub source: String,
    /// XChaCha20-Poly1305 ciphertext.
    pub ciphertext: String,
    /// Monotonic CAS version number.
    pub version: u64,
    /// Creation timestamp.
    pub created_at: String,
    /// Last update timestamp.
    pub updated_at: String,
}

/// Configured crawl target `(source, game_id, platform)`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SeaCrawlTargetRow {
    /// Marketplace source slug.
    pub source: String,
    /// Marketplace game identifier.
    pub game_id: String,
    /// Platform qualifier.
    pub platform: String,
    /// Whether scheduling is enabled.
    pub enabled: bool,
    /// Active crawl mode (`forward` or `backfill`).
    pub mode: String,
    /// Current backfill generation.
    pub backfill_generation: i64,
}

/// Configured marketplace source row.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SeaCrawlSourceRow {
    /// Source slug.
    pub source: String,
    /// Display name.
    pub name: String,
    /// Whether the source participates in scheduling.
    pub enabled: bool,
    /// Default platform qualifier for new targets.
    pub platform: String,
    /// Default credential id (`""` when unset).
    pub credential_id: String,
    /// Whether list tasks for this source must use the proxy pool.
    pub require_proxy: bool,
    /// Operator-configured per-request interval in milliseconds (`0` = host default).
    pub rate_ms: u64,
    /// Whether this source's proxy lease is held by one logical worker.
    pub lease_per_worker: bool,
    /// Last update timestamp.
    pub updated_at: Option<String>,
}

/// Per-source adaptive pacing policy and learned ceiling.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct SeaAdaptiveSourceRow {
    /// Source slug.
    pub source: String,
    /// Operator-configured base interval in milliseconds (`0` = host default).
    pub rate_ms: u64,
    /// `off`, `observe`, or `auto`.
    pub mode: String,
    /// Target block rate for the controller (`0.01` = 1%).
    pub target_block_rate: f64,
    /// Learned minimum safe interval in milliseconds.
    pub ceiling_interval_ms: Option<u64>,
}

/// Deep-pagination ("backfill") job state for one crawl target.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SeaBackfillJobRow {
    /// Marketplace source slug.
    pub source: String,
    /// Marketplace game identifier.
    pub game_id: String,
    /// Platform qualifier.
    pub platform: String,
    /// Lifecycle status.
    pub status: String,
    /// Current phase (`list` or `details`).
    pub phase: String,
    /// Next list page to fetch (1-based).
    pub page: i64,
    /// List pages completed in this generation.
    pub pages_done: i64,
    /// Accounts first seen during this generation.
    pub new_accounts: i64,
    /// Detail items skipped manually.
    pub skipped: i64,
    /// Serialized pending detail items.
    pub remaining_json: String,
    /// Generation counter.
    pub generation: i64,
    /// Consecutive wrap-around list pages.
    pub consecutive_wrap_pages: i64,
    /// Last terminal reason.
    pub last_reason: Option<String>,
    /// Last error message.
    pub last_error: Option<String>,
    /// Last update timestamp.
    pub updated_at: String,
}

/// Approved login device row.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SeaDeviceRow {
    /// Device record primary key.
    pub id: i64,
    /// Display label chosen by the user.
    pub label: String,
    /// User agent summary recorded at approval time.
    pub user_agent: String,
    /// Creation timestamp.
    pub created_at: String,
    /// Last approval/refresh timestamp.
    pub last_seen_at: String,
    /// Revocation timestamp when the device was removed.
    pub revoked_at: Option<String>,
}

/// Machine-plane host token row (hashes and scopes only).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SeaHostTokenRow {
    /// Token record primary key.
    pub id: i64,
    /// Host this token authenticates.
    pub host_id: String,
    /// Comma-separated scope list.
    pub scopes: String,
    /// Creation timestamp.
    pub created_at: String,
    /// Revocation timestamp.
    pub revoked_at: Option<String>,
}

/// Invite code row with computed lifecycle status.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SeaInviteCodeRow {
    /// Unique invite code token.
    pub code: String,
    /// Assigned role upon redemption.
    pub role: String,
    /// Total redemptions so far.
    pub used_count: u32,
    /// Maximum allowed redemptions.
    pub max_uses: u32,
    /// Optional expiration UTC timestamp.
    pub expires_at: Option<String>,
    /// Admin note.
    pub note: String,
    /// Lifecycle status (`active`, `exhausted`, `expired`, `revoked`).
    pub status: String,
    /// Creation timestamp.
    pub created_at: String,
    /// Username of the admin who issued the code.
    pub creator_name: Option<String>,
    /// Usernames that redeemed the code.
    pub redeemed_by: Vec<String>,
}

/// Admin roster row (user plus invite provenance and last login).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SeaAdminUserRow {
    /// User primary key.
    pub id: i64,
    /// Unique username.
    pub username: String,
    /// Display name.
    pub display_name: String,
    /// Role (`admin`, `vip`, `member`, `tenant`).
    pub role: String,
    /// Whether the account is enabled.
    pub is_active: bool,
    /// Invite code used at registration.
    pub invite_code: Option<String>,
    /// Username of the admin who issued that invite.
    pub inviter_name: Option<String>,
    /// Last successful login timestamp.
    pub last_login_at: Option<String>,
}

fn map_user(m: users::Model) -> SeaUserRow {
    SeaUserRow {
        id: m.id,
        username: m.username,
        display_name: m.display_name,
        password_hash: m.password_hash,
        role: m.role,
        is_active: m.is_active != 0,
        token_version: m.token_version,
        totp_enabled: m.totp_enabled != 0,
    }
}

fn map_credential(m: credentials::Model) -> SeaCredentialRow {
    SeaCredentialRow {
        credential_id: m.credential_id,
        source: m.source,
        ciphertext: m.ciphertext,
        version: u64::try_from(m.version.max(0)).unwrap_or(0),
        created_at: m.created_at,
        updated_at: m.updated_at,
    }
}

fn map_crawl_target(m: crawl_targets::Model) -> SeaCrawlTargetRow {
    SeaCrawlTargetRow {
        source: m.source,
        game_id: m.game_id,
        platform: m.platform,
        enabled: m.enabled != 0,
        mode: m.mode,
        backfill_generation: m.backfill_generation,
    }
}

fn map_crawl_source(m: crawl_sources::Model) -> SeaCrawlSourceRow {
    SeaCrawlSourceRow {
        source: m.source,
        name: m.name,
        enabled: m.enabled != 0,
        platform: m.platform,
        credential_id: m.credential_id,
        require_proxy: m.require_proxy != 0,
        rate_ms: u64::try_from(m.rate_ms).unwrap_or(0),
        lease_per_worker: m.lease_per_worker != 0,
        updated_at: m.updated_at,
    }
}

fn map_adaptive_source(m: crawl_sources::Model) -> SeaAdaptiveSourceRow {
    SeaAdaptiveSourceRow {
        source: m.source,
        rate_ms: u64::try_from(m.rate_ms).unwrap_or(0),
        mode: m.adaptive_mode,
        target_block_rate: m.adaptive_target_block_rate,
        ceiling_interval_ms: m
            .adaptive_ceiling_interval_ms
            .and_then(|v| u64::try_from(v).ok()),
    }
}

fn map_backfill_job(m: backfill_jobs::Model) -> SeaBackfillJobRow {
    SeaBackfillJobRow {
        source: m.source,
        game_id: m.game_id,
        platform: m.platform,
        status: m.status,
        phase: m.phase,
        page: m.page,
        pages_done: m.pages_done,
        new_accounts: m.new_accounts,
        skipped: m.skipped,
        remaining_json: m.remaining_json,
        generation: m.generation,
        consecutive_wrap_pages: m.consecutive_wrap_pages,
        last_reason: m.last_reason,
        last_error: m.last_error,
        updated_at: m.updated_at,
    }
}

fn map_device(m: user_devices::Model) -> SeaDeviceRow {
    SeaDeviceRow {
        id: m.id,
        label: m.label,
        user_agent: m.user_agent,
        created_at: m.created_at,
        last_seen_at: m.last_seen_at,
        revoked_at: m.revoked_at,
    }
}

fn map_host_token(m: host_tokens::Model) -> SeaHostTokenRow {
    SeaHostTokenRow {
        id: m.id,
        host_id: m.host_id,
        scopes: m.scopes,
        created_at: m.created_at,
        revoked_at: m.revoked_at,
    }
}

impl SeaCatalog {
    /// Looks up a user by username.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn get_user_by_username(
        &self,
        username: &str,
    ) -> Result<Option<SeaUserRow>, SeaDbError> {
        let model = users::Entity::find()
            .filter(users::Column::Username.eq(username))
            .one(&self.db)
            .await?;
        Ok(model.map(map_user))
    }

    /// Looks up a user by primary key.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn get_user_by_id(&self, user_id: i64) -> Result<Option<SeaUserRow>, SeaDbError> {
        let model = users::Entity::find_by_id(user_id).one(&self.db).await?;
        Ok(model.map(map_user))
    }

    /// Reads an encrypted credential row by ID.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn get_credential(
        &self,
        credential_id: &str,
    ) -> Result<Option<SeaCredentialRow>, SeaDbError> {
        let model = credentials::Entity::find_by_id(credential_id.to_owned())
            .one(&self.db)
            .await?;
        Ok(model.map(map_credential))
    }

    /// Lists all configured crawl targets ordered by `(source, game_id, platform)`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn list_crawl_targets(&self) -> Result<Vec<SeaCrawlTargetRow>, SeaDbError> {
        let models = crawl_targets::Entity::find()
            .order_by_asc(crawl_targets::Column::Source)
            .order_by_asc(crawl_targets::Column::GameId)
            .order_by_asc(crawl_targets::Column::Platform)
            .all(&self.db)
            .await?;
        Ok(models.into_iter().map(map_crawl_target).collect())
    }

    /// Loads one crawl target.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn get_crawl_target(
        &self,
        source: &str,
        game_id: &str,
        platform: &str,
    ) -> Result<Option<SeaCrawlTargetRow>, SeaDbError> {
        let model = crawl_targets::Entity::find()
            .filter(crawl_targets::Column::Source.eq(source))
            .filter(crawl_targets::Column::GameId.eq(game_id))
            .filter(crawl_targets::Column::Platform.eq(platform))
            .one(&self.db)
            .await?;
        Ok(model.map(map_crawl_target))
    }

    /// Lists marketplace source override rows ordered by source.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn list_crawl_sources(&self) -> Result<Vec<SeaCrawlSourceRow>, SeaDbError> {
        let models = crawl_sources::Entity::find()
            .order_by_asc(crawl_sources::Column::Source)
            .all(&self.db)
            .await?;
        Ok(models.into_iter().map(map_crawl_source).collect())
    }

    /// Lists adaptive pacing state for every configured source.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn list_adaptive_sources(&self) -> Result<Vec<SeaAdaptiveSourceRow>, SeaDbError> {
        let models = crawl_sources::Entity::find()
            .order_by_asc(crawl_sources::Column::Source)
            .all(&self.db)
            .await?;
        Ok(models.into_iter().map(map_adaptive_source).collect())
    }

    /// Loads adaptive pacing state for one source.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn adaptive_source(
        &self,
        source: &str,
    ) -> Result<Option<SeaAdaptiveSourceRow>, SeaDbError> {
        let model = crawl_sources::Entity::find_by_id(source.to_owned())
            .one(&self.db)
            .await?;
        Ok(model.map(map_adaptive_source))
    }

    /// Replaces a source's adaptive mode, target, and learned ceiling.
    ///
    /// Returns `false` when the source does not exist.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn set_adaptive_policy(
        &self,
        source: &str,
        mode: &str,
        target_block_rate: f64,
        ceiling_interval_ms: Option<u64>,
    ) -> Result<bool, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 4);
        let result = self
            .db
            .execute_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "UPDATE crawl_sources SET adaptive_mode = {}, \
                     adaptive_target_block_rate = {}, adaptive_ceiling_interval_ms = {} \
                     WHERE source = {}",
                    p[0], p[1], p[2], p[3]
                ),
                vec![
                    mode.to_owned().into(),
                    target_block_rate.into(),
                    ceiling_interval_ms
                        .and_then(|value| i64::try_from(value).ok())
                        .into(),
                    source.to_owned().into(),
                ],
            ))
            .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Updates only the learned ceiling for one source.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn set_adaptive_ceiling(
        &self,
        source: &str,
        ceiling_interval_ms: Option<u64>,
    ) -> Result<bool, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 2);
        let result = self
            .db
            .execute_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "UPDATE crawl_sources SET adaptive_ceiling_interval_ms = {} WHERE source = {}",
                    p[0], p[1]
                ),
                vec![
                    ceiling_interval_ms
                        .and_then(|value| i64::try_from(value).ok())
                        .into(),
                    source.to_owned().into(),
                ],
            ))
            .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Lists all backfill jobs ordered by target key.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn list_backfill_jobs(&self) -> Result<Vec<SeaBackfillJobRow>, SeaDbError> {
        let models = backfill_jobs::Entity::find()
            .order_by_asc(backfill_jobs::Column::Source)
            .order_by_asc(backfill_jobs::Column::GameId)
            .order_by_asc(backfill_jobs::Column::Platform)
            .all(&self.db)
            .await?;
        Ok(models.into_iter().map(map_backfill_job).collect())
    }

    /// Loads one backfill job.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn get_backfill_job(
        &self,
        source: &str,
        game_id: &str,
        platform: &str,
    ) -> Result<Option<SeaBackfillJobRow>, SeaDbError> {
        let model = backfill_jobs::Entity::find()
            .filter(backfill_jobs::Column::Source.eq(source))
            .filter(backfill_jobs::Column::GameId.eq(game_id))
            .filter(backfill_jobs::Column::Platform.eq(platform))
            .one(&self.db)
            .await?;
        Ok(model.map(map_backfill_job))
    }

    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn list_credentials(&self) -> Result<Vec<SeaCredentialRow>, SeaDbError> {
        let models = credentials::Entity::find()
            .order_by_asc(credentials::Column::CredentialId)
            .all(&self.db)
            .await?;
        Ok(models.into_iter().map(map_credential).collect())
    }

    /// Reads a key from `settings`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn get_setting(&self, key: &str) -> Result<Option<String>, SeaDbError> {
        let model = settings::Entity::find_by_id(key.to_owned())
            .one(&self.db)
            .await?;
        Ok(model.map(|m| m.value))
    }

    /// Returns the stored password hash for `user_id`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn get_password_hash(&self, user_id: i64) -> Result<Option<String>, SeaDbError> {
        let model = users::Entity::find_by_id(user_id).one(&self.db).await?;
        Ok(model.map(|m| m.password_hash))
    }

    /// Lists a user's devices, including revoked rows.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn list_user_devices(&self, user_id: i64) -> Result<Vec<SeaDeviceRow>, SeaDbError> {
        let models = user_devices::Entity::find()
            .filter(user_devices::Column::UserId.eq(user_id))
            .order_by_asc(user_devices::Column::Id)
            .all(&self.db)
            .await?;
        Ok(models.into_iter().map(map_device).collect())
    }

    /// Returns the record id of an active device for this user.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn find_active_user_device(
        &self,
        user_id: i64,
        device_id_hash: &str,
    ) -> Result<Option<i64>, SeaDbError> {
        let model = user_devices::Entity::find()
            .filter(user_devices::Column::UserId.eq(user_id))
            .filter(user_devices::Column::DeviceIdHash.eq(device_id_hash))
            .filter(user_devices::Column::RevokedAt.is_null())
            .one(&self.db)
            .await?;
        Ok(model.map(|m| m.id))
    }

    /// Counts a user's active (non-revoked) devices.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn count_active_user_devices(&self, user_id: i64) -> Result<u64, SeaDbError> {
        let count = user_devices::Entity::find()
            .filter(user_devices::Column::UserId.eq(user_id))
            .filter(user_devices::Column::RevokedAt.is_null())
            .count(&self.db)
            .await?;
        Ok(count)
    }

    /// Counts canaries recorded for one tenant/day.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn count_tenant_canaries(
        &self,
        tenant_id: i64,
        day: &str,
    ) -> Result<u64, SeaDbError> {
        let count = tenant_canaries::Entity::find()
            .filter(tenant_canaries::Column::TenantId.eq(tenant_id))
            .filter(tenant_canaries::Column::Day.eq(day))
            .count(&self.db)
            .await?;
        Ok(count)
    }

    /// Lists machine tokens, optionally filtered by host.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn list_host_tokens(
        &self,
        host_id: Option<&str>,
    ) -> Result<Vec<SeaHostTokenRow>, SeaDbError> {
        let mut query = host_tokens::Entity::find();
        if let Some(host_id) = host_id {
            query = query.filter(host_tokens::Column::HostId.eq(host_id));
        }
        let models = query
            .order_by_desc(host_tokens::Column::Id)
            .all(&self.db)
            .await?;
        Ok(models.into_iter().map(map_host_token).collect())
    }

    /// Looks up an active machine token by its SHA-256 digest.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn find_active_host_token(
        &self,
        token_hash: &str,
    ) -> Result<Option<SeaHostTokenRow>, SeaDbError> {
        let model = host_tokens::Entity::find()
            .filter(host_tokens::Column::TokenHash.eq(token_hash))
            .filter(host_tokens::Column::RevokedAt.is_null())
            .one(&self.db)
            .await?;
        Ok(model.map(map_host_token))
    }

    /// Returns `(encrypted_secret, enabled, last_step)` when a TOTP secret exists.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn get_user_totp(
        &self,
        user_id: i64,
    ) -> Result<Option<(String, bool, Option<i64>)>, SeaDbError> {
        let model = users::Entity::find_by_id(user_id).one(&self.db).await?;
        Ok(model.and_then(|m| {
            m.totp_secret_enc
                .map(|secret| (secret, m.totp_enabled != 0, m.totp_last_step))
        }))
    }

    /// Returns the total registered user count.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn count_users(&self) -> Result<u64, SeaDbError> {
        Ok(users::Entity::find().count(&self.db).await?)
    }

    /// Returns ids already seen on earlier pages of the same generation.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn prior_seen_product_ids(
        &self,
        source: &str,
        game_id: &str,
        platform: &str,
        generation: i64,
        page: i64,
        product_ids: &[String],
    ) -> Result<HashSet<String>, SeaDbError> {
        if product_ids.is_empty() {
            return Ok(HashSet::new());
        }
        let backend = self.backend();
        let mut query = AccountQuery::new(backend);
        query.push_eq("source", source.to_owned());
        query.push_eq("game_id", game_id.to_owned());
        query.push_eq("platform", platform.to_owned());
        query.push_eq("generation", generation);
        let page_placeholder = query.bind(page);
        query.push_raw(format!("page < {page_placeholder}"));
        let placeholders: Vec<String> = product_ids
            .iter()
            .map(|id| query.bind(id.clone()))
            .collect();
        query.push_raw(format!("product_id IN ({})", placeholders.join(", ")));
        let sql = format!(
            "SELECT product_id AS product_id FROM backfill_seen{}",
            query.where_clause()
        );
        self.string_set(Statement::from_sql_and_values(
            backend,
            sql,
            query.into_values(),
        ))
        .await
    }

    /// Returns which of `product_ids` already exist for `source`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn existing_product_ids(
        &self,
        source: &str,
        product_ids: &[String],
    ) -> Result<HashSet<String>, SeaDbError> {
        if product_ids.is_empty() {
            return Ok(HashSet::new());
        }
        let backend = self.backend();
        let mut query = AccountQuery::new(backend);
        query.push_eq("source", source.to_owned());
        let placeholders: Vec<String> = product_ids
            .iter()
            .map(|id| query.bind(id.clone()))
            .collect();
        query.push_raw(format!("product_id IN ({})", placeholders.join(", ")));
        let sql = format!(
            "SELECT product_id AS product_id FROM listings{}",
            query.where_clause()
        );
        self.string_set(Statement::from_sql_and_values(
            backend,
            sql,
            query.into_values(),
        ))
        .await
    }

    /// Returns which of `product_ids` still lack a `listing_details` row.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn detail_pending_ids(
        &self,
        source: &str,
        product_ids: &[String],
    ) -> Result<HashSet<String>, SeaDbError> {
        if product_ids.is_empty() {
            return Ok(HashSet::new());
        }
        let backend = self.backend();
        let mut query = AccountQuery::new(backend);
        query.push_eq("a.source", source.to_owned());
        let placeholders: Vec<String> = product_ids
            .iter()
            .map(|id| query.bind(id.clone()))
            .collect();
        query.push_raw(format!("a.product_id IN ({})", placeholders.join(", ")));
        query.push_raw("d.id IS NULL");
        let sql = format!(
            "SELECT a.product_id AS product_id FROM listings a
             LEFT JOIN listing_details d ON d.listing_id = a.id{}",
            query.where_clause()
        );
        self.string_set(Statement::from_sql_and_values(
            backend,
            sql,
            query.into_values(),
        ))
        .await
    }

    async fn string_set(&self, stmt: Statement) -> Result<HashSet<String>, SeaDbError> {
        let rows = self.db.query_all_raw(stmt).await?;
        rows.iter()
            .map(|row| {
                row.try_get::<String>("", "product_id")
                    .map_err(SeaDbError::from)
            })
            .collect()
    }

    /// Lists invite codes with computed status, filters, and pagination.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn list_invite_codes(
        &self,
        status: Option<&str>,
        keyword: Option<&str>,
        limit: u32,
        offset: u32,
    ) -> Result<(Vec<SeaInviteCodeRow>, u64), SeaDbError> {
        let backend = self.backend();
        let now = utc_now_str();
        let status = status
            .map(str::trim)
            .filter(|value| !value.is_empty() && *value != "all");
        let like = keyword
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| format!("%{value}%"));
        let op = if backend == DbBackend::Postgres {
            "ILIKE"
        } else {
            "LIKE"
        };
        let mut query = AccountQuery::new(backend);
        let now_placeholder = query.bind(now.clone());
        let status_placeholder = query.bind(status.map(str::to_owned));
        let like_placeholder = query.bind(like);
        let status_expr = format!(
            "CASE WHEN i.revoked_at IS NOT NULL THEN 'revoked' \
             WHEN i.used_count >= i.max_uses THEN 'exhausted' \
             WHEN i.expires_at IS NOT NULL AND i.expires_at <= {now_placeholder} THEN 'expired' \
             ELSE 'active' END"
        );
        query.push_raw(format!(
            "({status_placeholder} IS NULL OR {status_expr} = {status_placeholder})"
        ));
        query.push_raw(format!(
            "({like_placeholder} IS NULL OR i.code {op} {like_placeholder} \
             OR i.note {op} {like_placeholder})"
        ));
        let where_sql = query.where_clause();
        let count_stmt = Statement::from_sql_and_values(
            backend,
            format!("SELECT COUNT(*) AS total FROM invite_codes i{where_sql}"),
            query.values().to_vec(),
        );
        let total = self
            .db
            .query_one_raw(count_stmt)
            .await?
            .map(|row| row.try_get::<i64>("", "total"))
            .transpose()?
            .unwrap_or(0);

        let limit_placeholder = query.bind(i64::from(limit.clamp(1, 100)));
        let offset_placeholder = query.bind(i64::from(offset));
        let redeemed_expr = if backend == DbBackend::Postgres {
            "(SELECT string_agg(r.username, chr(31)) FROM invite_redemptions r \
             WHERE r.code = i.code)"
        } else {
            "(SELECT group_concat(r.username, char(31)) FROM invite_redemptions r \
             WHERE r.code = i.code)"
        };
        let sql = format!(
            "SELECT i.code AS code, i.role AS role, i.used_count AS used_count,
                    i.max_uses AS max_uses, i.expires_at AS expires_at, i.note AS note,
                    i.created_at AS created_at, i.revoked_at AS revoked_at,
                    c.username AS creator_name, {redeemed_expr} AS redeemed
             FROM invite_codes i
             LEFT JOIN users c ON c.id = i.created_by
             {where_sql}
             ORDER BY i.created_at DESC, i.code DESC
             LIMIT {limit_placeholder} OFFSET {offset_placeholder}"
        );
        let stmt = Statement::from_sql_and_values(backend, sql, query.into_values());
        let rows = self.db.query_all_raw(stmt).await?;
        let mut items = Vec::with_capacity(rows.len());
        for row in &rows {
            let used: i64 = row.try_get("", "used_count")?;
            let max_u: i64 = row.try_get("", "max_uses")?;
            let expires_at: Option<String> = row.try_get("", "expires_at")?;
            let revoked_at: Option<String> = row.try_get("", "revoked_at")?;
            let status = if revoked_at.is_some() {
                "revoked"
            } else if used >= max_u {
                "exhausted"
            } else if expires_at
                .as_ref()
                .is_some_and(|exp| exp.as_str() <= now.as_str())
            {
                "expired"
            } else {
                "active"
            };
            let redeemed: Option<String> = row.try_get("", "redeemed")?;
            items.push(SeaInviteCodeRow {
                code: row.try_get("", "code")?,
                role: row.try_get("", "role")?,
                used_count: u32::try_from(used.max(0)).unwrap_or(0),
                max_uses: u32::try_from(max_u.max(1)).unwrap_or(1),
                expires_at,
                note: row.try_get("", "note")?,
                status: status.to_owned(),
                created_at: row.try_get("", "created_at")?,
                creator_name: row.try_get("", "creator_name")?,
                redeemed_by: redeemed
                    .filter(|value| !value.is_empty())
                    .map(|value| value.split('\u{1f}').map(str::to_owned).collect())
                    .unwrap_or_default(),
            });
        }
        Ok((items, u64::try_from(total.max(0)).unwrap_or(0)))
    }

    /// Lists the admin roster with invite provenance and last login.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn list_admin_users(
        &self,
        keyword: Option<&str>,
        role: Option<&str>,
        active: Option<bool>,
        limit: u32,
        offset: u32,
    ) -> Result<(Vec<SeaAdminUserRow>, u64), SeaDbError> {
        let backend = self.backend();
        let role = role
            .map(str::trim)
            .filter(|value| !value.is_empty() && *value != "all");
        let like = keyword
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| format!("%{value}%"));
        let op = if backend == DbBackend::Postgres {
            "ILIKE"
        } else {
            "LIKE"
        };
        let mut query = AccountQuery::new(backend);
        let like_placeholder = query.bind(like);
        let role_placeholder = query.bind(role.map(str::to_owned));
        let active_placeholder = query.bind(active.map(i64::from));
        query.push_raw(format!(
            "({like_placeholder} IS NULL OR u.username {op} {like_placeholder} \
             OR u.display_name {op} {like_placeholder})"
        ));
        query.push_raw(format!(
            "({role_placeholder} IS NULL OR u.role = {role_placeholder})"
        ));
        query.push_raw(format!(
            "({active_placeholder} IS NULL OR u.is_active = {active_placeholder})"
        ));
        let where_sql = query.where_clause();
        let count_stmt = Statement::from_sql_and_values(
            backend,
            format!("SELECT COUNT(*) AS total FROM users u{where_sql}"),
            query.values().to_vec(),
        );
        let total = self
            .db
            .query_one_raw(count_stmt)
            .await?
            .map(|row| row.try_get::<i64>("", "total"))
            .transpose()?
            .unwrap_or(0);

        let limit_placeholder = query.bind(i64::from(limit.clamp(1, 100)));
        let offset_placeholder = query.bind(i64::from(offset));
        let sql = format!(
            "SELECT u.id AS id, u.username AS username, u.display_name AS display_name,
                    u.role AS role, u.is_active AS is_active, u.invite_code AS invite_code,
                    u.last_login_at AS last_login_at,
                    COALESCE(inv.username, creator.username) AS inviter_name
             FROM users u
             LEFT JOIN users inv ON inv.id = u.invited_by
             LEFT JOIN invite_codes ic ON ic.code = u.invite_code
             LEFT JOIN users creator ON creator.id = ic.created_by
             {where_sql}
             ORDER BY u.id ASC
             LIMIT {limit_placeholder} OFFSET {offset_placeholder}"
        );
        let stmt = Statement::from_sql_and_values(backend, sql, query.into_values());
        let rows = self.db.query_all_raw(stmt).await?;
        let mut items = Vec::with_capacity(rows.len());
        for row in &rows {
            items.push(SeaAdminUserRow {
                id: row.try_get("", "id")?,
                username: row.try_get("", "username")?,
                display_name: row.try_get("", "display_name")?,
                role: row.try_get("", "role")?,
                is_active: row.try_get::<i64>("", "is_active")? != 0,
                invite_code: row.try_get("", "invite_code")?,
                inviter_name: row.try_get("", "inviter_name")?,
                last_login_at: row.try_get("", "last_login_at")?,
            });
        }
        Ok((items, u64::try_from(total.max(0)).unwrap_or(0)))
    }

    async fn exec(&self, sql: String, values: Vec<sea_orm::Value>) -> Result<u64, SeaDbError> {
        let stmt = Statement::from_sql_and_values(self.backend(), sql, values);
        Ok(self.db.execute_raw(stmt).await?.rows_affected())
    }

    /// Upserts a persistent key/value pair.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn set_setting(&self, key: &str, value: &str) -> Result<(), SeaDbError> {
        let p = placeholders(self.backend(), 2);
        self.exec(
            format!(
                "INSERT INTO settings(key, value) VALUES ({}, {}) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                p[0], p[1]
            ),
            vec![key.to_owned().into(), value.to_owned().into()],
        )
        .await?;
        Ok(())
    }

    /// Creates a user and returns the inserted ID.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] when the username already exists or the insert fails.
    pub async fn create_user(
        &self,
        username: &str,
        display_name: &str,
        password_hash: &str,
        role: &str,
    ) -> Result<i64, SeaDbError> {
        let model = users::ActiveModel {
            id: NotSet,
            username: Set(username.to_owned()),
            display_name: Set(display_name.to_owned()),
            password_hash: Set(password_hash.to_owned()),
            role: Set(role.to_owned()),
            is_active: Set(1),
            invited_by: Set(None),
            invite_code: Set(None),
            token_version: Set(1),
            created_at: Set(utc_now_str()),
            last_login_at: Set(None),
            totp_secret_enc: Set(None),
            totp_enabled: Set(0),
            totp_last_step: Set(None),
        }
        .insert(&self.db)
        .await?;
        Ok(model.id)
    }

    /// Replaces a user's password hash; returns affected rows.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn update_password_hash(
        &self,
        user_id: i64,
        password_hash: &str,
    ) -> Result<usize, SeaDbError> {
        let p = placeholders(self.backend(), 2);
        let rows = self
            .exec(
                format!(
                    "UPDATE users SET password_hash = {} WHERE id = {}",
                    p[0], p[1]
                ),
                vec![password_hash.to_owned().into(), user_id.into()],
            )
            .await?;
        Ok(usize::try_from(rows).unwrap_or(0))
    }

    /// Stores a fresh encrypted TOTP secret and disables TOTP.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn set_user_totp_secret(
        &self,
        user_id: i64,
        secret_enc: &str,
    ) -> Result<usize, SeaDbError> {
        let p = placeholders(self.backend(), 2);
        let rows = self
            .exec(
                format!(
                    "UPDATE users SET totp_secret_enc = {}, totp_enabled = 0, \
                     totp_last_step = NULL WHERE id = {}",
                    p[0], p[1]
                ),
                vec![secret_enc.to_owned().into(), user_id.into()],
            )
            .await?;
        Ok(usize::try_from(rows).unwrap_or(0))
    }

    /// Enables TOTP and records the consumed time-step.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn enable_user_totp(
        &self,
        user_id: i64,
        last_step: i64,
    ) -> Result<usize, SeaDbError> {
        let p = placeholders(self.backend(), 2);
        let rows = self
            .exec(
                format!(
                    "UPDATE users SET totp_enabled = 1, totp_last_step = {} WHERE id = {}",
                    p[0], p[1]
                ),
                vec![last_step.into(), user_id.into()],
            )
            .await?;
        Ok(usize::try_from(rows).unwrap_or(0))
    }

    /// Consumes one unused recovery code; returns whether it was valid.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn consume_recovery_code(
        &self,
        user_id: i64,
        code_hash: &str,
    ) -> Result<bool, SeaDbError> {
        let p = placeholders(self.backend(), 3);
        let rows = self
            .exec(
                format!(
                    "UPDATE user_recovery_codes SET used_at = {} \
                     WHERE user_id = {} AND code_hash = {} AND used_at IS NULL",
                    p[0], p[1], p[2]
                ),
                vec![
                    utc_now_str().into(),
                    user_id.into(),
                    code_hash.to_owned().into(),
                ],
            )
            .await?;
        Ok(rows > 0)
    }

    /// Records a consumed TOTP time-step; returns affected rows.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn update_user_totp_last_step(
        &self,
        user_id: i64,
        last_step: i64,
    ) -> Result<usize, SeaDbError> {
        let p = placeholders(self.backend(), 2);
        let rows = self
            .exec(
                format!(
                    "UPDATE users SET totp_last_step = {} WHERE id = {}",
                    p[0], p[1]
                ),
                vec![last_step.into(), user_id.into()],
            )
            .await?;
        Ok(usize::try_from(rows).unwrap_or(0))
    }

    /// Marks an approved device as seen now.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn touch_user_device(&self, device_record_id: i64) -> Result<(), SeaDbError> {
        let p = placeholders(self.backend(), 2);
        self.exec(
            format!(
                "UPDATE user_devices SET last_seen_at = {} WHERE id = {} AND revoked_at IS NULL",
                p[0], p[1]
            ),
            vec![utc_now_str().into(), device_record_id.into()],
        )
        .await?;
        Ok(())
    }

    /// Records one tenant canary fingerprint (idempotent per tenant/day/fingerprint).
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn insert_tenant_canary(
        &self,
        tenant_id: i64,
        day: &str,
        fingerprint: &str,
        payload: &str,
    ) -> Result<(), SeaDbError> {
        let p = placeholders(self.backend(), 5);
        self.exec(
            format!(
                "INSERT INTO tenant_canaries(tenant_id, day, fingerprint, payload, created_at)
                 VALUES ({}, {}, {}, {}, {}) ON CONFLICT DO NOTHING",
                p[0], p[1], p[2], p[3], p[4]
            ),
            vec![
                tenant_id.into(),
                day.to_owned().into(),
                fingerprint.to_owned().into(),
                payload.to_owned().into(),
                utc_now_str().into(),
            ],
        )
        .await?;
        Ok(())
    }

    /// Revokes one device; returns affected rows.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn revoke_user_device(
        &self,
        user_id: i64,
        device_id: i64,
    ) -> Result<usize, SeaDbError> {
        let p = placeholders(self.backend(), 3);
        let rows = self
            .exec(
                format!(
                    "UPDATE user_devices SET revoked_at = {} \
                     WHERE id = {} AND user_id = {} AND revoked_at IS NULL",
                    p[0], p[1], p[2]
                ),
                vec![utc_now_str().into(), device_id.into(), user_id.into()],
            )
            .await?;
        Ok(usize::try_from(rows).unwrap_or(0))
    }

    /// Stores a new hashed machine token for one host.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn create_host_token(
        &self,
        host_id: &str,
        token_hash: &str,
        scopes: &str,
    ) -> Result<i64, SeaDbError> {
        let model = host_tokens::ActiveModel {
            id: NotSet,
            host_id: Set(host_id.to_owned()),
            token_hash: Set(token_hash.to_owned()),
            scopes: Set(scopes.to_owned()),
            created_at: Set(utc_now_str()),
            revoked_at: Set(None),
        }
        .insert(&self.db)
        .await?;
        Ok(model.id)
    }

    /// Revokes one machine token; returns affected rows.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn revoke_host_token(&self, token_id: i64) -> Result<usize, SeaDbError> {
        let p = placeholders(self.backend(), 2);
        let rows = self
            .exec(
                format!(
                    "UPDATE host_tokens SET revoked_at = {} WHERE id = {} AND revoked_at IS NULL",
                    p[0], p[1]
                ),
                vec![utc_now_str().into(), token_id.into()],
            )
            .await?;
        Ok(usize::try_from(rows).unwrap_or(0))
    }

    /// Updates a user's role; returns affected rows.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn set_user_role(&self, user_id: i64, role: &str) -> Result<usize, SeaDbError> {
        let p = placeholders(self.backend(), 2);
        let rows = self
            .exec(
                format!("UPDATE users SET role = {} WHERE id = {}", p[0], p[1]),
                vec![role.to_owned().into(), user_id.into()],
            )
            .await?;
        Ok(usize::try_from(rows).unwrap_or(0))
    }

    /// Enables or disables a user; returns affected rows.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn set_user_active(
        &self,
        user_id: i64,
        is_active: bool,
    ) -> Result<usize, SeaDbError> {
        let p = placeholders(self.backend(), 2);
        let rows = self
            .exec(
                format!("UPDATE users SET is_active = {} WHERE id = {}", p[0], p[1]),
                vec![i64::from(is_active).into(), user_id.into()],
            )
            .await?;
        Ok(usize::try_from(rows).unwrap_or(0))
    }

    /// Records a successful login timestamp.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn set_user_last_login(&self, user_id: i64) -> Result<(), SeaDbError> {
        let p = placeholders(self.backend(), 2);
        self.exec(
            format!(
                "UPDATE users SET last_login_at = {} WHERE id = {}",
                p[0], p[1]
            ),
            vec![utc_now_str().into(), user_id.into()],
        )
        .await?;
        Ok(())
    }

    /// Creates a new invite code.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_invite_code(
        &self,
        code: &str,
        role: &str,
        max_uses: u32,
        expires_at: Option<&str>,
        note: &str,
        created_by: i64,
    ) -> Result<(), SeaDbError> {
        invite_codes::ActiveModel {
            code: Set(code.to_owned()),
            role: Set(role.to_owned()),
            max_uses: Set(i64::from(max_uses.max(1))),
            used_count: Set(0),
            expires_at: Set(expires_at.map(str::to_owned)),
            note: Set(note.to_owned()),
            created_by: Set(created_by),
            created_at: Set(utc_now_str()),
            revoked_at: Set(None),
        }
        .insert(&self.db)
        .await?;
        Ok(())
    }

    /// Marks an invite code as revoked.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn revoke_invite_code(&self, code: &str) -> Result<bool, SeaDbError> {
        let p = placeholders(self.backend(), 2);
        let rows = self
            .exec(
                format!(
                    "UPDATE invite_codes SET revoked_at = {} \
                     WHERE code = {} AND revoked_at IS NULL",
                    p[0], p[1]
                ),
                vec![utc_now_str().into(), code.to_owned().into()],
            )
            .await?;
        Ok(rows > 0)
    }

    /// Writes or updates an encrypted credential using optimistic CAS versioning.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError::CredentialConflict`] on version mismatch.
    pub async fn put_credential_cas(
        &self,
        credential_id: &str,
        source: &str,
        ciphertext: &str,
        expected_version: Option<u64>,
    ) -> Result<u64, SeaDbError> {
        let backend = self.backend();
        let tx = self.db.begin().await?;
        let current: Option<u64> = credentials::Entity::find_by_id(credential_id.to_owned())
            .one(&tx)
            .await?
            .map(|model| u64::try_from(model.version.max(0)).unwrap_or(0));
        let now = utc_now_str();
        let new_version = match (expected_version, current) {
            (None, None) => {
                credentials::ActiveModel {
                    credential_id: Set(credential_id.to_owned()),
                    source: Set(source.to_owned()),
                    ciphertext: Set(ciphertext.to_owned()),
                    version: Set(1),
                    created_at: Set(now.clone()),
                    updated_at: Set(now),
                }
                .insert(&tx)
                .await?;
                1
            }
            (Some(expected), Some(actual)) if expected == actual => {
                let next = expected.saturating_add(1);
                let p = placeholders(backend, 5);
                tx.execute_raw(Statement::from_sql_and_values(
                    backend,
                    format!(
                        "UPDATE credentials SET source = {}, ciphertext = {}, version = {}, \
                         updated_at = {} WHERE credential_id = {}",
                        p[0], p[1], p[2], p[3], p[4]
                    ),
                    vec![
                        source.to_owned().into(),
                        ciphertext.to_owned().into(),
                        i64::try_from(next).unwrap_or(i64::MAX).into(),
                        now.into(),
                        credential_id.to_owned().into(),
                    ],
                ))
                .await?;
                next
            }
            (expected, actual) => {
                return Err(SeaDbError::CredentialConflict {
                    credential_id: credential_id.to_owned(),
                    expected_version: expected,
                    actual_version: actual,
                });
            }
        };
        tx.commit().await?;
        Ok(new_version)
    }

    /// Inserts missing built-in source rows and seeds each source's games once.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn seed_crawl_targets_from_registry(&self, force: bool) -> Result<usize, SeaDbError> {
        let backend = self.backend();
        let mut inserted = 0usize;
        for source in glass_proto::Source::ALL {
            let tx = self.db.begin().await?;
            let now = utc_now_str();
            let p = placeholders(backend, 4);
            tx.execute_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "INSERT INTO crawl_sources(
                        source, name, enabled, platform, credential_id,
                        require_proxy, rate_ms, lease_per_worker, updated_at
                     ) VALUES ({}, {}, 1, {}, '', 0, 0, 0, {}) ON CONFLICT DO NOTHING",
                    p[0], p[1], p[2], p[3]
                ),
                vec![
                    source.as_str().to_owned().into(),
                    source.display_name().to_owned().into(),
                    source.default_platform().to_owned().into(),
                    now.clone().into(),
                ],
            ))
            .await?;
            let row = tx
                .query_one_raw(Statement::from_sql_and_values(
                    backend,
                    format!(
                        "SELECT platform AS platform, seeded_at AS seeded_at \
                         FROM crawl_sources WHERE source = {}",
                        p[0]
                    ),
                    vec![source.as_str().to_owned().into()],
                ))
                .await?;
            let Some(row) = row else {
                tx.commit().await?;
                continue;
            };
            let stored_platform: String = row.try_get("", "platform")?;
            let seeded_at: Option<String> = row.try_get("", "seeded_at")?;
            if !force && seeded_at.is_some_and(|value| !value.trim().is_empty()) {
                tx.commit().await?;
                continue;
            }
            let platform = if stored_platform.trim().is_empty() {
                source.default_platform().to_owned()
            } else {
                stored_platform
            };
            let p = placeholders(backend, 4);
            let mut source_inserted = 0usize;
            for game in crate::games::GAMES {
                for (known_source, game_id) in game.ids {
                    if *known_source != source {
                        continue;
                    }
                    source_inserted += usize::try_from(
                        tx.execute_raw(Statement::from_sql_and_values(
                            backend,
                            format!(
                                "INSERT INTO crawl_targets(
                                    source, game_id, platform, enabled, mode,
                                    backfill_generation, updated_at
                                 ) VALUES ({}, {}, {}, 1, 'forward', 0, {})
                                 ON CONFLICT DO NOTHING",
                                p[0], p[1], p[2], p[3]
                            ),
                            vec![
                                source.as_str().to_owned().into(),
                                (*game_id).to_owned().into(),
                                platform.clone().into(),
                                now.clone().into(),
                            ],
                        ))
                        .await?
                        .rows_affected(),
                    )
                    .unwrap_or(0);
                }
            }
            tx.execute_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "UPDATE crawl_sources SET seeded_at = {}, updated_at = {} WHERE source = {}",
                    p[0], p[0], p[1]
                ),
                vec![now.into(), source.as_str().to_owned().into()],
            ))
            .await?;
            tx.commit().await?;
            inserted += source_inserted;
        }
        Ok(inserted)
    }

    /// Deletes every target (and its backfill state) for `(source, game_id)`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn delete_crawl_target(
        &self,
        source: &str,
        game_id: &str,
    ) -> Result<usize, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 2);
        let tx = self.db.begin().await?;
        for table in ["backfill_seen", "backfill_jobs"] {
            tx.execute_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "DELETE FROM {table} WHERE source = {} AND game_id = {}",
                    p[0], p[1]
                ),
                vec![source.to_owned().into(), game_id.to_owned().into()],
            ))
            .await?;
        }
        let removed = tx
            .execute_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "DELETE FROM crawl_targets WHERE source = {} AND game_id = {}",
                    p[0], p[1]
                ),
                vec![source.to_owned().into(), game_id.to_owned().into()],
            ))
            .await?
            .rows_affected();
        tx.commit().await?;
        Ok(usize::try_from(removed).unwrap_or(0))
    }

    /// Bumps the target's `backfill_generation` and returns the new value.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn next_backfill_generation(
        &self,
        source: &str,
        game_id: &str,
        platform: &str,
    ) -> Result<i64, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 4);
        let tx = self.db.begin().await?;
        tx.execute_raw(Statement::from_sql_and_values(
            backend,
            format!(
                "UPDATE crawl_targets SET backfill_generation = backfill_generation + 1, \
                 updated_at = {} WHERE source = {} AND game_id = {} AND platform = {}",
                p[0], p[1], p[2], p[3]
            ),
            vec![
                utc_now_str().into(),
                source.to_owned().into(),
                game_id.to_owned().into(),
                platform.to_owned().into(),
            ],
        ))
        .await?;
        let target_gen = tx
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT backfill_generation AS generation FROM crawl_targets \
                     WHERE source = {} AND game_id = {} AND platform = {}",
                    p[0], p[1], p[2]
                ),
                vec![
                    source.to_owned().into(),
                    game_id.to_owned().into(),
                    platform.to_owned().into(),
                ],
            ))
            .await?
            .map(|row| row.try_get::<i64>("", "generation"))
            .transpose()?;
        let job_gen = tx
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT generation AS generation FROM backfill_jobs \
                     WHERE source = {} AND game_id = {} AND platform = {}",
                    p[0], p[1], p[2]
                ),
                vec![
                    source.to_owned().into(),
                    game_id.to_owned().into(),
                    platform.to_owned().into(),
                ],
            ))
            .await?
            .map(|row| row.try_get::<i64>("", "generation"))
            .transpose()?;
        let generation = target_gen.unwrap_or(0).max(job_gen.unwrap_or(0) + 1).max(1);
        tx.commit().await?;
        Ok(generation)
    }

    /// Sets the job status when the current status is in `expected`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn set_backfill_status(
        &self,
        source: &str,
        game_id: &str,
        platform: &str,
        expected: &[&str],
        status: &str,
    ) -> Result<bool, SeaDbError> {
        if expected.is_empty() {
            return Ok(false);
        }
        let backend = self.backend();
        let mut query = AccountQuery::new(backend);
        let status_placeholder = query.bind(status.to_owned());
        let now_placeholder = query.bind(utc_now_str());
        query.push_eq("source", source.to_owned());
        query.push_eq("game_id", game_id.to_owned());
        query.push_eq("platform", platform.to_owned());
        let placeholders: Vec<String> = expected
            .iter()
            .map(|value| query.bind((*value).to_owned()))
            .collect();
        query.push_raw(format!("status IN ({})", placeholders.join(", ")));
        let stmt = Statement::from_sql_and_values(
            backend,
            format!(
                "UPDATE backfill_jobs SET status = {status_placeholder}, \
                 updated_at = {now_placeholder}{}",
                query.where_clause()
            ),
            query.into_values(),
        );
        Ok(self.db.execute_raw(stmt).await?.rows_affected() > 0)
    }

    /// Records the ids observed on one list page (idempotent per page).
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn record_backfill_seen(
        &self,
        source: &str,
        game_id: &str,
        platform: &str,
        generation: i64,
        page: i64,
        product_ids: &[String],
    ) -> Result<(), SeaDbError> {
        if product_ids.is_empty() {
            return Ok(());
        }
        let backend = self.backend();
        let p = placeholders(backend, 6);
        let tx = self.db.begin().await?;
        for product_id in product_ids {
            tx.execute_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "INSERT INTO backfill_seen(
                        source, game_id, platform, generation, page, product_id
                     ) VALUES ({}, {}, {}, {}, {}, {}) ON CONFLICT DO NOTHING",
                    p[0], p[1], p[2], p[3], p[4], p[5]
                ),
                vec![
                    source.to_owned().into(),
                    game_id.to_owned().into(),
                    platform.to_owned().into(),
                    generation.into(),
                    page.into(),
                    product_id.clone().into(),
                ],
            ))
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Disables TOTP and clears the stored secret and recovery codes.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn disable_user_totp(&self, user_id: i64) -> Result<usize, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 1);
        let tx = self.db.begin().await?;
        tx.execute_raw(Statement::from_sql_and_values(
            backend,
            format!(
                "UPDATE users SET totp_enabled = 0, totp_secret_enc = NULL, \
                 totp_last_step = NULL WHERE id = {p0}",
                p0 = p[0]
            ),
            vec![user_id.into()],
        ))
        .await?;
        tx.execute_raw(Statement::from_sql_and_values(
            backend,
            format!(
                "DELETE FROM user_recovery_codes WHERE user_id = {p0}",
                p0 = p[0]
            ),
            vec![user_id.into()],
        ))
        .await?;
        tx.commit().await?;
        Ok(1)
    }

    /// Replaces all recovery codes for a user.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn replace_recovery_codes(
        &self,
        user_id: i64,
        code_hashes: &[String],
    ) -> Result<(), SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 1);
        let now = utc_now_str();
        let tx = self.db.begin().await?;
        tx.execute_raw(Statement::from_sql_and_values(
            backend,
            format!(
                "DELETE FROM user_recovery_codes WHERE user_id = {p0}",
                p0 = p[0]
            ),
            vec![user_id.into()],
        ))
        .await?;
        for hash in code_hashes {
            user_recovery_codes::ActiveModel {
                id: NotSet,
                user_id: Set(user_id),
                code_hash: Set(hash.clone()),
                used_at: Set(None),
                created_at: Set(now.clone()),
            }
            .insert(&tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Inserts or re-activates an approved device, returning its record ID.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn upsert_user_device(
        &self,
        user_id: i64,
        device_id_hash: &str,
        label: &str,
        user_agent: &str,
    ) -> Result<i64, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 5);
        let row = self
            .db
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "INSERT INTO user_devices(
                        user_id, device_id_hash, label, user_agent, created_at, last_seen_at
                     ) VALUES ({}, {}, {}, {}, {}, {})
                     ON CONFLICT(user_id, device_id_hash) DO UPDATE SET
                        label = excluded.label,
                        user_agent = excluded.user_agent,
                        last_seen_at = {},
                        revoked_at = NULL
                     RETURNING id",
                    p[0], p[1], p[2], p[3], p[4], p[4], p[4]
                ),
                vec![
                    user_id.into(),
                    device_id_hash.to_owned().into(),
                    label.to_owned().into(),
                    user_agent.to_owned().into(),
                    utc_now_str().into(),
                ],
            ))
            .await?;
        let Some(row) = row else {
            return Err(SeaDbError::Db(sea_orm::DbErr::RecordNotFound(
                "device upsert returned no row".to_owned(),
            )));
        };
        Ok(row.try_get("", "id")?)
    }

    /// Revokes the least-recently-seen active device and returns its record id.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn revoke_oldest_user_device(&self, user_id: i64) -> Result<Option<i64>, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 2);
        let row = self
            .db
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "UPDATE user_devices SET revoked_at = {} WHERE id = (
                         SELECT id FROM user_devices
                         WHERE user_id = {} AND revoked_at IS NULL
                         ORDER BY last_seen_at ASC, id ASC LIMIT 1
                     ) RETURNING id",
                    p[0], p[1]
                ),
                vec![utc_now_str().into(), user_id.into()],
            ))
            .await?;
        row.map(|row| row.try_get("", "id"))
            .transpose()
            .map_err(Into::into)
    }

    /// Hard-deletes an invite code that can no longer be redeemed.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn delete_invite_code(&self, code: &str) -> Result<bool, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 2);
        let rows = self
            .exec(
                format!(
                    "DELETE FROM invite_codes
                     WHERE code = {}
                       AND (revoked_at IS NOT NULL
                            OR used_count >= max_uses
                            OR (expires_at IS NOT NULL AND expires_at <= {}))",
                    p[0], p[1]
                ),
                vec![code.to_owned().into(), utc_now_str().into()],
            )
            .await?;
        Ok(rows > 0)
    }

    /// Atomically redeems an invite code and creates a new user account.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn redeem_invite_and_create_user(
        &self,
        code: &str,
        username: &str,
        display_name: &str,
        password_hash: &str,
    ) -> Result<Option<(i64, String)>, SeaDbError> {
        let backend = self.backend();
        let now = utc_now_str();
        let p = placeholders(backend, 1);
        let tx = self.db.begin().await?;
        let invite = tx
            .query_one_raw(Statement::from_sql_and_values(
                backend,
                format!(
                    "SELECT role AS role, used_count AS used_count, max_uses AS max_uses,
                            expires_at AS expires_at, revoked_at AS revoked_at,
                            created_by AS created_by
                     FROM invite_codes WHERE code = {p0}",
                    p0 = p[0]
                ),
                vec![code.to_owned().into()],
            ))
            .await?;
        let Some(invite) = invite else {
            return Ok(None);
        };
        let role: String = invite.try_get("", "role")?;
        let used: i64 = invite.try_get("", "used_count")?;
        let max_uses: i64 = invite.try_get("", "max_uses")?;
        let expires_at: Option<String> = invite.try_get("", "expires_at")?;
        let revoked_at: Option<String> = invite.try_get("", "revoked_at")?;
        let created_by: i64 = invite.try_get("", "created_by")?;
        if revoked_at.is_some()
            || used >= max_uses
            || expires_at
                .as_ref()
                .is_some_and(|expires| expires.as_str() <= now.as_str())
        {
            return Ok(None);
        }
        let model = users::ActiveModel {
            id: NotSet,
            username: Set(username.to_owned()),
            display_name: Set(display_name.to_owned()),
            password_hash: Set(password_hash.to_owned()),
            role: Set(role.clone()),
            is_active: Set(1),
            invited_by: Set(Some(created_by)),
            invite_code: Set(Some(code.to_owned())),
            token_version: Set(1),
            created_at: Set(now.clone()),
            last_login_at: Set(None),
            totp_secret_enc: Set(None),
            totp_enabled: Set(0),
            totp_last_step: Set(None),
        }
        .insert(&tx)
        .await?;
        tx.execute_raw(Statement::from_sql_and_values(
            backend,
            format!(
                "UPDATE invite_codes SET used_count = used_count + 1 WHERE code = {p0}",
                p0 = p[0]
            ),
            vec![code.to_owned().into()],
        ))
        .await?;
        let p = placeholders(backend, 4);
        tx.execute_raw(Statement::from_sql_and_values(
            backend,
            format!(
                "INSERT INTO invite_redemptions(code, user_id, username, used_at)
                 VALUES ({}, {}, {}, {})",
                p[0], p[1], p[2], p[3]
            ),
            vec![
                code.to_owned().into(),
                model.id.into(),
                username.to_owned().into(),
                now.into(),
            ],
        ))
        .await?;
        tx.commit().await?;
        Ok(Some((model.id, role)))
    }

    /// Inserts or updates a marketplace source override.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn upsert_crawl_source(&self, row: &SeaCrawlSourceRow) -> Result<(), SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 9);
        self.exec(
            format!(
                "INSERT INTO crawl_sources(
                    source, name, enabled, platform, credential_id, require_proxy,
                    rate_ms, lease_per_worker, updated_at
                 ) VALUES ({}, {}, {}, {}, {}, {}, {}, {}, {})
                 ON CONFLICT(source) DO UPDATE SET
                    name = excluded.name,
                    enabled = excluded.enabled,
                    platform = excluded.platform,
                    credential_id = excluded.credential_id,
                    require_proxy = excluded.require_proxy,
                    rate_ms = excluded.rate_ms,
                    lease_per_worker = excluded.lease_per_worker,
                    updated_at = excluded.updated_at",
                p[0], p[1], p[2], p[3], p[4], p[5], p[6], p[7], p[8]
            ),
            vec![
                row.source.clone().into(),
                row.name.clone().into(),
                i64::from(row.enabled).into(),
                row.platform.clone().into(),
                row.credential_id.clone().into(),
                i64::from(row.require_proxy).into(),
                i64::try_from(row.rate_ms).unwrap_or(0).into(),
                i64::from(row.lease_per_worker).into(),
                utc_now_str().into(),
            ],
        )
        .await?;
        Ok(())
    }

    /// Inserts or updates a crawl target definition.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn upsert_crawl_target(&self, target: &SeaCrawlTargetRow) -> Result<(), SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 7);
        self.exec(
            format!(
                "INSERT INTO crawl_targets(
                    source, game_id, platform, enabled, mode, backfill_generation, updated_at
                 ) VALUES ({}, {}, {}, {}, {}, {}, {})
                 ON CONFLICT(source, game_id, platform) DO UPDATE SET
                    enabled = excluded.enabled,
                    mode = excluded.mode,
                    backfill_generation = excluded.backfill_generation,
                    updated_at = excluded.updated_at",
                p[0], p[1], p[2], p[3], p[4], p[5], p[6]
            ),
            vec![
                target.source.clone().into(),
                target.game_id.clone().into(),
                target.platform.clone().into(),
                i64::from(target.enabled).into(),
                target.mode.clone().into(),
                target.backfill_generation.into(),
                utc_now_str().into(),
            ],
        )
        .await?;
        Ok(())
    }

    /// Starts (or restarts) a backfill job at page 1 with a fresh generation.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn start_backfill_job(
        &self,
        source: &str,
        game_id: &str,
        platform: &str,
        generation: i64,
    ) -> Result<(), SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 5);
        self.exec(
            format!(
                "INSERT INTO backfill_jobs(
                    source, game_id, platform, status, phase, page, pages_done,
                    new_accounts, skipped, remaining_json, generation,
                    consecutive_wrap_pages, last_reason, last_error, updated_at
                 ) VALUES ({}, {}, {}, 'running', 'list', 1, 0, 0, 0, '[]', {}, 0, NULL, NULL, {})
                 ON CONFLICT(source, game_id, platform) DO UPDATE SET
                    status = 'running',
                    phase = 'list',
                    page = 1,
                    pages_done = 0,
                    new_accounts = 0,
                    skipped = 0,
                    remaining_json = '[]',
                    generation = excluded.generation,
                    consecutive_wrap_pages = 0,
                    last_reason = NULL,
                    last_error = NULL,
                    updated_at = excluded.updated_at",
                p[0], p[1], p[2], p[3], p[4]
            ),
            vec![
                source.to_owned().into(),
                game_id.to_owned().into(),
                platform.to_owned().into(),
                generation.into(),
                utc_now_str().into(),
            ],
        )
        .await?;
        Ok(())
    }

    /// Resumes an idle/paused/stopped/failed job and clears its last error.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn resume_backfill_job(
        &self,
        source: &str,
        game_id: &str,
        platform: &str,
    ) -> Result<bool, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 4);
        let rows = self
            .exec(
                format!(
                    "UPDATE backfill_jobs
                     SET status = 'running', last_error = NULL, updated_at = {}
                     WHERE source = {} AND game_id = {} AND platform = {}
                       AND status IN ('idle', 'paused', 'stopped', 'failed')",
                    p[3], p[0], p[1], p[2]
                ),
                vec![
                    source.to_owned().into(),
                    game_id.to_owned().into(),
                    platform.to_owned().into(),
                    utc_now_str().into(),
                ],
            )
            .await?;
        Ok(rows > 0)
    }

    /// Persists a full job row guarded by generation, page, and `running` status.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn update_backfill_job(
        &self,
        job: &SeaBackfillJobRow,
        expected_generation: i64,
        expected_page: i64,
    ) -> Result<bool, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 16);
        let rows = self
            .exec(
                format!(
                    "UPDATE backfill_jobs
                     SET status = {}, phase = {}, page = {}, pages_done = {}, new_accounts = {},
                         skipped = {}, remaining_json = {}, consecutive_wrap_pages = {},
                         last_reason = {}, last_error = {}, updated_at = {}
                     WHERE source = {} AND game_id = {} AND platform = {}
                       AND generation = {} AND page = {} AND status = 'running'",
                    p[0],
                    p[1],
                    p[2],
                    p[3],
                    p[4],
                    p[5],
                    p[6],
                    p[7],
                    p[8],
                    p[9],
                    p[10],
                    p[11],
                    p[12],
                    p[13],
                    p[14],
                    p[15]
                ),
                vec![
                    job.status.clone().into(),
                    job.phase.clone().into(),
                    job.page.into(),
                    job.pages_done.into(),
                    job.new_accounts.into(),
                    job.skipped.into(),
                    job.remaining_json.clone().into(),
                    job.consecutive_wrap_pages.into(),
                    job.last_reason.clone().into(),
                    job.last_error.clone().into(),
                    job.updated_at.clone().into(),
                    job.source.clone().into(),
                    job.game_id.clone().into(),
                    job.platform.clone().into(),
                    expected_generation.into(),
                    expected_page.into(),
                ],
            )
            .await?;
        Ok(rows > 0)
    }

    /// Marks one pending detail as skipped and resumes the job.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    #[allow(clippy::too_many_arguments)]
    pub async fn skip_backfill_detail(
        &self,
        source: &str,
        game_id: &str,
        platform: &str,
        remaining_json: &str,
        next_page: i64,
        next_phase: &str,
    ) -> Result<bool, SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 7);
        let rows = self
            .exec(
                format!(
                    "UPDATE backfill_jobs
                     SET remaining_json = {}, page = {}, phase = {}, skipped = skipped + 1,
                         status = 'running', last_error = NULL, updated_at = {}
                     WHERE source = {} AND game_id = {} AND platform = {}
                       AND status IN ('paused', 'failed') AND phase = 'details'",
                    p[3], p[4], p[5], p[6], p[0], p[1], p[2]
                ),
                vec![
                    source.to_owned().into(),
                    game_id.to_owned().into(),
                    platform.to_owned().into(),
                    remaining_json.to_owned().into(),
                    next_page.into(),
                    next_phase.to_owned().into(),
                    utc_now_str().into(),
                ],
            )
            .await?;
        Ok(rows > 0)
    }

    /// Deletes seen ids from generations older than `before_generation`.
    ///
    /// # Errors
    ///
    /// Returns [`SeaDbError`] on query failure.
    pub async fn clear_backfill_seen(
        &self,
        source: &str,
        game_id: &str,
        platform: &str,
        before_generation: i64,
    ) -> Result<(), SeaDbError> {
        let backend = self.backend();
        let p = placeholders(backend, 4);
        self.exec(
            format!(
                "DELETE FROM backfill_seen
                 WHERE source = {} AND game_id = {} AND platform = {} AND generation < {}",
                p[0], p[1], p[2], p[3]
            ),
            vec![
                source.to_owned().into(),
                game_id.to_owned().into(),
                platform.to_owned().into(),
                before_generation.into(),
            ],
        )
        .await?;
        Ok(())
    }
}
