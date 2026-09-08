use serde::{Deserialize, Serialize};

/// Policy evaluation outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PolicyEffect {
    Allow,
    Deny,
    RequireApproval,
}

/// Source level in the policy precedence hierarchy (Spec §7.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum PolicySource {
    DefaultPolicy = 1,
    ProjectPolicy = 2,
    UserPolicy = 3,
    TimeLimitedGrant = 4,
    OneShotApproval = 5,
    UserRequestDenial = 6,
    HardDeny = 7,
}

/// A policy rule with its origin level.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyRule {
    pub source: PolicySource,
    pub target_action: String,
    pub effect: PolicyEffect,
    pub description: String,
}

/// Evaluation record capturing the effective decision and its resolution source (Spec §5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyDecision {
    pub effective_effect: PolicyEffect,
    pub decisive_source: PolicySource,
    pub reason: String,
}

/// Evaluates effective policy using the normative precedence order (Spec §7.3):
/// 1. Hard deny
/// 2. User denial for this request
/// 3. One-shot approval
/// 4. Time-limited grant
/// 5. User policy
/// 6. Project policy (can only tighten, never loosen above rules)
/// 7. Default policy
pub fn evaluate_policy(rules: &[PolicyRule], action: &str) -> PolicyDecision {
    // Collect rules matching the action
    let mut matching: Vec<&PolicyRule> = rules
        .iter()
        .filter(|r| r.target_action == action || r.target_action == "*")
        .collect();

    // Sort descending by precedence (highest PolicySource first)
    matching.sort_by_key(|b| std::cmp::Reverse(b.source));

    // Check HardDeny first
    if let Some(r) = matching.iter().find(|r| r.source == PolicySource::HardDeny) {
        return PolicyDecision {
            effective_effect: PolicyEffect::Deny,
            decisive_source: PolicySource::HardDeny,
            reason: format!("Hard deny: {}", r.description),
        };
    }

    // Check UserRequestDenial
    if let Some(r) = matching
        .iter()
        .find(|r| r.source == PolicySource::UserRequestDenial)
    {
        return PolicyDecision {
            effective_effect: PolicyEffect::Deny,
            decisive_source: PolicySource::UserRequestDenial,
            reason: format!("User denial: {}", r.description),
        };
    }

    // Check OneShotApproval
    if let Some(r) = matching
        .iter()
        .find(|r| r.source == PolicySource::OneShotApproval)
    {
        return PolicyDecision {
            effective_effect: r.effect,
            decisive_source: PolicySource::OneShotApproval,
            reason: format!("One-shot approval: {}", r.description),
        };
    }

    // Check TimeLimitedGrant
    if let Some(r) = matching
        .iter()
        .find(|r| r.source == PolicySource::TimeLimitedGrant)
    {
        return PolicyDecision {
            effective_effect: r.effect,
            decisive_source: PolicySource::TimeLimitedGrant,
            reason: format!("Time-limited grant: {}", r.description),
        };
    }

    // Check UserPolicy
    if let Some(r) = matching
        .iter()
        .find(|r| r.source == PolicySource::UserPolicy)
    {
        // Project policy cannot loosen UserPolicy if UserPolicy denied it
        return PolicyDecision {
            effective_effect: r.effect,
            decisive_source: PolicySource::UserPolicy,
            reason: format!("User policy: {}", r.description),
        };
    }

    // Check ProjectPolicy
    if let Some(r) = matching
        .iter()
        .find(|r| r.source == PolicySource::ProjectPolicy)
    {
        return PolicyDecision {
            effective_effect: r.effect,
            decisive_source: PolicySource::ProjectPolicy,
            reason: format!("Project policy: {}", r.description),
        };
    }

    // Fallback to DefaultPolicy
    if let Some(r) = matching
        .iter()
        .find(|r| r.source == PolicySource::DefaultPolicy)
    {
        return PolicyDecision {
            effective_effect: r.effect,
            decisive_source: PolicySource::DefaultPolicy,
            reason: format!("Default policy: {}", r.description),
        };
    }

    // Implicit fallback: deny if no matching rule exists
    PolicyDecision {
        effective_effect: PolicyEffect::Deny,
        decisive_source: PolicySource::DefaultPolicy,
        reason: "No matching policy rule; implicit deny".to_string(),
    }
}
