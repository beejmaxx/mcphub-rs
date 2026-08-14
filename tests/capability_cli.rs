use std::{path::PathBuf, process::Command, time::SystemTime};

use anyhow::{Context, ensure};

fn temporary_database() -> PathBuf {
    let timestamp = SystemTime::UNIX_EPOCH
        .elapsed()
        .expect("system clock after Unix epoch")
        .as_nanos();
    std::env::temp_dir().join(format!(
        "mcphub-rs-capability-{}-{timestamp}.sqlite3",
        std::process::id()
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
fn simulates_lists_and_shows_a_customer_refund_execution() -> anyhow::Result<()> {
    let database = temporary_database();
    let database_arg = database.to_string_lossy().into_owned();

    let inspect = run(&["capability", "inspect"])?;
    ensure!(inspect.contains("payment.refund"));
    ensure!(inspect.contains("crm.update_case"));
    ensure!(inspect.contains("notification.send_email"));

    let simulated = run(&[
        "execution",
        "simulate",
        "refund_customer",
        "--database",
        &database_arg,
    ])?;
    ensure!(simulated.contains("Simulation only: no MCP tool was invoked."));
    ensure!(simulated.contains("✓ payment.refund — Refund payment"));

    let first_line = simulated.lines().next().context("execution title")?;
    let execution_id = first_line
        .strip_prefix("Refund Customer (")
        .and_then(|line| line.strip_suffix(')'))
        .context("execution id in title")?;

    let listed = run(&["execution", "list", "--database", &database_arg])?;
    ensure!(listed.contains(execution_id));
    ensure!(listed.contains("completed\trefund_customer"));

    let shown = run(&[
        "execution",
        "show",
        execution_id,
        "--database",
        &database_arg,
    ])?;
    ensure!(shown.contains("✓ crm.update_case — Update CRM case"));
    ensure!(shown.contains("✓ notification.send_email — Send refund confirmation"));

    std::fs::remove_file(&database)
        .with_context(|| format!("remove temporary database {}", database.display()))?;
    Ok(())
}
