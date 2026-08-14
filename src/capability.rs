//! Versioned business-capability registry for the control-plane experiment.

use std::{collections::HashSet, fmt, path::Path, str::FromStr};

use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};

use crate::{
    implementation::{AdapterBinding, ImplementationBinding, ImplementationId},
    policy::PolicyId,
};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CapabilityId(String);

impl CapabilityId {
    /// Construct a validated capability identifier.
    ///
    /// # Errors
    ///
    /// Returns an error when the value is empty, oversized, or contains whitespace.
    pub fn new(value: impl Into<String>) -> anyhow::Result<Self> {
        let value = value.into();
        validate_identifier("capability id", &value)?;
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CapabilityId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CapabilityVersion(u32);

impl CapabilityVersion {
    /// Construct a positive capability version.
    ///
    /// # Errors
    ///
    /// Returns an error for version zero.
    pub fn new(value: u32) -> anyhow::Result<Self> {
        ensure!(value > 0, "capability version must be positive");
        Ok(Self(value))
    }

    pub fn get(self) -> u32 {
        self.0
    }
}

impl fmt::Display for CapabilityVersion {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ServerId(String);

impl ServerId {
    /// Construct a validated MCP server identifier.
    ///
    /// # Errors
    ///
    /// Returns an error when the value is invalid.
    pub fn new(value: impl Into<String>) -> anyhow::Result<Self> {
        let value = value.into();
        validate_identifier("server id", &value)?;
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ServerId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ToolName(String);

impl ToolName {
    /// Construct a validated MCP tool name.
    ///
    /// # Errors
    ///
    /// Returns an error when the value is invalid.
    pub fn new(value: impl Into<String>) -> anyhow::Result<Self> {
        let value = value.into();
        validate_identifier("tool name", &value)?;
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ToolName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskLevel {
    Low,
    Medium,
    High,
    Critical,
}

impl fmt::Display for RiskLevel {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Critical => "critical",
        })
    }
}

impl FromStr for RiskLevel {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "low" => Ok(Self::Low),
            "medium" => Ok(Self::Medium),
            "high" => Ok(Self::High),
            "critical" => Ok(Self::Critical),
            _ => anyhow::bail!("unknown risk level `{value}`"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpServer {
    pub id: ServerId,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityEffect {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub conditional: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capability {
    pub id: CapabilityId,
    pub version: CapabilityVersion,
    pub name: String,
    pub description: String,
    pub owner: Option<String>,
    pub risk: RiskLevel,
    pub policy: PolicyId,
    pub implementations: Vec<ImplementationId>,
    #[serde(default, rename = "effect")]
    pub effects: Vec<CapabilityEffect>,
}

impl Capability {
    pub fn effect(&self, id: &str) -> Option<&CapabilityEffect> {
        self.effects.iter().find(|effect| effect.id == id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityCatalog {
    #[serde(default, rename = "server")]
    pub servers: Vec<McpServer>,
    #[serde(default, rename = "capability")]
    pub capabilities: Vec<Capability>,
    #[serde(default, rename = "implementation")]
    pub implementations: Vec<ImplementationBinding>,
}

impl CapabilityCatalog {
    /// Load and validate a capability catalog from TOML.
    ///
    /// # Errors
    ///
    /// Returns an error when the file cannot be read, decoded, or validated.
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let source = std::fs::read_to_string(path)
            .with_context(|| format!("read capability catalog {}", path.display()))?;
        Self::parse(&source).with_context(|| format!("parse capability catalog {}", path.display()))
    }

    /// Parse and validate a capability catalog from TOML text.
    ///
    /// # Errors
    ///
    /// Returns an error when the document cannot be decoded or is inconsistent.
    pub fn parse(source: &str) -> anyhow::Result<Self> {
        let catalog: Self = toml::from_str(source).context("decode capability TOML")?;
        catalog.validate()?;
        Ok(catalog)
    }

    pub fn capability(&self, id: &str) -> Option<&Capability> {
        self.capabilities
            .iter()
            .find(|capability| capability.id.as_str() == id)
    }

    pub fn implementation(&self, id: &ImplementationId) -> Option<&ImplementationBinding> {
        self.implementations
            .iter()
            .find(|implementation| implementation.id == *id)
    }

    pub fn implementations_for<'a>(
        &'a self,
        capability: &'a Capability,
    ) -> impl Iterator<Item = &'a ImplementationBinding> + 'a {
        capability
            .implementations
            .iter()
            .filter_map(|id| self.implementation(id))
    }

    fn validate(&self) -> anyhow::Result<()> {
        ensure!(
            !self.servers.is_empty(),
            "catalog must define an MCP server"
        );
        ensure!(
            !self.capabilities.is_empty(),
            "catalog must define a capability"
        );
        ensure!(
            !self.implementations.is_empty(),
            "catalog must define an implementation"
        );

        let server_ids = self.validate_servers()?;
        self.validate_implementations(&server_ids)?;
        let capability_ids = self.validate_capabilities()?;
        for implementation in &self.implementations {
            ensure!(
                capability_ids.contains(implementation.capability.as_str()),
                "implementation `{}` targets unknown capability `{}`",
                implementation.id,
                implementation.capability
            );
            let capability = self
                .capability(implementation.capability.as_str())
                .context("validated capability disappeared from catalog")?;
            ensure!(
                capability.implementations.contains(&implementation.id),
                "implementation `{}` is not referenced by capability `{}`",
                implementation.id,
                implementation.capability
            );
        }
        Ok(())
    }

    fn validate_servers(&self) -> anyhow::Result<HashSet<&str>> {
        let mut server_ids = HashSet::new();
        for server in &self.servers {
            validate_identifier("server id", server.id.as_str())?;
            validate_text("server name", &server.name)?;
            ensure!(
                server_ids.insert(server.id.as_str()),
                "duplicate server id `{}`",
                server.id
            );
        }
        Ok(server_ids)
    }

    fn validate_implementations(&self, server_ids: &HashSet<&str>) -> anyhow::Result<()> {
        let mut implementation_ids = HashSet::new();
        for implementation in &self.implementations {
            implementation.validate()?;
            ensure!(
                implementation_ids.insert(implementation.id.as_str()),
                "duplicate implementation id `{}`",
                implementation.id
            );
            if let AdapterBinding::Mcp { server, tool } = &implementation.adapter {
                ensure!(
                    server_ids.contains(server.as_str()),
                    "implementation `{}` references unknown adapter server `{server}`",
                    implementation.id
                );
                validate_identifier("adapter tool", tool.as_str())?;
            }
            for effect in &implementation.effects {
                ensure!(
                    server_ids.contains(effect.binding.server().as_str()),
                    "implementation `{}` references unknown effect server `{}`",
                    implementation.id,
                    effect.binding.server()
                );
            }
        }
        Ok(())
    }

    fn validate_capabilities(&self) -> anyhow::Result<HashSet<&str>> {
        let mut capability_ids = HashSet::new();
        for capability in &self.capabilities {
            validate_identifier("capability id", capability.id.as_str())?;
            ensure!(
                capability.version.get() > 0,
                "capability version must be positive"
            );
            validate_text("capability name", &capability.name)?;
            validate_text("capability description", &capability.description)?;
            if let Some(owner) = &capability.owner {
                validate_text("capability owner", owner)?;
            }
            validate_identifier("policy id", capability.policy.as_str())?;
            ensure!(
                capability_ids.insert(capability.id.as_str()),
                "duplicate capability id `{}`",
                capability.id
            );
            ensure!(
                !capability.implementations.is_empty(),
                "capability `{}` must declare an implementation",
                capability.id
            );
            ensure!(
                !capability.effects.is_empty(),
                "capability `{}` must declare an effect",
                capability.id
            );

            let mut effect_ids = HashSet::new();
            for effect in &capability.effects {
                validate_identifier("effect id", &effect.id)?;
                validate_text("effect label", &effect.label)?;
                ensure!(
                    effect_ids.insert(effect.id.as_str()),
                    "capability `{}` has duplicate effect `{}`",
                    capability.id,
                    effect.id
                );
            }

            let mut referenced = HashSet::new();
            for implementation_id in &capability.implementations {
                ensure!(
                    referenced.insert(implementation_id.as_str()),
                    "capability `{}` repeats implementation `{implementation_id}`",
                    capability.id
                );
                let implementation = self.implementation(implementation_id).with_context(|| {
                    format!(
                        "capability `{}` references unknown implementation `{implementation_id}`",
                        capability.id
                    )
                })?;
                ensure!(
                    implementation.capability == capability.id
                        && implementation.capability_version == capability.version,
                    "implementation `{implementation_id}` targets a different capability version"
                );
                for effect in &implementation.effects {
                    ensure!(
                        effect_ids.contains(effect.id.as_str()),
                        "implementation `{implementation_id}` declares unknown effect `{}`",
                        effect.id
                    );
                }
                for required in capability
                    .effects
                    .iter()
                    .filter(|effect| !effect.conditional)
                {
                    ensure!(
                        implementation.has_effect(&required.id),
                        "implementation `{implementation_id}` omits required effect `{}`",
                        required.id
                    );
                }
            }
        }
        Ok(capability_ids)
    }
}

pub(crate) fn validate_identifier(kind: &str, value: &str) -> anyhow::Result<()> {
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

fn validate_text(kind: &str, value: &str) -> anyhow::Result<()> {
    ensure!(!value.trim().is_empty(), "{kind} must not be empty");
    ensure!(value.len() <= 1024, "{kind} exceeds 1024 bytes");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_the_multi_implementation_refund_catalog() {
        let catalog = CapabilityCatalog::parse(include_str!(
            "../examples/customer-refund/capabilities.toml"
        ))
        .expect("valid customer-refund catalog");

        let capability = catalog
            .capability("refund_customer")
            .expect("refund capability");
        assert_eq!(capability.version.get(), 1);
        assert_eq!(capability.implementations.len(), 3);
        assert_eq!(capability.policy.as_str(), "refund_policy_v1");
        assert_eq!(catalog.implementations_for(capability).count(), 3);

        let encoded = toml::to_string(&catalog).expect("serialize capability catalog");
        assert_eq!(
            CapabilityCatalog::parse(&encoded).expect("parse serialized catalog"),
            catalog
        );
    }

    #[test]
    fn rejects_an_implementation_that_omits_a_required_effect() {
        let source = include_str!("../examples/customer-refund/capabilities.toml");
        let source = source.replacen(
            "[[implementation.effect]]\nid = \"notify_customer\"",
            "[[implementation.effect]]\nid = \"unknown_effect\"",
            1,
        );
        let error = CapabilityCatalog::parse(&source)
            .expect_err("implementation with inconsistent effects must fail");

        assert!(
            error.to_string().contains("unknown effect")
                || error.to_string().contains("omits required effect")
        );
    }
}
