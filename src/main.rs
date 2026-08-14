use std::{net::SocketAddr, path::PathBuf, time::Duration};

use anyhow::Context;
use clap::{Parser, Subcommand};
use mcphub_rs::{
    capability::{CapabilityCatalog, CapabilityImplementation},
    duroxide_runtime::DuroxideRuntime,
    execution::{EffectStatus, Execution, ExecutionStatus, ExecutionStore},
    fixture,
    gateway::{MCP_PATH, UpstreamCommand, run_gateway},
    policy::{PolicyDecision, RefundPolicyV1, RefundRequest},
    probe,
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

#[derive(Debug, Subcommand)]
enum ExecutionCommand {
    /// Record a deterministic successful run without invoking its MCP tools.
    Simulate {
        capability: String,
        #[arg(long, default_value = "examples/customer-refund/capabilities.toml")]
        definition: PathBuf,
    },
    /// Run durable Duroxide orchestration with deterministic MCP fixture activities.
    Run {
        capability: String,
        #[arg(long)]
        principal: String,
        #[arg(long)]
        amount_cents: u64,
        #[arg(long, default_value = "examples/customer-refund/capabilities.toml")]
        definition: PathBuf,
        #[arg(long, default_value = "capability-duroxide.sqlite3")]
        runtime_database: PathBuf,
    },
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
                println!("- {}: {}", capability.id, capability.name);
                println!(
                    "  owner: {}",
                    capability.owner.as_deref().unwrap_or("unowned")
                );
                println!("  risk: {}", capability.risk);
                println!(
                    "  policy: {}",
                    capability
                        .policy
                        .as_ref()
                        .map_or("none", |policy| policy.as_str())
                );
                println!("  effects:");
                for effect in &capability.effects {
                    let CapabilityImplementation::McpTool { server, tool } = &effect.implementation;
                    println!("    - {server}.{tool}: {}", effect.label);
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
        ExecutionCommand::Simulate {
            capability,
            definition,
        } => {
            let catalog = CapabilityCatalog::load(&definition)?;
            let capability = catalog.capability(&capability).with_context(|| {
                format!(
                    "capability `{capability}` is not defined in {}",
                    definition.display()
                )
            })?;
            let id = store.simulate(capability)?;
            let execution = store
                .get_execution(id.as_str())?
                .context("simulated execution was not persisted")?;
            print_execution(&execution);
            println!("\nSimulation only: no MCP tool was invoked.");
            Ok(())
        }
        ExecutionCommand::Run {
            capability,
            principal,
            amount_cents,
            definition,
            runtime_database,
        } => {
            let catalog = CapabilityCatalog::load(&definition)?;
            let capability = catalog.capability(&capability).with_context(|| {
                format!(
                    "capability `{capability}` is not defined in {}",
                    definition.display()
                )
            })?;
            let request = RefundRequest::new(principal, amount_cents)?;
            let policy = RefundPolicyV1::evaluate(capability, &request)?;
            let id = if policy.decision.allows_execution() {
                let runtime = DuroxideRuntime::open(&runtime_database).await?;
                runtime.run(&mut store, capability, &policy).await?
            } else {
                store.record_policy_decision(capability, &policy)?
            };
            let execution = store
                .get_execution(id.as_str())?
                .context("policy-gated execution was not persisted")?;
            print_execution(&execution);
            match policy.decision {
                PolicyDecision::Allow { .. } => {
                    println!(
                        "\nPolicy allowed execution. Duroxide persisted the orchestration; activities used deterministic MCP fixtures, not external servers."
                    );
                }
                PolicyDecision::RequireApproval { .. } => {
                    println!("\nRuntime not started: approval is required before delegation.");
                }
                PolicyDecision::Deny { .. } => {
                    println!("\nRuntime not started: policy denied the request.");
                }
            }
            Ok(())
        }
        ExecutionCommand::List => {
            let executions = store.list_executions()?;
            if executions.is_empty() {
                println!("No executions recorded in {}", database.display());
                return Ok(());
            }
            println!("STATUS\tBACKEND\tCAPABILITY\tSTARTED\tID");
            for execution in executions {
                println!(
                    "{}\t{}\t{}\t{}\t{}",
                    execution.status,
                    execution.backend,
                    execution.capability_id,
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

fn print_execution(execution: &Execution) {
    println!("{} ({})", execution.capability_name, execution.id);
    println!("Capability: {}", execution.capability_id);
    println!("Owner: {}", execution.owner.as_deref().unwrap_or("unowned"));
    println!("Risk: {}", execution.risk);
    println!("Backend: {}", execution.backend);
    println!("Status: {}", execution.status);
    println!("Started: {}", execution.started_at);
    if let Some(completed_at) = &execution.completed_at {
        println!("Completed: {completed_at}");
    }
    if let Some(policy) = &execution.policy {
        println!("\nPolicy decision");
        println!("Policy: {}", policy.policy_id);
        println!("Principal: {}", policy.principal);
        println!("Evidence: {}", policy.evidence);
        println!("Decision: {}", policy.decision);
        println!("Reason: {}", policy.decision.reason());
        if let Some(role) = policy.decision.approval_role() {
            println!("Required approval role: {role}");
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
