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

An `Execution` snapshots that business metadata and records the status of each
effect in SQLite. The snapshot is intentional: a later catalog edit must not
rewrite what an earlier execution meant.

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

## Try it

```console
cargo run -- capability inspect
cargo run -- execution simulate refund_customer
cargo run -- execution list
cargo run -- execution show EXECUTION_ID
```

The default catalog is
`examples/customer-refund/capabilities.toml`; the default database is
`capability-experiment.sqlite3`. Both paths can be overridden.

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

## Next evidence, not next features

Run the refund case in one existing runtime and store its external execution ID
on this `Execution`. Then ask whether the capability view helps an operator or
policy decision that the runtime's native view cannot answer. Do not add a
workflow DSL to make the comparison look favorable.
