# Capability control-plane experiment

Status: experimental

## Question

Can a business capability become a useful object above protocol-specific tools,
with an execution history that carries more meaning than a sequence of MCP
calls?

The gateway POC is frozen at `v0.0.1-poc-mcp-gateway`. This experiment is a
separate layer and does not change the gateway transport, routing, security, or
lifecycle model.

## Current model

A versioned `Capability` supplies stable business identity, description, owner,
risk, policy, declared effects, and compatible implementation IDs. A
first-class `Principal` snapshot records the actor, organization, roles,
assurance, and delegation chain used for admission. An implementation
separately owns routing selectors, adapter, priority, and protocol-specific
effect bindings.

An `Execution` snapshots that business and authority context, appends policy
decisions, records the complete routing explanation, and links to a runtime
only after admission. A later catalog or policy edit cannot rewrite what an
earlier request meant.

```text
Capability request
    -> Principal snapshot
    -> Policy decision
    -> Routing decision
    -> selected Implementation
    -> optional runtime and effects
```

## What this is not

The capability document is not a workflow language. It has no branches,
retries, conditions, compensation, data mapping, timers, or scheduling.
Implementation bindings list observable fixture effects only to make the
experiment and its audit timeline deterministic.

The `execution run` command first evaluates a typed policy.
A USD $50 support-agent refund is allowed and delegated to Duroxide. A USD
$50,000 request is recorded as `awaiting_approval` for a `finance-manager`, and
the Duroxide database is never opened. Policy denial, missing routes, and
ambiguous routes are also modeled, but no approval lifecycle is implemented.

For allowed requests, Duroxide owns the durable orchestration and ordered
activity history in a separate SQLite database. The capability layer stores
business identity, risk, bindings, the policy decision, external instance ID,
and projected effect timeline. The activities are deterministic MCP fixtures:
they validate and return their declared bindings, but do not contact an MCP
gateway or server.

## Try it

```console
cargo run -- capability inspect
cargo run -- execution run refund_customer \
  --principal alice --role support-agent \
  --amount-cents 5000 --region us --customer-type consumer
cargo run -- execution run refund_customer \
  --principal alice --role support-agent --amount-cents 5000000
cargo run -- execution run employee_onboarding \
  --principal bob --role hr-agent \
  --employment-type contractor \
  --definition examples/employee-onboarding/capabilities.toml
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

`refund_policy_v1` and `onboarding_policy_v1` are ordinary typed Rust code, not
a general policy engine or configuration language. Refund policy makes three
decisions:

- a `support-agent` refund at or below USD $10,000 is allowed;
- a larger `support-agent` refund requires `finance-manager` approval;
- an unrecognized principal is denied.

Onboarding policy denies callers without the HR role, requires approval for
admin access, and adds a `forbid github_access` obligation for contractors. The
policy is evaluated before routing or runtime creation. The execution store and
Duroxide adapter both enforce the recorded admission and route. The experiment
does not authenticate principals, collect approval, execute real business
operations, or claim production controls.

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

## Evidence from multiple implementations

The refund fixture preserves `refund_customer@1` while selecting Stripe for US
consumers, SAP for EU consumers, and a legacy implementation for enterprise
customers. Callers no longer name payment systems. The onboarding fixture keeps
identity, HR, Slack, and GitHub as implementation effects rather than exposing
them as workflow syntax. For an acquired-company contractor, the
higher-priority legacy implementation matches context but is removed by the
policy obligation because it grants GitHub access; the contractor
implementation is selected.

That is positive evidence for a control plane: stable identity, authority,
admission, and explainable implementation selection can remain distinct from
runtime mechanics. It is still not product validation. The examples are typed,
deterministic fixtures, and no enterprise operator has yet demonstrated that
this cross-runtime record solves a sufficiently painful real problem.

The next decision should therefore be external validation or falsification,
not more infrastructure. The experiment should stop if real capabilities
cannot share a contract across implementations or if policies need workflow
internals.
