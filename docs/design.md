# Product and architecture design

Status: proposed
Last reviewed: 2026-08-14

## Product thesis

`mcphub-rs` is a policy-aware MCP gateway, not a generic reverse proxy and not
an MCP server marketplace. It turns a set of independently operated upstream
servers into predictable downstream interfaces:

- a raw interface for one upstream server;
- curated interfaces for named scopes of servers;
- one policy and observability boundary for every request.

The project should win on operational simplicity and correctness: a single
binary, deterministic routing, explicit configuration, safe child-process
supervision, and compatibility tested against the protocol rather than against
another implementation's internals.

## Design principles

1. **Protocol first.** Implement MCP semantics with the official Rust SDK. Do
   not maintain a parallel JSON-RPC model unless the SDK cannot express a
   required gateway behavior.
2. **One source of desired state.** A versioned TOML file owns upstream, scope,
   and policy configuration. Runtime state must not silently become a second
   configuration source.
3. **Deterministic over magical.** Ambiguous capability names are rejected or
   namespaced. Routing never depends on connection or map iteration order.
4. **Secure by default.** Bind to loopback, validate browser origins, avoid a
   shell when spawning commands, redact secrets, and require explicit opt-ins
   for network exposure and dangerous destinations.
5. **State is explicit.** Long-lived upstream state lives in supervised actors.
   Downstream request handlers are cheap and disposable.
6. **Small core, optional edges.** The gateway does not need a marketplace,
   social login, vector database, or web UI to be useful.
7. **No compatibility theater.** Unsupported protocol eras and incomplete
   feature bridges are documented and rejected clearly.

## Compatibility baseline

The proof of concept pins `rmcp` 3.1.2 and supports only MCP `2026-07-28`.
Support present in the SDK does not become a gateway compatibility claim until
the gateway has explicit policy and conformance coverage for it. Earlier
protocol revisions may become a separately tested compatibility mode later.
The current protocol is stateless at the downstream HTTP boundary: request
metadata carries the negotiated version and capabilities, and there is no
protocol session to store in the gateway.

Supported in v1:

- downstream Streamable HTTP;
- upstream stdio child processes;
- upstream Streamable HTTP;
- tools, prompts, resources, and resource templates once their milestones land;
- protocol discovery and version negotiation provided by `rmcp`.

Explicitly unsupported in v1:

- protocol revisions earlier than `2026-07-28` unless a later milestone makes
  them an explicit compatibility mode;
- legacy `2024-11-05` HTTP+SSE endpoints;
- custom transports;
- transparent bridging of every experimental extension;
- an upstream protocol version the pinned SDK does not support.

The gateway must publish an exact compatibility matrix for each release. A
dependency update does not expand the supported surface until integration and
conformance tests pass.

## System boundary

```mermaid
flowchart LR
    Client[MCP client] --> Edge[Axum and Tower edge]
    Edge --> Handler[rmcp gateway handler]
    Handler --> Policy[Scope router and policy engine]
    Policy --> Snapshot[Immutable capability snapshot]
    Policy --> Supervisor[Upstream supervisor]
    Supervisor --> Stdio[stdio MCP server]
    Supervisor --> Http[Streamable HTTP MCP server]

    Config[mcphub.toml] --> Reconciler[Config reconciler]
    Reconciler --> Supervisor
    Reconciler --> Snapshot
    CLI[CLI and later control API] --> Reconciler

    Edge --> Telemetry[Logs, metrics, and audit metadata]
    Supervisor --> Telemetry
```

The binary has two logical planes:

- **Data plane:** downstream MCP request handling, policy checks, name
  resolution, and upstream calls.
- **Control plane:** configuration validation, reconciliation, health,
  inspection, and later authenticated mutation.

They share typed domain objects, but management HTTP routes never enter through
an MCP handler and MCP credentials never automatically grant administrative
access.

## Public HTTP surface

The route structure should encode intent instead of overloading one path:

| Route | Purpose | Exposed names |
| --- | --- | --- |
| `POST /mcp/s/{server}` | One configured upstream | Original names |
| `POST /mcp/g/{scope}` | Curated multi-server scope | Namespaced names |
| `POST /mcp` | Alias for the configured default scope | Namespaced names |
| `GET /health/live` | Process liveness | N/A |
| `GET /health/ready` | Config and required-upstream readiness | N/A |
| `/api/v1/*` | Future control API | N/A |

The actual HTTP method set for MCP routes is supplied by the pinned `rmcp`
Streamable HTTP service. The table emphasizes the normal request path rather
than redefining transport behavior.

The initial listener is `127.0.0.1:3737`. Binding to a non-loopback address
requires an explicit configuration change and should emit a startup warning if
authentication is not configured.

## Capability projection and names

Every upstream publishes a capability catalog. The gateway normalizes those
catalogs into an immutable `RegistrySnapshot`. Each downstream request reads one
snapshot for its entire lifetime, so a hot reload cannot change routing halfway
through a call.

Single-server routes expose upstream tool and prompt names unchanged. Aggregated
scope routes expose them as:

```text
{member_alias}__{upstream_name}
```

The public-to-upstream mapping is stored directly in the snapshot; calls do not
recover routing information by splitting the public string. Aliases are unique
inside a scope and validated before activation. Lists are sorted so repeated
requests are byte-for-byte stable when upstream state is unchanged.

Resources require a reversible virtual URI because arbitrary upstream URIs can
collide. A scope exposes a gateway-owned URI and stores the exact original URI
in the same snapshot:

```text
mcp-hub://{scope}/{member_alias}/{opaque-resource-id}
```

The scheme is provisional until the product is renamed. The original URI is
never reconstructed from user-controlled string slicing.

Filters are allowlists over tools, prompts, resources, and templates. An absent
filter means `all`; an empty filter means `none`. Renames and description
overrides may be added later, but cannot change the upstream invocation target.

## Core domain model

The important types should be newtypes and enums rather than strings with
conventions:

```text
UpstreamId, ScopeId, PrincipalId, PublicCapabilityName

UpstreamTransport =
  | Stdio { program, args, cwd, env_refs }
  | StreamableHttp { url, header_refs, oauth }

UpstreamState =
  | Disabled
  | Starting { attempt }
  | Ready { since, catalog_revision }
  | Degraded { since, last_error, retry_at }
  | Stopping

RouteTarget = Single(UpstreamId) | Scope(ScopeId)
CapabilityTarget = { upstream_id, kind, upstream_name_or_uri }
```

Errors are typed at subsystem boundaries and mapped once to MCP or HTTP errors.
Secret values and raw tool payloads must not appear in `Display`, `Debug`, or
default telemetry fields.

## Upstream supervision

Each upstream is owned by one Tokio task and controlled through a bounded
channel. This actor is the only component allowed to replace or stop its MCP
client. It handles:

- spawn/connect and protocol negotiation;
- capability discovery and refresh;
- serialized lifecycle transitions;
- bounded concurrent calls;
- cancellation and timeout propagation;
- stderr capture for stdio without interpreting stderr as failure;
- graceful termination followed by forced termination after a deadline;
- exponential reconnect backoff with jitter;
- catalog-change events to the snapshot builder.

For stdio, use `tokio::process::Command` directly with `kill_on_drop` and a
platform-aware process-group strategy. Never concatenate a command into a shell
string. Environment inheritance is deny-by-default except for a small platform
baseline and explicitly configured variables.

Upstream sharing modes are intentionally staged:

- v1: one shared client per configured upstream;
- later: `per_principal` or `per_request` isolation for stateful servers;
- never: silently infer isolation from the server name or tool behavior.

## Configuration and reconciliation

`mcphub.toml` is parsed into a strict, versioned document. Unknown fields are an
error. The loader resolves secret references, validates all cross-references,
and constructs a complete candidate graph before changing live state.

Example shape:

```toml
version = 1

[hub]
listen = "127.0.0.1:3737"
default_scope = "default"

[upstreams.fetch]
enabled = true
required = true
transport = "stdio"
program = "uvx"
args = ["mcp-server-fetch"]

[upstreams.remote]
enabled = true
required = false
transport = "streamable_http"
url = "https://example.test/mcp"

[upstreams.remote.headers.Authorization]
from_env = "REMOTE_MCP_AUTHORIZATION"

[scopes.default]
members = [
  { upstream = "fetch", alias = "fetch", tools = "all" },
  { upstream = "remote", alias = "remote", tools = ["lookup"] },
]
```

A reload follows four steps:

1. parse and fully validate a candidate configuration;
2. calculate a deterministic diff from the active generation;
3. start or update affected supervisors and build a candidate snapshot;
4. atomically publish the new generation, then retire removed components.

If any required component cannot start, the old generation remains active. An
optional upstream may enter `Degraded` without rejecting an otherwise valid
generation. File watching is a convenience; `SIGHUP` and an explicit CLI reload
remain the reliable controls.

Runtime and historical data may later use embedded SQLite. It may store audit
metadata, encrypted OAuth tokens, and cached catalogs, but it is not a second
source of upstream or scope configuration.

## Security model

Security requirements are part of the data plane design:

- validate `Origin` against an exact allowlist when present;
- default to loopback and reject unsafe public startup combinations;
- enforce request body, response, concurrency, and duration limits;
- use independent admin and MCP access credentials;
- store API key verifiers, never recoverable API key plaintext;
- resolve secrets from environment variables or permission-checked files;
- redact configured headers, secret values, and tool payloads from logs;
- record audit metadata by default, not full arguments or results;
- reject private, loopback, link-local, and metadata-service destinations for
  remote upstreams unless that destination is explicitly allowed;
- revalidate redirects and resolved addresses to reduce SSRF and DNS-rebinding
  risk;
- make arbitrary command execution obvious in config and documentation.

MVP authentication can use scoped bearer keys. Standards-compliant downstream
OAuth 2.1 and upstream OAuth are separate later features; neither should be a
home-grown partial flow. Stdio credentials remain environment-based, consistent
with the MCP authorization model.

## Request lifecycle

For a tool call on an aggregated scope:

1. Tower applies connection, body-size, origin, rate, and authentication checks.
2. The MCP handler captures the active `RegistrySnapshot` and request context.
3. The policy engine resolves the public name and verifies that the principal
   may use its scope, upstream, and capability.
4. A per-upstream semaphore and request timeout are acquired.
5. The supervisor invokes the exact upstream capability and propagates
   cancellation where the negotiated protocol permits it.
6. The result is bounded and returned without rewriting content unless a
   separately configured transform owns that behavior.
7. Telemetry records IDs, target, outcome, latency, and sizes. Payload recording
   is off by default.

MCP progress, logging, subscriptions, tasks, and multi-round-trip requests are
not ordinary proxy bytes. Each requires an explicit bridge with tests for both
protocol versions. Until implemented, the gateway advertises only the
capabilities it can honor end to end.

## Code organization

Start as one package with a library and binary. Internal modules enforce the
boundaries without paying the maintenance cost of a large workspace too early:

```text
src/
  main.rs                 # process entrypoint
  lib.rs                  # composition root exported for integration tests
  cli/                    # clap commands
  config/                 # strict schema, secret refs, validation, reload
  domain/                 # IDs, policies, catalogs, typed errors
  gateway/                # rmcp handler, projection, routing, bridging
  http/                   # axum router and Tower middleware
  upstream/               # supervisors and transport factories
  telemetry/              # tracing, metrics, audit events
tests/
  fixtures/               # deterministic test MCP servers and configs
  integration/            # process and HTTP boundary tests
```

Extract crates only when a boundary is reused independently or build times make
the split worthwhile. Likely future candidates are `hub-domain`, `hub-client`,
and a test-support crate.

Expected foundational dependencies:

- `rmcp`, pinned to a reviewed stable 3.x release;
- `tokio`, `axum`, `tower`, and `tower-http`;
- `serde`, `serde_json`, `toml`, and `schemars`;
- `clap`;
- `tracing` and `tracing-subscriber`;
- `thiserror` for library errors and `anyhow` at the binary boundary;
- `secrecy` and `zeroize` for sensitive values;
- a well-maintained rate limiter and metrics exporter selected during the
  foundation spike.

Dependencies with native toolchains or broad feature surfaces should be opt-in.
Default features must be reviewed so the binary does not accidentally ship TLS
backends, database drivers, or transports it does not use.

## Testing strategy

The test pyramid is protocol-heavy:

- unit tests for config validation, name projection, policy decisions, state
  transitions, and error mapping;
- property tests for collision handling and config round trips;
- integration tests using tiny in-repo stdio and HTTP MCP fixtures;
- process tests for crash, timeout, cancellation, reload, and shutdown;
- security tests for origin checks, SSRF, header redaction, and scope bypasses;
- official MCP conformance suites for every claimed protocol version;
- compatibility fixtures captured as public behavior, never copied internal
  implementation code.

CI should run formatting, Clippy with warnings denied, tests, dependency/license
policy, vulnerability audit, and the supported protocol conformance matrix.

## Operational contract

- `health/live` is healthy while the process event loop is responsive.
- `health/ready` is healthy only when config is valid and all `required`
  upstreams are ready.
- logs are structured JSON in production and readable text locally.
- metrics use bounded labels; tool arguments and unbounded names are never
  metric labels.
- shutdown stops admission, drains calls to a deadline, asks upstreams to close,
  terminates remaining children, and flushes telemetry.
- release artifacts should be a binary, checksums, an SBOM, and a minimal
  container image. The container cannot assume Node.js or Python, although users
  may build a larger runner image for upstreams that require them.

## Provenance and identity

This is a redesign informed by MCPHub's public behavior, not a source
translation. Implementation should be written from this design, the official
MCP specification, and the official Rust SDK documentation. Do not copy MCPHub
code, tests, assets, documentation prose, translations, or UI layouts without a
deliberate attribution review.

The current repository name is descriptive but close to an existing product.
Choose a distinct project and binary name before the first tagged release, then
replace the provisional URI scheme and configuration filenames in one change.

## Open decisions

These choices do not block the first protocol spike but must be settled before
v0.1.0:

1. Final project and binary name.
2. Minimum supported Rust version and release targets.
3. API key verifier format and local credential bootstrap flow.
4. Exact SSRF policy for legitimate private-network upstreams.
5. Whether v0.2 audit persistence uses SQLite or an append-only export sink.
6. Which extensions can be bridged end to end without weakening semantics.

## Primary references

- [MCP 2026-07-28 transport overview](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports)
- [MCP 2026-07-28 authorization](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization)
- [Official Rust SDK](https://github.com/modelcontextprotocol/rust-sdk)
- [Rust SDK conformance roadmap](https://github.com/modelcontextprotocol/rust-sdk/blob/main/ROADMAP.md)
