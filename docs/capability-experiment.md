# Capability runtime experiment

Status: experimental

## Question

Can a business capability become a useful object above protocol-specific tools,
with an execution history that carries more meaning than a sequence of MCP
calls?

The gateway POC is frozen at `v0.0.1-poc-mcp-gateway`. This experiment is a
separate layer and does not change the gateway transport, routing, security, or
lifecycle model.

## Minimal model

A `Capability` supplies stable business identity, description, owner, risk, and
one or more observable effects. Each effect currently has exactly one
implementation:

```text
CapabilityImplementation::McpTool { server, tool }
```

An `Execution` snapshots that business metadata, records the status of each
effect in SQLite, and identifies its execution backend. Duroxide-backed records
also store the durable Duroxide instance ID. The snapshot is intentional: a
later catalog edit must not rewrite what an earlier execution meant.

```text
Capability
    -> Execution
        -> payment.refund
        -> crm.update_case
        -> notification.send_email
```

## What this is not

The capability document is not a workflow language. It has no branches,
retries, conditions, compensation, data mapping, timers, or scheduling. The
ordered effect list exists only to make the experiment and its timeline
deterministic.

The `execution simulate` command never invokes an MCP tool. It records a
successful timeline so the shape can be evaluated before execution machinery
is justified.

The `execution run` command is the first runtime comparison. Duroxide owns the
durable orchestration and ordered activity history in a separate SQLite
database. The capability layer stores business identity, risk, bindings, the
external instance ID, and a projected effect timeline. The activities are
deterministic MCP fixtures: they validate and return their declared bindings,
but do not contact an MCP gateway or server.

## Try it

```console
cargo run -- capability inspect
cargo run -- execution simulate refund_customer
cargo run -- execution run refund_customer
cargo run -- execution list
cargo run -- execution show EXECUTION_ID
```

The default catalog is
`examples/customer-refund/capabilities.toml`; the default database is
`capability-experiment.sqlite3`. Duroxide history defaults to
`capability-duroxide.sqlite3`. All paths can be overridden.

## Evaluation criteria

The experiment is promising only if the capability object adds information or
control that raw MCP tools and a workflow execution ID do not naturally own:

- a stable business identity independent of protocol and implementation;
- ownership and risk metadata usable before invocation;
- an audit-friendly effect timeline phrased in business terms;
- room for policy and approval to attach to the capability without leaking
  into transport code.

The experiment should stop if its model merely duplicates a workflow
definition, or if callers consistently need only the underlying MCP tools.

## Initial comparison with execution runtimes

The official product descriptions make the boundary fairly sharp:

| System | What it already owns | Possible capability-layer role |
| --- | --- | --- |
| [Temporal](https://docs.temporal.io/) | Crash-resilient execution that resumes after process, network, or infrastructure failure | Stable business identity and policy that can point to a Temporal workflow without reimplementing it |
| [Conductor](https://orkes.io/content/developer-guides/workflows) | Task ordering, conditions, retries, state, failure handling, approvals, and workflow definitions; its gateway can expose workflows as MCP tools | Only compelling if one identity and policy layer must span Conductor and non-Conductor implementations |
| [Duroxide](https://github.com/microsoft/duroxide) | Embeddable durable Rust execution, deterministic activities, timers, retries, cancellation, and compensation | Business metadata and cross-runtime history above an in-process Rust orchestrator |

This comparison weakens any case for building execution mechanics here.
Conductor in particular already associates workflow definitions with business
logic and ownership metadata, and can expose workflows over MCP. A separate
capability object earns its place only if it stays implementation-independent
and provides materially useful identity, risk, policy, or audit semantics
across raw MCP tools and multiple orchestration runtimes.

## First evidence from Duroxide

The adapter confirms a clean ownership boundary is possible: Duroxide can own
execution mechanics while `Execution` retains a runtime-independent business
identity and links to Duroxide's instance. It also adds a substantial SQLx-based
dependency footprint beside the gateway's existing SQLite client and forces
`rusqlite` from 0.38 to 0.32.1 so both clients can link the same
`libsqlite3-sys` release. The current crate metadata also locks SQLx's optional
MySQL/RSA branch, which carries an unfixed RustSec advisory even though the
branch is absent from all resolved build graphs. CI explicitly proves it
remains unreachable before applying the lockfile-only exception. These costs
are useful evidence against embedding a runtime without a clear product
benefit.

The current Duroxide SQLite provider also emits retryable database-lock warnings
during some single-execution tests. The executions complete successfully, but
that behavior is part of the experiment's evidence rather than something this
repository should conceal with another round of gateway-style hardening.

This does not yet prove the capability layer is valuable. The next question is
whether owner/risk/business-effect context improves one concrete operator or
policy decision when compared with Duroxide's native history. External MCP
invocation is intentionally deferred until that question has a compelling
answer. Do not add a workflow DSL to make the comparison look favorable.
