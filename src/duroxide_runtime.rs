//! Duroxide-backed execution adapter for the capability experiment.
//!
//! The adapter runs real, durably recorded Duroxide orchestrations. Its activities are
//! deterministic fixtures that model MCP bindings; they do not contact MCP servers.

use std::{path::Path, sync::Arc, time::Duration};

use anyhow::{Context, ensure};
use duroxide::{
    ActivityContext, Client, OrchestrationContext, OrchestrationRegistry, OrchestrationStatus,
    providers::sqlite::SqliteProvider,
    runtime::{self, registry::ActivityRegistry},
};
use serde::{Deserialize, Serialize};

use crate::{
    capability::Capability,
    execution::{ExecutionBackend, ExecutionId, ExecutionStore},
    implementation::{AdapterBinding, ImplementationBinding},
};

const ORCHESTRATION_NAME: &str = "CapabilityExecution";
const EXECUTION_TIMEOUT: Duration = Duration::from_secs(10);
const SHUTDOWN_TIMEOUT_MILLIS: u64 = 100;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RuntimeEffect {
    id: String,
    activity_name: String,
    server: String,
    tool: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RuntimeInput {
    effects: Vec<RuntimeEffect>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RuntimeOutput {
    completed_effects: Vec<String>,
}

/// An experimental execution backend using Duroxide for durable orchestration history.
pub struct DuroxideRuntime {
    provider: Arc<SqliteProvider>,
}

impl DuroxideRuntime {
    /// Open or create a file-backed Duroxide store.
    ///
    /// # Errors
    ///
    /// Returns an error when the path is not Unicode, the database file cannot be created, or
    /// Duroxide cannot initialize its schema.
    pub async fn open(path: &Path) -> anyhow::Result<Self> {
        if !path.exists() {
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
                .with_context(|| format!("create Duroxide database {}", path.display()))?;
        }
        let path = path
            .to_str()
            .context("Duroxide database path must be valid Unicode")?;
        Self::from_database_url(&format!("sqlite:{path}")).await
    }

    async fn from_database_url(database_url: &str) -> anyhow::Result<Self> {
        let provider = SqliteProvider::new(database_url, None)
            .await
            .context("initialize Duroxide SQLite provider")?;
        Ok(Self {
            provider: Arc::new(provider),
        })
    }

    /// Execute a capability through Duroxide's orchestrator and project its result into the
    /// capability execution store.
    ///
    /// # Errors
    ///
    /// Returns an error when Duroxide cannot execute the fixture activities or the resulting
    /// execution state cannot be validated and persisted.
    pub async fn run(
        &self,
        store: &mut ExecutionStore,
        execution: &ExecutionId,
        capability: &Capability,
        implementation: &ImplementationBinding,
    ) -> anyhow::Result<ExecutionId> {
        ensure!(
            matches!(implementation.adapter, AdapterBinding::Duroxide { .. }),
            "Duroxide runtime requires a Duroxide implementation binding"
        );
        let instance_id = format!("cap-{}", uuid::Uuid::new_v4().simple());
        store.delegate_execution(
            execution,
            capability,
            implementation,
            &ExecutionBackend::Duroxide {
                instance_id: instance_id.clone(),
            },
        )?;

        let completed_effects = match self.execute(implementation, &instance_id).await {
            Ok(completed_effects) => completed_effects,
            Err(error) => {
                store.fail_execution(execution, "Duroxide orchestration failed")?;
                return Err(error);
            }
        };
        for effect_id in completed_effects {
            store.start_effect(execution, &effect_id)?;
            store.complete_effect(execution, &effect_id)?;
        }
        store.complete_execution(execution)?;
        Ok(execution.clone())
    }

    async fn execute(
        &self,
        implementation: &ImplementationBinding,
        instance_id: &str,
    ) -> anyhow::Result<Vec<String>> {
        let effects = implementation
            .effects
            .iter()
            .map(|effect| RuntimeEffect {
                id: effect.id.clone(),
                activity_name: format!(
                    "mcp/{}/{}@{}",
                    effect.binding.server(),
                    effect.binding.tool(),
                    effect.id
                ),
                server: effect.binding.server().to_string(),
                tool: effect.binding.tool().to_string(),
            })
            .collect::<Vec<_>>();
        let expected_effects = effects
            .iter()
            .map(|effect| effect.id.clone())
            .collect::<Vec<_>>();

        let mut activities = ActivityRegistry::builder();
        for expected in &effects {
            let expected = expected.clone();
            activities = activities.register(
                expected.activity_name.clone(),
                move |_context: ActivityContext, input: String| {
                    let expected = expected.clone();
                    async move {
                        let received: RuntimeEffect = serde_json::from_str(&input)
                            .map_err(|error| format!("decode fixture activity input: {error}"))?;
                        if received != expected {
                            return Err(
                                "fixture activity binding did not match registration".into()
                            );
                        }
                        serde_json::to_string(&received)
                            .map_err(|error| format!("encode fixture activity output: {error}"))
                    }
                },
            );
        }
        let activities = activities
            .build_result()
            .map_err(anyhow::Error::msg)
            .context("build Duroxide activity registry")?;

        let orchestrations = OrchestrationRegistry::builder()
            .register_typed(
                ORCHESTRATION_NAME,
                |context: OrchestrationContext, input: RuntimeInput| async move {
                    execute_capability(context, input).await
                },
            )
            .build_result()
            .map_err(anyhow::Error::msg)
            .context("build Duroxide orchestration registry")?;

        let runtime =
            runtime::Runtime::start_with_store(self.provider.clone(), activities, orchestrations)
                .await;
        let client = Client::new(self.provider.clone());
        let result = async {
            client
                .start_orchestration_typed(
                    instance_id,
                    ORCHESTRATION_NAME,
                    RuntimeInput { effects },
                )
                .await
                .context("start Duroxide capability orchestration")?;
            match client
                .wait_for_orchestration(instance_id, EXECUTION_TIMEOUT)
                .await
                .context("wait for Duroxide capability orchestration")?
            {
                OrchestrationStatus::Completed { output, .. } => {
                    let output: RuntimeOutput = serde_json::from_str(&output)
                        .context("decode Duroxide capability output")?;
                    ensure!(
                        output.completed_effects == expected_effects,
                        "Duroxide returned an inconsistent capability effect sequence"
                    );
                    Ok(output.completed_effects)
                }
                OrchestrationStatus::Failed { details, .. } => {
                    anyhow::bail!(
                        "Duroxide orchestration failed: {}",
                        details.display_message()
                    )
                }
                OrchestrationStatus::NotFound | OrchestrationStatus::Running { .. } => {
                    anyhow::bail!("Duroxide returned a non-terminal status after waiting")
                }
            }
        }
        .await;
        runtime.shutdown(Some(SHUTDOWN_TIMEOUT_MILLIS)).await;
        result
    }
}

async fn execute_capability(
    context: OrchestrationContext,
    input: RuntimeInput,
) -> Result<RuntimeOutput, String> {
    let mut completed_effects = Vec::with_capacity(input.effects.len());
    for effect in input.effects {
        let encoded = serde_json::to_string(&effect)
            .map_err(|error| format!("encode fixture effect: {error}"))?;
        let output = context
            .schedule_activity(&effect.activity_name, encoded)
            .await?;
        let completed: RuntimeEffect = serde_json::from_str(&output)
            .map_err(|error| format!("decode fixture effect: {error}"))?;
        if completed != effect {
            return Err("fixture activity returned a different binding".into());
        }
        completed_effects.push(completed.id);
    }
    Ok(RuntimeOutput { completed_effects })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        capability::CapabilityCatalog,
        control_plane::admit,
        execution::ExecutionStatus,
        policy::{RefundPolicyV1, RefundRequest},
        principal::{
            AssuranceLevel, OrganizationId, Principal, PrincipalContext, PrincipalId,
            PrincipalKind, Role,
        },
        routing::RoutingContext,
    };

    #[tokio::test]
    async fn durably_executes_the_refund_fixture() {
        let catalog = CapabilityCatalog::parse(include_str!(
            "../examples/customer-refund/capabilities.toml"
        ))
        .expect("valid customer-refund catalog");
        let capability = catalog
            .capability("refund_customer")
            .expect("refund capability");
        let runtime_database = tempfile::NamedTempFile::new().expect("runtime database file");
        let runtime = DuroxideRuntime::open(runtime_database.path())
            .await
            .expect("Duroxide runtime");
        let mut store = ExecutionStore::open_in_memory().expect("execution store");
        let principal = PrincipalContext::new(
            Principal {
                id: PrincipalId::new("alice").expect("principal"),
                kind: PrincipalKind::Human,
            },
            OrganizationId::new("acme").expect("organization"),
            [Role::new("support-agent").expect("role")],
            Vec::new(),
            AssuranceLevel::Verified,
        )
        .expect("principal context");
        let request = RefundRequest::new(5_000).expect("refund request");
        let policy =
            RefundPolicyV1::evaluate(capability, &principal, &request).expect("policy evaluation");
        let admission = admit(
            &mut store,
            &catalog,
            capability,
            &policy,
            RoutingContext::from_pairs([("region", "us"), ("customer_type", "consumer")])
                .expect("routing context"),
        )
        .expect("admit execution");
        let implementation = admission.implementation.expect("selected implementation");

        let id = runtime
            .run(
                &mut store,
                &admission.execution_id,
                capability,
                &implementation,
            )
            .await
            .expect("execute capability");
        let execution = store
            .get_execution(id.as_str())
            .expect("load execution")
            .expect("execution exists");

        assert_eq!(execution.status, ExecutionStatus::Completed);
        let instance_id = match &execution.backend {
            ExecutionBackend::Duroxide { instance_id } => instance_id.clone(),
            ExecutionBackend::NotStarted | ExecutionBackend::Simulated => {
                panic!("expected Duroxide backend")
            }
        };
        assert_eq!(execution.decisions[0].evaluation, policy);
        assert_eq!(
            execution
                .implementation_id
                .as_ref()
                .map(crate::implementation::ImplementationId::as_str),
            Some("refund.stripe_mcp.v1")
        );
        assert_eq!(execution.effects.len(), 3);

        drop(runtime);
        let reopened = DuroxideRuntime::open(runtime_database.path())
            .await
            .expect("reopen Duroxide database");
        let status = Client::new(reopened.provider.clone())
            .get_orchestration_status(&instance_id)
            .await
            .expect("load durable orchestration status");
        assert!(matches!(status, OrchestrationStatus::Completed { .. }));
    }
}
