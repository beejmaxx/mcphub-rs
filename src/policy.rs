//! Typed policy experiment for capability execution.

use std::fmt;

use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};

use crate::capability::Capability;

pub const REFUND_POLICY_V1: &str = "refund_policy_v1";
pub const REFUND_AUTO_APPROVAL_LIMIT_CENTS: u64 = 1_000_000;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PolicyId(String);

impl PolicyId {
    /// Construct a validated policy identifier.
    ///
    /// # Errors
    ///
    /// Returns an error when the identifier is empty, oversized, or contains whitespace.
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

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PrincipalId(String);

impl PrincipalId {
    /// Construct a validated principal identifier.
    ///
    /// # Errors
    ///
    /// Returns an error when the identifier is empty, oversized, or contains whitespace.
    pub fn new(value: impl Into<String>) -> anyhow::Result<Self> {
        let value = value.into();
        validate_identifier("principal id", &value)?;
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PrincipalId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PolicyEvidence {
    RefundAmountUsd { amount_cents: u64 },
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
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyDecision {
    Allow { reason: String },
    Deny { reason: String },
    RequireApproval { role: String, reason: String },
}

impl PolicyDecision {
    pub fn allows_execution(&self) -> bool {
        matches!(self, Self::Allow { .. })
    }

    pub fn reason(&self) -> &str {
        match self {
            Self::Allow { reason }
            | Self::Deny { reason }
            | Self::RequireApproval { reason, .. } => reason,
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

    pub(crate) fn from_storage(
        kind: &str,
        reason: String,
        approval_role: Option<String>,
    ) -> anyhow::Result<Self> {
        ensure!(!reason.trim().is_empty(), "stored policy reason is empty");
        match (kind, approval_role) {
            ("allow", None) => Ok(Self::Allow { reason }),
            ("deny", None) => Ok(Self::Deny { reason }),
            ("require_approval", Some(role)) if !role.trim().is_empty() => {
                validate_identifier("approval role", &role)?;
                Ok(Self::RequireApproval { role, reason })
            }
            ("allow" | "deny", Some(_)) => {
                anyhow::bail!("stored `{kind}` decision unexpectedly has an approval role")
            }
            ("require_approval", None) => {
                anyhow::bail!("stored approval decision is missing its role")
            }
            (kind, _) => anyhow::bail!("unknown stored policy decision `{kind}`"),
        }
    }
}

impl fmt::Display for PolicyDecision {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.storage_kind())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyEvaluation {
    pub policy_id: PolicyId,
    pub principal: PrincipalId,
    pub evidence: PolicyEvidence,
    pub decision: PolicyDecision,
}

impl PolicyEvaluation {
    pub(crate) fn from_storage(
        policy_id: String,
        principal: String,
        evidence_json: &str,
        decision: &str,
        reason: String,
        approval_role: Option<String>,
    ) -> anyhow::Result<Self> {
        let evidence: PolicyEvidence =
            serde_json::from_str(evidence_json).context("decode stored policy evidence")?;
        match &evidence {
            PolicyEvidence::RefundAmountUsd { amount_cents } => {
                ensure!(
                    *amount_cents > 0,
                    "stored refund amount must be greater than zero"
                );
            }
        }
        Ok(Self {
            policy_id: PolicyId::new(policy_id)?,
            principal: PrincipalId::new(principal)?,
            evidence,
            decision: PolicyDecision::from_storage(decision, reason, approval_role)?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefundRequest {
    principal: PrincipalId,
    amount_cents: u64,
}

impl RefundRequest {
    /// Construct a typed refund policy request.
    ///
    /// # Errors
    ///
    /// Returns an error when the principal is invalid or the amount is zero.
    pub fn new(principal: impl Into<String>, amount_cents: u64) -> anyhow::Result<Self> {
        ensure!(amount_cents > 0, "refund amount must be greater than zero");
        Ok(Self {
            principal: PrincipalId::new(principal)?,
            amount_cents,
        })
    }
}

/// The single typed policy used by the customer-refund experiment.
pub struct RefundPolicyV1;

impl RefundPolicyV1 {
    /// Evaluate the refund request before any durable runtime is opened.
    ///
    /// # Errors
    ///
    /// Returns an error when the capability does not reference `refund_policy_v1`.
    pub fn evaluate(
        capability: &Capability,
        request: &RefundRequest,
    ) -> anyhow::Result<PolicyEvaluation> {
        let policy_id = capability
            .policy
            .as_ref()
            .context("refund capability does not declare a policy")?;
        ensure!(
            policy_id.as_str() == REFUND_POLICY_V1,
            "refund capability references unsupported policy `{policy_id}`"
        );

        let decision = match request.principal.as_str() {
            "finance-manager" => PolicyDecision::Allow {
                reason: "finance-manager may authorize refunds at any amount".into(),
            },
            "support-agent" if request.amount_cents <= REFUND_AUTO_APPROVAL_LIMIT_CENTS => {
                PolicyDecision::Allow {
                    reason: "support-agent refund is within the USD $10,000 automatic limit".into(),
                }
            }
            "support-agent" => PolicyDecision::RequireApproval {
                role: "finance-manager".into(),
                reason: "support-agent refund exceeds the USD $10,000 automatic limit".into(),
            },
            _ => PolicyDecision::Deny {
                reason: "principal is not authorized to request customer refunds".into(),
            },
        };

        Ok(PolicyEvaluation {
            policy_id: policy_id.clone(),
            principal: request.principal.clone(),
            evidence: PolicyEvidence::RefundAmountUsd {
                amount_cents: request.amount_cents,
            },
            decision,
        })
    }
}

fn validate_identifier(kind: &str, value: &str) -> anyhow::Result<()> {
    ensure!(!value.is_empty(), "{kind} must not be empty");
    ensure!(value.len() <= 128, "{kind} exceeds 128 bytes");
    ensure!(
        value.trim() == value,
        "{kind} must not have outer whitespace"
    );
    ensure!(
        value
            .chars()
            .all(|character| !character.is_control() && !character.is_whitespace()),
        "{kind} must not contain whitespace or control characters"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::CapabilityCatalog;

    fn refund_capability() -> Capability {
        CapabilityCatalog::parse(include_str!(
            "../examples/customer-refund/capabilities.toml"
        ))
        .expect("valid customer-refund catalog")
        .capability("refund_customer")
        .expect("refund capability")
        .clone()
    }

    #[test]
    fn allows_a_support_refund_at_the_limit() {
        let request = RefundRequest::new("support-agent", REFUND_AUTO_APPROVAL_LIMIT_CENTS)
            .expect("refund request");
        let evaluation = RefundPolicyV1::evaluate(&refund_capability(), &request)
            .expect("evaluate refund policy");

        assert!(evaluation.decision.allows_execution());
    }

    #[test]
    fn requires_finance_approval_for_a_large_support_refund() {
        let request = RefundRequest::new("support-agent", 5_000_000).expect("refund request");
        let evaluation = RefundPolicyV1::evaluate(&refund_capability(), &request)
            .expect("evaluate refund policy");

        assert_eq!(evaluation.decision.approval_role(), Some("finance-manager"));
        assert!(!evaluation.decision.allows_execution());
    }

    #[test]
    fn denies_an_unrecognized_principal() {
        let request = RefundRequest::new("anonymous-agent", 5_000).expect("refund request");
        let evaluation = RefundPolicyV1::evaluate(&refund_capability(), &request)
            .expect("evaluate refund policy");

        assert!(matches!(evaluation.decision, PolicyDecision::Deny { .. }));
    }
}
