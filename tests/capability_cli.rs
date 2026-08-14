use std::{path::PathBuf, process::Command, time::SystemTime};

use anyhow::{Context, ensure};

fn temporary_database(label: &str) -> PathBuf {
    let timestamp = SystemTime::UNIX_EPOCH
        .elapsed()
        .expect("system clock after Unix epoch")
        .as_nanos();
    std::env::temp_dir().join(format!(
        "mcphub-rs-{label}-{}-{timestamp}.sqlite3",
        std::process::id(),
    ))
}

fn run(arguments: &[&str]) -> anyhow::Result<String> {
    let output = Command::new(env!("CARGO_BIN_EXE_mcphub-rs"))
        .args(arguments)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .context("run capability CLI")?;
    ensure!(
        output.status.success(),
        "CLI failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).context("CLI output is UTF-8")
}

#[test]
fn compares_allowed_and_approval_gated_refunds() -> anyhow::Result<()> {
    let database = temporary_database("capability");
    let runtime_database = temporary_database("duroxide");
    let blocked_runtime_database = temporary_database("blocked-duroxide");
    let database_arg = database.to_string_lossy().into_owned();
    let runtime_database_arg = runtime_database.to_string_lossy().into_owned();
    let blocked_runtime_database_arg = blocked_runtime_database.to_string_lossy().into_owned();

    let inspect = run(&["capability", "inspect"])?;
    ensure!(inspect.contains("payment.refund"));
    ensure!(inspect.contains("crm.update_case"));
    ensure!(inspect.contains("notification.send_email"));
    ensure!(inspect.contains("policy: refund_policy_v1"));

    let simulated = run(&[
        "execution",
        "simulate",
        "refund_customer",
        "--database",
        &database_arg,
    ])?;
    ensure!(simulated.contains("Simulation only: no MCP tool was invoked."));
    ensure!(simulated.contains("Backend: simulated"));
    ensure!(simulated.contains("✓ payment.refund — Refund payment"));

    let first_line = simulated.lines().next().context("execution title")?;
    let execution_id = first_line
        .strip_prefix("Refund Customer (")
        .and_then(|line| line.strip_suffix(')'))
        .context("execution id in title")?;

    let listed = run(&["execution", "list", "--database", &database_arg])?;
    ensure!(listed.contains(execution_id));
    ensure!(listed.contains("completed\tsimulated\trefund_customer"));

    let shown = run(&[
        "execution",
        "show",
        execution_id,
        "--database",
        &database_arg,
    ])?;
    ensure!(shown.contains("✓ crm.update_case — Update CRM case"));
    ensure!(shown.contains("✓ notification.send_email — Send refund confirmation"));

    let durable = run(&[
        "execution",
        "run",
        "refund_customer",
        "--principal",
        "support-agent",
        "--amount-cents",
        "5000",
        "--database",
        &database_arg,
        "--runtime-database",
        &runtime_database_arg,
    ])?;
    ensure!(durable.contains("Backend: duroxide:cap-"));
    ensure!(durable.contains("Decision: allow"));
    ensure!(durable.contains("Evidence: refund amount USD $50.00"));
    ensure!(durable.contains("Policy allowed execution."));
    ensure!(durable.contains("Duroxide persisted the orchestration"));
    ensure!(durable.contains("not external servers"));

    let awaiting_approval = run(&[
        "execution",
        "run",
        "refund_customer",
        "--principal",
        "support-agent",
        "--amount-cents",
        "5000000",
        "--database",
        &database_arg,
        "--runtime-database",
        &blocked_runtime_database_arg,
    ])?;
    ensure!(awaiting_approval.contains("Backend: not-started"));
    ensure!(awaiting_approval.contains("Status: awaiting_approval"));
    ensure!(awaiting_approval.contains("Decision: require_approval"));
    ensure!(awaiting_approval.contains("Evidence: refund amount USD $50000.00"));
    ensure!(awaiting_approval.contains("Required approval role: finance-manager"));
    ensure!(awaiting_approval.contains("Runtime not started"));
    ensure!(
        !blocked_runtime_database.exists(),
        "approval-gated request must not create a Duroxide database"
    );

    let listed = run(&["execution", "list", "--database", &database_arg])?;
    ensure!(listed.contains("completed\tduroxide:cap-"));
    ensure!(listed.contains("awaiting_approval\tnot-started\trefund_customer"));
    ensure!(listed.contains("\trefund_customer\t"));

    std::fs::remove_file(&database)
        .with_context(|| format!("remove temporary database {}", database.display()))?;
    remove_if_present(&runtime_database)?;
    remove_if_present(&runtime_database.with_extension("sqlite3-shm"))?;
    remove_if_present(&runtime_database.with_extension("sqlite3-wal"))?;
    Ok(())
}

fn remove_if_present(path: &std::path::Path) -> anyhow::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => {
            Err(error).with_context(|| format!("remove temporary file {}", path.display()))
        }
    }
}
