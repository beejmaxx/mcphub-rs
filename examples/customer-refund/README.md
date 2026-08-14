# Customer refund routing experiment

`refund_customer@1` is one caller-visible business capability with three
alternative implementations:

- US consumers route to `refund.stripe_mcp.v1`;
- EU consumers route to `refund.sap.v1`;
- enterprise customers route to `refund.legacy.v1`.

The payment, CRM, and notification bindings are implementation effects. They
are not steps in the capability contract, and the catalog has no workflow
control semantics.

Policy runs before routing. A support-agent refund above USD $10,000 is
recorded as awaiting finance approval without selecting an implementation or
opening Duroxide. Unknown routing context and equal-priority matches fail closed
before runtime creation.

```console
cargo run -- capability inspect \
  --definition examples/customer-refund/capabilities.toml

cargo run -- execution run refund_customer \
  --principal alice \
  --role support-agent \
  --amount-cents 5000 \
  --region us \
  --customer-type consumer \
  --definition examples/customer-refund/capabilities.toml \
  --database customer-refund.sqlite3 \
  --runtime-database customer-refund-duroxide.sqlite3

# Approval required; the named runtime database is not created.
cargo run -- execution run refund_customer \
  --principal alice \
  --role support-agent \
  --amount-cents 5000000 \
  --database customer-refund.sqlite3 \
  --runtime-database must-not-exist.sqlite3
```

All Duroxide activities remain deterministic fixtures. They record the chosen
bindings but do not contact Stripe, SAP, or the named MCP servers.
