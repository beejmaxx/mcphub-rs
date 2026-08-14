use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, SystemTime},
};

use anyhow::{Context, ensure};
use mcphub_rs::{
    gateway::{MCP_PATH, UPSTREAM_CALL_TIMEOUT, UpstreamCommand, run_gateway},
    probe,
};
use rmcp::model::{CallToolRequestParams, CallToolResponse, PaginatedRequestParams};
use serde_json::json;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    process::Command,
    sync::oneshot,
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

async fn stop_gateway(
    shutdown: CancellationToken,
    mut server: JoinHandle<anyhow::Result<()>>,
) -> anyhow::Result<()> {
    shutdown.cancel();
    if let Ok(result) = tokio::time::timeout(Duration::from_secs(10), &mut server).await {
        result.context("join gateway task")?
    } else {
        server.abort();
        let _ = server.await;
        anyhow::bail!("gateway cleanup timed out");
    }
}

fn temporary_pid_file(label: &str) -> PathBuf {
    let timestamp = SystemTime::UNIX_EPOCH
        .elapsed()
        .expect("system clock after Unix epoch")
        .as_nanos();
    std::env::temp_dir().join(format!(
        "mcphub-rs-{label}-{}-{timestamp}.pid",
        std::process::id()
    ))
}

async fn wait_for_pid(path: &Path) -> anyhow::Result<u32> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    loop {
        if let Ok(contents) = std::fs::read_to_string(path) {
            return contents.trim().parse().context("parse fixture PID");
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "fixture did not record its PID"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[cfg(unix)]
async fn wait_for_process_exit(pid: u32) -> anyhow::Result<()> {
    use nix::{errno::Errno, sys::signal::kill, unistd::Pid};

    let pid = i32::try_from(pid).context("fixture PID fits i32")?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    loop {
        if let Err(Errno::ESRCH) = kill(Pid::from_raw(pid), None) {
            return Ok(());
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "fixture process {pid} survived gateway shutdown"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lists_calls_and_cancels_a_stdio_fixture_through_http() -> anyhow::Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let shutdown = CancellationToken::new();
    let server = tokio::spawn(run_gateway(
        listener,
        UpstreamCommand::new(env!("CARGO_BIN_EXE_mcphub-rs")).arg("fixture"),
        shutdown.clone(),
    ));

    let scenario = tokio::time::timeout(Duration::from_secs(15), async {
        let url = format!("http://{address}{MCP_PATH}");

        let forbidden = reqwest::Client::new()
            .post(&url)
            .header("Origin", "https://evil.example")
            .body("{}")
            .send()
            .await?;
        ensure!(
            forbidden.status() == reqwest::StatusCode::FORBIDDEN,
            "hostile Origin was not rejected"
        );

        let suffix = reqwest::Client::new()
            .post(format!("{url}/extra"))
            .body("{}")
            .send()
            .await?;
        ensure!(
            suffix.status() == reqwest::StatusCode::NOT_FOUND,
            "suffix path unexpectedly matched the MCP endpoint"
        );

        let mut client = probe::connect(url).await?;
        let client_scenario = async {
            let tools = client.list_all_tools().await?;
            let names = tools
                .iter()
                .map(|tool| tool.name.as_ref())
                .collect::<Vec<_>>();
            ensure!(
                names == ["add", "cancellation_count", "echo", "wait_for_cancel"],
                "unexpected fixture catalog: {names:?}"
            );

            let stale_cursor =
                PaginatedRequestParams::default().with_cursor(Some("never-issued".to_owned()));
            ensure!(
                client.list_tools(Some(stale_cursor)).await.is_err(),
                "gateway accepted a cursor it never issued"
            );

            let arguments = serde_json::from_value(json!({ "message": "through the gateway" }))?;
            let response = client
                .call_tool_once(CallToolRequestParams::new("echo").with_arguments(arguments))
                .await?;
            let CallToolResponse::Complete(result) = response else {
                anyhow::bail!("expected a complete tool result");
            };
            ensure!(
                result.structured_content == Some(json!({ "message": "through the gateway" })),
                "echo returned unexpected structured content"
            );

            let started = tokio::time::Instant::now();
            let Err(call_error) = client
                .call_tool_once(CallToolRequestParams::new("wait_for_cancel"))
                .await
            else {
                anyhow::bail!("wait_for_cancel should hit the gateway deadline");
            };
            ensure!(
                started.elapsed() >= UPSTREAM_CALL_TIMEOUT,
                "gateway returned before its upstream deadline: {call_error}"
            );

            let cancellation_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
            loop {
                let response = client
                    .call_tool_once(CallToolRequestParams::new("cancellation_count"))
                    .await?;
                let CallToolResponse::Complete(result) = response else {
                    anyhow::bail!("expected a complete cancellation count result");
                };
                if result.structured_content == Some(json!({ "cancellations": 1 })) {
                    break;
                }
                ensure!(
                    tokio::time::Instant::now() < cancellation_deadline,
                    "fixture did not observe the upstream cancellation"
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            anyhow::Ok(())
        }
        .await;
        let close_result = client.close().await.context("close probe client");
        client_scenario?;
        close_result
    })
    .await;

    let cleanup = stop_gateway(shutdown, server).await;
    let scenario = scenario.context("gateway integration scenario timed out")?;
    scenario?;
    cleanup
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejects_an_upstream_result_that_violates_its_output_schema() -> anyhow::Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let shutdown = CancellationToken::new();
    let server = tokio::spawn(run_gateway(
        listener,
        UpstreamCommand::new(env!("CARGO_BIN_EXE_mcphub-rs")).arg("fixture-invalid-output"),
        shutdown.clone(),
    ));

    let scenario = tokio::time::timeout(Duration::from_secs(10), async {
        let mut client = probe::connect(format!("http://{address}{MCP_PATH}")).await?;
        let result = client
            .call_tool_once(CallToolRequestParams::new("invalid_output"))
            .await;
        let close = client.close().await.context("close probe client");
        ensure!(result.is_err(), "invalid structured output was relayed");
        close?;
        anyhow::Ok(())
    })
    .await
    .context("invalid-output scenario timed out")?;

    let cleanup = stop_gateway(shutdown, server).await;
    scenario?;
    cleanup
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejects_invalid_header_annotations_during_catalog_ingestion() -> anyhow::Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let shutdown = CancellationToken::new();
    let mut server = tokio::spawn(run_gateway(
        listener,
        UpstreamCommand::new(env!("CARGO_BIN_EXE_mcphub-rs")).arg("fixture-invalid-header"),
        shutdown.clone(),
    ));

    let result = tokio::time::timeout(Duration::from_secs(6), &mut server)
        .await
        .context("invalid header fixture did not fail startup")?
        .context("join gateway task")?;
    if result.is_ok() {
        shutdown.cancel();
    }
    let error = result.expect_err("invalid header annotations unexpectedly passed startup");
    ensure!(
        format!("{error:#}").contains("invalid x-mcp-header"),
        "startup failed for an unexpected reason: {error:#}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn continuously_drains_stderr_after_the_capture_limit() -> anyhow::Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let shutdown = CancellationToken::new();
    let server = tokio::spawn(run_gateway(
        listener,
        UpstreamCommand::new(env!("CARGO_BIN_EXE_mcphub-rs")).arg("fixture-noisy-stderr"),
        shutdown.clone(),
    ));

    let scenario = tokio::time::timeout(Duration::from_secs(10), async {
        let mut client = probe::connect(format!("http://{address}{MCP_PATH}")).await?;
        let arguments = serde_json::from_value(json!({ "message": "still alive" }))?;
        let response = client
            .call_tool_once(CallToolRequestParams::new("echo").with_arguments(arguments))
            .await?;
        ensure!(
            matches!(response, CallToolResponse::Complete(_)),
            "noisy fixture returned an incomplete response"
        );
        client.close().await.context("close probe client")?;
        anyhow::Ok(())
    })
    .await
    .context("noisy-stderr scenario timed out")?;

    let cleanup = stop_gateway(shutdown, server).await;
    scenario?;
    cleanup
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_force_closes_a_partial_http_request() -> anyhow::Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let shutdown = CancellationToken::new();
    let server = tokio::spawn(run_gateway(
        listener,
        UpstreamCommand::new(env!("CARGO_BIN_EXE_mcphub-rs")).arg("fixture"),
        shutdown.clone(),
    ));

    let mut client = probe::connect(format!("http://{address}{MCP_PATH}")).await?;
    client.close().await.context("close readiness probe")?;

    let mut partial = TcpStream::connect(address).await?;
    partial
        .write_all(
            format!(
                "POST {MCP_PATH} HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{{"
            )
            .as_bytes(),
        )
        .await?;
    tokio::time::sleep(Duration::from_millis(50)).await;

    let started = tokio::time::Instant::now();
    stop_gateway(shutdown, server).await?;
    ensure!(
        started.elapsed() < Duration::from_secs(5),
        "partial HTTP request exceeded the hard shutdown deadline"
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aborting_the_gateway_task_kills_its_supervised_child() -> anyhow::Result<()> {
    let pid_file = temporary_pid_file("abort");
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let server = tokio::spawn(run_gateway(
        listener,
        UpstreamCommand::new(env!("CARGO_BIN_EXE_mcphub-rs"))
            .arg("fixture-pid")
            .arg(pid_file.to_string_lossy()),
        CancellationToken::new(),
    ));

    let fixture_pid = wait_for_pid(&pid_file).await?;
    let mut client = probe::connect(format!("http://{address}{MCP_PATH}")).await?;
    client.close().await.context("close readiness probe")?;
    server.abort();
    let _ = server.await;
    wait_for_process_exit(fixture_pid).await?;
    let _ = std::fs::remove_file(pid_file);
    Ok(())
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sigterm_drains_the_gateway_and_kills_its_supervised_child() -> anyhow::Result<()> {
    use nix::{sys::signal::Signal, sys::signal::kill, unistd::Pid};

    let pid_file = temporary_pid_file("sigterm");
    let mut gateway = Command::new(env!("CARGO_BIN_EXE_mcphub-rs"))
        .arg("serve")
        .arg("--bind")
        .arg("127.0.0.1:0")
        .arg("--fixture-pid-file")
        .arg(&pid_file)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let stderr = gateway.stderr.take().context("gateway stderr is piped")?;
    let (ready_sender, ready_receiver) = oneshot::channel();
    let stderr_task = tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        let mut output = String::new();
        let mut ready_sender = Some(ready_sender);
        while let Some(line) = lines.next_line().await? {
            if line.contains("gateway ready")
                && let Some(sender) = ready_sender.take()
            {
                let _ = sender.send(());
            }
            output.push_str(&line);
            output.push('\n');
        }
        std::io::Result::Ok(output)
    });

    let fixture_pid = wait_for_pid(&pid_file).await?;
    tokio::time::timeout(Duration::from_secs(6), ready_receiver)
        .await
        .context("gateway did not become ready before SIGTERM")?
        .context("gateway exited before reporting readiness")?;
    let gateway_pid = i32::try_from(gateway.id().context("gateway has a PID")?)?;
    kill(Pid::from_raw(gateway_pid), Signal::SIGTERM)?;
    let status = tokio::time::timeout(Duration::from_secs(6), gateway.wait())
        .await
        .context("gateway ignored SIGTERM")??;
    let stderr = stderr_task
        .await
        .context("join gateway stderr reader")?
        .context("read gateway stderr")?;
    ensure!(
        status.success(),
        "gateway exited unsuccessfully: {status}; stderr: {stderr}",
    );
    wait_for_process_exit(fixture_pid).await?;
    let _ = std::fs::remove_file(pid_file);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_interrupts_a_hung_upstream_discovery() -> anyhow::Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let shutdown = CancellationToken::new();
    let mut server = tokio::spawn(run_gateway(
        listener,
        UpstreamCommand::new(env!("CARGO_BIN_EXE_mcphub-rs")).arg("fixture-hang"),
        shutdown.clone(),
    ));

    tokio::time::sleep(Duration::from_millis(100)).await;
    shutdown.cancel();
    let result = if let Ok(result) = tokio::time::timeout(Duration::from_secs(4), &mut server).await
    {
        result.context("join gateway task")?
    } else {
        server.abort();
        let _ = server.await;
        anyhow::bail!("hung discovery ignored shutdown");
    };
    ensure!(
        result.is_err(),
        "startup cancellation unexpectedly reported readiness"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversized_upstream_frame_fails_startup() -> anyhow::Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let shutdown = CancellationToken::new();
    let mut server = tokio::spawn(run_gateway(
        listener,
        UpstreamCommand::new(env!("CARGO_BIN_EXE_mcphub-rs")).arg("fixture-oversize"),
        shutdown.clone(),
    ));

    let result = if let Ok(result) = tokio::time::timeout(Duration::from_secs(5), &mut server).await
    {
        result.context("join gateway task")?
    } else {
        shutdown.cancel();
        server.abort();
        let _ = server.await;
        anyhow::bail!("oversized upstream frame did not fail startup promptly");
    };
    ensure!(
        result.is_err(),
        "oversized upstream frame unexpectedly completed discovery"
    );
    Ok(())
}
