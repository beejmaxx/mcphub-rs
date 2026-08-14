use std::{net::SocketAddr, path::PathBuf, time::Duration};

use anyhow::Context;
use clap::{Parser, Subcommand};
use mcphub_rs::{
    capability::CapabilityCatalog,
    control_plane::admit,
    duroxide_runtime::DuroxideRuntime,
    execution::{EffectStatus, Execution, ExecutionBackend, ExecutionStatus, ExecutionStore},
    fixture,
    gateway::{MCP_PATH, UpstreamCommand, run_gateway},
    implementation::AdapterBinding,
    policy::{
        AccessLevel, EmploymentType, OnboardingPolicyV1, OnboardingRequest, PolicyDecision,
        PolicyEvaluation, RefundPolicyV1, RefundRequest,
    },
    principal::{
        AssuranceLevel, OrganizationId, Principal, PrincipalContext, PrincipalId, PrincipalKind,
        Role,
    },
    probe,
    routing::RoutingContext,
};
use rmcp::model::{CallToolRequestParams, CallToolResponse};
use serde_json::json;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(version, about = "Rust-native MCP gateway proof of concept")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Start the development-only gateway on loopback.
    Serve {
        #[arg(long, default_value = "127.0.0.1:3737")]
        bind: SocketAddr,
        /// Override the executable used for the built-in fixture.
        #[arg(long, hide = true)]
        fixture_program: Option<PathBuf>,
        /// Record the supervised fixture PID for process-lifecycle tests.
        #[arg(long, hide = true)]
        fixture_pid_file: Option<PathBuf>,
    },
    /// Run the in-repo fixture as a stdio MCP server.
    #[command(hide = true)]
    Fixture,
    /// Start a child that deliberately never performs MCP discovery.
    #[command(hide = true)]
    FixtureHang,
    /// Run the fixture after recording its PID for ownership tests.
    #[command(hide = true)]
    FixturePid { pid_file: PathBuf },
    /// Publish a valid output schema but return invalid structured content.
    #[command(hide = true)]
    FixtureInvalidOutput,
    /// Publish invalid standardized-header annotations.
    #[command(hide = true)]
    FixtureInvalidHeader,
    /// Write beyond the retained stderr limit, then serve normally.
    #[command(hide = true)]
    FixtureNoisyStderr,
    /// Emit an invalid MCP frame larger than the gateway transport limit.
    #[command(hide = true)]
    FixtureOversize,
    /// Exercise discovery, tools/list, and tools/call against a running POC.
    Probe {
        #[arg(long, default_value = "http://127.0.0.1:3737/mcp/s/fixture")]
        url: String,
        #[arg(long, default_value = "hello through mcphub-rs")]
        message: String,
    },
    /// Inspect experimental business-capability metadata.
    Capability {
        #[command(subcommand)]
        command: CapabilityCommand,
    },
    /// Run and inspect experimental capability execution records.
    Execution {
        #[arg(long, default_value = "capability-experiment.sqlite3", global = true)]
        database: PathBuf,
        #[command(subcommand)]
        command: ExecutionCommand,
    },
}

#[derive(Debug, Subcommand)]
enum CapabilityCommand {
    /// Validate and print a capability catalog.
    Inspect {
        #[arg(long, default_value = "examples/customer-refund/capabilities.toml")]
        definition: PathBuf,
    },
}

#[derive(Debug, clap::Args)]
struct ExecutionRunArguments {
    capability: String,
    #[arg(long)]
    principal: String,
    #[arg(long, required = true)]
    role: Vec<String>,
    #[arg(long, default_value = "acme")]
    organization: String,
    #[arg(long)]
    amount_cents: Option<u64>,
    #[arg(long, default_value = "us")]
    region: String,
    #[arg(long, default_value = "consumer")]
    customer_type: String,
    #[arg(long)]
    employment_type: Option<String>,
    #[arg(long, default_value = "standard")]
    requested_access: String,
    #[arg(long, default_value = "examples/customer-refund/capabilities.toml")]
    definition: PathBuf,
    #[arg(long, default_value = "capability-duroxide.sqlite3")]
    runtime_database: PathBuf,
}

#[derive(Debug, Subcommand)]
enum ExecutionCommand {
    /// Apply policy and routing, then run the selected deterministic fixture implementation.
    Run(Box<ExecutionRunArguments>),
    /// List recorded capability executions.
    List,
    /// Show one execution and its effect timeline.
    Show { id: String },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    init_tracing();

    match Cli::parse().command {
        Command::Serve {
            bind,
            fixture_program,
            fixture_pid_file,
        } => serve(bind, fixture_program, fixture_pid_file).await,
        Command::Fixture => fixture::run_stdio().await,
        Command::FixtureHang => std::future::pending().await,
        Command::FixturePid { pid_file } => fixture::run_stdio_with_pid(&pid_file).await,
        Command::FixtureInvalidOutput => fixture::run_invalid_output_stdio().await,
        Command::FixtureInvalidHeader => fixture::run_invalid_header_stdio().await,
        Command::FixtureNoisyStderr => fixture::run_noisy_stderr_stdio().await,
        Command::FixtureOversize => fixture::write_oversized_stdout(),
        Command::Probe { url, message } => run_probe(&url, &message).await,
        Command::Capability { command } => run_capability_command(command),
        Command::Execution { database, command } => run_execution_command(&database, command).await,
    }
}

fn run_capability_command(command: CapabilityCommand) -> anyhow::Result<()> {
    match command {
        CapabilityCommand::Inspect { definition } => {
            let catalog = CapabilityCatalog::load(&definition)?;
            println!("Capability catalog: {}", definition.display());
            println!("\nMCP servers");
            for server in &catalog.servers {
                println!("- {} ({})", server.id, server.name);
            }
            println!("\nCapabilities");
            for capability in &catalog.capabilities {
                println!(
                    "- {}@{}: {}",
                    capability.id, capability.version, capability.name
                );
                println!(
                    "  owner: {}",
                    capability.owner.as_deref().unwrap_or("unowned")
                );
                println!("  risk: {}", capability.risk);
                println!("  policy: {}", capability.policy);
                println!("  contract effects:");
                for effect in &capability.effects {
                    let qualifier = if effect.conditional {
                        "conditional"
                    } else {
                        "required"
                    };
                    println!("    - {} ({qualifier}): {}", effect.id, effect.label);
                }
                println!("  implementations:");
                for implementation in catalog.implementations_for(capability) {
                    println!(
                        "    - {} [priority {}] via {}",
                        implementation.id, implementation.priority, implementation.adapter
                    );
                    for (key, values) in &implementation.eligibility.attributes {
                        println!("      {key}: {}", values.join(", "));
                    }
                    for effect in &implementation.effects {
                        println!(
                            "      effect {}: {}.{}",
                            effect.id,
                            effect.binding.server(),
                            effect.binding.tool()
                        );
                    }
                }
            }
            Ok(())
        }
    }
}

async fn run_execution_command(
    database: &std::path::Path,
    command: ExecutionCommand,
) -> anyhow::Result<()> {
    let mut store = ExecutionStore::open(database)?;
    match command {
        ExecutionCommand::Run(arguments) => run_capability_execution(&mut store, *arguments).await,
        ExecutionCommand::List => {
            let executions = store.list_executions()?;
            if executions.is_empty() {
                println!("No executions recorded in {}", database.display());
                return Ok(());
            }
            println!("STATUS\tBACKEND\tCAPABILITY\tSTARTED\tID");
            for execution in executions {
                println!(
                    "{}\t{}\t{}@{}\t{}\t{}",
                    execution.status,
                    execution.backend,
                    execution.capability_id,
                    execution.capability_version,
                    execution.started_at,
                    execution.id
                );
            }
            Ok(())
        }
        ExecutionCommand::Show { id } => {
            let execution = store
                .get_execution(&id)?
                .with_context(|| format!("execution `{id}` does not exist"))?;
            print_execution(&execution);
            Ok(())
        }
    }
}

async fn run_capability_execution(
    store: &mut ExecutionStore,
    arguments: ExecutionRunArguments,
) -> anyhow::Result<()> {
    let ExecutionRunArguments {
        capability,
        principal,
        role,
        organization,
        amount_cents,
        region,
        customer_type,
        employment_type,
        requested_access,
        definition,
        runtime_database,
    } = arguments;
    let catalog = CapabilityCatalog::load(&definition)?;
    let capability = catalog.capability(&capability).with_context(|| {
        format!(
            "capability `{capability}` is not defined in {}",
            definition.display()
        )
    })?;
    let principal = principal_context(&principal, &organization, role)?;
    let (policy, routing_context) = policy_and_routing(
        capability,
        &principal,
        amount_cents,
        &region,
        &customer_type,
        employment_type.as_deref(),
        &requested_access,
        &organization,
    )?;
    let admission = admit(store, &catalog, capability, &policy, routing_context)?;
    if let Some(implementation) = &admission.implementation {
        match &implementation.adapter {
            AdapterBinding::Duroxide { .. } => {
                let runtime = match DuroxideRuntime::open(&runtime_database).await {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        store.fail_admission(
                            &admission.execution_id,
                            "runtime initialization failed",
                        )?;
                        return Err(error);
                    }
                };
                runtime
                    .run(store, &admission.execution_id, capability, implementation)
                    .await?;
            }
            AdapterBinding::Simulated { .. } => {
                simulate_implementation(
                    store,
                    &admission.execution_id,
                    capability,
                    implementation,
                )?;
            }
            AdapterBinding::Mcp { .. } => {
                store.fail_admission(
                    &admission.execution_id,
                    "direct MCP adapter is not implemented by this experiment",
                )?;
                anyhow::bail!(
                    "direct MCP execution is outside this experiment; route was recorded"
                );
            }
        }
    }
    let execution = store
        .get_execution(admission.execution_id.as_str())?
        .context("policy-gated execution was not persisted")?;
    print_execution(&execution);
    match (&policy.decision, execution.status) {
        (PolicyDecision::Allow { .. }, ExecutionStatus::Completed) => {
            println!(
                "\nPolicy allowed execution, routing selected one implementation, and its adapter persisted deterministic fixture activities."
            );
        }
        (PolicyDecision::Allow { .. }, ExecutionStatus::Failed) => {
            println!("\nRuntime not started: routing failed closed.");
        }
        (PolicyDecision::RequireApproval { .. }, _) => {
            println!("\nRuntime not started: approval is required before delegation.");
        }
        (PolicyDecision::Deny { .. }, _) => {
            println!("\nRuntime not started: policy denied the request.");
        }
        (PolicyDecision::Allow { .. }, _) => {}
    }
    Ok(())
}

fn principal_context(
    principal: &str,
    organization: &str,
    roles: Vec<String>,
) -> anyhow::Result<PrincipalContext> {
    PrincipalContext::new(
        Principal {
            id: PrincipalId::new(principal)?,
            kind: PrincipalKind::Human,
        },
        OrganizationId::new(organization)?,
        roles
            .into_iter()
            .map(Role::new)
            .collect::<anyhow::Result<Vec<_>>>()?,
        Vec::new(),
        AssuranceLevel::Verified,
    )
}

#[allow(clippy::too_many_arguments)]
fn policy_and_routing(
    capability: &mcphub_rs::capability::Capability,
    principal: &PrincipalContext,
    amount_cents: Option<u64>,
    region: &str,
    customer_type: &str,
    employment_type: Option<&str>,
    requested_access: &str,
    organization: &str,
) -> anyhow::Result<(PolicyEvaluation, RoutingContext)> {
    match capability.id.as_str() {
        "refund_customer" => {
            let amount_cents = amount_cents.context("refund_customer requires --amount-cents")?;
            let policy = RefundPolicyV1::evaluate(
                capability,
                principal,
                &RefundRequest::new(amount_cents)?,
            )?;
            let routing =
                RoutingContext::from_pairs([("region", region), ("customer_type", customer_type)])?;
            Ok((policy, routing))
        }
        "employee_onboarding" => {
            let employment_type = employment_type
                .context("employee_onboarding requires --employment-type")?
                .parse::<EmploymentType>()?;
            let requested_access = requested_access.parse::<AccessLevel>()?;
            let policy = OnboardingPolicyV1::evaluate(
                capability,
                principal,
                &OnboardingRequest {
                    employment_type,
                    requested_access,
                },
            )?;
            let routing = RoutingContext::from_pairs([
                ("employment_type", employment_type.to_string()),
                ("organization", organization.to_owned()),
            ])?;
            Ok((policy, routing))
        }
        id => anyhow::bail!("no typed experiment policy is registered for `{id}`"),
    }
}

fn simulate_implementation(
    store: &mut ExecutionStore,
    execution: &mcphub_rs::execution::ExecutionId,
    capability: &mcphub_rs::capability::Capability,
    implementation: &mcphub_rs::implementation::ImplementationBinding,
) -> anyhow::Result<()> {
    store.delegate_execution(
        execution,
        capability,
        implementation,
        &ExecutionBackend::Simulated,
    )?;
    for effect in &implementation.effects {
        store.start_effect(execution, &effect.id)?;
        store.complete_effect(execution, &effect.id)?;
    }
    store.complete_execution(execution)
}

fn print_execution(execution: &Execution) {
    println!("{} ({})", execution.capability_name, execution.id);
    println!(
        "Capability: {}@{}",
        execution.capability_id, execution.capability_version
    );
    println!("Owner: {}", execution.owner.as_deref().unwrap_or("unowned"));
    println!("Risk: {}", execution.risk);
    println!(
        "Implementation: {}",
        execution
            .implementation_id
            .as_ref()
            .map_or("not-selected", |implementation| implementation.as_str())
    );
    println!("Backend: {}", execution.backend);
    println!("Status: {}", execution.status);
    println!("Started: {}", execution.started_at);
    if let Some(completed_at) = &execution.completed_at {
        println!("Completed: {completed_at}");
    }
    if let Some(principal) = &execution.principal {
        println!("\nPrincipal");
        println!("Actor: {} ({})", principal.actor.id, principal.actor.kind);
        println!("Organization: {}", principal.organization);
        println!(
            "Roles: {}",
            principal
                .roles
                .iter()
                .map(Role::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        );
        println!("Assurance: {}", principal.assurance);
        if principal.delegation_chain.is_empty() {
            println!("Delegation: direct authority");
        } else {
            println!("Delegation:");
            for delegation in &principal.delegation_chain {
                println!(
                    "  - {} -> {} [{}]",
                    delegation.from,
                    delegation.to,
                    delegation
                        .capabilities
                        .iter()
                        .map(mcphub_rs::capability::CapabilityId::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
        }
    }
    for decision in &execution.decisions {
        let policy = &decision.evaluation;
        println!("\nPolicy decision #{}", decision.sequence);
        println!("Policy: {}", policy.policy_id);
        println!("Evidence: {}", policy.evidence);
        println!("Decision: {}", policy.decision);
        println!("Reason: {}", policy.decision.reason());
        for obligation in policy.decision.obligations() {
            println!("Obligation: {obligation}");
        }
        if let Some(role) = policy.decision.approval_role() {
            println!("Required approval role: {role}");
        }
    }
    if let Some(routing) = &execution.routing {
        println!("\nRouting");
        println!("Outcome: {}", routing.outcome);
        println!("Reason: {}", routing.reason);
        for candidate in &routing.candidates {
            let marker = if candidate.eligible { "✓" } else { "×" };
            println!(
                "{marker} {} [priority {}] — {}",
                candidate.implementation_id, candidate.priority, candidate.reason
            );
        }
    }
    println!("\nTimeline");
    for effect in &execution.effects {
        let marker = match effect.status {
            EffectStatus::Completed => "✓",
            EffectStatus::Running => "→",
            EffectStatus::Pending => "○",
            EffectStatus::Failed => "✗",
        };
        println!(
            "{marker} {}.{} — {}",
            effect.server, effect.tool, effect.label
        );
    }
    if execution.status == ExecutionStatus::Failed {
        println!(
            "\nExecution failed: {}",
            execution.error.as_deref().unwrap_or("unknown failure")
        );
    }
}

fn init_tracing() {
    // Dependency protocol logs can contain payloads. Keep the default filter
    // limited to this crate; operators can opt into more through RUST_LOG.
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("off,mcphub_rs=info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_target(false)
        .init();
}

async fn serve(
    bind: SocketAddr,
    fixture_program: Option<PathBuf>,
    fixture_pid_file: Option<PathBuf>,
) -> anyhow::Result<()> {
    let listener = TcpListener::bind(bind)
        .await
        .with_context(|| format!("bind gateway to {bind}"))?;
    let executable = match fixture_program {
        Some(path) => path,
        None => std::env::current_exe().context("resolve current executable")?,
    };
    let command = if let Some(pid_file) = fixture_pid_file {
        UpstreamCommand::new(executable)
            .arg("fixture-pid")
            .arg(pid_file.to_string_lossy())
    } else {
        UpstreamCommand::new(executable).arg("fixture")
    };
    let shutdown = CancellationToken::new();
    let gateway = run_gateway(listener, command, shutdown.clone());
    tokio::pin!(gateway);
    tokio::select! {
        result = &mut gateway => result,
        signal = wait_for_shutdown_signal() => {
            signal?;
            shutdown.cancel();
            gateway.await
        }
    }
}

#[cfg(unix)]
async fn wait_for_shutdown_signal() -> anyhow::Result<()> {
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .context("install SIGTERM handler")?;
    tokio::select! {
        result = tokio::signal::ctrl_c() => result.context("wait for Ctrl-C"),
        _ = terminate.recv() => Ok(()),
    }
}

#[cfg(not(unix))]
async fn wait_for_shutdown_signal() -> anyhow::Result<()> {
    tokio::signal::ctrl_c().await.context("wait for Ctrl-C")
}

async fn run_probe(url: &str, message: &str) -> anyhow::Result<()> {
    let mut client = probe::connect(url).await?;
    let operation = tokio::time::timeout(Duration::from_secs(10), async {
        let tools = client
            .list_all_tools()
            .await
            .context("list gateway tools")?;
        let arguments = serde_json::from_value(json!({ "message": message }))
            .context("construct echo arguments")?;
        let response = client
            .call_tool_once(CallToolRequestParams::new("echo").with_arguments(arguments))
            .await
            .context("call gateway echo tool")?;

        let result = match response {
            CallToolResponse::Complete(result) => result,
            other => anyhow::bail!("gateway returned an incomplete tool response: {other:?}"),
        };

        serde_json::to_string_pretty(&json!({
            "endpoint": url,
            "route": MCP_PATH,
            "tools": tools.iter().map(|tool| tool.name.as_ref()).collect::<Vec<_>>(),
            "echo": result,
        }))
        .context("serialize probe output")
    })
    .await
    .context("probe operation timed out");

    let close = tokio::time::timeout(Duration::from_secs(3), client.close())
        .await
        .context("probe close timed out")?
        .context("close probe client");
    let output = operation??;
    close?;
    println!("{output}");
    Ok(())
}
