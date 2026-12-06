//! Per-request HMAC signing: challenge issuance, device keys, and signature verification.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::time::{Duration, Instant};

use axum::Json;
use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use glass_core::crypto::hash_session_token;
use hmac::{Hmac, Mac};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::audit::{AuditEntry, record as record_audit};
use crate::auth::{
    ApiError, AuthUser, OptionalConnectInfo, consume_reauth, extract_client_ip,
    extract_session_token, session_idle_secs,
};
use crate::clock::{Clock, SystemClock};
use crate::state::MasterState;

type HmacSha256 = Hmac<Sha256>;

/// Embedded challenge salt (public by design; the challenge is a speed bump, not a secret).
pub const CHALLENGE_SALT: &str = "glass-dashboard-challenge-salt-v1";
/// Lifetime of one challenge.
pub const CHALLENGE_TTL: Duration = Duration::from_secs(30);
/// Allowed clock skew for `X-Glass-Sig` timestamps.
pub const SIGNATURE_SKEW_SECS: i64 = 60;
/// Replay-cache retention.
pub const NONCE_TTL: Duration = Duration::from_secs(180);
/// Maximum accepted request body for signed APIs.
pub const SIGNATURE_BODY_LIMIT: usize = 2 * 1024 * 1024;
const MAX_CHALLENGES: usize = 4_096;
const MAX_NONCES: usize = 100_000;
const MAX_KEYS_PER_SESSION: usize = 8;
const KEY_TTL: Duration = Duration::from_secs(24 * 3_600);
const FAILURE_AUDIT_THROTTLE: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
struct Challenge {
    session_hash: String,
    server_random: String,
    expires: Instant,
}

#[derive(Debug, Clone)]
struct DeviceKey {
    kid: String,
    key_hex: String,
    last_used: Instant,
}

#[derive(Debug)]
struct SessionKeys {
    user_id: i64,
    expires: Instant,
    keys: Vec<DeviceKey>,
}

#[derive(Debug, Clone)]
struct DownloadTicket {
    session_hash: String,
    scope: String,
    expires: Instant,
}

/// In-memory challenge, device-key, and nonce store for the human plane.
#[derive(Debug)]
pub struct SignatureState {
    clock: Arc<dyn Clock>,
    challenges: StdMutex<HashMap<String, Challenge>>,
    sessions: StdMutex<HashMap<String, SessionKeys>>,
    nonces: StdMutex<HashMap<String, Instant>>,
    failure_audit: StdMutex<HashMap<String, Instant>>,
    tickets: StdMutex<HashMap<String, DownloadTicket>>,
}

impl Default for SignatureState {
    fn default() -> Self {
        Self::with_clock(Arc::new(SystemClock))
    }
}

impl SignatureState {
    /// Builds an empty store using `clock` for challenge, key, and nonce lifetimes.
    #[must_use]
    pub fn with_clock(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            challenges: StdMutex::new(HashMap::new()),
            sessions: StdMutex::new(HashMap::new()),
            nonces: StdMutex::new(HashMap::new()),
            failure_audit: StdMutex::new(HashMap::new()),
            tickets: StdMutex::new(HashMap::new()),
        }
    }

    fn now(&self) -> Instant {
        self.clock.now()
    }

    /// Current Unix timestamp from the injected clock.
    #[must_use]
    pub fn unix_now(&self) -> i64 {
        self.clock.unix_now()
    }

    /// Issues a single-use challenge bound to `session_hash`.
    #[must_use]
    pub fn issue_challenge(&self, session_hash: &str) -> (String, String, u64) {
        let now = self.now();
        let challenge_id = random_hex(16);
        let server_random = random_hex(16);
        let mut guard = self.challenges.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, challenge| challenge.expires > now);
        if guard.len() >= MAX_CHALLENGES
            && let Some(oldest) = guard
                .iter()
                .min_by_key(|(_, challenge)| challenge.expires)
                .map(|(id, _)| id.clone())
        {
            guard.remove(&oldest);
        }
        guard.insert(
            challenge_id.clone(),
            Challenge {
                session_hash: session_hash.to_owned(),
                server_random: server_random.clone(),
                expires: now + CHALLENGE_TTL,
            },
        );
        let server_ts = u64::try_from(self.unix_now()).unwrap_or(0);
        (challenge_id, server_random, server_ts)
    }

    /// Consumes a challenge exactly once; returns its `server_random` when valid.
    ///
    /// A challenge presented by a different session is left intact (it is not that
    /// session's to consume).
    #[must_use]
    pub fn consume_challenge(&self, challenge_id: &str, session_hash: &str) -> Option<String> {
        let now = self.now();
        let mut guard = self.challenges.lock().unwrap_or_else(|e| e.into_inner());
        let challenge = guard.get(challenge_id)?;
        if challenge.session_hash != session_hash || challenge.expires <= now {
            return None;
        }
        let challenge = guard.remove(challenge_id)?;
        Some(challenge.server_random)
    }

    /// Registers a fresh device key for the session (LRU-capped at 8).
    pub fn register_key(&self, session_hash: &str, user_id: i64, key_hex: String) -> String {
        let now = self.now();
        let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, session| session.expires > now);
        let session = guard
            .entry(session_hash.to_owned())
            .or_insert_with(|| SessionKeys {
                user_id,
                expires: now + KEY_TTL,
                keys: Vec::new(),
            });
        session.user_id = user_id;
        session.expires = now + KEY_TTL;
        if session.keys.len() >= MAX_KEYS_PER_SESSION
            && let Some(oldest) = session
                .keys
                .iter()
                .enumerate()
                .min_by_key(|(_, key)| key.last_used)
                .map(|(index, _)| index)
        {
            session.keys.remove(oldest);
        }
        let kid = random_hex(8);
        session.keys.push(DeviceKey {
            kid: kid.clone(),
            key_hex,
            last_used: now,
        });
        kid
    }

    /// Looks up a device key by `kid`, refreshing its LRU timestamp.
    #[must_use]
    pub fn lookup_key(&self, session_hash: &str, kid: &str) -> Option<String> {
        let now = self.now();
        let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let session = guard.get_mut(session_hash)?;
        if session.expires <= now {
            guard.remove(session_hash);
            return None;
        }
        let key = session.keys.iter_mut().find(|key| key.kid == kid)?;
        key.last_used = now;
        Some(key.key_hex.clone())
    }

    /// Drops every device key bound to one session.
    pub fn revoke_session(&self, session_hash: &str) {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(session_hash);
    }

    /// Drops every device key bound to a user.
    pub fn revoke_user(&self, user_id: i64) {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, session| session.user_id != user_id);
    }

    /// Records a nonce; returns `false` when it was already used inside the replay window.
    #[must_use]
    pub fn record_nonce(&self, session_hash: &str, nonce: &str) -> bool {
        let now = self.now();
        let key = format!("{session_hash}:{nonce}");
        let mut guard = self.nonces.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(expires) = guard.get(&key)
            && *expires > now
        {
            return false;
        }
        if guard.len() >= MAX_NONCES {
            guard.retain(|_, expires| *expires > now);
            if guard.len() >= MAX_NONCES
                && let Some(oldest) = guard
                    .iter()
                    .min_by_key(|(_, expires)| **expires)
                    .map(|(key, _)| key.clone())
            {
                guard.remove(&oldest);
            }
        }
        guard.insert(key, now + NONCE_TTL);
        true
    }

    /// Issues a 30-second single-use download ticket bound to one session and scope.
    #[must_use]
    pub fn issue_ticket(&self, session_hash: &str, scope: &str) -> String {
        let now = self.now();
        let ticket = random_hex(24);
        let mut guard = self.tickets.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, stored| stored.expires > now);
        if guard.len() > 4096
            && let Some(oldest) = guard
                .iter()
                .min_by_key(|(_, stored)| stored.expires)
                .map(|(key, _)| key.clone())
        {
            guard.remove(&oldest);
        }
        guard.insert(
            ticket.clone(),
            DownloadTicket {
                session_hash: session_hash.to_owned(),
                scope: scope.to_owned(),
                expires: now + Duration::from_secs(30),
            },
        );
        ticket
    }

    /// Consumes a download ticket exactly once.
    #[must_use]
    pub fn consume_ticket(&self, ticket: &str, session_hash: &str, scope: &str) -> bool {
        let now = self.now();
        let mut guard = self.tickets.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, stored| stored.expires > now);
        let Some(stored) = guard.remove(ticket) else {
            return false;
        };
        stored.expires > now && stored.session_hash == session_hash && stored.scope == scope
    }

    /// Returns `true` when a signature failure for `key` should be audited (60s throttle).
    #[must_use]
    pub fn should_audit_failure(&self, key: &str) -> bool {
        let now = self.now();
        let mut guard = self.failure_audit.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(last) = guard.get(key)
            && now.saturating_duration_since(*last) < FAILURE_AUDIT_THROTTLE
        {
            return false;
        }
        guard.insert(key.to_owned(), now);
        if guard.len() > 4096 {
            guard.retain(|_, last| now.saturating_duration_since(*last) < FAILURE_AUDIT_THROTTLE);
        }
        true
    }
}

fn random_hex(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    rand::rngs::OsRng.fill_bytes(&mut buffer);
    hex::encode(buffer)
}

fn hmac_hex(key: &[u8], message: &[u8]) -> String {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(message);
    hex::encode(mac.finalize().into_bytes())
}

fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// Builds the canonical string covered by `X-Glass-Sig`.
#[must_use]
pub fn canonical_signature_message(
    method: &str,
    path_and_query: &str,
    body_sha256_hex: &str,
    ts: &str,
    nonce: &str,
) -> String {
    format!("{method}\n{path_and_query}\n{body_sha256_hex}\n{ts}\n{nonce}")
}

/// Computes the hex HMAC for a request signature (used by tests and the server).
#[must_use]
pub fn sign_request(
    device_key_hex: &str,
    method: &str,
    path_and_query: &str,
    body: &[u8],
    ts: &str,
    nonce: &str,
) -> String {
    let key = hex::decode(device_key_hex).unwrap_or_default();
    let body_hash = sha256_hex(body);
    hmac_hex(
        &key,
        canonical_signature_message(method, path_and_query, &body_hash, ts, nonce).as_bytes(),
    )
}

/// Computes the challenge proof expected from the browser.
#[must_use]
pub fn challenge_proof(challenge_id: &str, server_random: &str, device_id: &str) -> String {
    hmac_hex(
        CHALLENGE_SALT.as_bytes(),
        format!("{challenge_id}{server_random}{device_id}").as_bytes(),
    )
}

/// Paths that never require a request signature.
///
/// Ticket-bearing download URLs are exempt because native browser downloads cannot
/// attach custom headers; the handler still validates the single-use ticket.
#[must_use]
pub fn signature_exempt(target: &str) -> bool {
    let path = target.split('?').next().unwrap_or(target);
    if !path.starts_with("/api/") {
        return true;
    }
    if path.starts_with("/api/auth/")
        || path.starts_with("/api/challenge/")
        || path == "/api/events"
    {
        return true;
    }
    let has_ticket = target
        .split_once('?')
        .is_some_and(|(_, query)| query.split('&').any(|pair| pair.starts_with("ticket=")));
    has_ticket && (path == "/api/export/accounts" || path.starts_with("/api/admin/backups/"))
}

/// Axum middleware enforcing `X-Glass-Sig` on human-plane APIs.
pub async fn require_api_signature(
    State(state): State<Arc<MasterState>>,
    request: Request,
    next: Next,
) -> Response {
    let target = request
        .uri()
        .path_and_query()
        .map_or_else(|| request.uri().path(), |pq| pq.as_str())
        .to_owned();
    if signature_exempt(&target) {
        return next.run(request).await;
    }
    let (parts, body) = request.into_parts();
    let peer = parts
        .extensions
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|ci| ci.0);
    let ip = extract_client_ip(&state, &parts.headers, peer).unwrap_or_default();
    let path = parts.uri.path().to_owned();
    let failure_key = format!("{ip}:{path}");
    let Some(raw_token) = extract_session_token(&parts.headers) else {
        return unauthorized("missing session cookie");
    };
    let session_hash = hash_session_token(&raw_token);
    let idle_secs = session_idle_secs(&state);
    let now_secs = state.clock.unix_now();
    let now = chrono::DateTime::<chrono::Utc>::from_timestamp(now_secs, 0)
        .unwrap_or_else(chrono::Utc::now);
    let now_str = now.format(glass_core::db::SQLITE_TIME_FORMAT).to_string();
    let lookup = state
        .runtime
        .resolve_session_at(&session_hash, idle_secs, &now_str)
        .await;
    match lookup {
        Ok(Some(_)) => {}
        _ => return unauthorized("invalid or expired session"),
    }

    let signature = parts
        .headers
        .get("x-glass-sig")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();
    let result = verify_signature(&state, &signature, parts, &session_hash, body).await;
    match result {
        Ok(request) => next.run(request).await,
        Err((status, detail)) => {
            if state.signing.should_audit_failure(&failure_key) {
                record_audit(
                    &state,
                    AuditEntry::new("signature-fail", "denied")
                        .actor(None, "", "")
                        .target(path)
                        .ip(ip)
                        .meta(serde_json::json!({ "reason": detail })),
                );
            }
            error_response(status, detail)
        }
    }
}

async fn verify_signature(
    state: &MasterState,
    signature: &str,
    parts: axum::http::request::Parts,
    session_hash: &str,
    body: Body,
) -> Result<Request, (StatusCode, &'static str)> {
    let body_bytes = to_bytes(body, SIGNATURE_BODY_LIMIT)
        .await
        .map_err(|_| (StatusCode::PAYLOAD_TOO_LARGE, "request body too large"))?;
    if signature.is_empty() {
        return Err((StatusCode::UNAUTHORIZED, "resign"));
    }
    let fields: Vec<&str> = signature.split('.').collect();
    if fields.len() != 5 || fields[0] != "v1" {
        return Err((StatusCode::UNAUTHORIZED, "resign"));
    }
    let kid = fields[1];
    let ts_raw = fields[2];
    let nonce = fields[3];
    let mac = fields[4];
    let Ok(ts) = ts_raw.parse::<i64>() else {
        return Err((StatusCode::UNAUTHORIZED, "resign"));
    };
    let now = state.signing.unix_now();
    if (now - ts).abs() > SIGNATURE_SKEW_SECS {
        return Err((StatusCode::UNAUTHORIZED, "resign"));
    }
    if nonce.len() < 16
        || nonce.len() > 64
        || !nonce.bytes().all(|byte| byte.is_ascii_hexdigit())
        || mac.len() != 64
        || !mac.bytes().all(|byte| byte.is_ascii_hexdigit())
        || kid.is_empty()
        || kid.len() > 32
        || !kid.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err((StatusCode::UNAUTHORIZED, "resign"));
    }
    let Some(device_key) = state.signing.lookup_key(session_hash, kid) else {
        return Err((StatusCode::UNAUTHORIZED, "resign"));
    };
    let path_and_query = parts
        .uri
        .path_and_query()
        .map_or_else(|| parts.uri.path(), |pq| pq.as_str());
    let expected = sign_request(
        &device_key,
        parts.method.as_str(),
        path_and_query,
        &body_bytes,
        ts_raw,
        nonce,
    );
    let matches: bool = expected
        .as_bytes()
        .ct_eq(mac.to_ascii_lowercase().as_bytes())
        .into();
    if !matches {
        return Err((StatusCode::UNAUTHORIZED, "resign"));
    }
    if !state.signing.record_nonce(session_hash, nonce) {
        return Err((StatusCode::UNAUTHORIZED, "resign"));
    }
    Ok(Request::from_parts(parts, Body::from(body_bytes)))
}

fn unauthorized(detail: &'static str) -> Response {
    error_response(StatusCode::UNAUTHORIZED, detail)
}

fn error_response(status: StatusCode, detail: &'static str) -> Response {
    (
        status,
        Json(serde_json::json!({ "detail": detail, "error": detail })),
    )
        .into_response()
}

/// Response for `POST /api/challenge/init`.
#[derive(Debug, Serialize)]
pub struct ChallengeInitResponse {
    /// Single-use challenge id.
    pub challenge_id: String,
    /// Server random mixed into the proof.
    pub server_random: String,
    /// Server unix timestamp for client clock calibration.
    pub server_ts: u64,
    /// Challenge lifetime in seconds.
    pub expires_in_secs: u64,
}

/// Issues a challenge for the current session.
///
/// # Errors
///
/// Returns `429` when the client requests challenges too quickly.
pub async fn challenge_init(
    user: AuthUser,
    State(state): State<Arc<MasterState>>,
    OptionalConnectInfo(peer): OptionalConnectInfo,
    headers: HeaderMap,
) -> Result<Json<ChallengeInitResponse>, ApiError> {
    let ip = extract_client_ip(&state, &headers, peer).unwrap_or_else(|| "direct".to_owned());
    if !state
        .login_limiter
        .check_and_record(&format!("challenge:{ip}"))
    {
        return Err(
            ApiError::new(StatusCode::TOO_MANY_REQUESTS, "too many challenges")
                .with_retry_after(60),
        );
    }
    let (challenge_id, server_random, server_ts) = state.signing.issue_challenge(&user.token_hash);
    Ok(Json(ChallengeInitResponse {
        challenge_id,
        server_random,
        server_ts,
        expires_in_secs: CHALLENGE_TTL.as_secs(),
    }))
}

/// Request body for `POST /api/challenge/redeem`.
#[derive(Debug, Deserialize)]
pub struct RedeemBody {
    /// Challenge id from `challenge/init`.
    pub challenge_id: String,
    /// HMAC proof computed by the browser.
    pub proof: String,
    /// Stable client-generated device id (32-128 hex).
    pub device_id: String,
}

/// Response for `POST /api/challenge/redeem`.
#[derive(Debug, Serialize)]
pub struct RedeemResponse {
    /// Key id referenced by `X-Glass-Sig`.
    pub kid: String,
    /// Hex HMAC key (store in localStorage, never resend).
    pub device_key: String,
    /// Device registry record id.
    pub device_record_id: i64,
}

/// Exchanges a valid challenge proof for a session-bound device key.
///
/// # Errors
///
/// Returns `400` for malformed input, `401` for a stale/reused challenge or bad proof,
/// `403` when a TOTP-enabled account requires device approval first, and `429` when
/// the client redeems too quickly.
pub async fn challenge_redeem(
    user: AuthUser,
    State(state): State<Arc<MasterState>>,
    OptionalConnectInfo(peer): OptionalConnectInfo,
    headers: HeaderMap,
    Json(body): Json<RedeemBody>,
) -> Result<Json<RedeemResponse>, ApiError> {
    let ip = extract_client_ip(&state, &headers, peer).unwrap_or_else(|| "direct".to_owned());
    if !state
        .login_limiter
        .check_and_record(&format!("redeem:{ip}"))
    {
        return Err(
            ApiError::new(StatusCode::TOO_MANY_REQUESTS, "too many redemptions")
                .with_retry_after(60),
        );
    }
    let device_id = body.device_id.trim().to_ascii_lowercase();
    if device_id.len() < 32
        || device_id.len() > 128
        || !device_id.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "device_id must be 32-128 hex characters",
        ));
    }
    let Some(server_random) = state
        .signing
        .consume_challenge(&body.challenge_id, &user.token_hash)
    else {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "challenge expired or already used",
        ));
    };
    let expected = challenge_proof(&body.challenge_id, &server_random, &device_id);
    let proof_ok: bool = expected
        .as_bytes()
        .ct_eq(body.proof.trim().to_ascii_lowercase().as_bytes())
        .into();
    if !proof_ok {
        return Err(ApiError::new(StatusCode::UNAUTHORIZED, "invalid proof"));
    }

    let device_hash = hash_session_token(&device_id);
    let user_id = user.id;
    let device_hash_for_lookup = device_hash.clone();
    let existing = state
        .catalog_db(async move |catalog| {
            catalog
                .find_active_user_device(user_id, &device_hash_for_lookup)
                .await
        })
        .await?;

    let (device_record_id, auto_approved) = if let Some(record_id) = existing {
        let _ = state
            .catalog_db(async move |catalog| catalog.touch_user_device(record_id).await)
            .await;
        (record_id, false)
    } else if user.totp_enabled {
        record_audit(
            &state,
            AuditEntry::for_user(&user, "device-key-issue", "denied")
                .target("challenge/redeem")
                .ip(ip)
                .meta(serde_json::json!({ "reason": "device-approval-required" })),
        );
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "device_approval_required",
        ));
    } else {
        let ua = headers
            .get("user-agent")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .chars()
            .take(200)
            .collect::<String>();
        // Transitional accounts skip explicit approval, so enforce the slot cap by
        // evicting the least-recently-seen device instead of locking the user out.
        let max_devices = state.config.master.max_devices_per_user;
        if max_devices > 0 {
            let count = state
                .catalog_db(async move |catalog| catalog.count_active_user_devices(user_id).await)
                .await?;
            if count >= u64::from(max_devices) {
                let _ = state
                    .catalog_db(async move |catalog| {
                        catalog.revoke_oldest_user_device(user_id).await
                    })
                    .await;
            }
        }
        let record_id = state
            .catalog_db(async move |catalog| {
                catalog
                    .upsert_user_device(user_id, &device_hash, "自动批准（未启用 TOTP）", &ua)
                    .await
            })
            .await?;
        (record_id, true)
    };

    let key_hex = random_hex(32);
    let kid = state
        .signing
        .register_key(&user.token_hash, user.id, key_hex.clone());
    record_audit(
        &state,
        AuditEntry::for_user(&user, "device-key-issue", "ok")
            .target("challenge/redeem")
            .ip(ip)
            .device(Some(device_record_id))
            .meta(serde_json::json!({ "auto_approved": auto_approved })),
    );
    Ok(Json(RedeemResponse {
        kid,
        device_key: key_hex,
        device_record_id,
    }))
}

/// Request body for `POST /api/download-ticket`.
#[derive(Debug, Deserialize)]
pub struct DownloadTicketBody {
    /// `backup-download` or `export`.
    pub scope: String,
}

/// Response for `POST /api/download-ticket`.
#[derive(Debug, Serialize)]
pub struct DownloadTicketResponse {
    /// Single-use ticket for the native download URL.
    pub ticket: String,
    /// Ticket lifetime in seconds.
    pub expires_in_secs: u64,
}

/// Exchanges an `X-Reauth` grant for a single-use native-download ticket.
///
/// # Errors
///
/// Returns `400` for an unknown scope and `403` without a matching re-auth grant.
pub async fn download_ticket(
    user: AuthUser,
    State(state): State<Arc<MasterState>>,
    headers: HeaderMap,
    Json(body): Json<DownloadTicketBody>,
) -> Result<Json<DownloadTicketResponse>, ApiError> {
    let scope = body.scope.trim();
    if !matches!(scope, "backup-download" | "export") {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "scope must be backup-download or export",
        ));
    }
    consume_reauth(&state, &user, &headers, scope)?;
    let ticket = state.signing.issue_ticket(&user.token_hash, scope);
    record_audit(
        &state,
        AuditEntry::for_user(&user, "download-ticket", "ok")
            .target(scope)
            .ip(extract_client_ip(&state, &headers, None).unwrap_or_default()),
    );
    Ok(Json(DownloadTicketResponse {
        ticket,
        expires_in_secs: 30,
    }))
}

/// Issues a single-use ticket for the SSE stream (`EventSource` cannot sign headers).
///
/// # Errors
///
/// Returns `500` only for internal failures; the caller must be authenticated.
pub async fn sse_ticket(
    user: AuthUser,
    State(state): State<Arc<MasterState>>,
) -> Json<DownloadTicketResponse> {
    let ticket = state.signing.issue_ticket(&user.token_hash, "sse");
    Json(DownloadTicketResponse {
        ticket,
        expires_in_secs: 30,
    })
}
