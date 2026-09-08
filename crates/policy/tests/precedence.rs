use domain::ProjectId;
use policy::{
    Capability, CapabilitySession, PolicyEffect, PolicyRule, PolicySource, RoleAudience,
    evaluate_policy,
};
use time::{Duration, OffsetDateTime};

#[test]
fn test_policy_precedence_hard_deny_wins() {
    let rules = vec![
        PolicyRule {
            source: PolicySource::DefaultPolicy,
            target_action: "read_file".to_string(),
            effect: PolicyEffect::Allow,
            description: "Default allow read".to_string(),
        },
        PolicyRule {
            source: PolicySource::HardDeny,
            target_action: "read_file".to_string(),
            effect: PolicyEffect::Deny,
            description: "Safety violation".to_string(),
        },
    ];

    let decision = evaluate_policy(&rules, "read_file");
    assert_eq!(decision.effective_effect, PolicyEffect::Deny);
    assert_eq!(decision.decisive_source, PolicySource::HardDeny);
}

#[test]
fn test_project_policy_cannot_loosen_user_policy() {
    let rules = vec![
        PolicyRule {
            source: PolicySource::UserPolicy,
            target_action: "write_batch".to_string(),
            effect: PolicyEffect::Deny,
            description: "User forbids batch writes".to_string(),
        },
        PolicyRule {
            source: PolicySource::ProjectPolicy,
            target_action: "write_batch".to_string(),
            effect: PolicyEffect::Allow,
            description: "Project tries to allow batch writes".to_string(),
        },
    ];

    let decision = evaluate_policy(&rules, "write_batch");
    assert_eq!(decision.effective_effect, PolicyEffect::Deny);
    assert_eq!(decision.decisive_source, PolicySource::UserPolicy);
}

#[test]
fn test_capability_session_role_separation() {
    let now = OffsetDateTime::now_utc();
    let proj = ProjectId::new_v7();

    // Agent session attempting to execute human-only capability
    let agent_session = CapabilitySession::new(
        "sess-agent",
        RoleAudience::Agent,
        proj,
        vec![Capability::ReadFile, Capability::RegisterProject],
        now,
        Duration::hours(1),
    );

    // ReadFile is allowed for Agent
    assert!(agent_session.authorizes(&Capability::ReadFile, &proj, now));

    // RegisterProject is human-only (Spec §7.2) -> Agent MUST be denied even if token lists it
    assert!(!agent_session.authorizes(&Capability::RegisterProject, &proj, now));

    // TrustedControl session is permitted
    let control_session = CapabilitySession::new(
        "sess-control",
        RoleAudience::TrustedControl,
        proj,
        vec![Capability::RegisterProject],
        now,
        Duration::hours(1),
    );
    assert!(control_session.authorizes(&Capability::RegisterProject, &proj, now));
}
