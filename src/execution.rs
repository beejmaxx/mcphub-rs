//! SQLite-backed execution records for the capability experiment.

use std::{fmt, path::Path, str::FromStr, time::Duration};

use anyhow::{Context, ensure};
use rusqlite::{Connection, OptionalExtension, params};

use crate::capability::{Capability, CapabilityId, RiskLevel, ServerId, ToolName};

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
    Running,
    Completed,
    Failed,
}

impl fmt::Display for ExecutionStatus {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
        })
    }
}

impl FromStr for ExecutionStatus {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "running" => Ok(Self::Running),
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecutionBackend {
    Simulated,
    Duroxide { instance_id: String },
}

impl ExecutionBackend {
    fn storage_parts(&self) -> (&'static str, Option<&str>) {
        match self {
            Self::Simulated => ("simulated", None),
            Self::Duroxide { instance_id } => ("duroxide", Some(instance_id)),
        }
    }

    fn from_storage(kind: &str, execution_id: Option<String>) -> anyhow::Result<Self> {
        match (kind, execution_id) {
            ("simulated", None) => Ok(Self::Simulated),
            ("duroxide", Some(instance_id)) if !instance_id.is_empty() => {
                Ok(Self::Duroxide { instance_id })
            }
            ("simulated", Some(_)) => {
                anyhow::bail!("simulated execution unexpectedly has a backend execution id")
            }
            ("duroxide", None) => anyhow::bail!("Duroxide execution is missing its instance id"),
            (kind, _) => anyhow::bail!("unknown execution backend `{kind}`"),
        }
    }
}

impl fmt::Display for ExecutionBackend {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Simulated => formatter.write_str("simulated"),
            Self::Duroxide { instance_id } => write!(formatter, "duroxide:{instance_id}"),
        }
    }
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
    pub capability_name: String,
    pub description: String,
    pub owner: Option<String>,
    pub risk: RiskLevel,
    pub backend: ExecutionBackend,
    pub status: ExecutionStatus,
    pub started_at: String,
    pub completed_at: Option<String>,
    pub error: Option<String>,
    pub effects: Vec<ExecutionEffect>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionSummary {
    pub id: ExecutionId,
    pub capability_id: CapabilityId,
    pub capability_name: String,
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
    /// Returns an error when `SQLite` cannot open or initialize the database.
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let connection = Connection::open(path)
            .with_context(|| format!("open execution database {}", path.display()))?;
        Self::initialize(connection)
    }

    /// Create a transient `SQLite` execution store for tests and embedding.
    ///
    /// # Errors
    ///
    /// Returns an error when `SQLite` cannot initialize the in-memory database.
    pub fn open_in_memory() -> anyhow::Result<Self> {
        Self::initialize(Connection::open_in_memory().context("open in-memory execution database")?)
    }

    fn initialize(connection: Connection) -> anyhow::Result<Self> {
        connection
            .busy_timeout(Duration::from_secs(2))
            .context("configure SQLite busy timeout")?;
        connection
            .execute_batch("PRAGMA foreign_keys = ON;")
            .context("enable SQLite foreign keys")?;
        let schema_version: i64 = connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .context("read execution database schema version")?;
        match schema_version {
            0 => connection
                .execute_batch(
                    r"
                CREATE TABLE IF NOT EXISTS executions (
                    id TEXT PRIMARY KEY,
                    capability_id TEXT NOT NULL,
                    capability_name TEXT NOT NULL,
                    description TEXT NOT NULL,
                    owner TEXT,
                    risk TEXT NOT NULL,
                    backend TEXT NOT NULL CHECK (backend IN ('simulated', 'duroxide')),
                    backend_execution_id TEXT,
                    status TEXT NOT NULL CHECK (status IN ('running', 'completed', 'failed')),
                    started_at TEXT NOT NULL,
                    completed_at TEXT,
                    error TEXT,
                    CHECK (
                        (backend = 'simulated' AND backend_execution_id IS NULL)
                        OR (backend = 'duroxide' AND backend_execution_id IS NOT NULL)
                    )
                );
                CREATE TABLE IF NOT EXISTS execution_effects (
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
                CREATE INDEX IF NOT EXISTS executions_started_at
                    ON executions(started_at DESC, id DESC);
                PRAGMA user_version = 2;
                ",
                )
                .context("initialize execution database")?,
            1 => connection
                .execute_batch(
                    r"
                    BEGIN IMMEDIATE;
                    ALTER TABLE executions
                        ADD COLUMN backend TEXT NOT NULL DEFAULT 'simulated';
                    ALTER TABLE executions ADD COLUMN backend_execution_id TEXT;
                    ALTER TABLE executions ADD COLUMN error TEXT;
                    PRAGMA user_version = 2;
                    COMMIT;
                    ",
                )
                .context("migrate execution database from schema 1 to 2")?,
            2 => {}
            version => anyhow::bail!(
                "execution database schema {version} is newer than supported schema 2"
            ),
        }
        Ok(Self { connection })
    }

    /// Persist a running execution with all declared effects pending.
    ///
    /// # Errors
    ///
    /// Returns an error when the execution cannot be written transactionally.
    pub fn start_execution(&mut self, capability: &Capability) -> anyhow::Result<ExecutionId> {
        self.start_execution_with_backend(capability, &ExecutionBackend::Simulated)
    }

    /// Persist a running execution and its external runtime identity.
    ///
    /// # Errors
    ///
    /// Returns an error when the execution cannot be written transactionally.
    pub fn start_execution_with_backend(
        &mut self,
        capability: &Capability,
        backend: &ExecutionBackend,
    ) -> anyhow::Result<ExecutionId> {
        let id = ExecutionId(format!("exec_{}", uuid::Uuid::new_v4().simple()));
        let started_at = now_timestamp();
        let (backend_kind, backend_execution_id) = backend.storage_parts();
        let transaction = self
            .connection
            .transaction()
            .context("start execution transaction")?;
        transaction
            .execute(
                r"
                INSERT INTO executions (
                    id, capability_id, capability_name, description, owner, risk,
                    backend, backend_execution_id, status, started_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'running', ?9)
                ",
                params![
                    id.as_str(),
                    capability.id.as_str(),
                    capability.name,
                    capability.description,
                    capability.owner,
                    capability.risk.to_string(),
                    backend_kind,
                    backend_execution_id,
                    started_at,
                ],
            )
            .context("insert execution")?;

        for (ordinal, effect) in capability.effects.iter().enumerate() {
            transaction
                .execute(
                    r"
                    INSERT INTO execution_effects (
                        execution_id, ordinal, effect_id, label, server_id, tool_name, status
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'pending')
                    ",
                    params![
                        id.as_str(),
                        i64::try_from(ordinal).context("effect ordinal exceeds SQLite integer")?,
                        effect.id,
                        effect.label,
                        effect.implementation.server().as_str(),
                        effect.implementation.tool().as_str(),
                    ],
                )
                .with_context(|| format!("insert execution effect `{}`", effect.id))?;
        }
        transaction.commit().context("commit new execution")?;
        Ok(id)
    }

    /// Mark a running execution as failed with a bounded operator-safe message.
    ///
    /// # Errors
    ///
    /// Returns an error when the message is invalid, the execution is not running, or the update
    /// cannot be persisted.
    pub fn fail_execution(&self, execution: &ExecutionId, error: &str) -> anyhow::Result<()> {
        ensure!(
            !error.trim().is_empty(),
            "execution error must not be empty"
        );
        ensure!(error.len() <= 1024, "execution error exceeds 1024 bytes");
        let changed = self
            .connection
            .execute(
                r"
                UPDATE executions
                SET status = 'failed', completed_at = ?2, error = ?3
                WHERE id = ?1 AND status = 'running'
                ",
                params![execution.as_str(), now_timestamp(), error],
            )
            .context("fail execution")?;
        ensure!(changed == 1, "execution is not running");
        Ok(())
    }

    /// Move one pending effect to running.
    ///
    /// # Errors
    ///
    /// Returns an error when the effect is absent, not pending, or cannot be updated.
    pub fn start_effect(&self, execution: &ExecutionId, effect_id: &str) -> anyhow::Result<()> {
        let changed = self
            .connection
            .execute(
                r"
                UPDATE execution_effects
                SET status = 'running', started_at = ?3
                WHERE execution_id = ?1 AND effect_id = ?2 AND status = 'pending'
                ",
                params![execution.as_str(), effect_id, now_timestamp()],
            )
            .with_context(|| format!("start effect `{effect_id}`"))?;
        ensure!(changed == 1, "effect `{effect_id}` is not pending");
        Ok(())
    }

    /// Move one running effect to completed.
    ///
    /// # Errors
    ///
    /// Returns an error when the effect is absent, not running, or cannot be updated.
    pub fn complete_effect(&self, execution: &ExecutionId, effect_id: &str) -> anyhow::Result<()> {
        let changed = self
            .connection
            .execute(
                r"
                UPDATE execution_effects
                SET status = 'completed', completed_at = ?3
                WHERE execution_id = ?1 AND effect_id = ?2 AND status = 'running'
                ",
                params![execution.as_str(), effect_id, now_timestamp()],
            )
            .with_context(|| format!("complete effect `{effect_id}`"))?;
        ensure!(changed == 1, "effect `{effect_id}` is not running");
        Ok(())
    }

    /// Complete an execution after every effect has completed.
    ///
    /// # Errors
    ///
    /// Returns an error when effects remain incomplete or the update fails.
    pub fn complete_execution(&self, execution: &ExecutionId) -> anyhow::Result<()> {
        let incomplete: i64 = self
            .connection
            .query_row(
                "SELECT COUNT(*) FROM execution_effects WHERE execution_id = ?1 AND status != 'completed'",
                [execution.as_str()],
                |row| row.get(0),
            )
            .context("count incomplete effects")?;
        ensure!(incomplete == 0, "execution still has incomplete effects");

        let changed = self
            .connection
            .execute(
                r"
                UPDATE executions
                SET status = 'completed', completed_at = ?2
                WHERE id = ?1 AND status = 'running'
                ",
                params![execution.as_str(), now_timestamp()],
            )
            .context("complete execution")?;
        ensure!(changed == 1, "execution is not running");
        Ok(())
    }

    /// Record a deterministic successful execution without invoking MCP tools.
    ///
    /// # Errors
    ///
    /// Returns an error when any execution transition cannot be persisted.
    pub fn simulate(&mut self, capability: &Capability) -> anyhow::Result<ExecutionId> {
        let execution = self.start_execution(capability)?;
        for effect in &capability.effects {
            self.start_effect(&execution, &effect.id)?;
            self.complete_effect(&execution, &effect.id)?;
        }
        self.complete_execution(&execution)?;
        Ok(execution)
    }

    /// List all stored executions, newest first.
    ///
    /// # Errors
    ///
    /// Returns an error when `SQLite` cannot query or decode an execution row.
    pub fn list_executions(&self) -> anyhow::Result<Vec<ExecutionSummary>> {
        let mut statement = self
            .connection
            .prepare(
                r"
                SELECT id, capability_id, capability_name, backend,
                       backend_execution_id, status, started_at
                FROM executions
                ORDER BY started_at DESC, id DESC
                ",
            )
            .context("prepare execution list")?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                ))
            })
            .context("query executions")?;

        rows.map(|row| {
            let (
                id,
                capability_id,
                capability_name,
                backend,
                backend_execution_id,
                status,
                started_at,
            ) = row.context("read execution summary")?;
            Ok(ExecutionSummary {
                id: ExecutionId(id),
                capability_id: CapabilityId::new(capability_id)?,
                capability_name,
                backend: ExecutionBackend::from_storage(&backend, backend_execution_id)?,
                status: status.parse()?,
                started_at,
            })
        })
        .collect()
    }

    /// Load one execution and its ordered effects.
    ///
    /// # Errors
    ///
    /// Returns an error when `SQLite` cannot query the record or stored data is invalid.
    pub fn get_execution(&self, id: &str) -> anyhow::Result<Option<Execution>> {
        let header = self
            .connection
            .query_row(
                r"
                SELECT capability_id, capability_name, description, owner, risk, backend,
                       backend_execution_id, status, started_at, completed_at, error
                FROM executions
                WHERE id = ?1
                ",
                [id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, Option<String>>(6)?,
                        row.get::<_, String>(7)?,
                        row.get::<_, String>(8)?,
                        row.get::<_, Option<String>>(9)?,
                        row.get::<_, Option<String>>(10)?,
                    ))
                },
            )
            .optional()
            .context("query execution")?;
        let Some((
            capability_id,
            capability_name,
            description,
            owner,
            risk,
            backend,
            backend_execution_id,
            status,
            started_at,
            completed_at,
            error,
        )) = header
        else {
            return Ok(None);
        };

        Ok(Some(Execution {
            id: ExecutionId(id.to_owned()),
            capability_id: CapabilityId::new(capability_id)?,
            capability_name,
            description,
            owner,
            risk: risk.parse()?,
            backend: ExecutionBackend::from_storage(&backend, backend_execution_id)?,
            status: status.parse()?,
            started_at,
            completed_at,
            error,
            effects: self.load_effects(id)?,
        }))
    }

    fn load_effects(&self, id: &str) -> anyhow::Result<Vec<ExecutionEffect>> {
        let mut statement = self
            .connection
            .prepare(
                r"
                SELECT effect_id, ordinal, label, server_id, tool_name, status,
                       started_at, completed_at, error
                FROM execution_effects
                WHERE execution_id = ?1
                ORDER BY ordinal
                ",
            )
            .context("prepare execution effects")?;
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

fn now_timestamp() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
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
    fn persists_a_completed_execution_timeline() {
        let mut store = ExecutionStore::open_in_memory().expect("execution store");
        let id = store
            .simulate(&refund_capability())
            .expect("simulate execution");

        let execution = store
            .get_execution(id.as_str())
            .expect("load execution")
            .expect("execution exists");
        assert_eq!(execution.status, ExecutionStatus::Completed);
        assert_eq!(execution.backend, ExecutionBackend::Simulated);
        assert_eq!(execution.error, None);
        assert_eq!(execution.effects.len(), 3);
        assert!(
            execution
                .effects
                .iter()
                .all(|effect| effect.status == EffectStatus::Completed)
        );
        assert_eq!(store.list_executions().expect("list executions").len(), 1);
    }

    #[test]
    fn refuses_to_complete_before_all_effects_finish() {
        let mut store = ExecutionStore::open_in_memory().expect("execution store");
        let id = store
            .start_execution(&refund_capability())
            .expect("start execution");

        let error = store
            .complete_execution(&id)
            .expect_err("pending effects must prevent completion");
        assert!(error.to_string().contains("incomplete effects"));
    }

    #[test]
    fn migrates_the_original_experiment_schema() {
        let connection = Connection::open_in_memory().expect("in-memory SQLite");
        connection
            .execute_batch(
                r"
                CREATE TABLE executions (
                    id TEXT PRIMARY KEY,
                    capability_id TEXT NOT NULL,
                    capability_name TEXT NOT NULL,
                    description TEXT NOT NULL,
                    owner TEXT,
                    risk TEXT NOT NULL,
                    status TEXT NOT NULL,
                    started_at TEXT NOT NULL,
                    completed_at TEXT
                );
                CREATE TABLE execution_effects (
                    execution_id TEXT NOT NULL REFERENCES executions(id) ON DELETE CASCADE,
                    ordinal INTEGER NOT NULL,
                    effect_id TEXT NOT NULL,
                    label TEXT NOT NULL,
                    server_id TEXT NOT NULL,
                    tool_name TEXT NOT NULL,
                    status TEXT NOT NULL,
                    started_at TEXT,
                    completed_at TEXT,
                    error TEXT,
                    PRIMARY KEY (execution_id, effect_id),
                    UNIQUE (execution_id, ordinal)
                );
                PRAGMA user_version = 1;
                ",
            )
            .expect("create schema 1");

        let mut store = ExecutionStore::initialize(connection).expect("migrate schema");
        let id = store
            .simulate(&refund_capability())
            .expect("write migrated store");
        let execution = store
            .get_execution(id.as_str())
            .expect("read migrated store")
            .expect("execution exists");

        assert_eq!(execution.backend, ExecutionBackend::Simulated);
    }
}
