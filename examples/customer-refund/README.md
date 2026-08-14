# Customer refund experiment

This deliberately small enterprise scenario asks whether a business capability
is a useful object above raw MCP tools.

The catalog names three logical MCP servers:

- `payment-mcp`, exposing `payment.refund`;
- `crm-mcp`, exposing `crm.update_case`;
- `notification-mcp`, exposing `notification.send_email`.

Those tool bindings belong to one `refund_customer` capability. They are called
effects rather than steps on purpose: the file has no branching, retries,
conditions, compensation, data mapping, or workflow control semantics.

The scenario supports two comparison paths. `simulate` records a successful
timeline directly. `run` first evaluates the typed `refund_policy_v1` rule. An
allowed request uses a real Duroxide orchestration and links its instance ID; an
approval-gated request records the policy evidence without opening Duroxide.
The MCP activities are deterministic fixtures and do not invoke the named
servers.

From the repository root:

```console
cargo run -- capability inspect \
  --definition examples/customer-refund/capabilities.toml

cargo run -- execution simulate refund_customer \
  --definition examples/customer-refund/capabilities.toml \
  --database customer-refund.sqlite3

cargo run -- execution run refund_customer \
  --principal support-agent \
  --amount-cents 5000 \
  --definition examples/customer-refund/capabilities.toml \
  --database customer-refund.sqlite3 \
  --runtime-database customer-refund-duroxide.sqlite3

# Requires finance-manager approval; no Duroxide instance is created.
cargo run -- execution run refund_customer \
  --principal support-agent \
  --amount-cents 5000000 \
  --definition examples/customer-refund/capabilities.toml \
  --database customer-refund.sqlite3 \
  --runtime-database must-not-exist.sqlite3

cargo run -- execution list --database customer-refund.sqlite3
cargo run -- execution show EXECUTION_ID --database customer-refund.sqlite3
```
