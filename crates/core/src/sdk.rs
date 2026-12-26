//! Universal Provider Contract SDK & Conformance Kit (LIBERTY v0.6.0 · INFINITY).
//! Allows independent contributors to implement and register adapters without modifying core gateway code.
use crate::{
    AccessMode, CoreError, EventContract, FinishReason, Message, ProviderAdapter,
    ProviderDescriptor, ProviderEvent, ProviderStream, Role, TurnRequest,
};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AuthRequirement {
    None,
    LocalLoopbackToken,
    SeparateOperatorToken,
    OfficialApiKey,
    ExplicitPermissionRequired,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    Available,
    Configured,
    Experimental,
    PermissionRequired,
    Unavailable,
    Disabled,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallingMode {
    None,
    SimulatedFixture,
    Native,
}

/// Complete, self-describing provider capability contract.
#[derive(Clone, Debug, Serialize)]
pub struct ProviderContractSpec {
    pub provider_id: String,
    pub display_name: String,
    pub access_mode: AccessMode,
    pub supported_models: Vec<String>,
    pub availability: Availability,
    pub auth_requirement: AuthRequirement,
    pub text_generation: bool,
    pub streaming: bool,
    pub tool_calling: ToolCallingMode,
    pub context_limit_tokens: Option<u32>,
    pub max_input_bytes: usize,
    pub supports_cancellation: bool,
    pub concurrency_limit: usize,
    pub provenance: &'static str,
    pub is_external: bool,
    pub is_paid: bool,
    pub error_semantics: &'static str,
    pub config_schema: Value,
}

/// Extensible registry allowing contributors to plug in compliant adapters independently.
#[derive(Default)]
pub struct UniversalRegistry {
    adapters: HashMap<String, (ProviderContractSpec, Arc<dyn ProviderAdapter>)>,
}

impl UniversalRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a provider adapter after validating its contract invariants.
    pub fn register(
        &mut self,
        spec: ProviderContractSpec,
        adapter: Arc<dyn ProviderAdapter>,
    ) -> Result<(), &'static str> {
        if spec.provider_id.trim().is_empty()
            || !spec
                .provider_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
        {
            return Err("provider_id must be non-empty ASCII identifier");
        }
        if spec.supported_models.is_empty() {
            return Err("provider must declare at least one supported model");
        }
        if spec.concurrency_limit == 0 {
            return Err("concurrency_limit must be >= 1");
        }
        if spec.access_mode == AccessMode::UnapprovedWeb
            && !matches!(
                spec.availability,
                Availability::PermissionRequired | Availability::Disabled
            )
        {
            return Err("unapproved web providers cannot be registered as available");
        }
        if self.adapters.contains_key(&spec.provider_id) {
            return Err("duplicate provider_id");
        }
        self.adapters
            .insert(spec.provider_id.clone(), (spec, adapter));
        Ok(())
    }

    pub fn list_specs(&self) -> Vec<&ProviderContractSpec> {
        let mut out: Vec<_> = self.adapters.values().map(|(s, _)| s).collect();
        out.sort_by(|a, b| a.provider_id.cmp(&b.provider_id));
        out
    }

    pub fn get(
        &self,
        provider_id: &str,
    ) -> Option<(&ProviderContractSpec, Arc<dyn ProviderAdapter>)> {
        self.adapters
            .get(provider_id)
            .map(|(s, a)| (s, Arc::clone(a)))
    }
}

/// Documented reference adapter demonstrating how to implement `ProviderAdapter` cleanly.
/// Returns a deterministic summary of input metadata; never makes network calls or executes code.
pub struct ExampleEchoAdapter;

impl ExampleEchoAdapter {
    pub fn spec() -> ProviderContractSpec {
        ProviderContractSpec {
            provider_id: "liberty.example-echo".into(),
            display_name: "Example Echo Adapter (SDK Reference)".into(),
            access_mode: AccessMode::DeterministicFixture,
            supported_models: vec!["liberty/example-echo-v1".into()],
            availability: Availability::Available,
            auth_requirement: AuthRequirement::LocalLoopbackToken,
            text_generation: true,
            streaming: true,
            tool_calling: ToolCallingMode::None,
            context_limit_tokens: None,
            max_input_bytes: 65_536,
            supports_cancellation: true,
            concurrency_limit: 4,
            provenance: "sdk_example_fixture",
            is_external: false,
            is_paid: false,
            error_semantics: "Returns CoreError::Invalid for empty input and CoreError::Cancelled on cancellation.",
            config_schema: json!({"type":"object","properties":{},"additionalProperties":false}),
        }
    }
}

impl ProviderAdapter for ExampleEchoAdapter {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            model: "liberty/example-echo-v1".into(),
            provider: "Example Echo Adapter".into(),
            access: AccessMode::DeterministicFixture,
            enabled: true,
            reason: "reference SDK adapter; deterministic fixture, not an AI model",
            text: true,
            streaming: true,
            native_tools: false,
            official_token_usage: false,
        }
    }

    fn start(&self, request: TurnRequest, cancellation: CancellationToken) -> ProviderStream {
        Box::pin(async_stream::stream! {
            if let Err(err) = request.validate() {
                yield Err(err);
                return;
            }
            if cancellation.is_cancelled() {
                yield Err(CoreError::Cancelled);
                return;
            }
            let last_user = request
                .messages
                .iter()
                .rev()
                .find(|m| m.role == Role::User)
                .map(|m| m.text.as_str())
                .unwrap_or("");
            let reply = format!("[SDK echo] {last_user}");
            let cap = request.output_units as usize;
            let truncated = reply.chars().count() > cap;
            let text: String = reply.chars().take(cap).collect();
            yield Ok(ProviderEvent::TextDelta(text));
            if cancellation.is_cancelled() {
                yield Err(CoreError::Cancelled);
                return;
            }
            yield Ok(ProviderEvent::Finished(if truncated {
                FinishReason::Length
            } else {
                FinishReason::Stop
            }));
        })
    }
}

/// Reusable conformance test kit for verifying any custom `ProviderAdapter`.
/// Tests: (1) valid text + single terminal, (2) empty input rejection, (3) pre-cancelled turn.
pub async fn run_adapter_conformance_suite(
    adapter: &dyn ProviderAdapter,
    model: &str,
) -> Result<(), String> {
    // 1. Valid turn must satisfy EventContract strictly.
    let valid_req = TurnRequest {
        request_id: "conformance-valid".into(),
        model: model.to_string(),
        messages: vec![Message {
            role: Role::User,
            text: "LIBERTY SDK conformance check".into(),
        }],
        output_units: 64,
    };
    let mut stream = adapter.start(valid_req, CancellationToken::new());
    let mut contract = EventContract::default();
    let mut saw_text = false;
    while let Some(item) = stream.next().await {
        let ev = item.map_err(|e| format!("Valid request failed: {e}"))?;
        contract
            .accept(&ev)
            .map_err(|e| format!("Contract violation: {e}"))?;
        if let ProviderEvent::TextDelta(_) = ev {
            saw_text = true;
        }
    }
    contract
        .finish()
        .map_err(|e| format!("Missing terminal event: {e}"))?;
    if !saw_text {
        return Err("Adapter emitted no text delta for a valid prompt.".into());
    }

    // 2. Empty input must fail cleanly with CoreError::Invalid.
    let invalid_req = TurnRequest {
        request_id: "conformance-invalid".into(),
        model: model.to_string(),
        messages: vec![],
        output_units: 64,
    };
    let mut bad_stream = adapter.start(invalid_req, CancellationToken::new());
    match bad_stream.next().await {
        Some(Err(CoreError::Invalid(_))) => {}
        other => {
            return Err(format!(
                "Empty input must return CoreError::Invalid, got {other:?}"
            ));
        }
    }

    // 3. Pre-cancelled token must return CoreError::Cancelled (or no successful finish).
    let cancel = CancellationToken::new();
    cancel.cancel();
    let cancel_req = TurnRequest {
        request_id: "conformance-cancel".into(),
        model: model.to_string(),
        messages: vec![Message {
            role: Role::User,
            text: "Should be cancelled".into(),
        }],
        output_units: 64,
    };
    let mut c_stream = adapter.start(cancel_req, cancel);
    while let Some(item) = c_stream.next().await {
        if matches!(item, Ok(ProviderEvent::Finished(_))) {
            return Err("Cancelled turn emitted a successful terminal event.".into());
        }
    }
    Ok(())
}
