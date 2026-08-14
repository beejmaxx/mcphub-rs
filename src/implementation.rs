//! Execution bindings for versioned capabilities.

use std::{collections::BTreeMap, fmt};

use anyhow::ensure;
use serde::{Deserialize, Deserializer, Serialize};

use crate::capability::{CapabilityId, CapabilityVersion, ServerId, ToolName};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ImplementationId(String);

impl ImplementationId {
    /// Construct a validated implementation identifier.
    ///
    /// # Errors
    ///
    /// Returns an error when the identifier is invalid.
    pub fn new(value: impl Into<String>) -> anyhow::Result<Self> {
        let value = value.into();
        validate_identifier("implementation id", &value)?;
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ImplementationId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AdapterBinding {
    Mcp { server: ServerId, tool: ToolName },
    Duroxide { workflow: String },
    Simulated { fixture: String },
}

impl fmt::Display for AdapterBinding {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Mcp { server, tool } => write!(formatter, "mcp:{server}.{tool}"),
            Self::Duroxide { workflow } => write!(formatter, "duroxide:{workflow}"),
            Self::Simulated { fixture } => write!(formatter, "simulated:{fixture}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "protocol", rename_all = "snake_case", deny_unknown_fields)]
pub enum EffectBinding {
    Mcp { server: ServerId, tool: ToolName },
}

impl EffectBinding {
    pub fn server(&self) -> &ServerId {
        match self {
            Self::Mcp { server, .. } => server,
        }
    }

    pub fn tool(&self) -> &ToolName {
        match self {
            Self::Mcp { tool, .. } => tool,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Eligibility {
    #[serde(flatten)]
    pub attributes: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImplementationEffect {
    pub id: String,
    #[serde(flatten)]
    pub binding: EffectBinding,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImplementationEffectDocument {
    id: String,
    protocol: EffectProtocol,
    server: ServerId,
    tool: ToolName,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum EffectProtocol {
    Mcp,
}

impl<'de> Deserialize<'de> for ImplementationEffect {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let document = ImplementationEffectDocument::deserialize(deserializer)?;
        let binding = match document.protocol {
            EffectProtocol::Mcp => EffectBinding::Mcp {
                server: document.server,
                tool: document.tool,
            },
        };
        Ok(Self {
            id: document.id,
            binding,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImplementationBinding {
    pub id: ImplementationId,
    pub capability: CapabilityId,
    pub capability_version: CapabilityVersion,
    pub priority: u32,
    #[serde(default)]
    pub eligibility: Eligibility,
    pub adapter: AdapterBinding,
    #[serde(default, rename = "effect")]
    pub effects: Vec<ImplementationEffect>,
}

impl ImplementationBinding {
    pub fn has_effect(&self, effect_id: &str) -> bool {
        self.effects.iter().any(|effect| effect.id == effect_id)
    }

    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        validate_identifier("implementation id", self.id.as_str())?;
        ensure!(
            self.capability_version.get() > 0,
            "capability version must be positive"
        );
        ensure!(
            self.priority > 0,
            "implementation priority must be positive"
        );
        match &self.adapter {
            AdapterBinding::Mcp { .. } => {}
            AdapterBinding::Duroxide { workflow } => validate_identifier("workflow", workflow)?,
            AdapterBinding::Simulated { fixture } => validate_identifier("fixture", fixture)?,
        }
        for (key, values) in &self.eligibility.attributes {
            validate_identifier("eligibility attribute", key)?;
            ensure!(!values.is_empty(), "eligibility `{key}` must have a value");
            for value in values {
                validate_identifier("eligibility value", value)?;
            }
        }
        let mut effect_ids = std::collections::HashSet::new();
        for effect in &self.effects {
            validate_identifier("implementation effect", &effect.id)?;
            ensure!(
                effect_ids.insert(effect.id.as_str()),
                "implementation `{}` has duplicate effect `{}`",
                self.id,
                effect.id
            );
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
