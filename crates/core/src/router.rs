//! Capability-aware provider routing (LIBERTY v0.6.0 · INFINITY).
//! Enforces strict safety invariants:
//! - Never transmits input to an external provider unless `allow_external` is explicitly true.
//! - Never silently selects a paid provider unless `allow_paid` is explicitly true.
//! - Always reports fallback decisions transparently.
use crate::sdk::{Availability, ProviderContractSpec, ToolCallingMode};
use serde::Serialize;

#[derive(Clone, Debug, Default)]
pub struct RoutingRequirements {
    pub required_text: bool,
    pub required_streaming: bool,
    pub required_tools: bool,
    pub estimated_input_bytes: usize,
    pub allow_external: bool,
    pub allow_paid: bool,
    /// Deterministic test fixtures are excluded unless explicitly opted in for testing/demos.
    pub allow_fixtures: bool,
    pub preferred_provider: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct RoutingDecision {
    pub provider_id: String,
    pub model: String,
    pub fallback_used: bool,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoutingError(pub String);

fn eligible(spec: &ProviderContractSpec, req: &RoutingRequirements) -> bool {
    if !matches!(
        spec.availability,
        Availability::Available | Availability::Configured | Availability::Experimental
    ) {
        return false;
    }
    if spec.access_mode == crate::AccessMode::DeterministicFixture && !req.allow_fixtures {
        return false;
    }
    if spec.is_external && !req.allow_external {
        return false;
    }
    if spec.is_paid && !req.allow_paid {
        return false;
    }
    if req.required_text && !spec.text_generation {
        return false;
    }
    if req.required_streaming && !spec.streaming {
        return false;
    }
    if req.required_tools && spec.tool_calling == ToolCallingMode::None {
        return false;
    }
    if req.estimated_input_bytes > spec.max_input_bytes {
        return false;
    }
    true
}

/// Selects the best eligible provider based on capabilities, policy, and preference.
pub fn route(
    specs: &[&ProviderContractSpec],
    req: &RoutingRequirements,
) -> Result<RoutingDecision, RoutingError> {
    if let Some(pref) = &req.preferred_provider
        && let Some(spec) = specs.iter().find(|s| &s.provider_id == pref)
        && eligible(spec, req)
    {
        return Ok(RoutingDecision {
            provider_id: spec.provider_id.clone(),
            model: spec.supported_models[0].clone(),
            fallback_used: false,
            reason: format!("Matched preferred provider '{}'.", spec.provider_id),
        });
    }

    let mut candidates: Vec<_> = specs.iter().copied().filter(|s| eligible(s, req)).collect();
    // Prefer local non-paid available providers first, then experimental.
    candidates.sort_by_key(|s| {
        (
            s.is_external,
            s.is_paid,
            match s.availability {
                Availability::Available => 0u8,
                Availability::Configured => 1,
                Availability::Experimental => 2,
                _ => 3,
            },
            s.provider_id.as_str(),
        )
    });

    let Some(chosen) = candidates.first() else {
        return Err(RoutingError(
            "No enabled provider satisfies the requested capabilities and privacy/cost constraints."
                .into(),
        ));
    };

    let fallback_used = req.preferred_provider.is_some();
    let reason = if let Some(pref) = &req.preferred_provider {
        format!(
            "Preferred provider '{pref}' was unavailable or ineligible; fell back to local-safe '{}'.",
            chosen.provider_id
        )
    } else {
        format!(
            "Selected '{}' (external={}, paid={}).",
            chosen.provider_id, chosen.is_external, chosen.is_paid
        )
    };

    Ok(RoutingDecision {
        provider_id: chosen.provider_id.clone(),
        model: chosen.supported_models[0].clone(),
        fallback_used,
        reason,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AccessMode,
        sdk::{AuthRequirement, ExampleEchoAdapter},
    };
    use serde_json::json;

    #[test]
    fn router_never_picks_external_or_paid_without_consent() {
        let local = ExampleEchoAdapter::spec();
        let paid_ext = ProviderContractSpec {
            provider_id: "vendor.paid".into(),
            display_name: "Paid External".into(),
            access_mode: AccessMode::LocalRuntime,
            supported_models: vec!["vendor/pro".into()],
            availability: Availability::Available,
            auth_requirement: AuthRequirement::OfficialApiKey,
            text_generation: true,
            streaming: true,
            tool_calling: ToolCallingMode::Native,
            context_limit_tokens: Some(128_000),
            max_input_bytes: 1_000_000,
            supports_cancellation: true,
            concurrency_limit: 4,
            provenance: "external_api",
            is_external: true,
            is_paid: true,
            error_semantics: "api errors",
            config_schema: json!({}),
        };

        let specs = vec![&local, &paid_ext];
        // Request requiring tools without allowing external/paid must fail closed
        let err = route(
            &specs,
            &RoutingRequirements {
                required_text: true,
                required_tools: true,
                allow_external: false,
                allow_paid: false,
                ..Default::default()
            },
        );
        assert!(err.is_err());

        // Preferring paid_ext without consent transparently falls back to local fixture when allow_fixtures=true
        let dec = route(
            &specs,
            &RoutingRequirements {
                required_text: true,
                preferred_provider: Some("vendor.paid".into()),
                allow_external: false,
                allow_paid: false,
                allow_fixtures: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(dec.provider_id, "liberty.example-echo");
        assert!(dec.fallback_used);
        assert!(dec.reason.contains("fell back"));

        // With allow_fixtures=false (production default), never selects deterministic fixture
        let no_real = route(
            &specs,
            &RoutingRequirements {
                required_text: true,
                allow_external: false,
                allow_paid: false,
                allow_fixtures: false,
                ..Default::default()
            },
        );
        assert!(no_real.is_err());
    }
}
