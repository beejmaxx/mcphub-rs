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
effect in SQLite, and identifies its execution backend. Policy-gated records
also snapshot the principal, typed request evidence, decision, reason, and
required approver. Duroxide-backed records store its durable instance ID; an
approval-gated record explicitly has no runtime backend. The snapshot is
intentional: a later catalog or policy edit must not rewrite what an earlier
request meant.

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

The `execution run` command first evaluates the typed `refund_policy_v1` rule.
A USD $50 support-agent refund is allowed and delegated to Duroxide. A USD
$50,000 request is recorded as `awaiting_approval` for a `finance-manager`, and
the Duroxide database is never opened. Policy denial is also modeled, but no
approval lifecycle is implemented.

For allowed requests, Duroxide owns the durable orchestration and ordered
activity history in a separate SQLite database. The capability layer stores
business identity, risk, bindings, the policy decision, external instance ID,
and projected effect timeline. The activities are deterministic MCP fixtures:
they validate and return their declared bindings, but do not contact an MCP
gateway or server.

## Try it

```console
cargo run -- capability inspect
cargo run -- execution simulate refund_customer
cargo run -- execution run refund_customer \
  --principal support-agent --amount-cents 5000
cargo run -- execution run refund_customer \
  --principal support-agent --amount-cents 5000000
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

## Policy experiment boundary

`refund_policy_v1` is ordinary typed Rust code, not a general policy engine or
configuration language. It makes exactly three decisions:

- a `support-agent` refund at or below USD $10,000 is allowed;
- a larger `support-agent` refund requires `finance-manager` approval;
- an unrecognized principal is denied.

The policy is evaluated before any runtime is opened. Duroxide defensively
requires an `Allow` decision when an execution is created. The experiment does
not authenticate the principal, collect approval, resume an approved request,
execute a real refund, or claim that these rules are production financial
controls.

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

## Evidence from the policy gate

This experiment demonstrates one distinction from native workflow history: the
system can decide that a business request must not become a workflow execution,
while retaining an audit record explaining who requested what, which policy
decided, why it stopped, and who must approve it. Duroxide has no instance for
that request because the decision happens above the runtime.

That is positive evidence for the capability boundary, not yet evidence of a
product. The remaining question is whether real operators or policy owners need
this cross-runtime record enough to justify a separate system. External MCP
invocation, a generic policy engine, and an approval workflow remain deferred.
