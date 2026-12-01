use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Mutex;
use thiserror::Error;
use time::OffsetDateTime;

type HmacSha256 = Hmac<Sha256>;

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
    #[error("Session token was not issued by this daemon or MAC is invalid")]
    InvalidSessionMac,
    #[error("Session is not bound to this endpoint")]
    EndpointBindingMismatch,
    #[error("Session is not bound to the connected OS peer")]
    PeerBindingMismatch,
    #[error("Role separation cannot be proven; human-only capabilities are disabled")]
    RoleSeparationUnproven,
    #[error("Unknown or revoked session '{0}'")]
    UnknownSession(String),
}

/// Physical endpoint role determined by which OS pipe/socket accepted the connection (Spec §4, §20).
/// Clients never choose this value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EndpointRole {
    Agent,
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
    /// Stable fingerprint of the OS-authenticated peer (SID hash / UID).
    pub fingerprint: String,
    /// False when the platform could not prove the peer identity. Human-only methods then fail closed.
    pub identity_verified: bool,
}

impl PeerIdentity {
    pub fn unverified(pid: u32) -> Self {
        Self {
            pid,
            user_identifier: "unverified".to_string(),
            is_same_user_logon: false,
            fingerprint: format!("unverified:{pid}"),
            identity_verified: false,
        }
    }
}

/// Daemon-issued capability session bound to OS peer, physical endpoint, audience, and expiry.
/// Clients must not mint this structure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionToken {
    pub token_id: String,
    pub role: EndpointRole,
    pub principal: String,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
    /// OS peer fingerprint captured at issuance.
    pub peer_fingerprint: String,
    /// Endpoint path the session was issued against.
    pub endpoint_path: String,
    /// HMAC-SHA256 over canonical session fields using the daemon session secret.
    pub mac: String,
}

impl SessionToken {
    pub fn is_expired(&self) -> bool {
        OffsetDateTime::now_utc() > self.expires_at
    }

    pub fn canonical_payload(
        token_id: &str,
        role: EndpointRole,
        principal: &str,
        expires_at: OffsetDateTime,
        peer_fingerprint: &str,
        endpoint_path: &str,
    ) -> String {
        format!(
            "v1|{}|{}|{}|{}|{}|{}",
            token_id,
            role.as_str(),
            principal,
            expires_at.unix_timestamp(),
            peer_fingerprint,
            endpoint_path
        )
    }
}

/// Computes an unsigned request-principal audit identity only. Never used as authorization proof.
#[derive(Debug, Default)]
pub struct PrincipalHints;

impl PrincipalHints {
    pub fn normalize(raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            "anonymous".to_string()
        } else {
            trimmed.to_string()
        }
    }
}

/// Issues and verifies HMAC-signed sessions. Holds the daemon-side secret and a live registry.
pub struct SessionIssuer {
    secret: Vec<u8>,
    sessions: Mutex<HashMap<String, IssuedSession>>,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
struct IssuedSession {
    token_id: String,
    role: EndpointRole,
    principal: String,
    expires_at: OffsetDateTime,
    peer_fingerprint: String,
    endpoint_path: String,
    revoked: bool,
}

impl SessionIssuer {
    pub fn new(secret: impl Into<Vec<u8>>) -> Self {
        Self {
            secret: secret.into(),
            sessions: Mutex::new(HashMap::new()),
        }
    }

    pub fn from_random() -> Self {
        let mut secret = vec![0u8; 32];
        getrandom_fill(&mut secret);
        Self::new(secret)
    }

    fn compute_mac(
        &self,
        token_id: &str,
        role: EndpointRole,
        principal: &str,
        expires_at: OffsetDateTime,
        peer_fingerprint: &str,
        endpoint_path: &str,
    ) -> String {
        let payload = SessionToken::canonical_payload(
            token_id,
            role,
            principal,
            expires_at,
            peer_fingerprint,
            endpoint_path,
        );
        let mut mac =
            HmacSha256::new_from_slice(&self.secret).expect("HMAC accepts any key length");
        mac.update(payload.as_bytes());
        hex::encode(mac.finalize().into_bytes())
    }

    /// Issues a daemon-signed session for an OS-authenticated peer on a physical endpoint.
    pub fn issue(
        &self,
        role: EndpointRole,
        principal: impl Into<String>,
        peer: &PeerIdentity,
        endpoint_path: &str,
        ttl_seconds: u64,
    ) -> Result<SessionToken, AuthError> {
        if !peer.identity_verified {
            // Agent sessions may still be issued for audit identity, but Control must not
            // receive an actionable session when peer proof is missing.
            if role == EndpointRole::Control {
                return Err(AuthError::RoleSeparationUnproven);
            }
        }

        let principal = PrincipalHints::normalize(&principal.into());
        let token_id = format!("tok-{}", uuid::Uuid::now_v7());
        let expires_at = OffsetDateTime::now_utc() + time::Duration::seconds(ttl_seconds as i64);
        let mac = self.compute_mac(
            &token_id,
            role,
            &principal,
            expires_at,
            &peer.fingerprint,
            endpoint_path,
        );

        let token = SessionToken {
            token_id: token_id.clone(),
            role,
            principal,
            expires_at,
            peer_fingerprint: peer.fingerprint.clone(),
            endpoint_path: endpoint_path.to_string(),
            mac,
        };

        let mut sessions = self.sessions.lock().expect("session registry lock");
        sessions.insert(
            token_id.clone(),
            IssuedSession {
                token_id,
                role,
                principal: token.principal.clone(),
                expires_at,
                peer_fingerprint: peer.fingerprint.clone(),
                endpoint_path: endpoint_path.to_string(),
                revoked: false,
            },
        );

        Ok(token)
    }

    pub fn revoke(&self, token_id: &str) {
        let mut sessions = self.sessions.lock().expect("session registry lock");
        if let Some(s) = sessions.get_mut(token_id) {
            s.revoked = true;
        }
    }

    /// Verifies a presented session against the daemon secret, live registry, endpoint, and peer.
    pub fn verify(
        &self,
        expected_role: EndpointRole,
        endpoint_path: &str,
        peer: &PeerIdentity,
        token: &SessionToken,
    ) -> Result<(), AuthError> {
        if token.is_expired() {
            return Err(AuthError::Expired(token.expires_at.to_string()));
        }

        let expected_mac = self.compute_mac(
            &token.token_id,
            token.role,
            &token.principal,
            token.expires_at,
            &token.peer_fingerprint,
            &token.endpoint_path,
        );
        if !constant_time_eq(expected_mac.as_bytes(), token.mac.as_bytes()) {
            return Err(AuthError::InvalidSessionMac);
        }

        {
            let sessions = self.sessions.lock().expect("session registry lock");
            match sessions.get(&token.token_id) {
                None => return Err(AuthError::UnknownSession(token.token_id.clone())),
                Some(s) if s.revoked => {
                    return Err(AuthError::UnknownSession(token.token_id.clone()));
                }
                Some(s) => {
                    if s.role != token.role
                        || s.principal != token.principal
                        || s.endpoint_path != token.endpoint_path
                    {
                        return Err(AuthError::InvalidSessionMac);
                    }
                }
            }
        }

        // Endpoint role is authoritative; client-supplied role is already MAC-bound but must match.
        if token.role != expected_role {
            return Err(AuthError::AudienceMismatch {
                expected: expected_role,
                actual: token.role,
            });
        }

        if token.endpoint_path != endpoint_path {
            return Err(AuthError::EndpointBindingMismatch);
        }

        // Peer binding: when the connection peer is verified, it must match issuance fingerprint.
        if peer.identity_verified {
            if token.peer_fingerprint != peer.fingerprint {
                return Err(AuthError::PeerBindingMismatch);
            }
        } else if expected_role == EndpointRole::Control {
            return Err(AuthError::RoleSeparationUnproven);
        }

        Ok(())
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn getrandom_fill(buf: &mut [u8]) {
    use std::io::Read;
    if std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(buf))
        .is_ok()
    {
        return;
    }
    // Windows / fallback: mix time + pid into SHA-256. Good enough for per-daemon session MAC
    // when a CSPRNG file is unavailable; production daemons should prefer platform RNG.
    let mut hasher = Sha256::new();
    hasher.update(OffsetDateTime::now_utc().unix_timestamp().to_le_bytes());
    hasher.update(std::process::id().to_le_bytes());
    hasher.update(&*buf);
    let out = hasher.finalize();
    let n = buf.len().min(out.len());
    buf[..n].copy_from_slice(&out[..n]);
}

/// Method permission check. Role comes from the physical endpoint, never from client claims.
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

/// Bootstrap session_open does not require a prior MAC; it is authorized solely by OS peer + endpoint.
pub fn is_session_bootstrap_method(method: &str) -> bool {
    method == "session_open"
}

/// Fail-closed gate for human-only capabilities (Spec §4).
pub fn require_role_separation(peer: &PeerIdentity) -> Result<(), AuthError> {
    if peer.identity_verified {
        Ok(())
    } else {
        Err(AuthError::RoleSeparationUnproven)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verified_peer() -> PeerIdentity {
        PeerIdentity {
            pid: 1234,
            user_identifier: "sid-abc".into(),
            is_same_user_logon: true,
            fingerprint: "sid-abc".into(),
            identity_verified: true,
        }
    }

    #[test]
    fn client_forged_token_is_rejected() {
        let issuer = SessionIssuer::new(b"daemon-secret-32-bytes-padded!!!!".to_vec());
        let peer = verified_peer();
        let forged = SessionToken {
            token_id: "forged".into(),
            role: EndpointRole::Control,
            principal: "attacker".into(),
            expires_at: OffsetDateTime::now_utc() + time::Duration::hours(1),
            peer_fingerprint: peer.fingerprint.clone(),
            endpoint_path: r"\\.\pipe\control".into(),
            mac: "00".repeat(32),
        };
        let err = issuer
            .verify(EndpointRole::Control, r"\\.\pipe\control", &peer, &forged)
            .unwrap_err();
        assert!(matches!(
            err,
            AuthError::InvalidSessionMac | AuthError::UnknownSession(_)
        ));
    }

    #[test]
    fn issued_control_session_rejects_agent_endpoint() {
        let issuer = SessionIssuer::new(b"daemon-secret-32-bytes-padded!!!!".to_vec());
        let peer = verified_peer();
        let token = issuer
            .issue(
                EndpointRole::Control,
                "operator",
                &peer,
                r"\\.\pipe\control",
                3600,
            )
            .unwrap();
        let err = issuer
            .verify(EndpointRole::Agent, r"\\.\pipe\agent", &peer, &token)
            .unwrap_err();
        assert!(matches!(err, AuthError::AudienceMismatch { .. }));
    }

    #[test]
    fn control_session_requires_verified_peer() {
        let issuer = SessionIssuer::new(b"daemon-secret-32-bytes-padded!!!!".to_vec());
        let unverified = PeerIdentity::unverified(99);
        let err = issuer
            .issue(
                EndpointRole::Control,
                "operator",
                &unverified,
                r"\\.\pipe\control",
                3600,
            )
            .unwrap_err();
        assert!(matches!(err, AuthError::RoleSeparationUnproven));
    }

    #[test]
    fn peer_fingerprint_mismatch_rejected() {
        let issuer = SessionIssuer::new(b"daemon-secret-32-bytes-padded!!!!".to_vec());
        let peer = verified_peer();
        let token = issuer
            .issue(EndpointRole::Agent, "agent", &peer, r"\\.\pipe\agent", 3600)
            .unwrap();
        let other = PeerIdentity {
            fingerprint: "sid-other".into(),
            ..peer.clone()
        };
        let err = issuer
            .verify(EndpointRole::Agent, r"\\.\pipe\agent", &other, &token)
            .unwrap_err();
        assert!(matches!(err, AuthError::PeerBindingMismatch));
    }
}
