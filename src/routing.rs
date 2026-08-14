//! Deterministic, fail-closed implementation routing.

use std::collections::BTreeMap;

use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};

use crate::{
    capability::{Capability, CapabilityCatalog, validate_identifier},
    implementation::{ImplementationBinding, ImplementationId},
    policy::{Obligation, PolicyEvaluation},
};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RoutingContext(pub BTreeMap<String, String>);

impl RoutingContext {
    /// Construct a validated routing context from key-value attributes.
    ///
    /// # Errors
    ///
    /// Returns an error when a key or value is invalid or duplicated.
    pub fn from_pairs<K, V>(pairs: impl IntoIterator<Item = (K, V)>) -> anyhow::Result<Self>
    where
        K: Into<String>,
        V: Into<String>,
    {
        let mut attributes = BTreeMap::new();
        for (key, value) in pairs {
            let key = key.into();
            let value = value.into();
            validate_identifier("routing attribute", &key)?;
            validate_identifier("routing value", &value)?;
            ensure!(
                attributes.insert(key.clone(), value).is_none(),
                "duplicate routing attribute `{key}`"
            );
        }
        Ok(Self(attributes))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateEvaluation {
    pub implementation_id: ImplementationId,
    pub priority: u32,
    pub eligible: bool,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutingOutcome {
    Selected,
    NoMatch,
    Ambiguous,
}

impl std::fmt::Display for RoutingOutcome {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Selected => "selected",
            Self::NoMatch => "no_match",
            Self::Ambiguous => "ambiguous",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoutingRecord {
    pub context: RoutingContext,
    pub candidates: Vec<CandidateEvaluation>,
    pub selected: Option<ImplementationId>,
    pub outcome: RoutingOutcome,
    pub reason: String,
}

impl RoutingRecord {
    pub fn selected_implementation<'a>(
        &self,
        catalog: &'a CapabilityCatalog,
    ) -> Option<&'a ImplementationBinding> {
        self.selected
            .as_ref()
            .and_then(|id| catalog.implementation(id))
    }

    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        ensure!(!self.reason.trim().is_empty(), "routing reason is empty");
        ensure!(!self.candidates.is_empty(), "routing has no candidates");
        let mut candidate_ids = std::collections::HashSet::new();
        for candidate in &self.candidates {
            ensure!(
                candidate_ids.insert(candidate.implementation_id.as_str()),
                "routing repeats candidate `{}`",
                candidate.implementation_id
            );
            ensure!(
                candidate.priority > 0,
                "routing candidate has zero priority"
            );
            ensure!(
                !candidate.reason.trim().is_empty(),
                "routing candidate reason is empty"
            );
        }
        for (key, value) in &self.context.0 {
            validate_identifier("routing attribute", key)?;
            validate_identifier("routing value", value)?;
        }
        match self.outcome {
            RoutingOutcome::Selected => {
                let selected = self
                    .selected
                    .as_ref()
                    .context("selected route is missing implementation")?;
                ensure!(
                    self.candidates.iter().any(|candidate| {
                        candidate.eligible && candidate.implementation_id == *selected
                    }),
                    "selected route does not name an eligible candidate"
                );
                let highest_priority = self
                    .candidates
                    .iter()
                    .filter(|candidate| candidate.eligible)
                    .map(|candidate| candidate.priority)
                    .max()
                    .context("selected route has no eligible candidate")?;
                let finalists = self
                    .candidates
                    .iter()
                    .filter(|candidate| {
                        candidate.eligible && candidate.priority == highest_priority
                    })
                    .collect::<Vec<_>>();
                ensure!(
                    finalists.len() == 1 && finalists[0].implementation_id == *selected,
                    "selected route is not the sole highest-priority candidate"
                );
            }
            RoutingOutcome::NoMatch => {
                ensure!(
                    self.selected.is_none(),
                    "failed route selected an implementation"
                );
                ensure!(
                    self.candidates.iter().all(|candidate| !candidate.eligible),
                    "no-match route contains an eligible candidate"
                );
            }
            RoutingOutcome::Ambiguous => {
                ensure!(
                    self.selected.is_none(),
                    "failed route selected an implementation"
                );
                let highest_priority = self
                    .candidates
                    .iter()
                    .filter(|candidate| candidate.eligible)
                    .map(|candidate| candidate.priority)
                    .max()
                    .context("ambiguous route has no eligible candidate")?;
                ensure!(
                    self.candidates
                        .iter()
                        .filter(|candidate| {
                            candidate.eligible && candidate.priority == highest_priority
                        })
                        .count()
                        > 1,
                    "ambiguous route does not have tied highest-priority candidates"
                );
            }
        }
        Ok(())
    }
}

/// Evaluate all declared implementations and produce a complete routing record.
///
/// # Errors
///
/// Returns an error when policy did not allow execution or targets another capability policy.
pub fn route(
    catalog: &CapabilityCatalog,
    capability: &Capability,
    policy: &PolicyEvaluation,
    context: RoutingContext,
) -> anyhow::Result<RoutingRecord> {
    ensure!(
        policy.decision.allows_execution(),
        "routing requires an Allow policy decision"
    );
    ensure!(
        policy.policy_id == capability.policy,
        "policy evaluation does not match capability policy"
    );

    let mut candidates = catalog
        .implementations_for(capability)
        .map(|implementation| {
            evaluate_candidate(implementation, policy.decision.obligations(), &context)
        })
        .collect::<Vec<_>>();
    candidates.sort_by(|left, right| left.implementation_id.cmp(&right.implementation_id));

    let highest_priority = candidates
        .iter()
        .filter(|candidate| candidate.eligible)
        .map(|candidate| candidate.priority)
        .max();
    let Some(highest_priority) = highest_priority else {
        return Ok(RoutingRecord {
            context,
            candidates,
            selected: None,
            outcome: RoutingOutcome::NoMatch,
            reason: "no implementation satisfies routing context and policy obligations".into(),
        });
    };
    let finalists = candidates
        .iter()
        .filter(|candidate| candidate.eligible && candidate.priority == highest_priority)
        .collect::<Vec<_>>();
    if finalists.len() != 1 {
        let ids = finalists
            .iter()
            .map(|candidate| candidate.implementation_id.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Ok(RoutingRecord {
            context,
            candidates,
            selected: None,
            outcome: RoutingOutcome::Ambiguous,
            reason: format!(
                "multiple eligible implementations share priority {highest_priority}: {ids}"
            ),
        });
    }
    let selected = finalists[0].implementation_id.clone();
    Ok(RoutingRecord {
        context,
        candidates,
        selected: Some(selected.clone()),
        outcome: RoutingOutcome::Selected,
        reason: format!(
            "selected `{selected}` as the sole eligible implementation at priority {highest_priority}"
        ),
    })
}

fn evaluate_candidate(
    implementation: &ImplementationBinding,
    obligations: &[Obligation],
    context: &RoutingContext,
) -> CandidateEvaluation {
    for (key, allowed_values) in &implementation.eligibility.attributes {
        let Some(actual) = context.0.get(key) else {
            return candidate(
                implementation,
                false,
                format!("missing routing attribute `{key}`"),
            );
        };
        if !allowed_values.contains(actual) {
            return candidate(
                implementation,
                false,
                format!("routing attribute `{key}={actual}` is not eligible"),
            );
        }
    }
    for obligation in obligations {
        match obligation {
            Obligation::ForbidEffect { effect_id } if implementation.has_effect(effect_id) => {
                return candidate(
                    implementation,
                    false,
                    format!("policy forbids declared effect `{effect_id}`"),
                );
            }
            Obligation::ForbidEffect { .. } => {}
        }
    }
    candidate(
        implementation,
        true,
        format!(
            "matched {} selector(s) and all policy obligations",
            implementation.eligibility.attributes.len()
        ),
    )
}

fn candidate(
    implementation: &ImplementationBinding,
    eligible: bool,
    reason: String,
) -> CandidateEvaluation {
    CandidateEvaluation {
        implementation_id: implementation.id.clone(),
        priority: implementation.priority,
        eligible,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        capability::CapabilityCatalog,
        policy::{RefundPolicyV1, RefundRequest},
        principal::{
            AssuranceLevel, OrganizationId, Principal, PrincipalContext, PrincipalId,
            PrincipalKind, Role,
        },
    };

    fn support_principal() -> PrincipalContext {
        PrincipalContext::new(
            Principal {
                id: PrincipalId::new("alice").expect("principal"),
                kind: PrincipalKind::Human,
            },
            OrganizationId::new("acme").expect("organization"),
            [Role::new("support-agent").expect("role")],
            Vec::new(),
            AssuranceLevel::Verified,
        )
        .expect("principal context")
    }

    fn refund() -> (CapabilityCatalog, PolicyEvaluation) {
        let catalog = CapabilityCatalog::parse(include_str!(
            "../examples/customer-refund/capabilities.toml"
        ))
        .expect("refund catalog");
        let policy = RefundPolicyV1::evaluate(
            catalog.capability("refund_customer").expect("capability"),
            &support_principal(),
            &RefundRequest::new(5_000).expect("request"),
        )
        .expect("policy");
        (catalog, policy)
    }

    #[test]
    fn routes_us_consumers_to_stripe() {
        let (catalog, policy) = refund();
        let capability = catalog.capability("refund_customer").expect("capability");
        let record = route(
            &catalog,
            capability,
            &policy,
            RoutingContext::from_pairs([("region", "us"), ("customer_type", "consumer")])
                .expect("routing context"),
        )
        .expect("route");

        assert_eq!(record.outcome, RoutingOutcome::Selected);
        assert_eq!(
            record.selected.as_ref().map(ImplementationId::as_str),
            Some("refund.stripe_mcp.v1")
        );
    }

    #[test]
    fn fails_closed_when_highest_priority_is_ambiguous() {
        let (mut catalog, policy) = refund();
        let mut duplicate = catalog.implementations[0].clone();
        duplicate.id = ImplementationId::new("refund.stripe_duplicate.v1").expect("id");
        let capability = catalog
            .capabilities
            .iter_mut()
            .find(|capability| capability.id.as_str() == "refund_customer")
            .expect("capability");
        capability.implementations.push(duplicate.id.clone());
        catalog.implementations.push(duplicate);
        let capability = catalog.capability("refund_customer").expect("capability");

        let record = route(
            &catalog,
            capability,
            &policy,
            RoutingContext::from_pairs([("region", "us"), ("customer_type", "consumer")])
                .expect("routing context"),
        )
        .expect("route");

        assert_eq!(record.outcome, RoutingOutcome::Ambiguous);
        assert_eq!(record.selected, None);
    }

    #[test]
    fn rejects_a_forged_selection_of_an_ineligible_candidate() {
        let (catalog, policy) = refund();
        let capability = catalog.capability("refund_customer").expect("capability");
        let mut record = route(
            &catalog,
            capability,
            &policy,
            RoutingContext::from_pairs([("region", "us"), ("customer_type", "consumer")])
                .expect("routing context"),
        )
        .expect("route");
        record.selected = Some(ImplementationId::new("refund.sap.v1").expect("id"));

        let error = record
            .validate()
            .expect_err("ineligible selection must fail validation");

        assert!(error.to_string().contains("eligible candidate"));
    }
}
