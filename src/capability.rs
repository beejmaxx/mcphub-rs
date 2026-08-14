//! Experimental business-capability metadata layered above MCP tools.

use std::{collections::HashSet, fmt, path::Path, str::FromStr};

use anyhow::{Context, ensure};
use serde::{Deserialize, Deserializer, Serialize};

use crate::policy::PolicyId;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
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

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ServerId(String);

impl ServerId {
    /// Construct a validated MCP server identifier.
    ///
    /// # Errors
    ///
    /// Returns an error when the value is empty, oversized, or contains whitespace.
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

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ToolName(String);

impl ToolName {
    /// Construct a validated MCP tool name.
    ///
    /// # Errors
    ///
    /// Returns an error when the value is empty, oversized, or contains whitespace.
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
#[serde(tag = "protocol", rename_all = "snake_case", deny_unknown_fields)]
pub enum CapabilityImplementation {
    #[serde(rename = "mcp")]
    McpTool { server: ServerId, tool: ToolName },
}

impl CapabilityImplementation {
    pub fn server(&self) -> &ServerId {
        match self {
            Self::McpTool { server, .. } => server,
        }
    }

    pub fn tool(&self) -> &ToolName {
        match self {
            Self::McpTool { tool, .. } => tool,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CapabilityEffect {
    pub id: String,
    pub label: String,
    #[serde(flatten)]
    pub implementation: CapabilityImplementation,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CapabilityEffectDocument {
    id: String,
    label: String,
    protocol: CapabilityProtocol,
    server: ServerId,
    tool: ToolName,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum CapabilityProtocol {
    Mcp,
}

impl<'de> Deserialize<'de> for CapabilityEffect {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let document = CapabilityEffectDocument::deserialize(deserializer)?;
        let implementation = match document.protocol {
            CapabilityProtocol::Mcp => CapabilityImplementation::McpTool {
                server: document.server,
                tool: document.tool,
            },
        };
        Ok(Self {
            id: document.id,
            label: document.label,
            implementation,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capability {
    pub id: CapabilityId,
    pub name: String,
    pub description: String,
    pub owner: Option<String>,
    pub risk: RiskLevel,
    pub policy: Option<PolicyId>,
    #[serde(default, rename = "effect")]
    pub effects: Vec<CapabilityEffect>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityCatalog {
    #[serde(default, rename = "server")]
    pub servers: Vec<McpServer>,
    #[serde(default, rename = "capability")]
    pub capabilities: Vec<Capability>,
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

    fn validate(&self) -> anyhow::Result<()> {
        ensure!(
            !self.servers.is_empty(),
            "catalog must define an MCP server"
        );
        ensure!(
            !self.capabilities.is_empty(),
            "catalog must define a capability"
        );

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

        let mut capability_ids = HashSet::new();
        for capability in &self.capabilities {
            validate_identifier("capability id", capability.id.as_str())?;
            validate_text("capability name", &capability.name)?;
            validate_text("capability description", &capability.description)?;
            if let Some(owner) = &capability.owner {
                validate_text("capability owner", owner)?;
            }
            if let Some(policy) = &capability.policy {
                validate_identifier("policy id", policy.as_str())?;
            }
            ensure!(
                capability_ids.insert(capability.id.as_str()),
                "duplicate capability id `{}`",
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
                    "capability `{}` has duplicate effect id `{}`",
                    capability.id,
                    effect.id
                );
                ensure!(
                    server_ids.contains(effect.implementation.server().as_str()),
                    "capability `{}` references unknown server `{}`",
                    capability.id,
                    effect.implementation.server()
                );
                validate_identifier("tool name", effect.implementation.tool().as_str())?;
            }
        }
        Ok(())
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

fn validate_text(kind: &str, value: &str) -> anyhow::Result<()> {
    ensure!(!value.trim().is_empty(), "{kind} must not be empty");
    ensure!(value.len() <= 1024, "{kind} exceeds 1024 bytes");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_the_customer_refund_catalog() {
        let catalog = CapabilityCatalog::parse(include_str!(
            "../examples/customer-refund/capabilities.toml"
        ))
        .expect("valid customer-refund catalog");

        assert_eq!(catalog.servers.len(), 3);
        let capability = catalog
            .capability("refund_customer")
            .expect("refund capability");
        assert_eq!(capability.effects.len(), 3);
        assert_eq!(capability.risk, RiskLevel::High);
        assert_eq!(
            capability.policy.as_ref().map(PolicyId::as_str),
            Some("refund_policy_v1")
        );

        let encoded = toml::to_string(&catalog).expect("serialize capability catalog");
        assert_eq!(
            CapabilityCatalog::parse(&encoded).expect("parse serialized catalog"),
            catalog
        );
    }

    #[test]
    fn rejects_an_unknown_server_reference() {
        let error = CapabilityCatalog::parse(
            r#"
                [[server]]
                id = "payment"
                name = "Payment MCP"

                [[capability]]
                id = "refund_customer"
                name = "Refund Customer"
                description = "Refund a customer"
                risk = "high"

                [[capability.effect]]
                id = "notify"
                label = "Notify customer"
                protocol = "mcp"
                server = "notification"
                tool = "send_email"
            "#,
        )
        .expect_err("unknown server should fail validation");

        assert!(error.to_string().contains("unknown server `notification`"));
    }
}
