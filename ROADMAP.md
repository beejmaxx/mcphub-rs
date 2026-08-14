# Roadmap

This roadmap delivers one useful vertical slice before broadening the product.
Milestones describe observable outcomes, not just code structure.

The capability-control-plane experiment is intentionally tracked outside these
gateway milestones. The gateway baseline is frozen at
`v0.0.1-poc-mcp-gateway`; experiments above it must not pull speculative
workflow or product features into the gateway core.

## v0.0 — Foundation and protocol spike

Status: implemented and verified locally on 2026-08-14.

Goal: prove that the official Rust SDK supports the gateway shape we need.

- initialize one Rust package with library and binary targets;
- pin the Rust toolchain and a reviewed stable `rmcp` 3.x release;
- add formatting, Clippy, tests, dependency policy, and CI;
- run a tiny in-repo stdio MCP fixture through an `rmcp` client;
- expose that fixture through an `rmcp` Streamable HTTP server on Axum;
- verify tool listing and one tool call end to end;
- verify graceful shutdown kills the fixture process;
- record decisions that differ from `docs/design.md`.

Exit criteria:

- `cargo test --all-targets` and strict Clippy pass;
- a real MCP client can list and call the fixture through the gateway;
- the SDK codec can be wrapped with bounded stdio framing and explicit process ownership;
- protocol version and transport behavior are visible in debug logs.

## v0.1 — Local tools gateway

Goal: make a small but genuinely useful local gateway.

- strict versioned `mcphub.toml` loader;
- stdio upstream configuration with environment secret references;
- one supervised actor per upstream;
- `/mcp/s/{server}`, `/mcp/g/{scope}`, and default `/mcp` routes;
- immutable capability snapshots;
- deterministic `{alias}__{tool}` projection for scopes;
- `tools/list` and `tools/call` routing;
- allowlist filters per scope member;
- bounded concurrency and request timeouts;
- liveness, readiness, human-readable local logs, and JSON production logs;
- loopback-only listener by default;
- CLI commands: `serve`, `check`, and `inspect`.

Exit criteria:

- two stdio servers with colliding tool names route correctly;
- invalid config never replaces a working generation;
- a killed child becomes degraded and reconnects with backoff;
- secrets and tool payloads do not appear in default logs;
- clean shutdown leaves no child processes.

## v0.2 — Secure production data plane

Goal: make the gateway safe to expose inside a trusted network.

- Streamable HTTP upstream client support;
- exact Origin validation and documented proxy behavior;
- scoped MCP bearer keys with hashed verifiers;
- independent administrator credentials;
- rate, body-size, response-size, and total-duration limits;
- outbound URL, redirect, and address validation;
- per-upstream health and failure summaries;
- Prometheus-compatible metrics with bounded labels;
- optional audit metadata persistence;
- container image, SBOM, checksums, and release automation.

Exit criteria:

- unauthorized requests cannot enumerate or invoke capabilities;
- scope keys cannot escape their allowed scope or target;
- SSRF and DNS-rebinding tests cover documented policy;
- an HTTP upstream can reconnect without disrupting unrelated upstreams;
- the binary passes dependency, license, and vulnerability policy checks.

## v0.3 — Complete core MCP surface

Goal: aggregate more than tools without lying about capabilities.

- prompts list/get with deterministic names;
- resources and resource templates with virtual URI mapping;
- capability and list-change notifications;
- progress, cancellation, and logging bridges;
- pagination behavior with deterministic aggregate cursors;
- deliberate support or rejection for tasks and multi-round-trip requests;
- `2025-11-25` and `2026-07-28` conformance in CI;
- published compatibility matrix.

Exit criteria:

- every advertised capability works end to end through both upstream transports;
- changes in an upstream catalog produce a consistent new snapshot;
- in-flight calls remain bound to the generation on which they started;
- the official suites pass for every claimed date-versioned surface.

## v0.4 — Operable control plane

Goal: manage a running gateway without editing internals.

- authenticated read-only management API first;
- CLI status, list, reload, enable, disable, and config-diff commands;
- transactional config edits against the same TOML source of truth;
- config revision history and rollback metadata;
- optional encrypted upstream OAuth token storage;
- upstream OAuth using the official SDK's standards-compliant flow;
- downstream OAuth 2.1 only if interoperability tests justify it.

Exit criteria:

- every mutation validates a complete candidate generation before activation;
- control credentials cannot be reused as MCP access credentials;
- failed reconciliation preserves the last working generation;
- OAuth credentials survive restart without entering logs or exported config.

## v0.5 — User experience

Goal: add convenience without coupling it to the gateway core.

- optional web dashboard consuming only the public control API;
- connection state, catalog, scope, policy, and health views;
- safe configuration forms with a reviewable diff before apply;
- activity metadata and metrics views;
- import helper for the useful subset of MCPHub-style JSON configuration.

The UI should be independently buildable and replaceable. The Rust binary may
embed static assets for distribution, but gateway behavior must not depend on
the UI being present.

## Later, only with evidence

- per-principal and per-request upstream isolation;
- OpenAPI-to-MCP adapters;
- semantic tool search or progressive disclosure;
- server registries and installation workflows;
- PostgreSQL-backed multi-instance control plane;
- sandbox runners or container-based stdio isolation;
- tool-result transforms and compression;
- hosted multi-tenant features.

Each item needs a concrete user problem, a security model, and an operational
owner before it enters a milestone.

## First implementation slice

The first coding session should stop after this demonstrable path works:

```text
MCP client
  -> POST /mcp/s/fixture
  -> rmcp server handler
  -> supervisor-owned rmcp client
  -> child-process fixture
  -> tools/call result
```

Do not add database storage, a dashboard, OAuth, smart routing, or marketplace
integration to that slice. Its purpose is to retire the protocol-bridging and
process-lifecycle risks before product surface accumulates around them.
