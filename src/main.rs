use std::{net::SocketAddr, path::PathBuf, time::Duration};

use anyhow::Context;
use clap::{Parser, Subcommand};
use mcphub_rs::{
    fixture,
    gateway::{MCP_PATH, UpstreamCommand, run_gateway},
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
