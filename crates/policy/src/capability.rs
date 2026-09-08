use domain::ProjectId;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

/// Actor role boundary according to Spec §4.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RoleAudience {
    /// Untrusted agent client.
    Agent,
    /// Trusted CLI or local control UI with user-presence verification.
    TrustedControl,
}

/// Action capability token identifying permitted operations.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    ReadFile,
    WriteBatchVfs,
    GitInspect,
    GitMutateBatch,
    MontyTransform,
    SealBatch,
    RequestPublish,
    // Sensitive / Human-only capabilities (Spec §7.2)
    RegisterProject,
    ApproveSensitive,
    RevealProtected,
    ExecuteTrustedCommand,
    DecideRecovery,
    StorageMaintenance,
    DirectShell,
}

impl Capability {
    /// Returns true if this capability requires human-only TrustedControl role.
    pub fn is_human_only(&self) -> bool {
        matches!(
            self,
            Self::RegisterProject
                | Self::ApproveSensitive
                | Self::RevealProtected
                | Self::ExecuteTrustedCommand
                | Self::DecideRecovery
                | Self::StorageMaintenance
                | Self::DirectShell
        )
    }
}

/// An audience-scoped session token used to verify authorization (Spec §4, §7.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilitySession {
    pub session_id: String,
    pub audience: RoleAudience,
    pub project_id: ProjectId,
    pub granted_capabilities: Vec<Capability>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
    pub is_revoked: bool,
}

impl CapabilitySession {
    pub fn new(
        session_id: impl Into<String>,
        audience: RoleAudience,
        project_id: ProjectId,
        granted_capabilities: Vec<Capability>,
        now: OffsetDateTime,
        duration: time::Duration,
    ) -> Self {
        Self {
            session_id: session_id.into(),
            audience,
            project_id,
            granted_capabilities,
            created_at: now,
            expires_at: now + duration,
            is_revoked: false,
        }
    }

    /// Verifies whether the session is authorized to execute the requested capability
    /// at the given timestamp for the target project.
    pub fn authorizes(
        &self,
        capability: &Capability,
        project: &ProjectId,
        now: OffsetDateTime,
    ) -> bool {
        if self.is_revoked || now >= self.expires_at {
            return false;
        }

        if &self.project_id != project {
            return false;
        }

        if capability.is_human_only() && self.audience != RoleAudience::TrustedControl {
            return false;
        }

        self.granted_capabilities.contains(capability)
    }

    pub fn revoke(&mut self) {
        self.is_revoked = true;
    }
}
