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

The current command simulates a successful execution and records its effect
timeline in SQLite. It does not invoke the tools. That keeps the experiment
focused on whether capability identity and execution history are valuable
before building another orchestration engine.

From the repository root:

```console
cargo run -- capability inspect \
  --definition examples/customer-refund/capabilities.toml

cargo run -- execution simulate refund_customer \
  --definition examples/customer-refund/capabilities.toml \
  --database customer-refund.sqlite3

cargo run -- execution list --database customer-refund.sqlite3
cargo run -- execution show EXECUTION_ID --database customer-refund.sqlite3
```
