# Capability control-plane domain

Status: experimental design contract

## Question

Can a capability remain a stable enterprise object while policy and request
context select among multiple execution implementations?

The experiment is deliberately above the frozen MCP gateway. MCP, Duroxide,
and simulated fixtures are execution mechanisms; none of them owns capability
identity, principal authority, admission policy, or cross-runtime audit.

## Root objects

### Capability

A capability is a versioned business contract. It owns an identifier, human
meaning, owner, risk, policy reference, declared effects, and the identifiers
of compatible implementations. It never contains steps, branches, retries,
timers, scheduling, or data-flow instructions.

### Principal

A principal snapshot identifies the actor, organization, roles, assurance
level, and delegation chain used for one request. It describes authority, not
authentication. The experiment stores no credentials and does not implement an
identity provider.

### Policy

A versioned policy evaluates a capability request before routing or runtime
creation. It returns `allow`, `deny`, or `require_approval`. An allow decision
may carry obligations, such as forbidding a particular effect. Policy does not
choose an adapter or start execution.

### Implementation

An implementation binding maps one capability version to an execution adapter,
eligibility selectors, priority, and its observable effects. Multiple bindings
may satisfy the same capability contract.

### Execution

An execution is the append-oriented control-plane ledger for one request. It
snapshots capability and principal identity, policy decisions, routing
explanation, runtime reference, and effect evidence. It can legitimately exist
without a workflow or MCP invocation.

## Admission and routing

```text
request
  -> resolve capability and implementation candidates
  -> persist principal and capability snapshots
  -> evaluate policy
       -> deny: record and stop
       -> approval: record and stop
       -> allow: apply obligations
  -> match implementation eligibility
  -> choose the highest explicit priority
       -> no match: fail closed
       -> equal highest priorities: fail closed as ambiguous
  -> persist candidates, selection, context, and reason
  -> delegate to the selected adapter
```

There is no silent implementation fallback and no automatic retry through a
different implementation. A future approval appends a new policy decision; it
must not rewrite the decision that originally stopped the request.

## State and invariants

```text
received
  |-- denied
  |-- awaiting_approval
  `-- admitted
        |-- failed (routing or admission)
        `-- delegated
              |-- completed
              `-- failed
```

The experiment enforces these invariants:

- denied and approval-gated requests have no route, runtime, or effects;
- routing failures have no runtime or effects;
- an implementation can be delegated only if it is the recorded selection;
- capability, principal, policy, route, and effect data are immutable audit
  snapshots once recorded;
- implementation internals never appear as capability workflow instructions.

## Discriminating scenarios

`refund_customer@1` has Stripe, SAP, and legacy implementations. US consumers
route to Stripe, EU consumers to SAP, and enterprise customers to the legacy
implementation. The existing USD $10,000 policy gate runs first, so a large
support request creates no routing or runtime record.

`employee_onboarding@1` has employee, contractor, and legacy implementations.
Identity, HR, Slack, and GitHub are effects inside those implementations, not
alternative capability implementations. Contractor policy forbids the GitHub
effect; admin access requires approval before routing.

## Non-goals

This slice does not add a workflow or policy DSL, approval UI, identity
provider, credential store, dashboard, GraphQL layer, transport, automatic
failover, or real enterprise connector. Duroxide and MCP activities remain
deterministic fixtures where a real integration would add no evidence.

## Falsification criteria

The control-plane hypothesis weakens if the two scenarios show that:

- implementations cannot share one caller-visible contract;
- policy must inspect workflow internals to make its decision;
- routing naturally belongs in every calling application;
- capability definitions accumulate steps, branches, or retry semantics;
- principal context adds nothing beyond a caller-provided string; or
- the cross-runtime audit record is not useful without runtime history.

If those conditions appear, the experiment stops rather than growing into a
second workflow engine.
