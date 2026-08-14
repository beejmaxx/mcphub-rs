# Employee onboarding experiment

This fixture tests whether `employee_onboarding@1` remains stable while
employment type, organization, and policy obligations select among employee,
contractor, and legacy implementations.

Identity, HR, Slack, and GitHub are implementation effects. They are not
workflow steps in the capability definition. Contractor admission forbids the
GitHub effect; administrator access stops for approval before routing.

```console
cargo run -- execution run employee_onboarding \
  --principal bob \
  --role hr-agent \
  --organization acquired-co \
  --employment-type contractor \
  --definition examples/employee-onboarding/capabilities.toml \
  --database onboarding.sqlite3 \
  --runtime-database onboarding-duroxide.sqlite3
```

This request matches both the contractor implementation and the higher-priority
legacy implementation. The contractor policy obligation forbids GitHub access,
which removes the legacy candidate and leaves the contractor binding. That is
the scenario's discriminating policy-plus-routing result.
