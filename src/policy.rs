//! Typed admission policies for the capability control-plane experiment.

use std::fmt;

use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};

use crate::{
    capability::{Capability, validate_identifier},
    principal::PrincipalSnapshot,
};

pub const REFUND_POLICY_V1: &str = "refund_policy_v1";
pub const ONBOARDING_POLICY_V1: &str = "onboarding_policy_v1";
pub const REFUND_AUTO_APPROVAL_LIMIT_CENTS: u64 = 1_000_000;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PolicyId(String);

impl PolicyId {
    /// Construct a validated policy identifier.
    ///
    /// # Errors
    ///
    /// Returns an error when the identifier is invalid.
    pub fn new(value: impl Into<String>) -> anyhow::Result<Self> {
        let value = value.into();
        validate_identifier("policy id", &value)?;
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PolicyId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PolicyEvidence {
    RefundAmountUsd {
        amount_cents: u64,
    },
    EmployeeOnboarding {
        employment_type: EmploymentType,
        requested_access: AccessLevel,
    },
}

impl fmt::Display for PolicyEvidence {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RefundAmountUsd { amount_cents } => write!(
                formatter,
                "refund amount USD ${}.{:02}",
                amount_cents / 100,
                amount_cents % 100
            ),
            Self::EmployeeOnboarding {
                employment_type,
                requested_access,
            } => write!(
                formatter,
                "{employment_type} onboarding with {requested_access} access"
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Obligation {
    ForbidEffect { effect_id: String },
}

impl fmt::Display for Obligation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ForbidEffect { effect_id } => write!(formatter, "forbid effect {effect_id}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PolicyDecision {
    Allow {
        reason: String,
        #[serde(default)]
        obligations: Vec<Obligation>,
    },
    Deny {
        reason: String,
    },
    RequireApproval {
        role: String,
        reason: String,
    },
}

impl PolicyDecision {
    pub fn allows_execution(&self) -> bool {
        matches!(self, Self::Allow { .. })
    }

    pub fn reason(&self) -> &str {
        match self {
            Self::Allow { reason, .. }
            | Self::Deny { reason }
            | Self::RequireApproval { reason, .. } => reason,
        }
    }

    pub fn obligations(&self) -> &[Obligation] {
        match self {
            Self::Allow { obligations, .. } => obligations,
            Self::Deny { .. } | Self::RequireApproval { .. } => &[],
        }
    }

    pub fn approval_role(&self) -> Option<&str> {
        match self {
            Self::RequireApproval { role, .. } => Some(role),
            Self::Allow { .. } | Self::Deny { .. } => None,
        }
    }

    pub(crate) fn storage_kind(&self) -> &'static str {
        match self {
            Self::Allow { .. } => "allow",
            Self::Deny { .. } => "deny",
            Self::RequireApproval { .. } => "require_approval",
        }
    }

    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        ensure!(!self.reason().trim().is_empty(), "policy reason is empty");
        ensure!(
            self.reason().len() <= 1024,
            "policy reason exceeds 1024 bytes"
        );
        if let Some(role) = self.approval_role() {
            validate_identifier("approval role", role)?;
        }
        for obligation in self.obligations() {
            match obligation {
                Obligation::ForbidEffect { effect_id } => {
                    validate_identifier("forbidden effect", effect_id)?;
                }
            }
        }
        Ok(())
    }
}

impl fmt::Display for PolicyDecision {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.storage_kind())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyEvaluation {
    pub policy_id: PolicyId,
    pub principal: PrincipalSnapshot,
    pub evidence: PolicyEvidence,
    pub decision: PolicyDecision,
}

impl PolicyEvaluation {
    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        validate_identifier("policy id", self.policy_id.as_str())?;
        self.principal.validate()?;
        match &self.evidence {
            PolicyEvidence::RefundAmountUsd { amount_cents } => {
                ensure!(*amount_cents > 0, "refund amount must be greater than zero");
            }
            PolicyEvidence::EmployeeOnboarding { .. } => {}
        }
        self.decision.validate()
    }

    pub(crate) fn from_storage(
        policy_id: String,
        principal_json: &str,
        evidence_json: &str,
        decision_json: &str,
    ) -> anyhow::Result<Self> {
        let evaluation = Self {
            policy_id: PolicyId::new(policy_id)?,
            principal: serde_json::from_str(principal_json)
                .context("decode stored principal snapshot")?,
            evidence: serde_json::from_str(evidence_json)
                .context("decode stored policy evidence")?,
            decision: serde_json::from_str(decision_json)
                .context("decode stored policy decision")?,
        };
        evaluation.validate()?;
        Ok(evaluation)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmploymentType {
    Employee,
    Contractor,
}

impl fmt::Display for EmploymentType {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Employee => "employee",
            Self::Contractor => "contractor",
        })
    }
}

impl std::str::FromStr for EmploymentType {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "employee" => Ok(Self::Employee),
            "contractor" => Ok(Self::Contractor),
            _ => anyhow::bail!("unknown employment type `{value}`"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessLevel {
    Standard,
    Admin,
}

impl fmt::Display for AccessLevel {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Standard => "standard",
            Self::Admin => "admin",
        })
    }
}

impl std::str::FromStr for AccessLevel {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "standard" => Ok(Self::Standard),
            "admin" => Ok(Self::Admin),
            _ => anyhow::bail!("unknown access level `{value}`"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefundRequest {
    amount_cents: u64,
}

impl RefundRequest {
    /// Construct typed refund evidence.
    ///
    /// # Errors
    ///
    /// Returns an error when the amount is zero.
    pub fn new(amount_cents: u64) -> anyhow::Result<Self> {
        ensure!(amount_cents > 0, "refund amount must be greater than zero");
        Ok(Self { amount_cents })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnboardingRequest {
    pub employment_type: EmploymentType,
    pub requested_access: AccessLevel,
}

pub struct RefundPolicyV1;

impl RefundPolicyV1 {
    /// Evaluate refund admission before routing or runtime creation.
    ///
    /// # Errors
    ///
    /// Returns an error when the capability references another policy.
    pub fn evaluate(
        capability: &Capability,
        principal: &PrincipalSnapshot,
        request: &RefundRequest,
    ) -> anyhow::Result<PolicyEvaluation> {
        ensure_policy(capability, REFUND_POLICY_V1)?;
        let decision = if !principal.has_authority_for(&capability.id) {
            PolicyDecision::Deny {
                reason: "principal delegation does not authorize this capability".into(),
            }
        } else if principal.has_role("finance-manager") {
            PolicyDecision::Allow {
                reason: "finance-manager may authorize refunds at any amount".into(),
                obligations: Vec::new(),
            }
        } else if principal.has_role("support-agent")
            && request.amount_cents <= REFUND_AUTO_APPROVAL_LIMIT_CENTS
        {
            PolicyDecision::Allow {
                reason: "support-agent refund is within the USD $10,000 automatic limit".into(),
                obligations: Vec::new(),
            }
        } else if principal.has_role("support-agent") {
            PolicyDecision::RequireApproval {
                role: "finance-manager".into(),
                reason: "support-agent refund exceeds the USD $10,000 automatic limit".into(),
            }
        } else {
            PolicyDecision::Deny {
                reason: "principal lacks the support-agent or finance-manager role".into(),
            }
        };
        Ok(PolicyEvaluation {
            policy_id: capability.policy.clone(),
            principal: principal.clone(),
            evidence: PolicyEvidence::RefundAmountUsd {
                amount_cents: request.amount_cents,
            },
            decision,
        })
    }
}

pub struct OnboardingPolicyV1;

impl OnboardingPolicyV1 {
    /// Evaluate employee-onboarding admission and effect obligations.
    ///
    /// # Errors
    ///
    /// Returns an error when the capability references another policy.
    pub fn evaluate(
        capability: &Capability,
        principal: &PrincipalSnapshot,
        request: &OnboardingRequest,
    ) -> anyhow::Result<PolicyEvaluation> {
        ensure_policy(capability, ONBOARDING_POLICY_V1)?;
        let decision = if !principal.has_authority_for(&capability.id) {
            PolicyDecision::Deny {
                reason: "principal delegation does not authorize this capability".into(),
            }
        } else if !principal.has_role("hr-agent") {
            PolicyDecision::Deny {
                reason: "principal lacks the hr-agent role".into(),
            }
        } else if request.requested_access == AccessLevel::Admin {
            PolicyDecision::RequireApproval {
                role: "identity-admin".into(),
                reason: "administrator access requires identity-admin approval".into(),
            }
        } else {
            let obligations = if request.employment_type == EmploymentType::Contractor {
                vec![Obligation::ForbidEffect {
                    effect_id: "github_access".into(),
                }]
            } else {
                Vec::new()
            };
            PolicyDecision::Allow {
                reason: format!(
                    "hr-agent may request standard {} onboarding",
                    request.employment_type
                ),
                obligations,
            }
        };
        Ok(PolicyEvaluation {
            policy_id: capability.policy.clone(),
            principal: principal.clone(),
            evidence: PolicyEvidence::EmployeeOnboarding {
                employment_type: request.employment_type,
                requested_access: request.requested_access,
            },
            decision,
        })
    }
}

fn ensure_policy(capability: &Capability, expected: &str) -> anyhow::Result<()> {
    ensure!(
        capability.policy.as_str() == expected,
        "capability references unsupported policy `{}`; expected `{expected}`",
        capability.policy
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        capability::CapabilityCatalog,
        principal::{
            AssuranceLevel, OrganizationId, Principal, PrincipalContext, PrincipalId,
            PrincipalKind, Role,
        },
    };

    fn principal(id: &str, role: &str) -> PrincipalContext {
        PrincipalContext::new(
            Principal {
                id: PrincipalId::new(id).expect("principal"),
                kind: PrincipalKind::Human,
            },
            OrganizationId::new("acme").expect("organization"),
            [Role::new(role).expect("role")],
            Vec::new(),
            AssuranceLevel::Verified,
        )
        .expect("principal context")
    }

    #[test]
    fn refund_policy_uses_roles_not_actor_names() {
        let catalog = CapabilityCatalog::parse(include_str!(
            "../examples/customer-refund/capabilities.toml"
        ))
        .expect("refund catalog");
        let capability = catalog.capability("refund_customer").expect("capability");
        let evaluation = RefundPolicyV1::evaluate(
            capability,
            &principal("alice", "support-agent"),
            &RefundRequest::new(5_000).expect("request"),
        )
        .expect("evaluation");

        assert!(evaluation.decision.allows_execution());
        assert_eq!(evaluation.principal.actor.id.as_str(), "alice");
    }

    #[test]
    fn refund_policy_denies_an_unscoped_agent_role() {
        let catalog = CapabilityCatalog::parse(include_str!(
            "../examples/customer-refund/capabilities.toml"
        ))
        .expect("refund catalog");
        let capability = catalog.capability("refund_customer").expect("capability");
        let agent = PrincipalContext::new(
            Principal {
                id: PrincipalId::new("refund-agent").expect("principal"),
                kind: PrincipalKind::Agent,
            },
            OrganizationId::new("acme").expect("organization"),
            [Role::new("support-agent").expect("role")],
            Vec::new(),
            AssuranceLevel::Strong,
        )
        .expect("agent");

        let evaluation = RefundPolicyV1::evaluate(
            capability,
            &agent,
            &RefundRequest::new(5_000).expect("request"),
        )
        .expect("evaluation");

        assert!(matches!(evaluation.decision, PolicyDecision::Deny { .. }));
        assert!(evaluation.decision.reason().contains("delegation"));
    }

    #[test]
    fn contractor_policy_forbids_the_github_effect() {
        let catalog = CapabilityCatalog::parse(include_str!(
            "../examples/employee-onboarding/capabilities.toml"
        ))
        .expect("onboarding catalog");
        let capability = catalog
            .capability("employee_onboarding")
            .expect("capability");
        let evaluation = OnboardingPolicyV1::evaluate(
            capability,
            &principal("bob", "hr-agent"),
            &OnboardingRequest {
                employment_type: EmploymentType::Contractor,
                requested_access: AccessLevel::Standard,
            },
        )
        .expect("evaluation");

        assert_eq!(
            evaluation.decision.obligations(),
            &[Obligation::ForbidEffect {
                effect_id: "github_access".into()
            }]
        );
    }
}
