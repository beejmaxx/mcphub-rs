//! SQLite-backed control-plane execution ledger.

use std::{fmt, path::Path, str::FromStr, time::Duration};

use anyhow::{Context, ensure};
use rusqlite::{Connection, OptionalExtension, params};

use crate::{
    capability::{Capability, CapabilityId, CapabilityVersion, RiskLevel, ServerId, ToolName},
    implementation::{ImplementationBinding, ImplementationId},
    policy::{PolicyDecision, PolicyEvaluation, PolicyEvidence},
    principal::PrincipalSnapshot,
    routing::{CandidateEvaluation, RoutingContext, RoutingOutcome, RoutingRecord},
};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ExecutionId(String);

impl ExecutionId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ExecutionId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionStatus {
    Received,
    AwaitingApproval,
    Denied,
    Admitted,
    Delegated,
    Completed,
    Failed,
}

impl fmt::Display for ExecutionStatus {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Received => "received",
            Self::AwaitingApproval => "awaiting_approval",
            Self::Denied => "denied",
            Self::Admitted => "admitted",
            Self::Delegated => "delegated",
            Self::Completed => "completed",
            Self::Failed => "failed",
        })
    }
}

impl FromStr for ExecutionStatus {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "received" => Ok(Self::Received),
            "awaiting_approval" => Ok(Self::AwaitingApproval),
            "denied" => Ok(Self::Denied),
            "admitted" => Ok(Self::Admitted),
            "delegated" => Ok(Self::Delegated),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            _ => anyhow::bail!("unknown execution status `{value}`"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectStatus {
    Pending,
    Running,
    Completed,
    Failed,
}

impl fmt::Display for EffectStatus {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
        })
    }
}

impl FromStr for EffectStatus {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "pending" => Ok(Self::Pending),
            "running" => Ok(Self::Running),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            _ => anyhow::bail!("unknown effect status `{value}`"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecutionBackend {
    NotStarted,
    Simulated,
    Duroxide { instance_id: String },
}

impl ExecutionBackend {
    fn storage_parts(&self) -> (&'static str, Option<&str>) {
        match self {
            Self::NotStarted => ("not_started", None),
            Self::Simulated => ("simulated", None),
            Self::Duroxide { instance_id } => ("duroxide", Some(instance_id)),
        }
    }

    fn from_storage(kind: &str, execution_id: Option<String>) -> anyhow::Result<Self> {
        match (kind, execution_id) {
            ("not_started", None) => Ok(Self::NotStarted),
            ("simulated", None) => Ok(Self::Simulated),
            ("duroxide", Some(instance_id)) if !instance_id.is_empty() => {
                Ok(Self::Duroxide { instance_id })
            }
            ("not_started" | "simulated", Some(_)) => {
                anyhow::bail!("`{kind}` execution unexpectedly has a runtime id")
            }
            ("duroxide", None) => anyhow::bail!("Duroxide execution is missing its instance id"),
            (kind, _) => anyhow::bail!("unknown execution backend `{kind}`"),
        }
    }
}

impl fmt::Display for ExecutionBackend {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotStarted => formatter.write_str("not-started"),
            Self::Simulated => formatter.write_str("simulated"),
            Self::Duroxide { instance_id } => write!(formatter, "duroxide:{instance_id}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionRecord {
    pub sequence: usize,
    pub evaluated_at: String,
    pub evaluation: PolicyEvaluation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionEffect {
    pub id: String,
    pub ordinal: usize,
    pub label: String,
    pub server: ServerId,
    pub tool: ToolName,
    pub status: EffectStatus,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Execution {
    pub id: ExecutionId,
    pub capability_id: CapabilityId,
    pub capability_version: CapabilityVersion,
    pub capability_name: String,
    pub description: String,
    pub owner: Option<String>,
    pub risk: RiskLevel,
    pub principal: Option<PrincipalSnapshot>,
    pub implementation_id: Option<ImplementationId>,
    pub backend: ExecutionBackend,
    pub status: ExecutionStatus,
    pub started_at: String,
    pub completed_at: Option<String>,
    pub error: Option<String>,
    pub decisions: Vec<DecisionRecord>,
    pub routing: Option<RoutingRecord>,
    pub effects: Vec<ExecutionEffect>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionSummary {
    pub id: ExecutionId,
    pub capability_id: CapabilityId,
    pub capability_version: CapabilityVersion,
    pub implementation_id: Option<ImplementationId>,
    pub backend: ExecutionBackend,
    pub status: ExecutionStatus,
    pub started_at: String,
}

pub struct ExecutionStore {
    connection: Connection,
}

impl ExecutionStore {
    /// Open or create a `SQLite` execution store.
    ///
    /// # Errors
    ///
    /// Returns an error when `SQLite` cannot open, migrate, or validate the database.
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let connection = Connection::open(path)
            .with_context(|| format!("open execution database {}", path.display()))?;
        Self::initialize(connection)
    }

    /// Create a transient `SQLite` execution store.
    ///
    /// # Errors
    ///
    /// Returns an error when `SQLite` cannot initialize the database.
    pub fn open_in_memory() -> anyhow::Result<Self> {
        Self::initialize(Connection::open_in_memory().context("open in-memory database")?)
    }

    fn initialize(connection: Connection) -> anyhow::Result<Self> {
        connection
            .busy_timeout(Duration::from_secs(2))
            .context("configure SQLite busy timeout")?;
        connection
            .execute_batch("PRAGMA foreign_keys = ON;")
            .context("enable SQLite foreign keys")?;
        let version: i64 = connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .context("read schema version")?;
        match version {
            0 => create_schema_4(&connection)?,
            1 => {
                migrate_schema_1_to_2(&connection)?;
                migrate_schema_2_to_3(&connection)?;
                migrate_schema_3_to_4(&connection)?;
            }
            2 => {
                migrate_schema_2_to_3(&connection)?;
                migrate_schema_3_to_4(&connection)?;
            }
            3 => migrate_schema_3_to_4(&connection)?,
            4 => {}
            version => anyhow::bail!("execution database schema {version} is newer than 4"),
        }
        let violations: i64 = connection
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })
            .context("check execution database foreign keys")?;
        ensure!(
            violations == 0,
            "execution database has foreign-key violations"
        );
        Ok(Self { connection })
    }

    /// Create a request record and append its initial policy decision.
    ///
    /// # Errors
    ///
    /// Returns an error when the policy does not match the capability or persistence fails.
    pub fn record_policy_evaluation(
        &mut self,
        capability: &Capability,
        policy: &PolicyEvaluation,
    ) -> anyhow::Result<ExecutionId> {
        ensure!(
            capability.policy == policy.policy_id,
            "policy evaluation does not match capability policy"
        );
        policy.validate()?;
        let status = match policy.decision {
            PolicyDecision::Allow { .. } => ExecutionStatus::Received,
            PolicyDecision::Deny { .. } => ExecutionStatus::Denied,
            PolicyDecision::RequireApproval { .. } => ExecutionStatus::AwaitingApproval,
        };
        let id = ExecutionId(format!("exec_{}", uuid::Uuid::new_v4().simple()));
        let started_at = now_timestamp();
        let completed_at = (status == ExecutionStatus::Denied).then_some(started_at.clone());
        let principal_json = encode_bounded("principal snapshot", &policy.principal, 16_384)?;
        let transaction = self
            .connection
            .transaction()
            .context("start request transaction")?;
        transaction
            .execute(
                r"
                INSERT INTO executions (
                    id, capability_id, capability_version, capability_name, description,
                    owner, risk, principal_json, implementation_id, backend,
                    backend_execution_id, status, started_at, completed_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL, 'not_started',
                          NULL, ?9, ?10, ?11)
                ",
                params![
                    id.as_str(),
                    capability.id.as_str(),
                    i64::from(capability.version.get()),
                    capability.name,
                    capability.description,
                    capability.owner,
                    capability.risk.to_string(),
                    principal_json,
                    status.to_string(),
                    started_at,
                    completed_at,
                ],
            )
            .context("insert capability request")?;
        insert_decision(&transaction, &id, 0, &started_at, policy)?;
        transaction.commit().context("commit capability request")?;
        Ok(id)
    }

    /// Append a later policy decision without mutating prior evidence.
    ///
    /// # Errors
    ///
    /// Returns an error unless the execution is awaiting approval and the policy matches.
    pub fn append_policy_evaluation(
        &mut self,
        execution: &ExecutionId,
        capability: &Capability,
        policy: &PolicyEvaluation,
    ) -> anyhow::Result<()> {
        ensure!(
            capability.policy == policy.policy_id,
            "policy evaluation does not match capability policy"
        );
        policy.validate()?;
        let transaction = self
            .connection
            .transaction()
            .context("start decision transaction")?;
        let (status, stored_capability, stored_version, evidence_json): (
            String,
            String,
            i64,
            String,
        ) = transaction
            .query_row(
                r"
                SELECT e.status, e.capability_id, e.capability_version, p.evidence_json
                FROM executions e
                JOIN execution_policy_decisions p ON p.execution_id = e.id
                WHERE e.id = ?1
                ORDER BY p.sequence DESC
                LIMIT 1
                ",
                [execution.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .context("load approval-gated execution")?;
        ensure!(
            status == "awaiting_approval",
            "execution is not awaiting approval"
        );
        ensure!(
            stored_capability == capability.id.as_str(),
            "capability does not match execution"
        );
        ensure!(
            stored_version == i64::from(capability.version.get()),
            "capability version does not match execution"
        );
        let stored_evidence: PolicyEvidence =
            serde_json::from_str(&evidence_json).context("decode prior policy evidence")?;
        ensure!(
            stored_evidence == policy.evidence,
            "appended decision changes the original request evidence"
        );
        let sequence: i64 = transaction
            .query_row(
                "SELECT COALESCE(MAX(sequence), -1) + 1 FROM execution_policy_decisions WHERE execution_id = ?1",
                [execution.as_str()],
                |row| row.get(0),
            )
            .context("allocate policy decision sequence")?;
        let next_status = match policy.decision {
            PolicyDecision::Allow { .. } => ExecutionStatus::Received,
            PolicyDecision::Deny { .. } => ExecutionStatus::Denied,
            PolicyDecision::RequireApproval { .. } => ExecutionStatus::AwaitingApproval,
        };
        let evaluated_at = now_timestamp();
        insert_decision(
            &transaction,
            execution,
            usize::try_from(sequence).context("negative policy sequence")?,
            &evaluated_at,
            policy,
        )?;
        let completed_at = (next_status == ExecutionStatus::Denied).then_some(evaluated_at);
        transaction
            .execute(
                "UPDATE executions SET status = ?2, completed_at = ?3 WHERE id = ?1",
                params![execution.as_str(), next_status.to_string(), completed_at],
            )
            .context("apply appended policy decision")?;
        transaction
            .commit()
            .context("commit appended policy decision")?;
        Ok(())
    }

    /// Persist the complete routing explanation and transition to admitted or failed.
    ///
    /// # Errors
    ///
    /// Returns an error when routing was already recorded or state is inconsistent.
    pub fn record_routing(
        &mut self,
        execution: &ExecutionId,
        capability: &Capability,
        record: &RoutingRecord,
    ) -> anyhow::Result<()> {
        record.validate()?;
        let context_json = encode_bounded("routing context", &record.context, 16_384)?;
        let candidates_json = encode_bounded("routing candidates", &record.candidates, 65_536)?;
        let transaction = self
            .connection
            .transaction()
            .context("start routing transaction")?;
        let (status, stored_capability, stored_version): (String, String, i64) = transaction
            .query_row(
                "SELECT status, capability_id, capability_version FROM executions WHERE id = ?1",
                [execution.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .context("load routable execution")?;
        ensure!(status == "received", "execution is not ready for routing");
        ensure!(
            stored_capability == capability.id.as_str()
                && stored_version == i64::from(capability.version.get()),
            "routing capability does not match execution"
        );
        let (next_status, completed_at, error) = match record.outcome {
            RoutingOutcome::Selected => {
                ensure!(
                    record.selected.is_some(),
                    "selected route is missing implementation"
                );
                (ExecutionStatus::Admitted, None, None)
            }
            RoutingOutcome::NoMatch | RoutingOutcome::Ambiguous => {
                ensure!(
                    record.selected.is_none(),
                    "failed route selected an implementation"
                );
                (
                    ExecutionStatus::Failed,
                    Some(now_timestamp()),
                    Some(record.reason.as_str()),
                )
            }
        };
        transaction
            .execute(
                r"
                INSERT INTO execution_routing_decisions (
                    execution_id, selected_implementation_id, outcome, reason,
                    context_json, candidates_json, routed_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                ",
                params![
                    execution.as_str(),
                    record.selected.as_ref().map(ImplementationId::as_str),
                    record.outcome.to_string(),
                    record.reason,
                    context_json,
                    candidates_json,
                    now_timestamp(),
                ],
            )
            .context("insert routing decision")?;
        transaction
            .execute(
                r"
                UPDATE executions
                SET implementation_id = ?2, status = ?3, completed_at = ?4, error = ?5
                WHERE id = ?1
                ",
                params![
                    execution.as_str(),
                    record.selected.as_ref().map(ImplementationId::as_str),
                    next_status.to_string(),
                    completed_at,
                    error,
                ],
            )
            .context("apply routing result")?;
        transaction.commit().context("commit routing decision")?;
        Ok(())
    }

    /// Attach the selected runtime and snapshot implementation effects.
    ///
    /// # Errors
    ///
    /// Returns an error unless policy and routing admitted this exact implementation.
    pub fn delegate_execution(
        &mut self,
        execution: &ExecutionId,
        capability: &Capability,
        implementation: &ImplementationBinding,
        backend: &ExecutionBackend,
    ) -> anyhow::Result<()> {
        ensure!(
            !matches!(backend, ExecutionBackend::NotStarted),
            "delegation requires a runtime backend"
        );
        ensure!(
            implementation.capability == capability.id
                && implementation.capability_version == capability.version,
            "implementation targets another capability version"
        );
        let (backend_kind, runtime_id) = backend.storage_parts();
        let transaction = self
            .connection
            .transaction()
            .context("start delegation transaction")?;
        let (status, selected, stored_capability, stored_version): (
            String,
            Option<String>,
            String,
            i64,
        ) = transaction
            .query_row(
                "SELECT status, implementation_id, capability_id, capability_version FROM executions WHERE id = ?1",
                [execution.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .context("load admitted execution")?;
        ensure!(status == "admitted", "execution is not admitted");
        ensure!(
            stored_capability == capability.id.as_str()
                && stored_version == i64::from(capability.version.get()),
            "delegation capability does not match execution"
        );
        ensure!(
            selected.as_deref() == Some(implementation.id.as_str()),
            "delegation does not match recorded route"
        );
        for (ordinal, effect) in implementation.effects.iter().enumerate() {
            let definition = capability.effect(&effect.id).with_context(|| {
                format!("implementation effect `{}` is not declared", effect.id)
            })?;
            transaction
                .execute(
                    r"
                    INSERT INTO execution_effects (
                        execution_id, ordinal, effect_id, label, server_id, tool_name, status
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'pending')
                    ",
                    params![
                        execution.as_str(),
                        i64::try_from(ordinal).context("effect ordinal exceeds SQLite integer")?,
                        effect.id,
                        definition.label,
                        effect.binding.server().as_str(),
                        effect.binding.tool().as_str(),
                    ],
                )
                .with_context(|| format!("insert effect `{}`", effect.id))?;
        }
        transaction
            .execute(
                r"
                UPDATE executions
                SET backend = ?2, backend_execution_id = ?3, status = 'delegated'
                WHERE id = ?1
                ",
                params![execution.as_str(), backend_kind, runtime_id],
            )
            .context("delegate execution")?;
        transaction.commit().context("commit delegation")?;
        Ok(())
    }

    /// Mark a delegated execution as failed.
    ///
    /// # Errors
    ///
    /// Returns an error when the message or state is invalid.
    pub fn fail_execution(&self, execution: &ExecutionId, error: &str) -> anyhow::Result<()> {
        ensure!(
            !error.trim().is_empty(),
            "execution error must not be empty"
        );
        ensure!(error.len() <= 1024, "execution error exceeds 1024 bytes");
        let changed = self.connection.execute(
            "UPDATE executions SET status = 'failed', completed_at = ?2, error = ?3 WHERE id = ?1 AND status = 'delegated'",
            params![execution.as_str(), now_timestamp(), error],
        ).context("fail execution")?;
        ensure!(changed == 1, "execution is not delegated");
        Ok(())
    }

    /// Fail an admitted request before any runtime is attached.
    ///
    /// # Errors
    ///
    /// Returns an error when the message or state is invalid.
    pub fn fail_admission(&self, execution: &ExecutionId, error: &str) -> anyhow::Result<()> {
        ensure!(
            !error.trim().is_empty(),
            "admission error must not be empty"
        );
        ensure!(error.len() <= 1024, "admission error exceeds 1024 bytes");
        let changed = self
            .connection
            .execute(
                r"
                UPDATE executions
                SET status = 'failed', completed_at = ?2, error = ?3
                WHERE id = ?1 AND status = 'admitted' AND backend = 'not_started'
                ",
                params![execution.as_str(), now_timestamp(), error],
            )
            .context("fail admitted execution")?;
        ensure!(changed == 1, "execution is not awaiting runtime delegation");
        Ok(())
    }

    /// Move one pending effect to running.
    ///
    /// # Errors
    ///
    /// Returns an error when the effect is not pending.
    pub fn start_effect(&self, execution: &ExecutionId, effect_id: &str) -> anyhow::Result<()> {
        let changed = self.connection.execute(
            "UPDATE execution_effects SET status = 'running', started_at = ?3 WHERE execution_id = ?1 AND effect_id = ?2 AND status = 'pending'",
            params![execution.as_str(), effect_id, now_timestamp()],
        ).with_context(|| format!("start effect `{effect_id}`"))?;
        ensure!(changed == 1, "effect `{effect_id}` is not pending");
        Ok(())
    }

    /// Move one running effect to completed.
    ///
    /// # Errors
    ///
    /// Returns an error when the effect is not running.
    pub fn complete_effect(&self, execution: &ExecutionId, effect_id: &str) -> anyhow::Result<()> {
        let changed = self.connection.execute(
            "UPDATE execution_effects SET status = 'completed', completed_at = ?3 WHERE execution_id = ?1 AND effect_id = ?2 AND status = 'running'",
            params![execution.as_str(), effect_id, now_timestamp()],
        ).with_context(|| format!("complete effect `{effect_id}`"))?;
        ensure!(changed == 1, "effect `{effect_id}` is not running");
        Ok(())
    }

    /// Complete a delegated execution after every effect completes.
    ///
    /// # Errors
    ///
    /// Returns an error when effects remain incomplete or state is invalid.
    pub fn complete_execution(&self, execution: &ExecutionId) -> anyhow::Result<()> {
        let incomplete: i64 = self.connection.query_row(
            "SELECT COUNT(*) FROM execution_effects WHERE execution_id = ?1 AND status != 'completed'",
            [execution.as_str()],
            |row| row.get(0),
        ).context("count incomplete effects")?;
        ensure!(incomplete == 0, "execution still has incomplete effects");
        let changed = self.connection.execute(
            "UPDATE executions SET status = 'completed', completed_at = ?2 WHERE id = ?1 AND status = 'delegated'",
            params![execution.as_str(), now_timestamp()],
        ).context("complete execution")?;
        ensure!(changed == 1, "execution is not delegated");
        Ok(())
    }

    /// List all stored executions, newest first.
    ///
    /// # Errors
    ///
    /// Returns an error when a row is invalid.
    pub fn list_executions(&self) -> anyhow::Result<Vec<ExecutionSummary>> {
        let mut statement = self.connection.prepare(
            "SELECT id, capability_id, capability_version, implementation_id, backend, backend_execution_id, status, started_at FROM executions ORDER BY started_at DESC, id DESC",
        ).context("prepare execution list")?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                ))
            })
            .context("query executions")?;
        rows.map(|row| {
            let (id, capability, version, implementation, backend, runtime_id, status, started_at) =
                row.context("read execution summary")?;
            Ok(ExecutionSummary {
                id: ExecutionId(id),
                capability_id: CapabilityId::new(capability)?,
                capability_version: CapabilityVersion::new(
                    u32::try_from(version).context("invalid capability version")?,
                )?,
                implementation_id: implementation.map(ImplementationId::new).transpose()?,
                backend: ExecutionBackend::from_storage(&backend, runtime_id)?,
                status: status.parse()?,
                started_at,
            })
        })
        .collect()
    }

    /// Load one complete execution audit record.
    ///
    /// # Errors
    ///
    /// Returns an error when `SQLite` or stored data is invalid.
    pub fn get_execution(&self, id: &str) -> anyhow::Result<Option<Execution>> {
        let header = self
            .connection
            .query_row(
                r"
            SELECT capability_id, capability_version, capability_name, description, owner,
                   risk, principal_json, implementation_id, backend, backend_execution_id,
                   status, started_at, completed_at, error
            FROM executions WHERE id = ?1
            ",
                [id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, Option<String>>(6)?,
                        row.get::<_, Option<String>>(7)?,
                        row.get::<_, String>(8)?,
                        row.get::<_, Option<String>>(9)?,
                        row.get::<_, String>(10)?,
                        row.get::<_, String>(11)?,
                        row.get::<_, Option<String>>(12)?,
                        row.get::<_, Option<String>>(13)?,
                    ))
                },
            )
            .optional()
            .context("query execution")?;
        let Some((
            capability_id,
            version,
            name,
            description,
            owner,
            risk,
            principal_json,
            implementation_id,
            backend,
            runtime_id,
            status,
            started_at,
            completed_at,
            error,
        )) = header
        else {
            return Ok(None);
        };
        let principal = principal_json
            .map(|json| {
                serde_json::from_str::<PrincipalSnapshot>(&json)
                    .context("decode principal snapshot")
            })
            .transpose()?;
        if let Some(principal) = &principal {
            principal.validate()?;
        }
        Ok(Some(Execution {
            id: ExecutionId(id.to_owned()),
            capability_id: CapabilityId::new(capability_id)?,
            capability_version: CapabilityVersion::new(
                u32::try_from(version).context("invalid capability version")?,
            )?,
            capability_name: name,
            description,
            owner,
            risk: risk.parse()?,
            principal,
            implementation_id: implementation_id.map(ImplementationId::new).transpose()?,
            backend: ExecutionBackend::from_storage(&backend, runtime_id)?,
            status: status.parse()?,
            started_at,
            completed_at,
            error,
            decisions: self.load_decisions(id)?,
            routing: self.load_routing(id)?,
            effects: self.load_effects(id)?,
        }))
    }

    fn load_decisions(&self, id: &str) -> anyhow::Result<Vec<DecisionRecord>> {
        let mut statement = self.connection.prepare(
            "SELECT sequence, evaluated_at, policy_id, principal_json, evidence_json, decision_json FROM execution_policy_decisions WHERE execution_id = ?1 ORDER BY sequence",
        ).context("prepare policy decisions")?;
        let rows = statement
            .query_map([id], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                ))
            })
            .context("query policy decisions")?;
        rows.map(|row| {
            let (sequence, evaluated_at, policy_id, principal, evidence, decision) =
                row.context("read policy decision")?;
            Ok(DecisionRecord {
                sequence: usize::try_from(sequence).context("negative policy sequence")?,
                evaluated_at,
                evaluation: PolicyEvaluation::from_storage(
                    policy_id, &principal, &evidence, &decision,
                )?,
            })
        })
        .collect()
    }

    fn load_routing(&self, id: &str) -> anyhow::Result<Option<RoutingRecord>> {
        let row = self.connection.query_row(
            "SELECT selected_implementation_id, outcome, reason, context_json, candidates_json FROM execution_routing_decisions WHERE execution_id = ?1",
            [id],
            |row| Ok((row.get::<_, Option<String>>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, String>(3)?, row.get::<_, String>(4)?)),
        ).optional().context("query routing decision")?;
        row.map(|(selected, outcome, reason, context, candidates)| {
            Ok(RoutingRecord {
                context: serde_json::from_str::<RoutingContext>(&context)
                    .context("decode routing context")?,
                candidates: serde_json::from_str::<Vec<CandidateEvaluation>>(&candidates)
                    .context("decode routing candidates")?,
                selected: selected.map(ImplementationId::new).transpose()?,
                outcome: match outcome.as_str() {
                    "selected" => RoutingOutcome::Selected,
                    "no_match" => RoutingOutcome::NoMatch,
                    "ambiguous" => RoutingOutcome::Ambiguous,
                    _ => anyhow::bail!("unknown routing outcome `{outcome}`"),
                },
                reason,
            })
        })
        .transpose()
    }

    fn load_effects(&self, id: &str) -> anyhow::Result<Vec<ExecutionEffect>> {
        let mut statement = self.connection.prepare(
            "SELECT effect_id, ordinal, label, server_id, tool_name, status, started_at, completed_at, error FROM execution_effects WHERE execution_id = ?1 ORDER BY ordinal",
        ).context("prepare execution effects")?;
        let rows = statement
            .query_map([id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, Option<String>>(8)?,
                ))
            })
            .context("query execution effects")?;
        rows.map(|row| {
            let (effect_id, ordinal, label, server, tool, status, started_at, completed_at, error) =
                row.context("read execution effect")?;
            Ok(ExecutionEffect {
                id: effect_id,
                ordinal: usize::try_from(ordinal).context("negative effect ordinal")?,
                label,
                server: ServerId::new(server)?,
                tool: ToolName::new(tool)?,
                status: status.parse()?,
                started_at,
                completed_at,
                error,
            })
        })
        .collect()
    }
}

fn insert_decision(
    transaction: &rusqlite::Transaction<'_>,
    execution: &ExecutionId,
    sequence: usize,
    evaluated_at: &str,
    policy: &PolicyEvaluation,
) -> anyhow::Result<()> {
    let principal_json = encode_bounded("principal snapshot", &policy.principal, 16_384)?;
    let evidence_json = encode_bounded("policy evidence", &policy.evidence, 16_384)?;
    let decision_json = encode_bounded("policy decision", &policy.decision, 16_384)?;
    transaction.execute(
        "INSERT INTO execution_policy_decisions (execution_id, sequence, policy_id, principal_json, evidence_json, decision_json, evaluated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![execution.as_str(), i64::try_from(sequence).context("policy sequence exceeds SQLite integer")?, policy.policy_id.as_str(), principal_json, evidence_json, decision_json, evaluated_at],
    ).context("insert policy decision")?;
    Ok(())
}

fn encode_bounded<T: serde::Serialize>(
    kind: &str,
    value: &T,
    limit: usize,
) -> anyhow::Result<String> {
    let encoded = serde_json::to_string(value).with_context(|| format!("encode {kind}"))?;
    ensure!(encoded.len() <= limit, "{kind} exceeds {limit} bytes");
    Ok(encoded)
}

fn now_timestamp() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn create_schema_4(connection: &Connection) -> anyhow::Result<()> {
    connection
        .execute_batch(SCHEMA_4)
        .context("initialize execution database schema 4")?;
    Ok(())
}

const SCHEMA_4: &str = r"
CREATE TABLE executions (
    id TEXT PRIMARY KEY,
    capability_id TEXT NOT NULL,
    capability_version INTEGER NOT NULL CHECK (capability_version > 0),
    capability_name TEXT NOT NULL,
    description TEXT NOT NULL,
    owner TEXT,
    risk TEXT NOT NULL,
    principal_json TEXT,
    implementation_id TEXT,
    backend TEXT NOT NULL CHECK (backend IN ('not_started', 'simulated', 'duroxide')),
    backend_execution_id TEXT,
    status TEXT NOT NULL CHECK (status IN (
        'received', 'awaiting_approval', 'denied', 'admitted', 'delegated', 'completed', 'failed'
    )),
    started_at TEXT NOT NULL,
    completed_at TEXT,
    error TEXT,
    CHECK (
        (backend = 'not_started' AND backend_execution_id IS NULL
            AND status IN ('received', 'awaiting_approval', 'denied', 'admitted', 'failed'))
        OR (backend = 'simulated' AND backend_execution_id IS NULL
            AND status IN ('delegated', 'completed', 'failed'))
        OR (backend = 'duroxide' AND backend_execution_id IS NOT NULL
            AND status IN ('delegated', 'completed', 'failed'))
    ),
    CHECK (
        (status IN ('received', 'awaiting_approval', 'denied') AND implementation_id IS NULL)
        OR status = 'failed'
        OR (status IN ('admitted', 'delegated', 'completed') AND implementation_id IS NOT NULL)
    )
);
CREATE TABLE execution_effects (
    execution_id TEXT NOT NULL REFERENCES executions(id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
    effect_id TEXT NOT NULL,
    label TEXT NOT NULL,
    server_id TEXT NOT NULL,
    tool_name TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('pending', 'running', 'completed', 'failed')),
    started_at TEXT,
    completed_at TEXT,
    error TEXT,
    PRIMARY KEY (execution_id, effect_id),
    UNIQUE (execution_id, ordinal)
);
CREATE TABLE execution_policy_decisions (
    execution_id TEXT NOT NULL REFERENCES executions(id) ON DELETE CASCADE,
    sequence INTEGER NOT NULL CHECK (sequence >= 0),
    policy_id TEXT NOT NULL,
    principal_json TEXT NOT NULL,
    evidence_json TEXT NOT NULL,
    decision_json TEXT NOT NULL,
    evaluated_at TEXT NOT NULL,
    PRIMARY KEY (execution_id, sequence)
);
CREATE TABLE execution_routing_decisions (
    execution_id TEXT PRIMARY KEY REFERENCES executions(id) ON DELETE CASCADE,
    selected_implementation_id TEXT,
    outcome TEXT NOT NULL CHECK (outcome IN ('selected', 'no_match', 'ambiguous')),
    reason TEXT NOT NULL,
    context_json TEXT NOT NULL,
    candidates_json TEXT NOT NULL,
    routed_at TEXT NOT NULL,
    CHECK (
        (outcome = 'selected' AND selected_implementation_id IS NOT NULL)
        OR (outcome IN ('no_match', 'ambiguous') AND selected_implementation_id IS NULL)
    )
);
CREATE INDEX executions_started_at ON executions(started_at DESC, id DESC);
PRAGMA user_version = 4;
";

fn migrate_schema_1_to_2(connection: &Connection) -> anyhow::Result<()> {
    connection
        .execute_batch(
            r"
        BEGIN IMMEDIATE;
        ALTER TABLE executions ADD COLUMN backend TEXT NOT NULL DEFAULT 'simulated';
        ALTER TABLE executions ADD COLUMN backend_execution_id TEXT;
        ALTER TABLE executions ADD COLUMN error TEXT;
        PRAGMA user_version = 2;
        COMMIT;
    ",
        )
        .context("migrate schema 1 to 2")?;
    Ok(())
}

fn migrate_schema_2_to_3(connection: &Connection) -> anyhow::Result<()> {
    connection.execute_batch(r"
        PRAGMA foreign_keys = OFF;
        BEGIN IMMEDIATE;
        ALTER TABLE execution_effects RENAME TO execution_effects_schema_2;
        ALTER TABLE executions RENAME TO executions_schema_2;
        CREATE TABLE executions (
            id TEXT PRIMARY KEY, capability_id TEXT NOT NULL, capability_name TEXT NOT NULL,
            description TEXT NOT NULL, owner TEXT, risk TEXT NOT NULL,
            backend TEXT NOT NULL, backend_execution_id TEXT, status TEXT NOT NULL,
            started_at TEXT NOT NULL, completed_at TEXT, error TEXT
        );
        INSERT INTO executions SELECT id, capability_id, capability_name, description, owner, risk,
            backend, backend_execution_id, status, started_at, completed_at, error FROM executions_schema_2;
        CREATE TABLE execution_effects (
            execution_id TEXT NOT NULL REFERENCES executions(id) ON DELETE CASCADE,
            ordinal INTEGER NOT NULL, effect_id TEXT NOT NULL, label TEXT NOT NULL,
            server_id TEXT NOT NULL, tool_name TEXT NOT NULL, status TEXT NOT NULL,
            started_at TEXT, completed_at TEXT, error TEXT,
            PRIMARY KEY (execution_id, effect_id), UNIQUE (execution_id, ordinal)
        );
        INSERT INTO execution_effects SELECT execution_id, ordinal, effect_id, label, server_id,
            tool_name, status, started_at, completed_at, error FROM execution_effects_schema_2;
        CREATE TABLE execution_policy_decisions (
            execution_id TEXT PRIMARY KEY REFERENCES executions(id) ON DELETE CASCADE,
            policy_id TEXT NOT NULL, principal_id TEXT NOT NULL, decision TEXT NOT NULL,
            reason TEXT NOT NULL, approval_role TEXT, evidence_json TEXT NOT NULL
        );
        DROP TABLE execution_effects_schema_2;
        DROP TABLE executions_schema_2;
        PRAGMA user_version = 3;
        COMMIT;
        PRAGMA foreign_keys = ON;
    ").context("migrate schema 2 to 3")?;
    Ok(())
}

fn migrate_schema_3_to_4(connection: &Connection) -> anyhow::Result<()> {
    connection
        .execute_batch(
            r"
        PRAGMA foreign_keys = OFF;
        BEGIN IMMEDIATE;
        DROP INDEX IF EXISTS executions_started_at;
        ALTER TABLE execution_policy_decisions RENAME TO execution_policy_decisions_schema_3;
        ALTER TABLE execution_effects RENAME TO execution_effects_schema_3;
        ALTER TABLE executions RENAME TO executions_schema_3;
    ",
        )
        .context("start schema 3 to 4 migration")?;
    connection
        .execute_batch(SCHEMA_4.replace("PRAGMA user_version = 4;", "").as_str())
        .context("create schema 4 during migration")?;
    connection.execute_batch(r"
        INSERT INTO executions (
            id, capability_id, capability_version, capability_name, description, owner, risk,
            principal_json, implementation_id, backend, backend_execution_id, status,
            started_at, completed_at, error
        )
        SELECT id, capability_id, 1, capability_name, description, owner, risk, NULL,
            CASE
                WHEN status IN ('running', 'completed', 'failed') THEN 'legacy.unspecified.v1'
                ELSE NULL
            END,
            backend, backend_execution_id,
            CASE status WHEN 'running' THEN 'delegated' ELSE status END,
            started_at, completed_at, error
        FROM executions_schema_3;
        INSERT INTO execution_effects
        SELECT * FROM execution_effects_schema_3;
        INSERT INTO execution_policy_decisions (
            execution_id, sequence, policy_id, principal_json, evidence_json,
            decision_json, evaluated_at
        )
        SELECT p.execution_id, 0, p.policy_id,
            json_object(
                'actor', json_object('id', p.principal_id, 'kind', 'service'),
                'organization', 'legacy',
                'roles', json_array(p.principal_id),
                'delegation_chain', json_array(),
                'assurance', 'unverified'
            ),
            p.evidence_json,
            CASE p.decision
                WHEN 'allow' THEN json_object('kind', 'allow', 'reason', p.reason, 'obligations', json_array())
                WHEN 'deny' THEN json_object('kind', 'deny', 'reason', p.reason)
                ELSE json_object('kind', 'require_approval', 'role', p.approval_role, 'reason', p.reason)
            END,
            e.started_at
        FROM execution_policy_decisions_schema_3 p
        JOIN executions e ON e.id = p.execution_id;
        DROP TABLE execution_policy_decisions_schema_3;
        DROP TABLE execution_effects_schema_3;
        DROP TABLE executions_schema_3;
        PRAGMA user_version = 4;
        COMMIT;
        PRAGMA foreign_keys = ON;
    ").context("finish schema 3 to 4 migration")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        capability::CapabilityCatalog,
        policy::{RefundPolicyV1, RefundRequest},
        principal::{
            AssuranceLevel, Delegation, OrganizationId, Principal, PrincipalContext, PrincipalId,
            PrincipalKind, Role,
        },
        routing::{RoutingContext, route},
    };

    fn fixture() -> (CapabilityCatalog, PrincipalContext, PolicyEvaluation) {
        let catalog = CapabilityCatalog::parse(include_str!(
            "../examples/customer-refund/capabilities.toml"
        ))
        .expect("catalog");
        let principal = PrincipalContext::new(
            Principal {
                id: PrincipalId::new("alice").expect("id"),
                kind: PrincipalKind::Human,
            },
            OrganizationId::new("acme").expect("org"),
            [Role::new("support-agent").expect("role")],
            Vec::new(),
            AssuranceLevel::Verified,
        )
        .expect("principal");
        let policy = RefundPolicyV1::evaluate(
            catalog.capability("refund_customer").expect("capability"),
            &principal,
            &RefundRequest::new(5_000).expect("request"),
        )
        .expect("policy");
        (catalog, principal, policy)
    }

    #[test]
    fn policy_then_route_then_delegate_preserves_the_audit_chain() {
        let (catalog, principal, policy) = fixture();
        let capability = catalog.capability("refund_customer").expect("capability");
        let route = route(
            &catalog,
            capability,
            &policy,
            RoutingContext::from_pairs([("region", "us"), ("customer_type", "consumer")])
                .expect("context"),
        )
        .expect("route");
        let implementation = route.selected_implementation(&catalog).expect("selected");
        let mut store = ExecutionStore::open_in_memory().expect("store");
        let id = store
            .record_policy_evaluation(capability, &policy)
            .expect("record policy");
        store
            .record_routing(&id, capability, &route)
            .expect("record route");
        store
            .delegate_execution(
                &id,
                capability,
                implementation,
                &ExecutionBackend::Simulated,
            )
            .expect("delegate");
        for effect in &implementation.effects {
            store.start_effect(&id, &effect.id).expect("start effect");
            store
                .complete_effect(&id, &effect.id)
                .expect("complete effect");
        }
        store.complete_execution(&id).expect("complete execution");
        let execution = store
            .get_execution(id.as_str())
            .expect("load")
            .expect("exists");

        assert_eq!(execution.status, ExecutionStatus::Completed);
        assert_eq!(execution.principal, Some(principal));
        assert_eq!(execution.decisions.len(), 1);
        assert_eq!(execution.routing, Some(route));
        assert_eq!(execution.effects.len(), 3);
    }

    #[test]
    fn approval_has_no_route_runtime_or_effects() {
        let (catalog, principal, _) = fixture();
        let capability = catalog.capability("refund_customer").expect("capability");
        let policy = RefundPolicyV1::evaluate(
            capability,
            &principal,
            &RefundRequest::new(5_000_000).expect("request"),
        )
        .expect("policy");
        let mut store = ExecutionStore::open_in_memory().expect("store");
        let id = store
            .record_policy_evaluation(capability, &policy)
            .expect("record");
        let execution = store
            .get_execution(id.as_str())
            .expect("load")
            .expect("exists");

        assert_eq!(execution.status, ExecutionStatus::AwaitingApproval);
        assert_eq!(execution.backend, ExecutionBackend::NotStarted);
        assert_eq!(execution.routing, None);
        assert!(execution.effects.is_empty());
    }

    #[test]
    fn routing_failure_has_no_runtime_or_effects() {
        let (catalog, _, policy) = fixture();
        let capability = catalog.capability("refund_customer").expect("capability");
        let route = route(
            &catalog,
            capability,
            &policy,
            RoutingContext::from_pairs([("region", "apac"), ("customer_type", "consumer")])
                .expect("context"),
        )
        .expect("route");
        let mut store = ExecutionStore::open_in_memory().expect("store");
        let id = store
            .record_policy_evaluation(capability, &policy)
            .expect("record");
        store
            .record_routing(&id, capability, &route)
            .expect("route");
        let execution = store
            .get_execution(id.as_str())
            .expect("load")
            .expect("exists");

        assert_eq!(execution.status, ExecutionStatus::Failed);
        assert_eq!(execution.backend, ExecutionBackend::NotStarted);
        assert!(execution.effects.is_empty());
    }

    #[test]
    fn a_later_approval_appends_without_rewriting_the_original_decision() {
        let (catalog, requester, _) = fixture();
        let capability = catalog.capability("refund_customer").expect("capability");
        let original = RefundPolicyV1::evaluate(
            capability,
            &requester,
            &RefundRequest::new(5_000_000).expect("request"),
        )
        .expect("policy");
        let approver = PrincipalContext::new(
            Principal {
                id: PrincipalId::new("frank").expect("id"),
                kind: PrincipalKind::Human,
            },
            OrganizationId::new("acme").expect("org"),
            [Role::new("finance-manager").expect("role")],
            Vec::new(),
            AssuranceLevel::Strong,
        )
        .expect("approver");
        let approval = RefundPolicyV1::evaluate(
            capability,
            &approver,
            &RefundRequest::new(5_000_000).expect("request"),
        )
        .expect("approval");
        let mut store = ExecutionStore::open_in_memory().expect("store");
        let id = store
            .record_policy_evaluation(capability, &original)
            .expect("record original decision");

        store
            .append_policy_evaluation(&id, capability, &approval)
            .expect("append approval");
        let execution = store
            .get_execution(id.as_str())
            .expect("load")
            .expect("exists");

        assert_eq!(execution.status, ExecutionStatus::Received);
        assert_eq!(execution.decisions.len(), 2);
        assert!(matches!(
            execution.decisions[0].evaluation.decision,
            PolicyDecision::RequireApproval { .. }
        ));
        assert!(matches!(
            execution.decisions[1].evaluation.decision,
            PolicyDecision::Allow { .. }
        ));
        assert_eq!(
            execution.decisions[1]
                .evaluation
                .principal
                .actor
                .id
                .as_str(),
            "frank"
        );
        assert_eq!(execution.routing, None);
        assert_eq!(execution.backend, ExecutionBackend::NotStarted);
    }

    #[test]
    fn an_appended_decision_cannot_change_request_evidence() {
        let (catalog, requester, _) = fixture();
        let capability = catalog.capability("refund_customer").expect("capability");
        let original = RefundPolicyV1::evaluate(
            capability,
            &requester,
            &RefundRequest::new(5_000_000).expect("request"),
        )
        .expect("policy");
        let changed = RefundPolicyV1::evaluate(
            capability,
            &requester,
            &RefundRequest::new(6_000_000).expect("request"),
        )
        .expect("policy");
        let mut store = ExecutionStore::open_in_memory().expect("store");
        let id = store
            .record_policy_evaluation(capability, &original)
            .expect("record original decision");

        let error = store
            .append_policy_evaluation(&id, capability, &changed)
            .expect_err("changed evidence must be rejected");

        assert!(error.to_string().contains("changes the original request"));
    }

    #[test]
    fn persists_an_agent_delegation_snapshot() {
        let catalog = CapabilityCatalog::parse(include_str!(
            "../examples/customer-refund/capabilities.toml"
        ))
        .expect("catalog");
        let capability = catalog.capability("refund_customer").expect("capability");
        let agent_id = PrincipalId::new("refund-agent").expect("agent id");
        let principal = PrincipalContext::new(
            Principal {
                id: agent_id.clone(),
                kind: PrincipalKind::Agent,
            },
            OrganizationId::new("acme").expect("organization"),
            [Role::new("support-agent").expect("role")],
            vec![Delegation {
                from: PrincipalId::new("customer-support-user").expect("delegator"),
                to: agent_id,
                capabilities: [capability.id.clone()].into_iter().collect(),
            }],
            AssuranceLevel::Strong,
        )
        .expect("delegated agent");
        let policy = RefundPolicyV1::evaluate(
            capability,
            &principal,
            &RefundRequest::new(5_000).expect("request"),
        )
        .expect("policy");
        let mut store = ExecutionStore::open_in_memory().expect("store");
        let id = store
            .record_policy_evaluation(capability, &policy)
            .expect("record request");

        let execution = store
            .get_execution(id.as_str())
            .expect("load")
            .expect("execution");

        assert_eq!(execution.principal, Some(principal));
        assert_eq!(
            execution.decisions[0].evaluation.principal,
            policy.principal
        );
    }

    #[test]
    fn admitted_runtime_start_failure_closes_without_effects() {
        let (catalog, _, policy) = fixture();
        let capability = catalog.capability("refund_customer").expect("capability");
        let route = route(
            &catalog,
            capability,
            &policy,
            RoutingContext::from_pairs([("region", "us"), ("customer_type", "consumer")])
                .expect("context"),
        )
        .expect("route");
        let mut store = ExecutionStore::open_in_memory().expect("store");
        let id = store
            .record_policy_evaluation(capability, &policy)
            .expect("record");
        store
            .record_routing(&id, capability, &route)
            .expect("route");

        store
            .fail_admission(&id, "runtime initialization failed")
            .expect("fail admission");
        let execution = store
            .get_execution(id.as_str())
            .expect("load")
            .expect("execution");

        assert_eq!(execution.status, ExecutionStatus::Failed);
        assert_eq!(execution.backend, ExecutionBackend::NotStarted);
        assert!(execution.effects.is_empty());
    }

    #[test]
    fn migrates_the_original_experiment_schema() {
        let connection = Connection::open_in_memory().expect("database");
        connection
            .execute_batch(
                r"
            CREATE TABLE executions (
                id TEXT PRIMARY KEY, capability_id TEXT NOT NULL, capability_name TEXT NOT NULL,
                description TEXT NOT NULL, owner TEXT, risk TEXT NOT NULL, status TEXT NOT NULL,
                started_at TEXT NOT NULL, completed_at TEXT
            );
            CREATE TABLE execution_effects (
                execution_id TEXT NOT NULL REFERENCES executions(id) ON DELETE CASCADE,
                ordinal INTEGER NOT NULL, effect_id TEXT NOT NULL, label TEXT NOT NULL,
                server_id TEXT NOT NULL, tool_name TEXT NOT NULL, status TEXT NOT NULL,
                started_at TEXT, completed_at TEXT, error TEXT,
                PRIMARY KEY (execution_id, effect_id), UNIQUE (execution_id, ordinal)
            );
            INSERT INTO executions VALUES (
                'exec_legacy', 'refund_customer', 'Refund Customer', 'legacy', NULL, 'high',
                'completed', '2026-08-14T00:00:00.000Z', '2026-08-14T00:00:01.000Z'
            );
            INSERT INTO execution_effects VALUES (
                'exec_legacy', 0, 'refund_payment', 'Refund payment', 'payment', 'refund',
                'completed', '2026-08-14T00:00:00.000Z', '2026-08-14T00:00:01.000Z', NULL
            );
            PRAGMA user_version = 1;
        ",
            )
            .expect("legacy schema");
        let store = ExecutionStore::initialize(connection).expect("migrate");
        let legacy = store
            .get_execution("exec_legacy")
            .expect("load")
            .expect("exists");

        assert_eq!(legacy.capability_version.get(), 1);
        assert_eq!(legacy.status, ExecutionStatus::Completed);
        assert_eq!(legacy.backend, ExecutionBackend::Simulated);
        assert_eq!(legacy.effects.len(), 1);
    }
}
