//! Admission boundary joining policy, routing, and the execution ledger.

use crate::{
    capability::{Capability, CapabilityCatalog},
    execution::{ExecutionId, ExecutionStore},
    implementation::ImplementationBinding,
    policy::PolicyEvaluation,
    routing::{RoutingContext, route},
};

#[derive(Debug, Clone)]
pub struct Admission {
    pub execution_id: ExecutionId,
    pub implementation: Option<ImplementationBinding>,
}

/// Persist a policy decision and, only when allowed, evaluate and persist routing.
///
/// # Errors
///
/// Returns an error when policy, registry, or persistence invariants are violated.
pub fn admit(
    store: &mut ExecutionStore,
    catalog: &CapabilityCatalog,
    capability: &Capability,
    policy: &PolicyEvaluation,
    routing_context: RoutingContext,
) -> anyhow::Result<Admission> {
    let execution_id = store.record_policy_evaluation(capability, policy)?;
    if !policy.decision.allows_execution() {
        return Ok(Admission {
            execution_id,
            implementation: None,
        });
    }

    let routing = route(catalog, capability, policy, routing_context)?;
    let implementation = routing.selected_implementation(catalog).cloned();
    store.record_routing(&execution_id, capability, &routing)?;
    Ok(Admission {
        execution_id,
        implementation,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        capability::CapabilityCatalog,
        execution::{ExecutionBackend, ExecutionStatus},
        policy::{RefundPolicyV1, RefundRequest},
        principal::{
            AssuranceLevel, OrganizationId, Principal, PrincipalContext, PrincipalId,
            PrincipalKind, Role,
        },
    };

    #[test]
    fn an_approval_decision_never_reaches_routing() {
        let catalog = CapabilityCatalog::parse(include_str!(
            "../examples/customer-refund/capabilities.toml"
        ))
        .expect("catalog");
        let capability = catalog.capability("refund_customer").expect("capability");
        let principal = PrincipalContext::new(
            Principal {
                id: PrincipalId::new("alice").expect("id"),
                kind: PrincipalKind::Human,
            },
            OrganizationId::new("acme").expect("organization"),
            [Role::new("support-agent").expect("role")],
            Vec::new(),
            AssuranceLevel::Verified,
        )
        .expect("principal");
        let policy = RefundPolicyV1::evaluate(
            capability,
            &principal,
            &RefundRequest::new(5_000_000).expect("request"),
        )
        .expect("policy");
        let mut store = ExecutionStore::open_in_memory().expect("store");

        let admission = admit(
            &mut store,
            &catalog,
            capability,
            &policy,
            RoutingContext::from_pairs([("region", "us"), ("customer_type", "consumer")])
                .expect("context"),
        )
        .expect("admission");
        let execution = store
            .get_execution(admission.execution_id.as_str())
            .expect("load")
            .expect("execution");

        assert!(admission.implementation.is_none());
        assert_eq!(execution.status, ExecutionStatus::AwaitingApproval);
        assert_eq!(execution.backend, ExecutionBackend::NotStarted);
        assert!(execution.routing.is_none());
    }
}
