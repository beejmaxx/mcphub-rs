//! Principal authority snapshots for capability requests.

use std::{collections::BTreeSet, fmt};

use anyhow::ensure;
use serde::{Deserialize, Serialize};

use crate::capability::CapabilityId;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PrincipalId(String);

impl PrincipalId {
    /// Construct a validated principal identifier.
    ///
    /// # Errors
    ///
    /// Returns an error when the value is empty, oversized, or contains whitespace.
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

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OrganizationId(String);

impl OrganizationId {
    /// Construct a validated organization identifier.
    ///
    /// # Errors
    ///
    /// Returns an error when the value is invalid.
    pub fn new(value: impl Into<String>) -> anyhow::Result<Self> {
        let value = value.into();
        validate_identifier("organization id", &value)?;
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for OrganizationId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Role(String);

impl Role {
    /// Construct a validated role identifier.
    ///
    /// # Errors
    ///
    /// Returns an error when the value is invalid.
    pub fn new(value: impl Into<String>) -> anyhow::Result<Self> {
        let value = value.into();
        validate_identifier("role", &value)?;
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Role {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrincipalKind {
    Human,
    Service,
    Agent,
}

impl fmt::Display for PrincipalKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Human => "human",
            Self::Service => "service",
            Self::Agent => "agent",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssuranceLevel {
    Unverified,
    Verified,
    Strong,
}

impl fmt::Display for AssuranceLevel {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Unverified => "unverified",
            Self::Verified => "verified",
            Self::Strong => "strong",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Principal {
    pub id: PrincipalId,
    pub kind: PrincipalKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Delegation {
    pub from: PrincipalId,
    pub to: PrincipalId,
    pub capabilities: BTreeSet<CapabilityId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrincipalContext {
    pub actor: Principal,
    pub organization: OrganizationId,
    pub roles: BTreeSet<Role>,
    pub delegation_chain: Vec<Delegation>,
    pub assurance: AssuranceLevel,
}

pub type PrincipalSnapshot = PrincipalContext;

impl PrincipalContext {
    /// Construct the authority context used by one capability request.
    ///
    /// # Errors
    ///
    /// Returns an error when no role is supplied or a delegation chain is inconsistent.
    pub fn new(
        actor: Principal,
        organization: OrganizationId,
        roles: impl IntoIterator<Item = Role>,
        delegation_chain: Vec<Delegation>,
        assurance: AssuranceLevel,
    ) -> anyhow::Result<Self> {
        let context = Self {
            actor,
            organization,
            roles: roles.into_iter().collect(),
            delegation_chain,
            assurance,
        };
        context.validate()?;
        Ok(context)
    }

    pub fn has_role(&self, role: &str) -> bool {
        self.roles
            .iter()
            .any(|candidate| candidate.as_str() == role)
    }

    pub fn has_authority_for(&self, capability: &CapabilityId) -> bool {
        if self.delegation_chain.is_empty() {
            return self.actor.kind != PrincipalKind::Agent;
        }
        self.delegation_chain
            .iter()
            .all(|delegation| delegation.capabilities.contains(capability))
    }

    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        validate_identifier("principal id", self.actor.id.as_str())?;
        validate_identifier("organization id", self.organization.as_str())?;
        ensure!(
            !self.roles.is_empty(),
            "principal must have at least one role"
        );
        for role in &self.roles {
            validate_identifier("role", role.as_str())?;
        }
        for (index, delegation) in self.delegation_chain.iter().enumerate() {
            validate_identifier("delegating principal", delegation.from.as_str())?;
            validate_identifier("delegated principal", delegation.to.as_str())?;
            ensure!(
                !delegation.capabilities.is_empty(),
                "delegation {index} must scope at least one capability"
            );
            if index == 0 {
                ensure!(
                    delegation.to == self.actor.id,
                    "first delegation must delegate to the acting principal"
                );
            } else {
                ensure!(
                    self.delegation_chain[index - 1].from == delegation.to,
                    "delegation chain is not contiguous"
                );
            }
        }
        Ok(())
    }
}

fn validate_identifier(kind: &str, value: &str) -> anyhow::Result<()> {
    ensure!(!value.is_empty(), "{kind} must not be empty");
    ensure!(value.len() <= 128, "{kind} exceeds 128 bytes");
    ensure!(value.trim() == value, "{kind} has outer whitespace");
    ensure!(
        value
            .chars()
            .all(|character| !character.is_control() && !character.is_whitespace()),
        "{kind} contains whitespace or control characters"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn principal_requires_authority_roles() {
        let error = PrincipalContext::new(
            Principal {
                id: PrincipalId::new("agent-17").expect("principal id"),
                kind: PrincipalKind::Agent,
            },
            OrganizationId::new("acme").expect("organization"),
            [],
            Vec::new(),
            AssuranceLevel::Verified,
        )
        .expect_err("role-free principal must be rejected");

        assert!(error.to_string().contains("at least one role"));
    }

    #[test]
    fn an_agent_requires_a_capability_scoped_delegation() {
        let capability = CapabilityId::new("refund_customer").expect("capability");
        let agent = PrincipalContext::new(
            Principal {
                id: PrincipalId::new("refund-agent").expect("principal id"),
                kind: PrincipalKind::Agent,
            },
            OrganizationId::new("acme").expect("organization"),
            [Role::new("support-agent").expect("role")],
            Vec::new(),
            AssuranceLevel::Strong,
        )
        .expect("agent context");

        assert!(!agent.has_authority_for(&capability));
    }
}
