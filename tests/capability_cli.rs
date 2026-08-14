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
#[allow(clippy::too_many_lines)]
fn routes_refunds_without_starting_blocked_requests() -> anyhow::Result<()> {
    let database = temporary_database("refund-control-plane");
    let runtime = temporary_database("refund-duroxide");
    let blocked_runtime = temporary_database("refund-blocked-duroxide");
    let database_arg = database.to_string_lossy().into_owned();
    let runtime_arg = runtime.to_string_lossy().into_owned();
    let blocked_runtime_arg = blocked_runtime.to_string_lossy().into_owned();

    let inspect = run(&["capability", "inspect"])?;
    ensure!(inspect.contains("refund_customer@1"));
    ensure!(inspect.contains("refund.stripe_mcp.v1"));
    ensure!(inspect.contains("refund.sap.v1"));
    ensure!(inspect.contains("refund.legacy.v1"));

    let stripe = run(&[
        "execution",
        "run",
        "refund_customer",
        "--principal",
        "alice",
        "--role",
        "support-agent",
        "--amount-cents",
        "5000",
        "--region",
        "us",
        "--customer-type",
        "consumer",
        "--database",
        &database_arg,
        "--runtime-database",
        &runtime_arg,
    ])?;
    ensure!(stripe.contains("Capability: refund_customer@1"));
    ensure!(stripe.contains("Actor: alice (human)"));
    ensure!(stripe.contains("Roles: support-agent"));
    ensure!(stripe.contains("Implementation: refund.stripe_mcp.v1"));
    ensure!(stripe.contains("Outcome: selected"));
    ensure!(stripe.contains("✓ stripe.refund — Refund payment"));

    let sap = run(&[
        "execution",
        "run",
        "refund_customer",
        "--principal",
        "alice",
        "--role",
        "support-agent",
        "--amount-cents",
        "5000",
        "--region",
        "eu",
        "--customer-type",
        "consumer",
        "--database",
        &database_arg,
        "--runtime-database",
        &runtime_arg,
    ])?;
    ensure!(sap.contains("Implementation: refund.sap.v1"));
    ensure!(sap.contains("✓ sap.refund_payment — Refund payment"));

    let legacy = run(&[
        "execution",
        "run",
        "refund_customer",
        "--principal",
        "finance",
        "--role",
        "finance-manager",
        "--amount-cents",
        "5000000",
        "--region",
        "us",
        "--customer-type",
        "enterprise",
        "--database",
        &database_arg,
        "--runtime-database",
        &runtime_arg,
    ])?;
    ensure!(legacy.contains("Implementation: refund.legacy.v1"));
    ensure!(legacy.contains("✓ legacy-payment.refund — Refund payment"));

    let approval = run(&[
        "execution",
        "run",
        "refund_customer",
        "--principal",
        "alice",
        "--role",
        "support-agent",
        "--amount-cents",
        "5000000",
        "--database",
        &database_arg,
        "--runtime-database",
        &blocked_runtime_arg,
    ])?;
    ensure!(approval.contains("Status: awaiting_approval"));
    ensure!(approval.contains("Implementation: not-selected"));
    ensure!(approval.contains("Decision: require_approval"));
    ensure!(approval.contains("Required approval role: finance-manager"));
    ensure!(!approval.contains("\nRouting\n"));
    ensure!(
        !blocked_runtime.exists(),
        "approval-gated request must not create a runtime database"
    );

    let no_match = run(&[
        "execution",
        "run",
        "refund_customer",
        "--principal",
        "alice",
        "--role",
        "support-agent",
        "--amount-cents",
        "5000",
        "--region",
        "apac",
        "--database",
        &database_arg,
        "--runtime-database",
        &blocked_runtime_arg,
    ])?;
    ensure!(no_match.contains("Status: failed"));
    ensure!(no_match.contains("Outcome: no_match"));
    ensure!(no_match.contains("Runtime not started: routing failed closed."));
    ensure!(!blocked_runtime.exists());

    let listed = run(&["execution", "list", "--database", &database_arg])?;
    ensure!(
        listed.contains("completed\tduroxide:cap-") && listed.contains("\trefund_customer@1\t"),
        "unexpected list output:\n{listed}"
    );
    ensure!(listed.contains("awaiting_approval\tnot-started\trefund_customer@1"));

    cleanup_database(&database)?;
    cleanup_database(&runtime)?;
    Ok(())
}

#[test]
#[allow(clippy::too_many_lines)]
fn routes_onboarding_while_policy_controls_effects() -> anyhow::Result<()> {
    let database = temporary_database("onboarding-control-plane");
    let runtime = temporary_database("onboarding-duroxide");
    let blocked_runtime = temporary_database("onboarding-blocked-duroxide");
    let database_arg = database.to_string_lossy().into_owned();
    let runtime_arg = runtime.to_string_lossy().into_owned();
    let blocked_runtime_arg = blocked_runtime.to_string_lossy().into_owned();
    let definition = "examples/employee-onboarding/capabilities.toml";

    let contractor = run(&[
        "execution",
        "run",
        "employee_onboarding",
        "--principal",
        "bob",
        "--role",
        "hr-agent",
        "--organization",
        "acquired-co",
        "--employment-type",
        "contractor",
        "--definition",
        definition,
        "--database",
        &database_arg,
        "--runtime-database",
        &runtime_arg,
    ])?;
    ensure!(contractor.contains("Implementation: onboarding.contractor.v1"));
    ensure!(contractor.contains("Obligation: forbid effect github_access"));
    ensure!(contractor.contains(
        "× onboarding.legacy.v1 [priority 200] — policy forbids declared effect `github_access`"
    ));
    ensure!(contractor.contains("✓ hr.create_contractor — Create HR record"));
    ensure!(!contractor.contains("github.grant_access"));

    let employee = run(&[
        "execution",
        "run",
        "employee_onboarding",
        "--principal",
        "bob",
        "--role",
        "hr-agent",
        "--organization",
        "acme",
        "--employment-type",
        "employee",
        "--definition",
        definition,
        "--database",
        &database_arg,
        "--runtime-database",
        &runtime_arg,
    ])?;
    ensure!(employee.contains("Implementation: onboarding.employee.v1"));
    ensure!(employee.contains("✓ github.grant_access — Grant GitHub access"));

    let legacy = run(&[
        "execution",
        "run",
        "employee_onboarding",
        "--principal",
        "bob",
        "--role",
        "hr-agent",
        "--organization",
        "acquired-co",
        "--employment-type",
        "employee",
        "--definition",
        definition,
        "--database",
        &database_arg,
        "--runtime-database",
        &runtime_arg,
    ])?;
    ensure!(legacy.contains("Implementation: onboarding.legacy.v1"));
    ensure!(legacy.contains("✓ legacy-hr.create_worker — Create HR record"));

    let admin = run(&[
        "execution",
        "run",
        "employee_onboarding",
        "--principal",
        "bob",
        "--role",
        "hr-agent",
        "--employment-type",
        "employee",
        "--requested-access",
        "admin",
        "--definition",
        definition,
        "--database",
        &database_arg,
        "--runtime-database",
        &blocked_runtime_arg,
    ])?;
    ensure!(admin.contains("Status: awaiting_approval"));
    ensure!(admin.contains("Required approval role: identity-admin"));
    ensure!(!admin.contains("\nRouting\n"));
    ensure!(
        !blocked_runtime.exists(),
        "approval-gated onboarding must not create a runtime database"
    );

    cleanup_database(&database)?;
    cleanup_database(&runtime)?;
    Ok(())
}

fn cleanup_database(path: &std::path::Path) -> anyhow::Result<()> {
    remove_if_present(path)?;
    let filename = path
        .file_name()
        .context("database filename")?
        .to_string_lossy();
    remove_if_present(&path.with_file_name(format!("{filename}-shm")))?;
    remove_if_present(&path.with_file_name(format!("{filename}-wal")))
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
