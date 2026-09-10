use serde::{Deserialize, Serialize};
use thiserror::Error;
use time::OffsetDateTime;

#[derive(Debug, Error)]
pub enum AuthError {
    #[error("Audience mismatch: endpoint required {expected:?}, token has {actual:?}")]
    AudienceMismatch {
        expected: EndpointRole,
        actual: EndpointRole,
    },
    #[error("Token expired at {0}")]
    Expired(String),
    #[error("OS peer validation failed: {0}")]
    PeerValidationFailed(String),
    #[error("Unauthorized method '{method}' on role {role:?}")]
    UnauthorizedMethod { method: String, role: EndpointRole },
}

/// The physical endpoint role determined at OS connection creation (Spec §4, §20).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EndpointRole {
    /// Agent endpoint: tool calls, VFS mutations, restricted queries
    Agent,
    /// Trusted Control endpoint: project registration, approvals, recovery, secret reveal
    Control,
}

impl EndpointRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Agent => "AGENT",
            Self::Control => "CONTROL",
        }
    }
}

/// OS-verified identity of the connected IPC peer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerIdentity {
    pub pid: u32,
    pub user_identifier: String,
    pub is_same_user_logon: bool,
}

/// Authenticated capability token presented by the client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionToken {
    pub token_id: String,
    pub role: EndpointRole,
    pub principal: String,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
}

impl SessionToken {
    pub fn new(
        token_id: impl Into<String>,
        role: EndpointRole,
        principal: impl Into<String>,
        valid_seconds: u64,
    ) -> Self {
        let now = OffsetDateTime::now_utc();
        let expires_at = now + time::Duration::seconds(valid_seconds as i64);
        Self {
            token_id: token_id.into(),
            role,
            principal: principal.into(),
            expires_at,
        }
    }

    pub fn is_expired(&self) -> bool {
        OffsetDateTime::now_utc() > self.expires_at
    }
}

/// Verifies that a token presented on an endpoint matches the endpoint's hardware role.
pub fn verify_session_role(
    endpoint_role: EndpointRole,
    token: &SessionToken,
) -> Result<(), AuthError> {
    if token.is_expired() {
        return Err(AuthError::Expired(token.expires_at.to_string()));
    }

    if endpoint_role != token.role {
        return Err(AuthError::AudienceMismatch {
            expected: endpoint_role,
            actual: token.role,
        });
    }

    Ok(())
}

/// Evaluates if a given RPC method name is permitted under the authenticated role.
pub fn verify_method_permission(role: EndpointRole, method: &str) -> Result<(), AuthError> {
    let is_control_method = matches!(
        method,
        "register_project"
            | "approve_batch"
            | "query_batch_trace"
            | "reveal_secret"
            | "reconcile_recovery"
            | "run_gc"
            | "enable_profile"
    );

    if is_control_method && role != EndpointRole::Control {
        return Err(AuthError::UnauthorizedMethod {
            method: method.to_string(),
            role,
        });
    }

    Ok(())
}
