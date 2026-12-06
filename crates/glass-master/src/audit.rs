//! Durable audit trail for authentication, quota, signature, and high-risk actions.

use std::sync::Arc;

use glass_core::runtime_models::NewAuditEvent;
use serde_json::Value;

use crate::auth::AuthUser;
use crate::state::MasterState;

/// One audit event to persist asynchronously.
#[derive(Debug, Clone)]
pub struct AuditEntry {
    /// Actor user primary key when signed in.
    pub actor_id: Option<i64>,
    /// Username or attempted username.
    pub actor: String,
    /// Role at the time of the action.
    pub role: String,
    /// Action slug (`login`, `reauth`, `quota-limit`, `device-approve`, ...).
    pub action: String,
    /// Affected object or endpoint.
    pub target: String,
    /// Normalized client IP.
    pub ip: String,
    /// Device registry record ID (never the raw `device_id`).
    pub device_record: Option<i64>,
    /// Outcome (`ok`, `denied`, `error`).
    pub result: String,
    /// Extra structured context.
    pub meta: Value,
}

impl AuditEntry {
    /// Starts an entry with an action slug and outcome.
    #[must_use]
    pub fn new(action: impl Into<String>, result: impl Into<String>) -> Self {
        Self {
            actor_id: None,
            actor: String::new(),
            role: String::new(),
            action: action.into(),
            target: String::new(),
            ip: String::new(),
            device_record: None,
            result: result.into(),
            meta: Value::Null,
        }
    }

    /// Starts an entry attributed to an authenticated user.
    #[must_use]
    pub fn for_user(user: &AuthUser, action: impl Into<String>, result: impl Into<String>) -> Self {
        Self::new(action, result).actor(Some(user.id), &user.username, &user.role)
    }

    /// Sets the actor fields.
    #[must_use]
    pub fn actor(
        mut self,
        actor_id: Option<i64>,
        actor: impl Into<String>,
        role: impl Into<String>,
    ) -> Self {
        self.actor_id = actor_id;
        self.actor = actor.into();
        self.role = role.into();
        self
    }

    /// Sets the affected target.
    #[must_use]
    pub fn target(mut self, target: impl Into<String>) -> Self {
        self.target = target.into();
        self
    }

    /// Sets the normalized client IP.
    #[must_use]
    pub fn ip(mut self, ip: impl Into<String>) -> Self {
        self.ip = ip.into();
        self
    }

    /// Sets the device registry record ID.
    #[must_use]
    pub fn device(mut self, device_record: Option<i64>) -> Self {
        self.device_record = device_record;
        self
    }

    /// Sets structured metadata.
    #[must_use]
    pub fn meta(mut self, meta: Value) -> Self {
        self.meta = meta;
        self
    }
}

/// Persists an audit event on a blocking thread; failures are logged, never surfaced.
pub fn record(state: &MasterState, entry: AuditEntry) {
    let runtime = Arc::clone(&state.runtime);
    let action = entry.action.clone();
    tokio::spawn(async move {
        let meta = entry.meta.to_string();
        if let Err(err) = runtime
            .insert_audit_event(&NewAuditEvent {
                actor_id: entry.actor_id,
                actor: &entry.actor,
                role: &entry.role,
                action: &entry.action,
                target: &entry.target,
                ip: &entry.ip,
                device_record: entry.device_record,
                result: &entry.result,
                meta: &meta,
            })
            .await
        {
            tracing::warn!(error = %err, action = %action, "failed to write audit event");
        }
    });
}
