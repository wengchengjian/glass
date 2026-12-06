//! HttpOnly cookie user authentication, invite code registration, and cluster bearer verification.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::Json;
use axum::extract::{ConnectInfo, FromRequestParts, Path as AxumPath, Query, State};
use axum::http::header::{COOKIE, SET_COOKIE};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{Duration, Utc};
use glass_core::config::normalize_cookie_samesite;
use glass_core::crypto::{hash_password, hash_session_token, verify_password};
use std::ops::AsyncFnOnce;

use glass_core::db::SQLITE_TIME_FORMAT;
use glass_core::db_sea::{SeaCatalog, SeaRuntime};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;

use crate::state::{MasterState, QuotaDecision, ReauthEntry};

/// HttpOnly session cookie name shared with the web frontend.
pub const SESSION_COOKIE_NAME: &str = "glass_session";
/// Minimum interval between `last_seen_at` write-backs for the sliding idle window.
const SESSION_TOUCH_SECS: i64 = 300;
const SCRYPT_ACQUIRE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Optional peer socket address extractor that safely yields `None` in router `oneshot` tests.
#[derive(Debug, Clone, Copy, Default)]
pub struct OptionalConnectInfo(pub Option<SocketAddr>);

impl FromRequestParts<Arc<MasterState>> for OptionalConnectInfo {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        _state: &Arc<MasterState>,
    ) -> Result<Self, Self::Rejection> {
        Ok(Self(
            parts
                .extensions
                .get::<ConnectInfo<SocketAddr>>()
                .map(|ci| ci.0),
        ))
    }
}

/// JSON error envelope returned by auth and protected endpoints.
#[derive(Debug, Serialize)]
pub struct ApiErrorBody {
    /// Human-readable error summary (`frontend/src/api/client.ts` reads `detail`).
    pub detail: String,
    /// Backwards-compatible alias for CLI/scripts reading `error`.
    pub error: String,
}

/// Unified HTTP error response used across `glass-master` handlers.
#[derive(Debug)]
pub struct ApiError {
    /// HTTP status code.
    pub status: StatusCode,
    /// Diagnostic message.
    pub message: String,
    /// Optional `Retry-After` value in seconds.
    pub retry_after_secs: Option<u64>,
}

impl ApiError {
    /// Builds a JSON error with status and message.
    #[must_use]
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            retry_after_secs: None,
        }
    }

    /// Builds a `500 Internal Server Error` response.
    #[inline]
    #[must_use]
    pub fn internal(message: impl std::fmt::Display) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, message.to_string())
    }

    /// Builds a `500 Internal Server Error` response from any displayable error.
    #[inline]
    #[must_use]
    pub fn internal_err(err: impl std::fmt::Display) -> Self {
        Self::internal(err)
    }

    /// Builds a `400 Bad Request` response.
    #[inline]
    #[must_use]
    pub fn bad_request(message: impl std::fmt::Display) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message.to_string())
    }

    /// Builds a `404 Not Found` response.
    #[inline]
    #[must_use]
    pub fn not_found(message: impl std::fmt::Display) -> Self {
        Self::new(StatusCode::NOT_FOUND, message.to_string())
    }

    /// Builds a `401 Unauthorized` response.
    #[inline]
    #[must_use]
    pub fn unauthorized(message: impl std::fmt::Display) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, message.to_string())
    }

    /// Builds a `403 Forbidden` response.
    #[inline]
    #[must_use]
    pub fn forbidden(message: impl std::fmt::Display) -> Self {
        Self::new(StatusCode::FORBIDDEN, message.to_string())
    }

    /// Builds a `409 Conflict` response.
    #[inline]
    #[must_use]
    pub fn conflict(message: impl std::fmt::Display) -> Self {
        Self::new(StatusCode::CONFLICT, message.to_string())
    }

    /// Attaches a `Retry-After` header value in seconds.
    #[must_use]
    pub fn with_retry_after(mut self, secs: u64) -> Self {
        self.retry_after_secs = Some(secs);
        self
    }
}

/// Runs a fallible async DB operation, mapping its error to `500`.
#[inline]
pub(crate) async fn spawn_db<T, E, F>(f: F) -> Result<T, ApiError>
where
    F: AsyncFnOnce() -> Result<T, E> + Send,
    T: Send + 'static,
    E: std::fmt::Display + Send + 'static,
{
    f().await.map_err(ApiError::internal_err)
}

/// Runs a blocking operation that already produces `ApiError`, mapping join errors to `500`.
#[inline]
pub(crate) async fn spawn_api<T, F>(f: F) -> Result<T, ApiError>
where
    F: FnOnce() -> Result<T, ApiError> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(ApiError::internal_err)?
}

/// Runs an infallible blocking operation, mapping join errors to `500`.
#[inline]
pub(crate) async fn spawn_ok<T, F>(f: F) -> Result<T, ApiError>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(ApiError::internal_err)
}

/// Generic JSON envelope `{ "items": ... }` avoiding per-route `json!` allocation.
#[derive(Debug, Serialize)]
pub struct Items<T> {
    /// Serialized items payload.
    pub items: T,
}

impl MasterState {
    #[inline]
    pub(crate) async fn catalog_db<T, E, F>(&self, f: F) -> Result<T, ApiError>
    where
        F: AsyncFnOnce(&SeaCatalog) -> Result<T, E> + Send,
        E: std::fmt::Display + Send + 'static,
        T: Send + 'static,
    {
        f(&self.catalog).await.map_err(ApiError::internal_err)
    }

    #[inline]
    pub(crate) async fn runtime_db<T, E, F>(&self, f: F) -> Result<T, ApiError>
    where
        F: AsyncFnOnce(&SeaRuntime) -> Result<T, E> + Send,
        E: std::fmt::Display + Send + 'static,
        T: Send + 'static,
    {
        f(&self.runtime).await.map_err(ApiError::internal_err)
    }

    #[inline]
    pub(crate) async fn catalog_api<T, F>(&self, f: F) -> Result<T, ApiError>
    where
        F: AsyncFnOnce(&SeaCatalog) -> Result<T, ApiError> + Send,
        T: Send + 'static,
    {
        f(&self.catalog).await
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut response = (
            self.status,
            Json(ApiErrorBody {
                detail: self.message.clone(),
                error: self.message,
            }),
        )
            .into_response();
        if let Some(secs) = self.retry_after_secs {
            response.headers_mut().insert(
                axum::http::header::RETRY_AFTER,
                axum::http::HeaderValue::from(secs),
            );
        }
        response
    }
}

/// Authenticated user identity extracted from `glass_session` cookie.
#[derive(Debug, Clone, Serialize)]
pub struct AuthUser {
    /// Database user primary key.
    pub id: i64,
    /// Login username.
    pub username: String,
    /// Role (`admin`, `vip`, `member`).
    pub role: String,
    /// Whether TOTP two-factor authentication is enabled.
    pub totp_enabled: bool,
    /// Raw SHA-256 hash of the active cookie token.
    #[serde(skip_serializing)]
    pub token_hash: String,
    /// Passive browser fingerprint bound to this session (SHA-256 hex).
    #[serde(skip_serializing)]
    pub session_fingerprint: Option<String>,
}

/// Extractor requiring `role == "admin"`.
#[derive(Debug, Clone)]
pub struct AdminUser(pub AuthUser);

/// Resolves an active session in two steps: `runtime.db::user_sessions` (RO pool) followed
/// by `catalog.db::users` (`is_active == 1`), avoiding cross-DB foreign keys and write lock contention.
///
/// Sessions are bounded by both an absolute expiry and an idle window; the idle timestamp is
/// refreshed at most once every [`SESSION_TOUCH_SECS`].
///
/// # Errors
///
/// Returns `500 Internal Server Error` if a blocking DB task or query fails.
pub async fn resolve_active_session(
    state: &MasterState,
    token_hash: String,
) -> Result<Option<AuthUser>, ApiError> {
    let idle_secs = session_idle_secs(state);
    let now_secs = state.clock.unix_now();
    let now = chrono::DateTime::<Utc>::from_timestamp(now_secs, 0).unwrap_or_else(Utc::now);
    let now_str = now.format(SQLITE_TIME_FORMAT).to_string();
    let stale_before = (now - Duration::seconds(SESSION_TOUCH_SECS))
        .format(SQLITE_TIME_FORMAT)
        .to_string();
    let Some(sess) = state
        .runtime
        .resolve_session_at(&token_hash, idle_secs, &now_str)
        .await
        .map_err(ApiError::internal_err)?
    else {
        return Ok(None);
    };
    if sess.last_seen_at.as_str() < stale_before.as_str() {
        let _ = state
            .runtime
            .touch_session(&sess.token_hash, SESSION_TOUCH_SECS)
            .await;
    }
    let Some(user) = state
        .catalog
        .get_user_by_id(sess.user_id)
        .await
        .map_err(ApiError::internal_err)?
    else {
        return Ok(None);
    };
    if !user.is_active {
        return Ok(None);
    }
    Ok(Some(AuthUser {
        id: user.id,
        username: user.username,
        role: user.role,
        totp_enabled: user.totp_enabled,
        token_hash: sess.token_hash,
        session_fingerprint: sess.fingerprint_hash,
    }))
}

/// Idle window in seconds derived from `master.session_idle_hours` (`0` disables idle expiry).
#[must_use]
pub fn session_idle_secs(state: &MasterState) -> i64 {
    if state.config.master.session_idle_hours == 0 {
        100 * 365 * 86_400_i64
    } else {
        i64::from(state.config.master.session_idle_hours) * 3_600
    }
}

impl FromRequestParts<Arc<MasterState>> for AuthUser {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<MasterState>,
    ) -> Result<Self, Self::Rejection> {
        let raw_token = extract_session_token(&parts.headers)
            .ok_or_else(|| ApiError::unauthorized("missing session cookie"))?;
        let token_hash = hash_session_token(&raw_token);
        let mut user = resolve_active_session(state, token_hash)
            .await?
            .ok_or_else(|| ApiError::unauthorized("invalid or expired session"))?;
        let path = parts.uri.path();
        let totp_required = (user.role == "admin" && state.config.master.require_totp_for_admin)
            || (user.role == "tenant" && state.config.master.require_totp_for_tenant);
        if totp_required && !user.totp_enabled && !totp_setup_path_allowed(path) {
            return Err(ApiError::forbidden("totp_setup_required"));
        }
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|ci| ci.0);
        let ip = extract_client_ip(state, &parts.headers, peer).unwrap_or_default();
        if state.config.master.fingerprint_enforce && !fingerprint_exempt(path, parts.uri.query()) {
            match (
                extract_fingerprint(&parts.headers).as_deref(),
                user.session_fingerprint.as_deref(),
            ) {
                (Some(current), None) => {
                    let bound = state
                        .runtime
                        .bind_session_fingerprint(&user.token_hash, current)
                        .await
                        .unwrap_or(false);
                    if bound {
                        user.session_fingerprint = Some(current.to_owned());
                    }
                }
                (Some(current), Some(stored)) if current != stored => {
                    crate::audit::record(
                        state,
                        crate::audit::AuditEntry::for_user(&user, "fingerprint-mismatch", "denied")
                            .target(path)
                            .ip(ip.clone()),
                    );
                    return Err(ApiError::forbidden("fingerprint_mismatch"));
                }
                (None, Some(_)) => {
                    return Err(ApiError::forbidden("fingerprint_required"));
                }
                _ => {}
            }
        }
        if !path.starts_with("/api/auth/") {
            match state.account_quota.check(user.id, &user.role) {
                QuotaDecision::Allowed => {}
                QuotaDecision::Limited { retry_after_secs } => {
                    if retry_after_secs == 30 {
                        crate::audit::record(
                            state,
                            crate::audit::AuditEntry::for_user(&user, "quota-limit", "denied")
                                .target(path)
                                .ip(ip)
                                .meta(serde_json::json!({
                                    "retry_after_secs": retry_after_secs
                                })),
                        );
                    }
                    return Err(ApiError::new(
                        StatusCode::TOO_MANY_REQUESTS,
                        "request quota exceeded",
                    )
                    .with_retry_after(retry_after_secs));
                }
                QuotaDecision::Kick { retry_after_secs } => {
                    let _ = state.runtime.delete_user_sessions(user.id).await;
                    state.signing.revoke_user(user.id);
                    crate::audit::record(
                        state,
                        crate::audit::AuditEntry::for_user(&user, "quota-kick", "denied")
                            .target(path)
                            .ip(ip)
                            .meta(serde_json::json!({
                                "retry_after_secs": retry_after_secs,
                                "detail": "sessions revoked after repeated quota violations"
                            })),
                    );
                    return Err(ApiError::new(
                        StatusCode::TOO_MANY_REQUESTS,
                        "session revoked after repeated quota violations",
                    )
                    .with_retry_after(retry_after_secs));
                }
            }
        }
        Ok(user)
    }
}

/// Paths an admin may keep using while a forced TOTP enrollment is still pending.
fn totp_setup_path_allowed(path: &str) -> bool {
    matches!(
        path,
        "/api/auth/me"
            | "/api/auth/logout"
            | "/api/auth/reauth"
            | "/api/auth/totp/setup"
            | "/api/auth/totp/confirm"
            | "/api/auth/fingerprint/confirm"
    )
}

/// Reads a 64-hex passive fingerprint header (`X-Glass-Fp`).
fn extract_fingerprint(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-glass-fp")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .map(str::to_ascii_lowercase)
}

/// Authentication and ticket-scoped transfers cannot carry custom headers; skip consistency checks.
fn fingerprint_exempt(path: &str, query: Option<&str>) -> bool {
    path.starts_with("/api/auth/")
        || path == "/api/events"
        || query.is_some_and(|raw| raw.split('&').any(|part| part.starts_with("ticket=")))
}

impl FromRequestParts<Arc<MasterState>> for AdminUser {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<MasterState>,
    ) -> Result<Self, Self::Rejection> {
        let user = AuthUser::from_request_parts(parts, state).await?;
        if user.role != "admin" {
            return Err(ApiError::forbidden("administrator role required"));
        }
        Ok(Self(user))
    }
}

/// Extracts the raw `glass_session` token from Cookie headers.
#[must_use]
pub fn extract_session_token(headers: &HeaderMap) -> Option<String> {
    for value in headers.get_all(COOKIE) {
        let Ok(raw) = value.to_str() else {
            continue;
        };
        for part in raw.split(';') {
            let trimmed = part.trim();
            if let Some(tok) = trimmed.strip_prefix(&format!("{SESSION_COOKIE_NAME}="))
                && !tok.trim().is_empty()
            {
                return Some(tok.trim().to_owned());
            }
        }
    }
    None
}

/// Builds a `Set-Cookie` header string for a newly minted session token.
#[must_use]
pub fn build_session_cookie(
    raw_token: &str,
    secure: bool,
    samesite: &str,
    max_age_secs: i64,
) -> String {
    let ss = normalize_cookie_samesite(samesite).unwrap_or("Lax");
    let eff_secure = secure || ss == "None";
    let sec = if eff_secure { "; Secure" } else { "" };
    format!(
        "{SESSION_COOKIE_NAME}={raw_token}; HttpOnly; SameSite={ss}; Path=/; Max-Age={max_age_secs}{sec}"
    )
}

/// Builds a `Set-Cookie` header clearing `glass_session`.
#[must_use]
pub fn clear_session_cookie(secure: bool, samesite: &str) -> String {
    let ss = normalize_cookie_samesite(samesite).unwrap_or("Lax");
    let eff_secure = secure || ss == "None";
    let sec = if eff_secure { "; Secure" } else { "" };
    format!("{SESSION_COOKIE_NAME}=; HttpOnly; SameSite={ss}; Path=/; Max-Age=0{sec}")
}

fn should_use_secure_cookie(state: &MasterState, headers: &HeaderMap) -> bool {
    if state.config.master.cookie_secure {
        return true;
    }
    if !state.config.master.trust_proxy_headers {
        return false;
    }
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|p| p.trim().eq_ignore_ascii_case("https"))
}

/// Resolves the best-known client IP for rate limiting.
///
/// Reverse-proxy headers are only trusted when the TCP peer is loopback (cloudflared or a
/// local reverse proxy): `CF-Connecting-IP`, then `X-Real-IP`, then the right-most
/// `X-Forwarded-For` entry. Every candidate must parse as an IP address; invalid values are
/// ignored. Direct connections always use the peer address. IPv6 keys are normalized to /64.
#[must_use]
pub fn extract_client_ip(
    state: &MasterState,
    headers: &HeaderMap,
    peer: Option<SocketAddr>,
) -> Option<String> {
    let peer_ip = peer.map(|addr| addr.ip());
    let trusted =
        state.config.master.trust_proxy_headers && peer_ip.is_some_and(|ip| ip.is_loopback());
    if trusted {
        for name in ["cf-connecting-ip", "x-real-ip"] {
            if let Some(raw) = headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                && let Ok(ip) = raw.parse::<IpAddr>()
            {
                return Some(normalize_ip_key(&ip.to_string()));
            }
        }
        if let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
            for candidate in xff
                .split(',')
                .rev()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if let Ok(ip) = candidate.parse::<IpAddr>() {
                    return Some(normalize_ip_key(&ip.to_string()));
                }
            }
        }
    }
    peer_ip.map(|ip| normalize_ip_key(&ip.to_string()))
}

/// Normalizes an IP for rate-limit keys: IPv4 stays exact; IPv6 collapses to its /64 prefix
/// (attackers control entire /64s, so per-/128 keys are free to rotate).
#[must_use]
pub fn normalize_ip_key(raw: &str) -> String {
    match raw.trim().parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => v4.to_string(),
        Ok(IpAddr::V6(v6)) => {
            let segments = v6.segments();
            format!(
                "{:x}:{:x}:{:x}:{:x}::/64",
                segments[0], segments[1], segments[2], segments[3]
            )
        }
        Err(_) => raw.trim().to_owned(),
    }
}

fn bearer_candidate(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-cluster-token")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            headers
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .and_then(|raw| raw.trim().strip_prefix("Bearer "))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
}

fn cluster_token_matches(state: &MasterState, token: &str) -> bool {
    let expected = state.config.master.cluster_token.trim();
    if expected.is_empty() {
        return state.dev_mode;
    }
    let a = token.as_bytes();
    let b = expected.as_bytes();
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

/// Constant-time check for `Authorization: Bearer <cluster_token>` or `X-Cluster-Token`.
///
/// The shared token is fully retired once `accept_shared_cluster_token` is false, so it
/// cannot bypass admin-session checks on the human plane either.
#[must_use]
pub fn verify_cluster_bearer(state: &MasterState, headers: &HeaderMap) -> bool {
    state.config.master.accept_shared_cluster_token
        && bearer_candidate(headers).is_some_and(|token| cluster_token_matches(state, &token))
}

/// Authenticated machine-plane principal.
#[derive(Debug, Clone)]
pub enum MachinePrincipal {
    /// Legacy shared cluster token (full machine access during the rollout).
    Shared,
    /// Admin cookie session (human operator or test client).
    Admin,
    /// Per-host token bound to one host and its scopes.
    Host {
        /// Host id the token is bound to.
        host_id: String,
        /// Granted scopes.
        scopes: Vec<String>,
    },
}

impl MachinePrincipal {
    /// Host id a per-host token is bound to.
    #[must_use]
    pub fn bound_host_id(&self) -> Option<&str> {
        match self {
            Self::Host { host_id, .. } => Some(host_id),
            Self::Shared | Self::Admin => None,
        }
    }

    /// Returns `true` when the principal holds `scope` (shared/admin bypass).
    #[must_use]
    pub fn allows(&self, scope: &str) -> bool {
        match self {
            Self::Shared | Self::Admin => true,
            Self::Host { scopes, .. } => scopes
                .iter()
                .any(|granted| granted == "*" || granted == scope),
        }
    }
}

/// Authenticates a machine-plane request against a per-host token, the shared token,
/// or an admin session, and checks one required scope.
///
/// # Errors
///
/// Returns `401` without a usable credential and `403` when the token lacks the scope.
pub async fn authorize_machine(
    state: &MasterState,
    headers: &HeaderMap,
    required_scope: &str,
) -> Result<MachinePrincipal, ApiError> {
    authorize_machine_any(state, headers, &[required_scope]).await
}

/// Like [`authorize_machine`], but accepts any one of several scopes.
///
/// # Errors
///
/// Returns `401` without a usable credential and `403` when the token lacks every scope.
pub async fn authorize_machine_any(
    state: &MasterState,
    headers: &HeaderMap,
    required_scopes: &[&str],
) -> Result<MachinePrincipal, ApiError> {
    if let Some(token) = bearer_candidate(headers) {
        if state.config.master.accept_shared_cluster_token && cluster_token_matches(state, &token) {
            return Ok(MachinePrincipal::Shared);
        }
        let hash = hash_session_token(&token);
        let row = state
            .catalog_db(async move |catalog| catalog.find_active_host_token(&hash).await)
            .await?;
        if let Some(row) = row {
            let scopes: Vec<String> = row
                .scopes
                .split(',')
                .map(str::trim)
                .filter(|scope| !scope.is_empty())
                .map(str::to_owned)
                .collect();
            let principal = MachinePrincipal::Host {
                host_id: row.host_id,
                scopes,
            };
            let allowed = required_scopes.is_empty()
                || required_scopes.iter().any(|scope| principal.allows(scope));
            if !allowed {
                return Err(ApiError::forbidden(
                    "machine token scope does not permit this endpoint",
                ));
            }
            return Ok(principal);
        }
    }
    if let Some(token) = extract_session_token(headers) {
        let hash = hash_session_token(&token);
        if let Ok(Some(user)) = resolve_active_session(state, hash).await
            && user.role == "admin"
        {
            return Ok(MachinePrincipal::Admin);
        }
    }
    Err(ApiError::unauthorized(
        "cluster bearer token or admin session required",
    ))
}

fn generate_raw_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

#[inline]
fn ok_json() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "ok": true }))
}

#[inline]
fn session_response(cookie: String, body: impl Serialize) -> Response {
    (StatusCode::OK, [(SET_COOKIE, cookie)], Json(body)).into_response()
}

#[inline]
fn display_name_or_username(display_name: &str, username: &str) -> String {
    let trimmed = display_name.trim();
    if trimmed.is_empty() {
        username.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn decrypt_totp_secret(state: &MasterState, secret_enc: &str) -> Result<String, ApiError> {
    let secret = state
        .cipher
        .decrypt(secret_enc)
        .map_err(ApiError::internal_err)?;
    String::from_utf8(secret).map_err(|_| ApiError::internal("invalid stored TOTP secret"))
}

async fn consume_recovery_code(
    state: &MasterState,
    user_id: i64,
    code: &str,
) -> Result<bool, ApiError> {
    let normalized = crate::totp::normalize_recovery_code(code);
    if normalized.len() < 8 {
        return Ok(false);
    }
    let recovery_hash = hash_session_token(&normalized);
    state
        .catalog_db(async move |catalog| {
            catalog.consume_recovery_code(user_id, &recovery_hash).await
        })
        .await
}

async fn acquire_scrypt_permit(
    state: &MasterState,
    timeout: std::time::Duration,
) -> Result<tokio::sync::OwnedSemaphorePermit, ApiError> {
    tokio::time::timeout(timeout, state.scrypt_permits.clone().acquire_owned())
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "authentication service busy; try again shortly",
            )
        })?
        .map_err(ApiError::internal_err)
}

async fn hash_password_blocking(state: &MasterState, password: String) -> Result<String, ApiError> {
    let _permit = acquire_scrypt_permit(state, SCRYPT_ACQUIRE_TIMEOUT).await?;
    spawn_api(move || hash_password(&password).map_err(ApiError::bad_request)).await
}

/// Verifies a password against a stored `scrypt` digest under the bounded concurrency semaphore.
///
/// # Errors
///
/// Returns `503 Service Unavailable` when waiting for a permit exceeds `timeout`.
pub async fn verify_password_blocking_with_timeout(
    state: &MasterState,
    password: String,
    password_hash: String,
    timeout: std::time::Duration,
) -> Result<bool, ApiError> {
    let _permit = acquire_scrypt_permit(state, timeout).await?;
    spawn_ok(move || verify_password(&password, &password_hash)).await
}

async fn verify_password_blocking(
    state: &MasterState,
    password: String,
    password_hash: String,
) -> Result<bool, ApiError> {
    verify_password_blocking_with_timeout(state, password, password_hash, SCRYPT_ACQUIRE_TIMEOUT)
        .await
}

async fn issue_session_for_user(
    state: &MasterState,
    user_id: i64,
    headers: &HeaderMap,
    peer: Option<SocketAddr>,
) -> Result<(String, String), ApiError> {
    let raw = generate_raw_token();
    let token_hash = hash_session_token(&raw);
    let ttl_days = i64::from(state.config.master.session_ttl_days.max(1));
    let now_secs = state.clock.unix_now();
    let expires_at = (chrono::DateTime::<Utc>::from_timestamp(now_secs, 0)
        .unwrap_or_else(Utc::now)
        + Duration::days(ttl_days))
    .format(SQLITE_TIME_FORMAT)
    .to_string();
    let ua = headers
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let ip = extract_client_ip(state, headers, peer);
    let th = token_hash.clone();
    state
        .runtime_db(async move |runtime| {
            runtime
                .create_session(&th, user_id, &expires_at, ip.as_deref(), ua.as_deref())
                .await
        })
        .await?;
    state
        .catalog_db(async move |catalog| catalog.set_user_last_login(user_id).await)
        .await?;
    let cookie = build_session_cookie(
        &raw,
        should_use_secure_cookie(state, headers),
        &state.config.master.cookie_samesite,
        ttl_days * 86_400,
    );
    Ok((raw, cookie))
}

fn validate_min_username(raw: &str) -> Result<&str, ApiError> {
    let username = raw.trim();
    if username.len() < 2 {
        return Err(ApiError::bad_request(
            "username must be at least 2 characters",
        ));
    }
    Ok(username)
}

fn validate_password_len(password: &str, field_name: &str) -> Result<(), ApiError> {
    if !(6..=128).contains(&password.chars().count()) {
        return Err(ApiError::bad_request(format!(
            "{field_name} must be 6-128 characters"
        )));
    }
    Ok(())
}

async fn revoke_user_sessions(state: &MasterState, user_id: i64) -> Result<usize, ApiError> {
    let revoked = state
        .runtime_db(async move |runtime| runtime.delete_user_sessions(user_id).await)
        .await?;
    state.signing.revoke_user(user_id);
    Ok(revoked)
}

async fn issue_user_session_response(
    state: &MasterState,
    user_id: i64,
    username: String,
    role: String,
    headers: &HeaderMap,
    peer: Option<SocketAddr>,
) -> Result<Response, ApiError> {
    let (raw, cookie) = issue_session_for_user(state, user_id, headers, peer).await?;
    let user = AuthUser {
        id: user_id,
        username,
        role,
        totp_enabled: false,
        token_hash: hash_session_token(&raw),
        session_fingerprint: None,
    };
    Ok(session_response(cookie, AuthUserResponse { user }))
}

/// Response for `GET /api/auth/status`.
#[derive(Debug, Serialize)]
pub struct AuthStatusResponse {
    /// `true` when zero users exist in `catalog.db` (`frontend/src/stores/auth.ts`).
    pub needs_bootstrap: bool,
    /// `true` once at least one user exists in `catalog.db`.
    pub initialized: bool,
}

/// Returns whether the initial admin account has been bootstrapped.
pub async fn auth_status(
    State(state): State<Arc<MasterState>>,
) -> Result<Json<AuthStatusResponse>, ApiError> {
    let count = state
        .catalog_db(async |catalog| catalog.count_users().await)
        .await?;
    let initialized = count > 0;
    Ok(Json(AuthStatusResponse {
        needs_bootstrap: !initialized,
        initialized,
    }))
}

/// Request payload for `POST /api/auth/bootstrap` and `POST /api/auth/login`.
#[derive(Debug, Deserialize)]
pub struct LoginBody {
    /// Account username.
    pub username: String,
    /// Account plaintext password.
    pub password: String,
    /// Optional display name during bootstrap.
    #[serde(default)]
    pub display_name: String,
    /// TOTP code for accounts with two-factor authentication enabled.
    #[serde(default)]
    pub totp_code: Option<String>,
}

/// Request payload for `POST /api/auth/register`.
#[derive(Debug, Deserialize)]
pub struct RegisterBody {
    /// Invite code token.
    pub invite_code: String,
    /// Account username.
    pub username: String,
    /// Plaintext password.
    pub password: String,
    /// Optional display name.
    #[serde(default)]
    pub display_name: String,
}

/// Authentication response returned after bootstrap, login, register, or `/api/auth/me`.
#[derive(Debug, Serialize)]
pub struct AuthUserResponse {
    /// Logged-in user object.
    pub user: AuthUser,
}

/// Bootstraps the first administrator user when `users` table is empty.
pub async fn auth_bootstrap(
    State(state): State<Arc<MasterState>>,
    OptionalConnectInfo(peer): OptionalConnectInfo,
    headers: HeaderMap,
    Json(body): Json<LoginBody>,
) -> Result<Response, ApiError> {
    let existing = state
        .catalog_db(async |catalog| catalog.count_users().await)
        .await?;
    if existing > 0 {
        return Err(ApiError::conflict("system already bootstrapped"));
    }
    let username = validate_min_username(&body.username)?;
    let pw_hash = hash_password_blocking(&state, body.password).await?;
    let display = display_name_or_username(&body.display_name, username);
    let username_owned = username.to_owned();
    let user_id = state
        .catalog_db(async move |catalog| {
            catalog
                .create_user(&username_owned, &display, &pw_hash, "admin")
                .await
        })
        .await?;
    issue_user_session_response(
        &state,
        user_id,
        username.to_owned(),
        "admin".to_owned(),
        &headers,
        peer,
    )
    .await
}

/// Registers a new user by atomically redeeming a valid invite code (rate-limited, `scrypt` offloaded).
pub async fn auth_register(
    State(state): State<Arc<MasterState>>,
    OptionalConnectInfo(peer): OptionalConnectInfo,
    headers: HeaderMap,
    Json(body): Json<RegisterBody>,
) -> Result<Response, ApiError> {
    if !state.config.master.allow_registration {
        return Err(ApiError::forbidden(
            "registration is closed; contact an administrator",
        ));
    }
    let username = validate_min_username(&body.username)?;
    let ip_key = extract_client_ip(&state, &headers, peer).unwrap_or_else(|| "direct".to_owned());
    let limit_key = format!("reg:{ip_key}:{username}");
    if !state.login_limiter.check_and_record(&limit_key) {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "too many registration attempts; try again later",
        ));
    }
    let code = body.invite_code.trim();
    if code.is_empty() {
        return Err(ApiError::bad_request("invite_code is required"));
    }
    let pw_hash = hash_password_blocking(&state, body.password).await?;
    let display = display_name_or_username(&body.display_name, username);

    let code_owned = code.to_owned();
    let username_owned = username.to_owned();
    let redeemed = state
        .catalog_api(async move |catalog| {
            catalog
                .redeem_invite_and_create_user(&code_owned, &username_owned, &display, &pw_hash)
                .await
                .map_err(|e| ApiError::conflict(e.to_string()))
        })
        .await?
        .ok_or_else(|| ApiError::bad_request("invalid, expired, or exhausted invite code"))?;

    issue_user_session_response(
        &state,
        redeemed.0,
        username.to_owned(),
        redeemed.1,
        &headers,
        peer,
    )
    .await
}

/// Authenticates an existing user with bounded rate limiting & `spawn_blocking` `scrypt` verification.
pub async fn auth_login(
    State(state): State<Arc<MasterState>>,
    OptionalConnectInfo(peer): OptionalConnectInfo,
    headers: HeaderMap,
    Json(body): Json<LoginBody>,
) -> Result<Response, ApiError> {
    let uname = body.username.trim().to_owned();
    let ip_key = extract_client_ip(&state, &headers, peer).unwrap_or_else(|| "direct".to_owned());
    let limit_key = format!("login:{ip_key}:{uname}");
    if !state.login_limiter.check_and_record(&limit_key) {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "too many login attempts; try again later",
        ));
    }
    let ip_limit_key = format!("login-ip:{ip_key}");
    if !state.login_ip_limiter.check_and_record(&ip_limit_key) {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "too many login attempts from this address; try again later",
        ));
    }
    let delay = state.login_failure_delay.delay_for(&uname);
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }

    let lookup_name = uname.clone();
    let row = state
        .catalog_db(async move |catalog| catalog.get_user_by_username(&lookup_name).await)
        .await?;
    let Some(row) = row else {
        crate::audit::record(
            &state,
            crate::audit::AuditEntry::new("login", "denied")
                .actor(None, &uname, "")
                .target("password")
                .ip(ip_key.clone())
                .meta(serde_json::json!({ "reason": "unknown-user" })),
        );
        return Err(ApiError::unauthorized("invalid username or password"));
    };

    let valid = if row.is_active {
        verify_password_blocking(&state, body.password, row.password_hash.clone()).await?
    } else {
        false
    };
    if !valid {
        state.login_failure_delay.record_failure(&uname);
        crate::audit::record(
            &state,
            crate::audit::AuditEntry::new("login", "denied")
                .actor(Some(row.id), &row.username, &row.role)
                .target("password")
                .ip(ip_key.clone())
                .meta(serde_json::json!({
                    "reason": if row.is_active { "bad-password" } else { "inactive" }
                })),
        );
        return Err(ApiError::unauthorized("invalid username or password"));
    }
    let mut second_factor = "none";
    if row.totp_enabled {
        let user_id = row.id;
        let totp = state
            .catalog_db(async move |catalog| catalog.get_user_totp(user_id).await)
            .await?;
        let Some((secret_enc, true, last_step)) = totp else {
            return Err(ApiError::internal(
                "TOTP is enabled but the secret is missing",
            ));
        };
        let secret = decrypt_totp_secret(&state, &secret_enc)?;
        let code = body.totp_code.as_deref().unwrap_or_default().trim();
        // A valid password with no second factor is a normal challenge, not a
        // failed login: counting it would delay the user's next attempt.
        if code.is_empty() {
            crate::audit::record(
                &state,
                crate::audit::AuditEntry::new("login", "denied")
                    .actor(Some(row.id), &row.username, &row.role)
                    .target("totp")
                    .ip(ip_key.clone())
                    .meta(serde_json::json!({ "reason": "totp-missing" })),
            );
            return Err(ApiError::unauthorized("totp_required"));
        }
        if let Some(step) =
            crate::totp::verify(&secret, code, last_step, crate::totp::current_step())
        {
            second_factor = "totp";
            let user_id = row.id;
            state
                .catalog_db(async move |catalog| {
                    catalog.update_user_totp_last_step(user_id, step).await
                })
                .await?;
        } else {
            // A one-time recovery code is accepted in the same field.
            if !consume_recovery_code(&state, row.id, code).await? {
                state.login_failure_delay.record_failure(&uname);
                crate::audit::record(
                    &state,
                    crate::audit::AuditEntry::new("login", "denied")
                        .actor(Some(row.id), &row.username, &row.role)
                        .target("totp")
                        .ip(ip_key.clone())
                        .meta(serde_json::json!({ "reason": "totp-required" })),
                );
                return Err(ApiError::unauthorized("totp_required"));
            }
            second_factor = "recovery";
        }
    }
    state.login_failure_delay.record_success(&uname);

    let (raw, cookie) = issue_session_for_user(&state, row.id, &headers, peer).await?;
    crate::audit::record(
        &state,
        crate::audit::AuditEntry::new("login", "ok")
            .actor(Some(row.id), &row.username, &row.role)
            .target("password")
            .ip(ip_key)
            .meta(serde_json::json!({
                "totp_enabled": row.totp_enabled,
                "second_factor": second_factor,
            })),
    );
    let user = AuthUser {
        id: row.id,
        username: row.username,
        role: row.role,
        totp_enabled: row.totp_enabled,
        token_hash: hash_session_token(&raw),
        session_fingerprint: None,
    };
    Ok(session_response(cookie, AuthUserResponse { user }))
}

/// Request body for `POST /api/auth/password`.
#[derive(Debug, Deserialize)]
pub struct ChangePasswordBody {
    /// Current password, re-verified before the change.
    pub old_password: String,
    /// New password (`6..=128` characters).
    pub new_password: String,
}

/// Changes the current user's password and rotates the session cookie.
///
/// # Errors
///
/// Returns `400` for a wrong current password or invalid new password, `429` when
/// rate-limited, and `500` on storage failure.
pub async fn auth_change_password(
    user: AuthUser,
    State(state): State<Arc<MasterState>>,
    OptionalConnectInfo(peer): OptionalConnectInfo,
    headers: HeaderMap,
    Json(body): Json<ChangePasswordBody>,
) -> Result<Response, ApiError> {
    validate_password_len(&body.new_password, "new password")?;
    let ip_key = extract_client_ip(&state, &headers, peer).unwrap_or_else(|| "direct".to_owned());
    let limit_key = format!("pwd:{ip_key}:{}", user.id);
    if !state.login_limiter.check_and_record(&limit_key) {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "too many password attempts; try again later",
        ));
    }

    let user_id = user.id;
    let stored = state
        .catalog_db(async move |catalog| catalog.get_password_hash(user_id).await)
        .await?
        .ok_or_else(|| ApiError::unauthorized("user not found"))?;

    if !verify_password_blocking(&state, body.old_password, stored).await? {
        return Err(ApiError::bad_request("current password is incorrect"));
    }

    let new_hash = hash_password_blocking(&state, body.new_password).await?;
    let updated = state
        .catalog_db(async move |catalog| catalog.update_password_hash(user_id, &new_hash).await)
        .await?;
    if updated == 0 {
        return Err(ApiError::unauthorized("user not found"));
    }

    // Revoke every existing session (including this one) before minting a fresh cookie.
    revoke_user_sessions(&state, user_id).await?;

    let (_raw, cookie) = issue_session_for_user(&state, user.id, &headers, peer).await?;
    Ok(session_response(cookie, serde_json::json!({ "ok": true })))
}

/// Revokes the active cookie session.
pub async fn auth_logout(
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if let Some(raw) = extract_session_token(&headers) {
        let token_hash = hash_session_token(&raw);
        state.signing.revoke_session(&token_hash);
        let _ = state.runtime.delete_session(&token_hash).await;
    }
    let cookie = clear_session_cookie(
        should_use_secure_cookie(&state, &headers),
        &state.config.master.cookie_samesite,
    );
    Ok(session_response(cookie, serde_json::json!({ "ok": true })))
}

/// Returns the currently authenticated session user.
pub async fn auth_me(user: AuthUser) -> Json<AuthUserResponse> {
    Json(AuthUserResponse { user })
}

/// Request body for `POST /api/admin/users`.
#[derive(Debug, Deserialize)]
pub struct CreateUserBody {
    /// Login username.
    pub username: String,
    /// Optional display name.
    #[serde(default)]
    pub display_name: String,
    /// Initial password.
    pub password: String,
    /// `tenant` (read-only) or `admin`.
    pub role: String,
}

/// Creates a tenant/admin account directly (admin only; registration is closed in production).
///
/// # Errors
///
/// Returns `400` for invalid fields, `409` when the username exists, and `500` on storage failure.
pub async fn admin_create_user(
    AdminUser(admin): AdminUser,
    State(state): State<Arc<MasterState>>,
    OptionalConnectInfo(peer): OptionalConnectInfo,
    headers: HeaderMap,
    Json(body): Json<CreateUserBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let username = body.username.trim();
    if !(2..=32).contains(&username.chars().count())
        || !username
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
    {
        return Err(ApiError::bad_request(
            "username must be 2-32 chars of letters, digits, . _ -",
        ));
    }
    let role = match body.role.trim() {
        "tenant" | "admin" => body.role.trim().to_owned(),
        _ => return Err(ApiError::bad_request("role must be admin or tenant")),
    };
    validate_password_len(&body.password, "password")?;
    let display = display_name_or_username(&body.display_name, username);
    let password_hash = hash_password_blocking(&state, body.password).await?;
    let username_owned = username.to_owned();
    let role_for_db = role.clone();
    let user_id = state
        .catalog_api(async move |catalog| {
            catalog
                .create_user(&username_owned, &display, &password_hash, &role_for_db)
                .await
                .map_err(|e| ApiError::conflict(e.to_string()))
        })
        .await?;
    let ip = extract_client_ip(&state, &headers, peer).unwrap_or_default();
    crate::audit::record(
        &state,
        crate::audit::AuditEntry::for_user(&admin, "user-create", "ok")
            .target(format!("user:{user_id}"))
            .ip(ip)
            .meta(serde_json::json!({ "username": username, "role": role })),
    );
    Ok(Json(serde_json::json!({
        "id": user_id,
        "username": username,
        "role": role,
    })))
}

/// Query string for `GET /api/admin/users`.
#[derive(Debug, Deserialize)]
pub struct AdminUsersQuery {
    /// Keyword matched against username or display name.
    q: Option<String>,
    /// Role filter (`admin`, `vip`, `member`, `tenant`, or `all`).
    role: Option<String>,
    /// Account state filter (`active`, `disabled`, or `all`).
    status: Option<String>,
    /// 1-based page number.
    page: Option<u32>,
    /// Page size (`1..=100`, default 20).
    page_size: Option<u32>,
}

/// One row of the admin roster response.
#[derive(Debug, Serialize)]
pub struct AdminUserItem {
    id: i64,
    username: String,
    display_name: String,
    role: String,
    is_active: bool,
    invite_code: Option<String>,
    inviter_name: Option<String>,
    last_login_at: Option<String>,
    active_sessions: i64,
}

/// Lists registered users with filters and pagination (admin only).
pub async fn admin_list_users(
    AdminUser(_admin): AdminUser,
    State(state): State<Arc<MasterState>>,
    Query(query): Query<AdminUsersQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let page = query.page.unwrap_or(1).max(1);
    let page_size = query.page_size.unwrap_or(20).clamp(1, 100);
    let offset = (page - 1) * page_size;
    let active = match query.status.as_deref() {
        Some("active") => Some(true),
        Some("disabled") => Some(false),
        _ => None,
    };
    let keyword = query
        .q
        .filter(|value| !value.trim().is_empty())
        .map(|value| value.trim().to_owned());
    let role = query
        .role
        .filter(|value| !value.trim().is_empty() && value != "all")
        .map(|value| value.trim().to_owned());
    let (rows, total) = state
        .catalog_db(async move |catalog| {
            catalog
                .list_admin_users(
                    keyword.as_deref(),
                    role.as_deref(),
                    active,
                    page_size,
                    offset,
                )
                .await
        })
        .await?;
    let now = chrono::DateTime::<Utc>::from_timestamp(state.clock.unix_now(), 0)
        .unwrap_or_else(Utc::now)
        .format(SQLITE_TIME_FORMAT)
        .to_string();
    let idle_secs = session_idle_secs(&state);
    let counts: std::collections::HashMap<i64, i64> = state
        .runtime_db(async move |runtime| runtime.active_session_counts(&now, idle_secs).await)
        .await?
        .into_iter()
        .collect();
    // Accounts created before `last_login_at` was populated fall back to their newest
    // successful `login` audit row so the roster is not blank for existing users.
    let missing: Vec<String> = rows
        .iter()
        .filter(|row| row.last_login_at.is_none())
        .map(|row| row.username.clone())
        .collect();
    let fallback_logins = state
        .runtime_db(async move |runtime| runtime.latest_login_times(&missing).await)
        .await?;
    let items = rows
        .into_iter()
        .map(|row| AdminUserItem {
            active_sessions: counts.get(&row.id).copied().unwrap_or(0),
            last_login_at: row
                .last_login_at
                .or_else(|| fallback_logins.get(&row.username).cloned()),
            id: row.id,
            username: row.username,
            display_name: row.display_name,
            role: row.role,
            is_active: row.is_active,
            invite_code: row.invite_code,
            inviter_name: row.inviter_name,
        })
        .collect::<Vec<_>>();
    Ok(Json(serde_json::json!({
        "items": items,
        "total": total,
        "page": page,
        "page_size": page_size,
    })))
}

/// Request body for `PATCH /api/admin/users/{user_id}`.
#[derive(Debug, Deserialize)]
pub struct AdminUpdateUserBody {
    /// Target role (`admin`, `vip`, `member`).
    #[serde(default)]
    pub role: Option<String>,
    /// Whether the account can sign in.
    #[serde(default)]
    pub is_active: Option<bool>,
}

/// Updates a user's role or active flag (admin only).
///
/// # Errors
///
/// Returns `400` for invalid input, `404` for an unknown user, and `409` when an
/// admin tries to demote or deactivate their own account.
pub async fn admin_update_user(
    AdminUser(admin): AdminUser,
    State(state): State<Arc<MasterState>>,
    AxumPath(user_id): AxumPath<i64>,
    Json(body): Json<AdminUpdateUserBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if body.role.is_none() && body.is_active.is_none() {
        return Err(ApiError::bad_request("role or is_active is required"));
    }
    if let Some(role) = body.role.as_deref()
        && !matches!(role, "admin" | "tenant" | "vip" | "member")
    {
        return Err(ApiError::bad_request(
            "role must be admin or tenant (vip/member are legacy)",
        ));
    }
    let user = state
        .catalog_db(async move |catalog| catalog.get_user_by_id(user_id).await)
        .await?
        .ok_or_else(|| ApiError::not_found("user not found"))?;
    if admin.id == user_id {
        let demotes = body.role.as_deref().is_some_and(|role| role != "admin");
        if demotes || body.is_active == Some(false) {
            return Err(ApiError::conflict(
                "cannot demote or deactivate your own account",
            ));
        }
    }
    let role = body.role.clone();
    let is_active = body.is_active;
    let target_username = user.username.clone();
    state
        .catalog_db(async move |catalog| {
            if let Some(role) = role.as_deref() {
                catalog.set_user_role(user.id, role).await?;
            }
            if let Some(active) = is_active {
                catalog.set_user_active(user.id, active).await?;
            }
            Ok::<_, glass_core::db_sea::SeaDbError>(())
        })
        .await?;
    crate::audit::record(
        &state,
        crate::audit::AuditEntry::for_user(&admin, "user-update", "ok")
            .target(format!("user:{user_id}"))
            .meta(serde_json::json!({
                "username": target_username,
                "role": body.role,
                "is_active": body.is_active,
            })),
    );
    Ok(ok_json())
}

/// Request body for `POST /api/admin/users/{user_id}/reset-password`.
#[derive(Debug, Deserialize)]
pub struct AdminResetPasswordBody {
    /// New password (6-128 characters).
    pub password: String,
}

/// Replaces a user's password and revokes their sessions (admin only).
///
/// # Errors
///
/// Returns `400` for invalid passwords and `404` for an unknown user.
pub async fn admin_reset_password(
    AdminUser(admin): AdminUser,
    State(state): State<Arc<MasterState>>,
    AxumPath(user_id): AxumPath<i64>,
    Json(body): Json<AdminResetPasswordBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    validate_password_len(&body.password, "password")?;
    let new_hash = hash_password_blocking(&state, body.password).await?;
    let updated = state
        .catalog_db(async move |catalog| catalog.update_password_hash(user_id, &new_hash).await)
        .await?;
    if updated == 0 {
        return Err(ApiError::not_found("user not found"));
    }
    let revoked = revoke_user_sessions(&state, user_id).await?;
    crate::audit::record(
        &state,
        crate::audit::AuditEntry::for_user(&admin, "user-password-reset", "ok")
            .target(format!("user:{user_id}"))
            .meta(serde_json::json!({ "sessions_revoked": revoked })),
    );
    Ok(Json(serde_json::json!({
        "ok": true,
        "sessions_revoked": revoked,
    })))
}

/// Revokes every session of a user without changing the password (admin only).
///
/// # Errors
///
/// Returns `500` when the session store cannot be updated.
pub async fn admin_kick_user(
    AdminUser(admin): AdminUser,
    State(state): State<Arc<MasterState>>,
    AxumPath(user_id): AxumPath<i64>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let revoked = revoke_user_sessions(&state, user_id).await?;
    crate::audit::record(
        &state,
        crate::audit::AuditEntry::for_user(&admin, "user-kick", "ok")
            .target(format!("user:{user_id}"))
            .meta(serde_json::json!({ "sessions_revoked": revoked })),
    );
    Ok(Json(serde_json::json!({
        "ok": true,
        "sessions_revoked": revoked,
    })))
}

/// Request body for `POST /api/admin/invites`.
#[derive(Debug, Deserialize)]
pub struct CreateInviteBody {
    /// Target user role (`admin`, `vip`, `member`).
    #[serde(default = "default_member_role")]
    pub role: String,
    /// Maximum allowed redemptions.
    #[serde(default = "default_one")]
    pub max_uses: u32,
    /// Expiration window in days (0 = never expires).
    #[serde(default = "default_seven")]
    pub expires_days: u32,
    /// Admin note.
    #[serde(default)]
    pub note: String,
}

fn default_member_role() -> String {
    "member".to_owned()
}
const fn default_one() -> u32 {
    1
}
const fn default_seven() -> u32 {
    7
}

/// Query string for `GET /api/admin/invites`.
#[derive(Debug, Deserialize)]
pub struct AdminInvitesQuery {
    /// Lifecycle filter (`active`, `expired`, `exhausted`, `revoked`, or `all`).
    status: Option<String>,
    /// Keyword matched against code or note.
    q: Option<String>,
    /// 1-based page number.
    page: Option<u32>,
    /// Page size (`1..=100`, default 20).
    page_size: Option<u32>,
}

/// Lists invite codes with filters and pagination (admin only).
pub async fn admin_list_invites(
    AdminUser(_admin): AdminUser,
    State(state): State<Arc<MasterState>>,
    Query(query): Query<AdminInvitesQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let page = query.page.unwrap_or(1).max(1);
    let page_size = query.page_size.unwrap_or(20).clamp(1, 100);
    let offset = (page - 1) * page_size;
    let status = query
        .status
        .filter(|value| !value.trim().is_empty() && value != "all")
        .map(|value| value.trim().to_owned());
    let keyword = query
        .q
        .filter(|value| !value.trim().is_empty())
        .map(|value| value.trim().to_owned());
    let (items, total) = state
        .catalog_db(async move |catalog| {
            catalog
                .list_invite_codes(status.as_deref(), keyword.as_deref(), page_size, offset)
                .await
        })
        .await?;
    Ok(Json(serde_json::json!({
        "items": items,
        "total": total,
        "page": page,
        "page_size": page_size,
    })))
}

/// Generates a random invite code (admin only).
pub async fn admin_create_invite(
    AdminUser(admin): AdminUser,
    State(state): State<Arc<MasterState>>,
    Json(body): Json<CreateInviteBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let role = match body.role.trim() {
        "admin" | "tenant" | "vip" | "member" => body.role.trim().to_owned(),
        _ => {
            return Err(ApiError::bad_request(
                "role must be admin or tenant (vip/member are legacy)",
            ));
        }
    };
    let mut rnd = [0u8; 6];
    rand::rngs::OsRng.fill_bytes(&mut rnd);
    let code = format!("GLS-{}", hex::encode_upper(rnd));
    let expires_at = (body.expires_days > 0).then(|| {
        (Utc::now() + Duration::days(i64::from(body.expires_days)))
            .format(SQLITE_TIME_FORMAT)
            .to_string()
    });

    let max_uses = body.max_uses.max(1);
    let note = body.note.trim().to_owned();
    let create_code = code.clone();
    let create_role = role.clone();
    let expires_for_db = expires_at.clone();
    let note_for_db = note.clone();
    let admin_id = admin.id;
    state
        .catalog_db(async move |catalog| {
            catalog
                .create_invite_code(
                    &create_code,
                    &create_role,
                    max_uses,
                    expires_for_db.as_deref(),
                    &note_for_db,
                    admin_id,
                )
                .await
        })
        .await?;

    crate::audit::record(
        &state,
        crate::audit::AuditEntry::for_user(&admin, "invite-create", "ok")
            .target(&code)
            .meta(serde_json::json!({
                "role": role,
                "max_uses": max_uses,
                "expires_at": expires_at,
                "note": note,
            })),
    );

    Ok(Json(serde_json::json!({
        "code": code,
        "role": role,
        "used_count": 0,
        "max_uses": body.max_uses.max(1),
        "expires_at": expires_at,
        "note": body.note,
        "status": "active",
    })))
}

/// Revokes an existing invite code (admin only).
pub async fn admin_revoke_invite(
    AdminUser(admin): AdminUser,
    State(state): State<Arc<MasterState>>,
    AxumPath(code): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let code_for_db = code.clone();
    let ok = state
        .catalog_db(async move |catalog| catalog.revoke_invite_code(&code_for_db).await)
        .await?;
    if ok {
        crate::audit::record(
            &state,
            crate::audit::AuditEntry::for_user(&admin, "invite-revoke", "ok").target(&code),
        );
    }
    Ok(Json(serde_json::json!({ "ok": ok })))
}

/// Hard-deletes an expired/exhausted/revoked invite code (admin only).
///
/// Active codes must be revoked first.
///
/// # Errors
///
/// Returns `404` when the code is missing and `409` when it is still redeemable.
pub async fn admin_delete_invite(
    AdminUser(admin): AdminUser,
    State(state): State<Arc<MasterState>>,
    AxumPath(code): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let code_for_db = code.clone();
    let deleted = state
        .catalog_db(async move |catalog| catalog.delete_invite_code(&code_for_db).await)
        .await?;
    if !deleted {
        return Err(ApiError::conflict(
            "invite code is still active or does not exist; revoke it first",
        ));
    }
    crate::audit::record(
        &state,
        crate::audit::AuditEntry::for_user(&admin, "invite-delete", "ok").target(&code),
    );
    Ok(Json(serde_json::json!({ "ok": true })))
}

/// Response payload for `POST /api/auth/totp/setup`.
#[derive(Debug, Serialize)]
pub struct TotpSetupResponse {
    /// Base32 secret to enter into the authenticator app.
    pub secret: String,
    /// `otpauth://` provisioning URI.
    pub otpauth_url: String,
}

/// Starts TOTP enrollment by generating and storing a pending secret.
///
/// # Errors
///
/// Returns `409` when TOTP is already enabled, `500` on storage/crypto failure.
pub async fn auth_totp_setup(
    user: AuthUser,
    State(state): State<Arc<MasterState>>,
    OptionalConnectInfo(peer): OptionalConnectInfo,
    headers: HeaderMap,
) -> Result<Json<TotpSetupResponse>, ApiError> {
    if user.totp_enabled {
        return Err(ApiError::conflict("TOTP is already enabled"));
    }
    let secret = crate::totp::generate_secret();
    let encrypted = state
        .cipher
        .encrypt(secret.as_bytes())
        .map_err(ApiError::internal_err)?;
    let user_id = user.id;
    state
        .catalog_db(async move |catalog| catalog.set_user_totp_secret(user_id, &encrypted).await)
        .await?;
    let ip = extract_client_ip(&state, &headers, peer).unwrap_or_default();
    crate::audit::record(
        &state,
        crate::audit::AuditEntry::for_user(&user, "totp-setup", "ok")
            .target("totp")
            .ip(ip),
    );
    Ok(Json(TotpSetupResponse {
        otpauth_url: crate::totp::otpauth_url("Glass", &user.username, &secret),
        secret,
    }))
}

/// Request body for `POST /api/auth/totp/confirm`.
#[derive(Debug, Deserialize)]
pub struct TotpConfirmBody {
    /// Six-digit TOTP code from the authenticator app.
    pub code: String,
}

/// Confirms TOTP enrollment with a valid code and enables the second factor.
///
/// # Errors
///
/// Returns `400` for a missing setup or invalid code, `409` when already enabled.
pub async fn auth_totp_confirm(
    user: AuthUser,
    State(state): State<Arc<MasterState>>,
    OptionalConnectInfo(peer): OptionalConnectInfo,
    headers: HeaderMap,
    Json(body): Json<TotpConfirmBody>,
) -> Result<Response, ApiError> {
    let user_id = user.id;
    let totp = state
        .catalog_db(async move |catalog| catalog.get_user_totp(user_id).await)
        .await?;
    let Some((secret_enc, enabled, last_step)) = totp else {
        return Err(ApiError::bad_request("TOTP setup has not been started"));
    };
    if enabled {
        return Err(ApiError::conflict("TOTP is already enabled"));
    }
    let secret = decrypt_totp_secret(&state, &secret_enc)?;
    let ip = extract_client_ip(&state, &headers, peer).unwrap_or_default();
    let Some(step) =
        crate::totp::verify(&secret, &body.code, last_step, crate::totp::current_step())
    else {
        crate::audit::record(
            &state,
            crate::audit::AuditEntry::for_user(&user, "totp-confirm", "denied")
                .target("totp")
                .ip(ip),
        );
        return Err(ApiError::bad_request("invalid TOTP code"));
    };
    let recovery_codes = crate::totp::generate_recovery_codes();
    let recovery_hashes: Vec<String> = recovery_codes
        .iter()
        .map(|code| hash_session_token(&crate::totp::normalize_recovery_code(code)))
        .collect();
    state
        .catalog_db(async move |catalog| {
            catalog.enable_user_totp(user_id, step).await?;
            catalog
                .replace_recovery_codes(user_id, &recovery_hashes)
                .await
        })
        .await?;
    // Enabling a second factor rotates every session so a stolen cookie cannot ride along.
    revoke_user_sessions(&state, user.id).await?;
    let (_raw, cookie) = issue_session_for_user(&state, user.id, &headers, peer).await?;
    crate::audit::record(
        &state,
        crate::audit::AuditEntry::for_user(&user, "totp-confirm", "ok")
            .target("totp")
            .ip(ip)
            .meta(serde_json::json!({ "session_rotated": true })),
    );
    Ok(session_response(
        cookie,
        serde_json::json!({ "ok": true, "recovery_codes": recovery_codes }),
    ))
}

/// Request body for `POST /api/auth/reauth`.
#[derive(Debug, Deserialize)]
pub struct ReauthBody {
    /// Action scope (`device-manage`, `exec`, `backup-download`, ...).
    pub scope: String,
    /// TOTP code; required once TOTP is enabled.
    #[serde(default)]
    pub code: Option<String>,
    /// Password; only accepted before TOTP is enabled.
    #[serde(default)]
    pub password: Option<String>,
}

/// Issues a 5-minute single-use grant bound to this session and action scope.
///
/// # Errors
///
/// Returns `400` for invalid input, `401` for failed verification.
pub async fn auth_reauth(
    user: AuthUser,
    State(state): State<Arc<MasterState>>,
    OptionalConnectInfo(peer): OptionalConnectInfo,
    headers: HeaderMap,
    Json(body): Json<ReauthBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let scope = body.scope.trim().to_owned();
    if scope.is_empty() || scope.len() > 64 {
        return Err(ApiError::bad_request("scope is required"));
    }
    let ip = extract_client_ip(&state, &headers, peer).unwrap_or_default();
    let user_id = user.id;
    let totp = state
        .catalog_db(async move |catalog| catalog.get_user_totp(user_id).await)
        .await?;
    let mut consumed_step = None;
    if user.totp_enabled {
        let Some((secret_enc, true, last_step)) = totp else {
            return Err(ApiError::internal(
                "TOTP is enabled but the secret is missing",
            ));
        };
        let secret = decrypt_totp_secret(&state, &secret_enc)?;
        let code = body.code.as_deref().unwrap_or_default();
        if let Some(step) =
            crate::totp::verify(&secret, code, last_step, crate::totp::current_step())
        {
            consumed_step = Some(step);
        } else if !consume_recovery_code(&state, user.id, code).await? {
            crate::audit::record(
                &state,
                crate::audit::AuditEntry::for_user(&user, "reauth", "denied")
                    .target(&scope)
                    .ip(ip.clone())
                    .meta(serde_json::json!({ "reason": "invalid-totp" })),
            );
            return Err(ApiError::unauthorized("invalid TOTP code"));
        }
    } else {
        let Some(password) = body.password.clone() else {
            return Err(ApiError::bad_request(
                "password is required before TOTP is enabled",
            ));
        };
        let stored = state
            .catalog_db(async move |catalog| catalog.get_password_hash(user_id).await)
            .await?
            .ok_or_else(|| ApiError::not_found("user not found"))?;
        if !verify_password_blocking(&state, password, stored).await? {
            crate::audit::record(
                &state,
                crate::audit::AuditEntry::for_user(&user, "reauth", "denied")
                    .target(&scope)
                    .ip(ip.clone())
                    .meta(serde_json::json!({ "reason": "invalid-password" })),
            );
            return Err(ApiError::unauthorized("invalid password"));
        }
    }
    if let Some(step) = consumed_step {
        state
            .catalog_db(async move |catalog| {
                catalog.update_user_totp_last_step(user_id, step).await
            })
            .await?;
    }
    let token = generate_raw_token();
    state.reauth_tokens.issue(
        token.clone(),
        ReauthEntry {
            user_id: user.id,
            session_hash: user.token_hash.clone(),
            scope: scope.clone(),
            expires: std::time::Instant::now() + std::time::Duration::from_secs(300),
        },
    );
    crate::audit::record(
        &state,
        crate::audit::AuditEntry::for_user(&user, "reauth", "ok")
            .target(&scope)
            .ip(ip)
            .meta(serde_json::json!({ "method": if user.totp_enabled { "totp" } else { "password" } })),
    );
    Ok(Json(serde_json::json!({
        "reauth_token": token,
        "scope": scope,
        "expires_in_secs": 300,
    })))
}

/// Validates and consumes an `X-Reauth` grant for the given scope.
pub(crate) fn consume_reauth(
    state: &MasterState,
    user: &AuthUser,
    headers: &HeaderMap,
    scope: &str,
) -> Result<(), ApiError> {
    let token = headers
        .get("x-reauth")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::forbidden("re-authentication required"))?;
    if state
        .reauth_tokens
        .consume(token, user.id, &user.token_hash, scope)
    {
        Ok(())
    } else {
        Err(ApiError::forbidden("re-authentication required"))
    }
}

/// Rebinds the session fingerprint after a `fingerprint`-scoped re-authentication.
///
/// # Errors
///
/// Returns `400` when `X-Glass-Fp` is missing/invalid, `403` when the reauth grant is
/// missing, expired, already used, or scoped to something else, and `500` on storage failure.
pub async fn auth_fingerprint_confirm(
    user: AuthUser,
    State(state): State<Arc<MasterState>>,
    OptionalConnectInfo(peer): OptionalConnectInfo,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    consume_reauth(&state, &user, &headers, "fingerprint")?;
    let fingerprint = extract_fingerprint(&headers)
        .ok_or_else(|| ApiError::bad_request("x-glass-fp must be a 64-hex fingerprint"))?;
    let token_hash = user.token_hash.clone();
    state
        .runtime_db(async move |runtime| {
            runtime
                .update_session_fingerprint(&token_hash, &fingerprint)
                .await
        })
        .await?;
    let ip = extract_client_ip(&state, &headers, peer).unwrap_or_default();
    crate::audit::record(
        &state,
        crate::audit::AuditEntry::for_user(&user, "fingerprint-rebind", "ok")
            .target("/api/auth/fingerprint/confirm")
            .ip(ip),
    );
    Ok(ok_json())
}

/// Requires `X-Reauth` for a dashboard action, letting machine credentials bypass it.
///
/// Human-plane routes use this on the five dangerous capabilities; release automation
/// authenticating with a machine token does not need an interactive grant.
///
/// # Errors
///
/// Returns `403` when the admin session lacks a matching grant.
pub async fn require_dashboard_reauth(
    state: &MasterState,
    headers: &HeaderMap,
    scope: &str,
) -> Result<(), ApiError> {
    if verify_cluster_bearer(state, headers) {
        return Ok(());
    }
    let token = extract_session_token(headers)
        .ok_or_else(|| ApiError::forbidden("re-authentication required"))?;
    let hash = hash_session_token(&token);
    let user = resolve_active_session(state, hash)
        .await?
        .ok_or_else(|| ApiError::unauthorized("invalid or expired session"))?;
    if user.role != "admin" {
        return Err(ApiError::forbidden("administrator role required"));
    }
    consume_reauth(state, &user, headers, scope)
}

/// Requires either a scoped `X-Reauth` grant or a valid single-use download ticket.
///
/// # Errors
///
/// Returns `403` when neither credential authorizes the download.
pub async fn require_download_grant(
    state: &MasterState,
    headers: &HeaderMap,
    scope: &str,
    ticket: Option<&str>,
) -> Result<(), ApiError> {
    if verify_cluster_bearer(state, headers) {
        return Ok(());
    }
    if let Some(ticket) = ticket.map(str::trim).filter(|t| !t.is_empty()) {
        let raw = extract_session_token(headers)
            .ok_or_else(|| ApiError::forbidden("missing session cookie"))?;
        let hash = hash_session_token(&raw);
        if state.signing.consume_ticket(ticket, &hash, scope) {
            return Ok(());
        }
        return Err(ApiError::forbidden("invalid or expired download ticket"));
    }
    require_dashboard_reauth(state, headers, scope).await
}

/// Lists the current user's approved devices.
pub async fn auth_devices_list(
    user: AuthUser,
    State(state): State<Arc<MasterState>>,
) -> Result<Json<Items<Vec<glass_core::db_sea::SeaDeviceRow>>>, ApiError> {
    let user_id = user.id;
    let items = state
        .catalog_db(async move |catalog| catalog.list_user_devices(user_id).await)
        .await?;
    Ok(Json(Items { items }))
}

/// Request body for `POST /api/auth/devices/approve`.
#[derive(Debug, Deserialize)]
pub struct ApproveDeviceBody {
    /// Opaque client-generated device id (16-128 hex chars).
    pub device_id: String,
    /// Optional human-readable label.
    #[serde(default)]
    pub label: String,
}

/// Approves (or re-activates) a device for the current account. Requires `X-Reauth`.
///
/// # Errors
///
/// Returns `400` for a malformed device id and `403` without a valid grant.
pub async fn auth_device_approve(
    user: AuthUser,
    State(state): State<Arc<MasterState>>,
    OptionalConnectInfo(peer): OptionalConnectInfo,
    headers: HeaderMap,
    Json(body): Json<ApproveDeviceBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    consume_reauth(&state, &user, &headers, "device-manage")?;
    let device_id = body.device_id.trim();
    if device_id.len() < 16
        || device_id.len() > 128
        || !device_id.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(ApiError::bad_request(
            "device_id must be 16-128 hex characters",
        ));
    }
    let device_hash = hash_session_token(&device_id.to_ascii_lowercase());
    let user_agent = headers
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .chars()
        .take(200)
        .collect::<String>();
    let label = if body.label.trim().is_empty() {
        "未命名设备".to_owned()
    } else {
        body.label.trim().chars().take(80).collect()
    };
    let max_devices = state.config.master.max_devices_per_user;
    let user_id = user.id;
    if max_devices > 0 {
        let hash_for_check = device_hash.clone();
        let existing = state
            .catalog_db(async move |catalog| {
                catalog
                    .find_active_user_device(user_id, &hash_for_check)
                    .await
            })
            .await?;
        if existing.is_none() {
            let count = state
                .catalog_db(async move |catalog| catalog.count_active_user_devices(user_id).await)
                .await?;
            if count >= u64::from(max_devices) {
                return Err(ApiError::forbidden(format!(
                    "device limit reached ({max_devices}); revoke an old device first"
                )));
            }
        }
    }
    let record_id = state
        .catalog_db(async move |catalog| {
            catalog
                .upsert_user_device(user_id, &device_hash, &label, &user_agent)
                .await
        })
        .await?;
    let ip = extract_client_ip(&state, &headers, peer).unwrap_or_default();
    crate::audit::record(
        &state,
        crate::audit::AuditEntry::for_user(&user, "device-approve", "ok")
            .target(format!("device:{record_id}"))
            .ip(ip)
            .device(Some(record_id)),
    );
    Ok(Json(serde_json::json!({ "device_record_id": record_id })))
}

/// Revokes one device. Requires `X-Reauth` with `device-manage` scope.
///
/// # Errors
///
/// Returns `404` when the device does not exist, `403` without a valid grant.
pub async fn auth_device_revoke(
    user: AuthUser,
    State(state): State<Arc<MasterState>>,
    OptionalConnectInfo(peer): OptionalConnectInfo,
    headers: HeaderMap,
    AxumPath(device_id): AxumPath<i64>,
) -> Result<Json<serde_json::Value>, ApiError> {
    consume_reauth(&state, &user, &headers, "device-manage")?;
    let user_id = user.id;
    let affected = state
        .catalog_db(async move |catalog| catalog.revoke_user_device(user_id, device_id).await)
        .await?;
    if affected == 0 {
        return Err(ApiError::not_found("device not found"));
    }
    let ip = extract_client_ip(&state, &headers, peer).unwrap_or_default();
    crate::audit::record(
        &state,
        crate::audit::AuditEntry::for_user(&user, "device-revoke", "ok")
            .target(format!("device:{device_id}"))
            .ip(ip)
            .device(Some(device_id)),
    );
    Ok(ok_json())
}

/// Scopes an admin may grant to a machine token.
const ALLOWED_HOST_SCOPES: [&str; 4] = ["host:self", "hosts:read", "release:push", "metrics:read"];

/// Request body for `POST /api/admin/hosts/{host_id}/tokens`.
#[derive(Debug, Deserialize)]
pub struct IssueHostTokenBody {
    /// Requested scopes; defaults to `host:self`.
    #[serde(default)]
    pub scopes: Vec<String>,
}

/// Issues a new per-host machine token (the raw value is returned exactly once).
///
/// # Errors
///
/// Returns `400` for an unknown scope and `500` on storage failure.
pub async fn admin_issue_host_token(
    AdminUser(admin): AdminUser,
    State(state): State<Arc<MasterState>>,
    OptionalConnectInfo(peer): OptionalConnectInfo,
    headers: HeaderMap,
    AxumPath(host_id): AxumPath<String>,
    Json(body): Json<IssueHostTokenBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let host_id = host_id.trim().to_owned();
    if host_id.is_empty() || host_id.len() > 128 {
        return Err(ApiError::bad_request("invalid host id"));
    }
    let mut scopes = if body.scopes.is_empty() {
        vec!["host:self".to_owned()]
    } else {
        body.scopes
            .iter()
            .map(|scope| scope.trim().to_owned())
            .filter(|scope| !scope.is_empty())
            .collect::<Vec<_>>()
    };
    scopes.sort();
    scopes.dedup();
    if let Some(unknown) = scopes
        .iter()
        .find(|scope| !ALLOWED_HOST_SCOPES.contains(&scope.as_str()))
    {
        return Err(ApiError::bad_request(format!(
            "unknown machine scope: {unknown}"
        )));
    }
    let raw_token = generate_raw_token();
    let token_hash = hash_session_token(&raw_token);
    let scope_text = scopes.join(",");
    let host_id_for_db = host_id.clone();
    let token_id = state
        .catalog_db(async move |catalog| {
            catalog
                .create_host_token(&host_id_for_db, &token_hash, &scope_text)
                .await
        })
        .await?;
    let ip = extract_client_ip(&state, &headers, peer).unwrap_or_default();
    crate::audit::record(
        &state,
        crate::audit::AuditEntry::for_user(&admin, "host-token-issue", "ok")
            .target(format!("host:{host_id}"))
            .ip(ip)
            .meta(serde_json::json!({ "token_id": token_id, "scopes": scopes })),
    );
    Ok(Json(serde_json::json!({
        "id": token_id,
        "host_id": host_id,
        "scopes": scopes,
        "token": raw_token,
    })))
}

/// Query string for listing machine tokens.
#[derive(Debug, Deserialize)]
pub struct HostTokenQuery {
    /// Optional host id filter.
    host_id: Option<String>,
}

/// Lists machine tokens (hashes are never returned).
///
/// # Errors
///
/// Returns `500` on storage failure.
pub async fn admin_list_host_tokens(
    AdminUser(_admin): AdminUser,
    State(state): State<Arc<MasterState>>,
    Query(query): Query<HostTokenQuery>,
) -> Result<Json<Items<Vec<glass_core::db_sea::SeaHostTokenRow>>>, ApiError> {
    let host_id = query.host_id;
    let items = state
        .catalog_db(async move |catalog| catalog.list_host_tokens(host_id.as_deref()).await)
        .await?;
    Ok(Json(Items { items }))
}

/// Revokes one machine token.
///
/// # Errors
///
/// Returns `404` when the token does not exist.
pub async fn admin_revoke_host_token(
    AdminUser(admin): AdminUser,
    State(state): State<Arc<MasterState>>,
    OptionalConnectInfo(peer): OptionalConnectInfo,
    headers: HeaderMap,
    AxumPath(token_id): AxumPath<i64>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let affected = state
        .catalog_db(async move |catalog| catalog.revoke_host_token(token_id).await)
        .await?;
    if affected == 0 {
        return Err(ApiError::not_found("token not found"));
    }
    let ip = extract_client_ip(&state, &headers, peer).unwrap_or_default();
    crate::audit::record(
        &state,
        crate::audit::AuditEntry::for_user(&admin, "host-token-revoke", "ok")
            .target(format!("host-token:{token_id}"))
            .ip(ip),
    );
    Ok(ok_json())
}
