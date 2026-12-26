//! LIBERTY v0.4.0 — TITAN Desktop Intelligence Gateway backend.
//! Narrowly scoped typed IPC commands; zero arbitrary shell, filesystem, or HTTP proxy exposure.
pub mod agents;
pub mod config;
pub mod credentials;
pub mod diagnostics;
pub mod gateway_mgr;
pub mod runtime_probe;
pub mod siwc_bridge_server;
pub mod siwc_oauth;

use agents::{AgentProfile, BackupEntry};
use config::AppPreferences;
use credentials::{CredentialStore, MaskedCredentialInfo};
use diagnostics::{DiagnosticEntry, DiagnosticLog};
use gateway_mgr::{GatewayManager, GatewayPhase, LaunchConfig};
use runtime_probe::RuntimeStatus;
use serde::Serialize;
use serde_json::Value;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tauri::{Manager, State};
use tauri_plugin_clipboard_manager::ClipboardExt;

#[derive(Clone)]
pub struct AppState {
    pub config_dir: PathBuf,
    pub prefs: Arc<Mutex<AppPreferences>>,
    pub creds: CredentialStore,
    pub gateway: GatewayManager,
    pub diagnostics: DiagnosticLog,
    pub last_runtime: Arc<Mutex<Option<RuntimeStatus>>>,
    /// Single transaction boundary serializing startup, shutdown, restart, and credential rotation.
    pub tx_lock: Arc<tokio::sync::Mutex<()>>,
    pub siwc: siwc_oauth::SiwcManager,
    pub siwc_bridge: Arc<Mutex<Option<siwc_bridge_server::SiwcBridgeHandle>>>,
}

impl AppState {
    pub fn init(config_dir: PathBuf) -> Self {
        let prefs = config::load_preferences(&config_dir);
        let diagnostics = DiagnosticLog::default();
        let creds = CredentialStore::init(prefs.store_credentials_in_os_vault);
        let gateway = GatewayManager::new(prefs.port, diagnostics.clone());
        let siwc = siwc_oauth::SiwcManager::init(config_dir.clone());
        diagnostics.info(
            "desktop",
            format!(
                "LIBERTY Desktop v{} initialized.",
                env!("CARGO_PKG_VERSION")
            ),
        );
        Self {
            config_dir,
            prefs: Arc::new(Mutex::new(prefs)),
            creds,
            gateway,
            diagnostics,
            last_runtime: Arc::new(Mutex::new(None)),
            tx_lock: Arc::new(tokio::sync::Mutex::new(())),
            siwc,
            siwc_bridge: Arc::new(Mutex::new(None)),
        }
    }

    pub fn ephemeral_for_test(config_dir: PathBuf, port: u16) -> Self {
        let prefs = AppPreferences {
            port,
            store_credentials_in_os_vault: false,
            ..AppPreferences::default()
        };
        let diagnostics = DiagnosticLog::default();
        let creds = CredentialStore::ephemeral_for_test();
        let gateway = GatewayManager::new(port, diagnostics.clone());
        let siwc = siwc_oauth::SiwcManager::init(config_dir.clone());
        Self {
            config_dir,
            prefs: Arc::new(Mutex::new(prefs)),
            creds,
            gateway,
            diagnostics,
            last_runtime: Arc::new(Mutex::new(None)),
            tx_lock: Arc::new(tokio::sync::Mutex::new(())),
            siwc,
            siwc_bridge: Arc::new(Mutex::new(None)),
        }
    }

    pub async fn ensure_siwc_bridge(&self) {
        let already = self
            .siwc_bridge
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some();
        if already {
            return;
        }
        if let Ok(handle) = siwc_bridge_server::start_internal_bridge(self.siwc.clone()).await {
            let mut g = self.siwc_bridge.lock().unwrap_or_else(|e| e.into_inner());
            if g.is_none() {
                *g = Some(handle);
            }
        }
    }

    pub fn current_prefs(&self) -> AppPreferences {
        self.prefs.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn launch_config(&self) -> LaunchConfig {
        let p = self.current_prefs();
        let bridge = self
            .siwc_bridge
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        LaunchConfig {
            port: p.port,
            client_token: self.creds.client_token(),
            operator_token: if p.enable_manual_handoff {
                Some(self.creds.operator_token())
            } else {
                None
            },
            local_runtime_port: if p.enable_local_runtime {
                Some(p.local_runtime_port)
            } else {
                None
            },
            local_runtime_confirmed: p.local_runtime_confirmed,
            siwc_bridge_url: bridge.as_ref().map(|b| b.url.clone()),
            siwc_bridge_token: bridge.map(|b| b.token),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct GatewayOverview {
    pub phase: GatewayPhase,
    pub version: &'static str,
    pub bind_address: String,
    pub port: u16,
    pub pid: Option<u32>,
    pub owned_process: bool,
    pub mode: String,
    pub active_requests: usize,
    pub available_slots: usize,
    pub max_slots: usize,
    pub enabled_providers: usize,
    pub disabled_providers: usize,
    pub manual_handoff_enabled: bool,
    pub local_runtime_configured: bool,
    pub runtime: RuntimeStatus,
    pub last_error: Option<String>,
    pub diagnostics: Vec<DiagnosticEntry>,
    pub client_credential_source: String,
    pub operator_credential_source: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct ProviderCard {
    pub id: String,
    pub name: String,
    pub access_mode: String,
    pub ui_state: &'static str,
    pub enabled: bool,
    pub reason: String,
    pub text: bool,
    pub streaming: bool,
    pub native_tools: bool,
    pub simulated_tool_calls: bool,
    pub responses_api: bool,
    pub official_token_usage: bool,
    pub buffered_sse: bool,
    pub provenance: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ModelEntry {
    pub id: String,
    pub provider: String,
    pub access_mode: String,
    pub streaming: bool,
    pub tool_calling: &'static str,
    pub readiness: &'static str,
    pub limitations: String,
    pub owned_by: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct SmokeTestResult {
    pub model: String,
    pub ok: bool,
    pub latency_ms: u64,
    pub provenance: Option<String>,
    pub finish_reason: Option<String>,
    pub output_preview: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TurnItem {
    pub id: String,
    pub model: String,
    pub started_at_ms: u64,
    pub elapsed_ms: u64,
    pub state: String,
    pub streaming: bool,
    pub access_mode: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct HandoffMetadata {
    pub id: String,
    pub state: String,
    pub message_count: usize,
    pub input_bytes: usize,
    pub output_units: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct HandoffMessage {
    pub role: String,
    pub text: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct HandoffReview {
    pub id: String,
    pub state: String,
    pub messages: Vec<HandoffMessage>,
    pub output_units: u32,
    pub notice: String,
}

fn loopback_client(timeout_secs: u64) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(timeout_secs.clamp(2, 310)))
        .build()
        .map_err(|_| "Failed to initialize loopback HTTP client.".to_string())
}

/// Static fallback policy when gateway is stopped; always honest and fail-closed.
pub fn static_provider_policy() -> Vec<ProviderCard> {
    let mut out = vec![
        ProviderCard {
            id: "liberty/mock-v1".into(),
            name: "LIBERTY Text Fixture".into(),
            access_mode: "deterministic_fixture".into(),
            ui_state: "available",
            enabled: true,
            reason: "local deterministic diagnostic; not an AI model".into(),
            text: true,
            streaming: true,
            native_tools: false,
            simulated_tool_calls: false,
            responses_api: false,
            official_token_usage: false,
            buffered_sse: false,
            provenance: Some("deterministic_fixture".into()),
        },
        ProviderCard {
            id: "liberty/nexus-fixture-v1".into(),
            name: "LIBERTY NEXUS Fixture".into(),
            access_mode: "deterministic_fixture".into(),
            ui_state: "available",
            enabled: true,
            reason: "scripted agent protocol; not an AI model".into(),
            text: true,
            streaming: true,
            native_tools: false,
            simulated_tool_calls: true,
            responses_api: true,
            official_token_usage: false,
            buffered_sse: false,
            provenance: Some("deterministic_fixture".into()),
        },
    ];
    for (id, name) in [
        ("chatgpt-web", "ChatGPT Web"),
        ("claude-web", "Claude Web"),
        ("gemini-web", "Gemini Web"),
        ("qwen-web", "Qwen Chat"),
        ("kimi-web", "Kimi"),
        ("arena-web", "Arena"),
        ("deepseek-web", "DeepSeek Web"),
    ] {
        out.push(ProviderCard {
            id: id.into(),
            name: name.into(),
            access_mode: "unapproved_web".into(),
            ui_state: "permission_required",
            enabled: false,
            reason: "permission and live integration not verified".into(),
            text: false,
            streaming: false,
            native_tools: false,
            simulated_tool_calls: false,
            responses_api: false,
            official_token_usage: false,
            buffered_sse: false,
            provenance: None,
        });
    }
    out.push(ProviderCard {
        id: "liberty/local-phi4-mini".into(),
        name: "Local Phi-4 Mini (xOllama)".into(),
        access_mode: "local_runtime".into(),
        ui_state: "unavailable",
        enabled: false,
        reason: "opt-in loopback runtime; not attached while gateway is stopped".into(),
        text: true,
        streaming: true,
        native_tools: false,
        simulated_tool_calls: false,
        responses_api: true,
        official_token_usage: false,
        buffered_sse: false,
        provenance: Some("local_runtime".into()),
    });
    out.push(ProviderCard {
        id: "liberty/manual-handoff-v1".into(),
        name: "Manual Text Handoff".into(),
        access_mode: "manual_handoff".into(),
        ui_state: "disabled",
        enabled: false,
        reason: "manual operator review and paste only; disabled until opted in".into(),
        text: true,
        streaming: false,
        native_tools: false,
        simulated_tool_calls: false,
        responses_api: true,
        official_token_usage: false,
        buffered_sse: true,
        provenance: Some("human_supplied_unverified".into()),
    });
    out
}

async fn fetch_providers_live(port: u16, client_token: &str) -> Option<Vec<ProviderCard>> {
    let client = loopback_client(3).ok()?;
    let resp = client
        .get(format!("http://127.0.0.1:{port}/v1/liberty/providers"))
        .bearer_auth(client_token)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let val: Value = resp.json().await.ok()?;
    let arr = val.get("providers")?.as_array()?;
    let mut cards: Vec<ProviderCard> = arr
        .iter()
        .map(|p| {
            let id = p
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string();
            let access = p
                .get("access")
                .and_then(Value::as_str)
                .unwrap_or("unapproved_web")
                .to_string();
            let enabled = p.get("enabled").and_then(Value::as_bool).unwrap_or(false);
            let ui_state = if !enabled {
                if access == "unapproved_web" {
                    "permission_required"
                } else {
                    "disabled"
                }
            } else {
                match access.as_str() {
                    "local_runtime" => "experimental",
                    "manual_handoff" => "configured",
                    _ => "available",
                }
            };
            ProviderCard {
                id,
                name: p
                    .get("provider")
                    .and_then(Value::as_str)
                    .unwrap_or("Unknown")
                    .to_string(),
                access_mode: access.clone(),
                ui_state,
                enabled,
                reason: p
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                text: p.get("text").and_then(Value::as_bool).unwrap_or(false),
                streaming: p.get("streaming").and_then(Value::as_bool).unwrap_or(false),
                native_tools: p
                    .get("native_tools")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                simulated_tool_calls: p
                    .get("simulated_tool_calls")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                responses_api: p.get("responses").and_then(Value::as_bool).unwrap_or(false),
                official_token_usage: p
                    .get("official_token_usage")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                buffered_sse: p
                    .get("buffered_sse")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                provenance: p
                    .get("provenance")
                    .and_then(Value::as_str)
                    .map(String::from)
                    .or_else(|| match access.as_str() {
                        "local_runtime" => Some("local_runtime".into()),
                        "deterministic_fixture" => Some("deterministic_fixture".into()),
                        _ => None,
                    }),
            }
        })
        .collect();
    if !cards.iter().any(|c| c.id == "liberty/local-phi4-mini") {
        cards.push(ProviderCard {
            id: "liberty/local-phi4-mini".into(),
            name: "Local Phi-4 Mini (xOllama)".into(),
            access_mode: "local_runtime".into(),
            ui_state: "unavailable",
            enabled: false,
            reason: "opt-in loopback runtime; enable in Settings after confirming local-only mode"
                .into(),
            text: true,
            streaming: true,
            native_tools: false,
            simulated_tool_calls: false,
            responses_api: true,
            official_token_usage: false,
            buffered_sse: false,
            provenance: Some("local_runtime".into()),
        });
    }
    if !cards.iter().any(|c| c.id == "liberty/manual-handoff-v1") {
        cards.push(ProviderCard {
            id: "liberty/manual-handoff-v1".into(),
            name: "Manual Text Handoff".into(),
            access_mode: "manual_handoff".into(),
            ui_state: "disabled",
            enabled: false,
            reason: "manual operator review and paste only; enable in Settings".into(),
            text: true,
            streaming: false,
            native_tools: false,
            simulated_tool_calls: false,
            responses_api: true,
            official_token_usage: false,
            buffered_sse: true,
            provenance: Some("human_supplied_unverified".into()),
        });
    }
    Some(cards)
}

#[tauri::command]
async fn get_overview(state: State<'_, AppState>) -> Result<GatewayOverview, String> {
    let (phase, port, pid, last_error) = state.gateway.snapshot();
    let prefs = state.current_prefs();
    let client_token = state.creds.client_token();

    let mut mode = "offline".to_string();
    let mut active_requests = 0usize;
    let mut available_slots = 4usize;
    let mut max_slots = 4usize;
    let mut manual_handoff_enabled = false;
    let mut local_runtime_configured = false;

    if phase == GatewayPhase::Running
        && let Ok(client) = loopback_client(2)
    {
        if let Ok(r) = client
            .get(format!("http://127.0.0.1:{port}/health"))
            .send()
            .await
            && let Ok(v) = r.json::<Value>().await
            && let Some(m) = v.get("mode").and_then(Value::as_str)
        {
            mode = m.to_string();
        }
        if let Ok(r) = client
            .get(format!("http://127.0.0.1:{port}/v1/liberty/status"))
            .bearer_auth(&client_token)
            .send()
            .await
            && let Ok(v) = r.json::<Value>().await
        {
            active_requests = v.get("active_turns").and_then(Value::as_u64).unwrap_or(0) as usize;
            available_slots = v
                .get("available_slots")
                .and_then(Value::as_u64)
                .unwrap_or(4) as usize;
            max_slots = v.get("max_slots").and_then(Value::as_u64).unwrap_or(4) as usize;
            manual_handoff_enabled = v
                .get("manual_handoff_enabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            local_runtime_configured = v
                .get("local_runtime_configured")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        }
    }

    let providers = if phase == GatewayPhase::Running {
        fetch_providers_live(port, &client_token)
            .await
            .unwrap_or_else(static_provider_policy)
    } else {
        static_provider_policy()
    };
    let enabled_providers = providers.iter().filter(|p| p.enabled).count();
    let disabled_providers = providers.len().saturating_sub(enabled_providers);

    let cached_rt = state
        .last_runtime
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let runtime = match cached_rt {
        Some(rt) => rt,
        None => RuntimeStatus {
            configured_port: Some(prefs.local_runtime_port),
            confirmed_local_only: prefs.local_runtime_confirmed,
            detected_binary: runtime_probe::detect_xollama_binary(),
            detected_models_dir: runtime_probe::detect_models_dir(),
            reachable: false,
            phi4_mini_available: false,
            detail: "Click 'Probe Local Runtime' to inspect loopback availability.".into(),
        },
    };

    Ok(GatewayOverview {
        phase,
        version: env!("CARGO_PKG_VERSION"),
        bind_address: format!("http://127.0.0.1:{port}"),
        port,
        pid,
        owned_process: pid.is_some(),
        mode,
        active_requests,
        available_slots,
        max_slots,
        enabled_providers,
        disabled_providers,
        manual_handoff_enabled,
        local_runtime_configured,
        runtime,
        last_error,
        diagnostics: state.diagnostics.snapshot(),
        client_credential_source: state.creds.client_source(),
        operator_credential_source: state.creds.operator_source(),
    })
}

#[tauri::command]
async fn start_gateway(state: State<'_, AppState>) -> Result<GatewayOverview, String> {
    {
        let _tx = state.tx_lock.lock().await;
        state.ensure_siwc_bridge().await;
        let cfg = state.launch_config();
        state.gateway.start(cfg).await?;
    }
    get_overview(state).await
}

fn valid_path_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

#[tauri::command]
async fn stop_gateway(state: State<'_, AppState>) -> Result<GatewayOverview, String> {
    state.gateway.request_cancel_startup();
    {
        let _tx = state.tx_lock.lock().await;
        state.gateway.stop_async().await?;
    }
    get_overview(state).await
}

#[tauri::command]
async fn restart_gateway(state: State<'_, AppState>) -> Result<GatewayOverview, String> {
    state.gateway.request_cancel_startup();
    {
        let _tx = state.tx_lock.lock().await;
        state.ensure_siwc_bridge().await;
        let cfg = state.launch_config();
        state.gateway.restart(cfg).await?;
    }
    get_overview(state).await
}

#[tauri::command]
async fn probe_runtime(
    state: State<'_, AppState>,
    port: Option<u16>,
) -> Result<RuntimeStatus, String> {
    let prefs = state.current_prefs();
    let target_port = port.unwrap_or(prefs.local_runtime_port);
    let status =
        runtime_probe::probe_local_runtime(target_port, prefs.local_runtime_confirmed).await;
    *state.last_runtime.lock().unwrap_or_else(|e| e.into_inner()) = Some(status.clone());
    state.diagnostics.info("runtime_probe", &status.detail);
    Ok(status)
}

#[tauri::command]
async fn list_providers(state: State<'_, AppState>) -> Result<Vec<ProviderCard>, String> {
    let (phase, port, _, _) = state.gateway.snapshot();
    if phase == GatewayPhase::Running
        && let Some(cards) = fetch_providers_live(port, &state.creds.client_token()).await
    {
        return Ok(cards);
    }
    Ok(static_provider_policy())
}

#[tauri::command]
async fn list_models(state: State<'_, AppState>) -> Result<Vec<ModelEntry>, String> {
    fetch_model_catalog(&state).await
}

async fn fetch_model_catalog(state: &AppState) -> Result<Vec<ModelEntry>, String> {
    let (phase, port, _, _) = state.gateway.snapshot();
    if phase != GatewayPhase::Running {
        return Ok(Vec::new());
    }
    let client = loopback_client(10)?;
    let resp = client
        .get(format!("http://127.0.0.1:{port}/v1/models"))
        .bearer_auth(state.creds.client_token())
        .send()
        .await
        .map_err(|_| "Failed to query gateway model list.".to_string())?;
    if !resp.status().is_success() {
        return Err(format!(
            "Gateway returned HTTP {} for /v1/models.",
            resp.status()
        ));
    }
    let val: Value = resp
        .json()
        .await
        .map_err(|_| "Invalid model list JSON.".to_string())?;
    parse_model_catalog(&val)
}

/// Classify only gateway-advertised model/owner pairs. Never infer authorization
/// from a model name alone, and never allow ambiguous or unsafe config IDs.
pub fn parse_model_catalog(val: &Value) -> Result<Vec<ModelEntry>, String> {
    let data = val
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| "Gateway model catalog is missing its data array.".to_string())?;
    let mut counts = std::collections::HashMap::new();
    for id in data
        .iter()
        .filter_map(|m| m.get("id").and_then(Value::as_str))
    {
        *counts.entry(id).or_insert(0usize) += 1;
    }
    let mut models = Vec::new();
    for m in data {
        let Some(id) = m.get("id").and_then(Value::as_str) else {
            continue;
        };
        if id.is_empty()
            || id.len() > 128
            || counts.get(id) != Some(&1)
            || id.contains("..")
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'/'))
        {
            continue;
        }
        let owner = m
            .get("owned_by")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let verified_siwc = owner == "openai-siwc" && id == "gpt-6.2-astra";
        let (provider, mode, streaming, tools, readiness, limitations) = match (id, owner) {
            ("liberty/mock-v1", "liberty-local-fixture") => (
                "LIBERTY Text Fixture",
                "deterministic_fixture",
                true,
                "none",
                "ready",
                "Deterministic echo fixture; not an AI model; usage is null.",
            ),
            ("liberty/nexus-fixture-v1", "liberty-local-fixture") => (
                "LIBERTY NEXUS Fixture",
                "deterministic_fixture",
                true,
                "simulated_fixture",
                "ready",
                "Two synthetic fixture functions only; serial calls; not an AI model.",
            ),
            ("liberty/local-phi4-mini", "liberty-local-runtime") => (
                "Loopback xOllama",
                "local_runtime",
                true,
                "none",
                "experimental",
                "Text-only local model; fallible model quality.",
            ),
            ("liberty/manual-handoff-v1", "liberty-human-handoff") => (
                "Manual Human Handoff",
                "manual_handoff",
                true,
                "human_translated",
                "requires_review",
                "Requires operator review and a real response; never executes tools.",
            ),
            (_, "openai-siwc") if !id.contains('/') && !id.starts_with('.') => {
                if verified_siwc {
                    (
                        "ChatGPT (SIWC)",
                        "openai_siwc_plan",
                        true,
                        "translated",
                        "ready",
                        "OpenCode v2.6.7 verified on four small tasks in v0.9.0; current candidate live regression pending; plan limits apply.",
                    )
                } else {
                    (
                        "ChatGPT (SIWC)",
                        "openai_siwc_plan",
                        true,
                        "unverified",
                        "experimental",
                        "Discovered for this account; coding-agent capability not release-qualified; plan limits apply.",
                    )
                }
            }
            _ => (
                "Unknown",
                "unknown",
                false,
                "none",
                "unavailable",
                "Unrecognized model or provider ownership; configuration disabled.",
            ),
        };
        models.push(ModelEntry {
            id: id.into(),
            provider: provider.into(),
            access_mode: mode.into(),
            streaming,
            tool_calling: tools,
            readiness,
            limitations: limitations.into(),
            owned_by: owner.into(),
        });
    }
    Ok(models)
}

pub fn permits_local_smoke_test(model: &str) -> bool {
    matches!(
        model,
        "liberty/mock-v1"
            | "liberty/nexus-fixture-v1"
            | "liberty/local-phi4-mini"
            | "liberty/manual-handoff-v1"
    )
}

#[tauri::command]
async fn run_model_smoke_test(
    state: State<'_, AppState>,
    model: String,
    prompt: String,
    max_tokens: u32,
) -> Result<SmokeTestResult, String> {
    let (phase, port, _, _) = state.gateway.snapshot();
    if phase != GatewayPhase::Running {
        return Err("Gateway is not running.".into());
    }
    if prompt.trim().is_empty() {
        return Err("Prompt must not be empty.".into());
    }
    if !permits_local_smoke_test(&model) {
        return Err(
            "Account-backed model tests require explicit plan-use confirmation in Provider Studio."
                .into(),
        );
    }
    let prefs = state.current_prefs();
    let timeout_secs = if model == "liberty/manual-handoff-v1" {
        305
    } else {
        prefs.request_timeout_secs.max(10)
    };
    let client = loopback_client(timeout_secs)?;
    let started = Instant::now();
    let resp = client
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .bearer_auth(state.creds.client_token())
        .json(&serde_json::json!({
            "model": model,
            "messages": [{"role": "user", "content": prompt}],
            "stream": false,
            "max_tokens": max_tokens.clamp(1, 4096)
        }))
        .send()
        .await;
    let latency_ms = started.elapsed().as_millis() as u64;
    match resp {
        Ok(r) => {
            let status = r.status();
            let provenance = r
                .headers()
                .get("x-liberty-provenance")
                .and_then(|v| v.to_str().ok())
                .map(String::from);
            let body: Value = r.json().await.unwrap_or(Value::Null);
            if status.is_success() {
                let output_preview = body
                    .pointer("/choices/0/message/content")
                    .and_then(Value::as_str)
                    .map(|s| s.chars().take(600).collect());
                let finish_reason = body
                    .pointer("/choices/0/finish_reason")
                    .and_then(Value::as_str)
                    .map(String::from);
                state.diagnostics.info(
                    "smoke_test",
                    format!("Model {model} smoke test passed in {latency_ms}ms."),
                );
                Ok(SmokeTestResult {
                    model,
                    ok: true,
                    latency_ms,
                    provenance,
                    finish_reason,
                    output_preview,
                    error: None,
                })
            } else {
                let err_msg = body
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .unwrap_or("Gateway rejected request.")
                    .to_string();
                state
                    .diagnostics
                    .warn("smoke_test", format!("Model {model} failed: {err_msg}"));
                Ok(SmokeTestResult {
                    model,
                    ok: false,
                    latency_ms,
                    provenance,
                    finish_reason: None,
                    output_preview: None,
                    error: Some(err_msg),
                })
            }
        }
        Err(e) => {
            let err_msg = if e.is_timeout() {
                "Smoke test request timed out.".to_string()
            } else {
                "Failed to connect to local gateway.".to_string()
            };
            state
                .diagnostics
                .error("smoke_test", format!("Model {model}: {err_msg}"));
            Ok(SmokeTestResult {
                model,
                ok: false,
                latency_ms,
                provenance: None,
                finish_reason: None,
                output_preview: None,
                error: Some(err_msg),
            })
        }
    }
}

#[tauri::command]
async fn list_agent_profiles(
    state: State<'_, AppState>,
    selected_model: String,
) -> Result<Vec<AgentProfile>, String> {
    let (_, port, _, _) = state.gateway.snapshot();
    let models = fetch_model_catalog(&state).await?;
    let Some(model) = models
        .iter()
        .find(|m| m.id == selected_model && m.readiness != "unavailable")
    else {
        return Ok(Vec::new());
    };
    Ok(agents::generate_agent_profiles(
        &format!("http://127.0.0.1:{port}"),
        &model.id,
        &model.access_mode,
    ))
}

#[tauri::command]
fn list_config_backups(state: State<'_, AppState>) -> Result<Vec<BackupEntry>, String> {
    Ok(agents::list_backups(&state.config_dir))
}

#[tauri::command]
fn restore_config_backup(state: State<'_, AppState>, backup_id: String) -> Result<String, String> {
    let res = agents::restore_backup(&state.config_dir, &backup_id)?;
    state.diagnostics.info("agents", &res);
    Ok(res)
}

#[tauri::command]
async fn list_turns(state: State<'_, AppState>) -> Result<Vec<TurnItem>, String> {
    let (phase, port, _, _) = state.gateway.snapshot();
    if phase != GatewayPhase::Running {
        return Ok(Vec::new());
    }
    let client = loopback_client(3)?;
    let resp = client
        .get(format!("http://127.0.0.1:{port}/v1/liberty/turns"))
        .bearer_auth(state.creds.client_token())
        .send()
        .await
        .map_err(|_| "Failed to read request lifecycle list.".to_string())?;
    if !resp.status().is_success() {
        return Ok(Vec::new());
    }
    let val: Value = resp
        .json()
        .await
        .map_err(|_| "Invalid turns payload.".to_string())?;
    let Some(arr) = val.get("turns").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    Ok(arr
        .iter()
        .filter_map(|t| {
            Some(TurnItem {
                id: t.get("id")?.as_str()?.to_string(),
                model: t.get("model")?.as_str()?.to_string(),
                started_at_ms: t.get("started_at_ms")?.as_u64()?,
                elapsed_ms: t.get("elapsed_ms")?.as_u64()?,
                state: t.get("state")?.as_str()?.to_string(),
                streaming: t.get("streaming")?.as_bool()?,
                access_mode: t.get("access_mode")?.as_str()?.to_string(),
            })
        })
        .collect())
}

#[tauri::command]
async fn cancel_turn(state: State<'_, AppState>, turn_id: String) -> Result<String, String> {
    if !valid_path_id(&turn_id) {
        return Err("Invalid turn identifier.".into());
    }
    let (phase, port, _, _) = state.gateway.snapshot();
    if phase != GatewayPhase::Running {
        return Err("Gateway is not running.".into());
    }
    let client = loopback_client(5)?;
    let resp = client
        .post(format!(
            "http://127.0.0.1:{port}/v1/liberty/turns/{turn_id}/cancel"
        ))
        .bearer_auth(state.creds.client_token())
        .send()
        .await
        .map_err(|_| "Failed to send cancellation request.".to_string())?;
    if !resp.status().is_success() {
        return Err("Turn not active or already completed.".into());
    }
    state
        .diagnostics
        .info("requests", format!("Cancellation requested for {turn_id}."));
    Ok("Cancellation requested.".into())
}

#[tauri::command]
async fn list_handoffs(state: State<'_, AppState>) -> Result<Vec<HandoffMetadata>, String> {
    let (phase, port, _, _) = state.gateway.snapshot();
    if phase != GatewayPhase::Running || !state.current_prefs().enable_manual_handoff {
        return Ok(Vec::new());
    }
    let client = loopback_client(3)?;
    let resp = client
        .get(format!("http://127.0.0.1:{port}/v1/liberty/handoffs"))
        .bearer_auth(state.creds.operator_token())
        .send()
        .await
        .map_err(|_| "Failed to query operator handoff queue.".to_string())?;
    if !resp.status().is_success() {
        return Err("Operator handoff queue unavailable.".into());
    }
    let val: Value = resp
        .json()
        .await
        .map_err(|_| "Invalid handoff queue response.".to_string())?;
    let Some(arr) = val.get("handoffs").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    Ok(arr
        .iter()
        .filter_map(|h| {
            Some(HandoffMetadata {
                id: h.get("id")?.as_str()?.to_string(),
                state: h.get("state")?.as_str()?.to_string(),
                message_count: h.get("message_count")?.as_u64()? as usize,
                input_bytes: h.get("input_bytes")?.as_u64()? as usize,
                output_units: h.get("output_units")?.as_u64()? as u32,
            })
        })
        .collect())
}

#[tauri::command]
async fn review_handoff(state: State<'_, AppState>, id: String) -> Result<HandoffReview, String> {
    if !valid_path_id(&id) {
        return Err("Invalid handoff identifier.".into());
    }
    let (phase, port, _, _) = state.gateway.snapshot();
    if phase != GatewayPhase::Running {
        return Err("Gateway is not running.".into());
    }
    let client = loopback_client(5)?;
    let resp = client
        .post(format!(
            "http://127.0.0.1:{port}/v1/liberty/handoffs/{id}/review"
        ))
        .bearer_auth(state.creds.operator_token())
        .send()
        .await
        .map_err(|_| "Failed to open handoff review.".to_string())?;
    if !resp.status().is_success() {
        return Err("Handoff request no longer available.".into());
    }
    let val: Value = resp
        .json()
        .await
        .map_err(|_| "Invalid handoff review response.".to_string())?;
    let messages = val
        .get("messages")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|m| {
                    Some(HandoffMessage {
                        role: m.get("role")?.as_str()?.to_string(),
                        text: m.get("text")?.as_str()?.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(HandoffReview {
        id: val.get("id").and_then(Value::as_str).unwrap_or(&id).into(),
        state: val
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("reviewed")
            .into(),
        messages,
        output_units: val
            .get("output_units")
            .and_then(Value::as_u64)
            .unwrap_or(512) as u32,
        notice: val
            .get("notice")
            .and_then(Value::as_str)
            .unwrap_or("")
            .into(),
    })
}

#[tauri::command]
async fn submit_handoff(
    state: State<'_, AppState>,
    id: String,
    text: String,
    confirmed: bool,
) -> Result<String, String> {
    if !valid_path_id(&id) {
        return Err("Invalid handoff identifier.".into());
    }
    if !confirmed {
        return Err("Explicit operator confirmation is required before submission.".into());
    }
    if text.trim().is_empty() {
        return Err("Reply text must not be empty.".into());
    }
    let (phase, port, _, _) = state.gateway.snapshot();
    if phase != GatewayPhase::Running {
        return Err("Gateway is not running.".into());
    }
    let client = loopback_client(5)?;
    let resp = client
        .post(format!(
            "http://127.0.0.1:{port}/v1/liberty/handoffs/{id}/submit"
        ))
        .bearer_auth(state.creds.operator_token())
        .json(&serde_json::json!({ "text": text, "confirmed": true }))
        .send()
        .await
        .map_err(|_| "Failed to submit handoff reply.".to_string())?;
    if !resp.status().is_success() {
        let body: Value = resp.json().await.unwrap_or(Value::Null);
        let msg = body
            .pointer("/error/message")
            .and_then(Value::as_str)
            .unwrap_or("Gateway rejected handoff reply.");
        return Err(msg.to_string());
    }
    state
        .diagnostics
        .info("handoff", format!("Operator submitted reply for {id}."));
    Ok("submitted".into())
}

#[tauri::command]
async fn decline_handoff(state: State<'_, AppState>, id: String) -> Result<String, String> {
    if !valid_path_id(&id) {
        return Err("Invalid handoff identifier.".into());
    }
    let (phase, port, _, _) = state.gateway.snapshot();
    if phase != GatewayPhase::Running {
        return Err("Gateway is not running.".into());
    }
    let client = loopback_client(5)?;
    let resp = client
        .post(format!(
            "http://127.0.0.1:{port}/v1/liberty/handoffs/{id}/decline"
        ))
        .bearer_auth(state.creds.operator_token())
        .send()
        .await
        .map_err(|_| "Failed to decline handoff.".to_string())?;
    if !resp.status().is_success() {
        return Err("Handoff request no longer available.".into());
    }
    state
        .diagnostics
        .info("handoff", format!("Operator declined {id}."));
    Ok("declined".into())
}

#[tauri::command]
fn get_preferences(state: State<'_, AppState>) -> Result<AppPreferences, String> {
    Ok(state.current_prefs())
}

#[tauri::command]
fn save_preferences(
    state: State<'_, AppState>,
    prefs: AppPreferences,
) -> Result<AppPreferences, String> {
    config::save_preferences(&state.config_dir, &prefs)?;
    state
        .creds
        .set_use_os_vault(prefs.store_credentials_in_os_vault);
    *state.prefs.lock().unwrap_or_else(|e| e.into_inner()) = prefs.clone();
    state.diagnostics.info("settings", "Preferences updated.");
    Ok(prefs)
}

#[tauri::command]
fn get_credential_status(state: State<'_, AppState>) -> Result<Vec<MaskedCredentialInfo>, String> {
    Ok(state.creds.status())
}

/// Public transaction helper so concurrent rotation/start/stop/restart tests exercise the exact production lock.
pub async fn rotate_credential_tx(
    state: &AppState,
    role: &'static str,
) -> Result<MaskedCredentialInfo, String> {
    let _tx = state.tx_lock.lock().await;
    let snap = state.creds.prepare_rotation(role)?;
    let fallback_cfg = state.launch_config();
    let info = state.creds.commit_rotation(&snap)?;
    if state.gateway.is_running() {
        let new_cfg = state.launch_config();
        if let Err(err) = state
            .gateway
            .restart_with_rollback(new_cfg, fallback_cfg)
            .await
        {
            state.creds.rollback_rotation(&snap);
            state.diagnostics.error(
                "security",
                format!("Rolled back {role} credential rotation after gateway sync failure."),
            );
            return Err(format!(
                "Rotation rolled back because gateway restart failed: {err}"
            ));
        }
        state.diagnostics.warn(
            "security",
            format!("{role} credential rotated and synchronized with running gateway."),
        );
    } else {
        state.diagnostics.warn(
            "security",
            format!("{role} credential rotated (gateway stopped; will apply on next start)."),
        );
    }
    Ok(info)
}

#[tauri::command]
async fn rotate_client_credential(
    state: State<'_, AppState>,
) -> Result<MaskedCredentialInfo, String> {
    rotate_credential_tx(&state, "client").await
}

#[tauri::command]
async fn rotate_operator_credential(
    state: State<'_, AppState>,
) -> Result<MaskedCredentialInfo, String> {
    rotate_credential_tx(&state, "operator").await
}

#[tauri::command]
fn copy_client_credential_to_clipboard(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<String, String> {
    app.clipboard()
        .write_text(state.creds.client_token())
        .map_err(|_| "Failed to copy client credential to clipboard.".to_string())?;
    state
        .diagnostics
        .info("security", "Client bearer credential copied to clipboard.");
    Ok("Client credential copied to clipboard (operator credential remains isolated).".into())
}

#[tauri::command]
fn clear_diagnostics(state: State<'_, AppState>) -> Result<(), String> {
    state.diagnostics.clear();
    Ok(())
}

#[tauri::command]
fn siwc_get_status(state: State<'_, AppState>) -> Result<siwc_oauth::SiwcStatus, String> {
    Ok(state.siwc.status())
}

#[tauri::command]
async fn siwc_start_sign_in(
    state: State<'_, AppState>,
) -> Result<siwc_oauth::SiwcStartResult, String> {
    let res = state.siwc.start_sign_in().await?;
    state
        .diagnostics
        .info("siwc", "Started official Sign in with ChatGPT OAuth flow.");
    Ok(res)
}

#[tauri::command]
fn siwc_cancel_sign_in(state: State<'_, AppState>) -> Result<siwc_oauth::SiwcStatus, String> {
    state.siwc.cancel_sign_in();
    Ok(state.siwc.status())
}

#[tauri::command]
fn siwc_disconnect(state: State<'_, AppState>) -> Result<siwc_oauth::SiwcStatus, String> {
    state.siwc.disconnect();
    state.diagnostics.info(
        "siwc",
        "Disconnected ChatGPT account and removed local credentials.",
    );
    Ok(state.siwc.status())
}

#[tauri::command]
async fn siwc_refresh_token(state: State<'_, AppState>) -> Result<siwc_oauth::SiwcStatus, String> {
    let st = state.siwc.refresh_tokens().await?;
    state
        .diagnostics
        .info("siwc", "Refreshed SIWC OAuth tokens.");
    Ok(st)
}

#[tauri::command]
async fn siwc_list_models(
    state: State<'_, AppState>,
) -> Result<Vec<siwc_oauth::SiwcModel>, String> {
    let models = state.siwc.discover_models().await?;
    state.diagnostics.info(
        "siwc",
        format!(
            "Discovered {} SIWC models from official catalog.",
            models.len()
        ),
    );
    Ok(models)
}

#[tauri::command]
async fn siwc_test_connection(
    state: State<'_, AppState>,
    model: String,
    confirmed: bool,
) -> Result<siwc_oauth::SiwcTestResult, String> {
    if !confirmed {
        return Err(
            "Please confirm that this live request uses your eligible ChatGPT plan allowance."
                .into(),
        );
    }
    if !state
        .siwc
        .discover_models()
        .await?
        .iter()
        .any(|entry| entry.id == model)
    {
        return Err("Select a model currently listed in your authorized ChatGPT catalog.".into());
    }
    let res = state.siwc.test_connection(&model).await?;
    state.diagnostics.info(
        "siwc",
        format!(
            "SIWC live test for {}: ok={} completed={} ({}ms)",
            res.model, res.ok, res.saw_response_completed, res.latency_ms
        ),
    );
    Ok(res)
}

pub fn run() {
    let app_state = AppState::init(config::default_config_dir());
    let shutdown_gateway = app_state.gateway.clone();

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_clipboard_manager::init())
        .manage(app_state.clone())
        .setup(move |app| {
            let state = app.state::<AppState>().inner().clone();
            if state.current_prefs().auto_start_gateway {
                tauri::async_runtime::spawn(async move {
                    let _tx = state.tx_lock.lock().await;
                    state.ensure_siwc_bridge().await;
                    let _ = state.gateway.start(state.launch_config()).await;
                });
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_overview,
            start_gateway,
            stop_gateway,
            restart_gateway,
            probe_runtime,
            list_providers,
            list_models,
            run_model_smoke_test,
            list_agent_profiles,
            list_config_backups,
            restore_config_backup,
            list_turns,
            cancel_turn,
            list_handoffs,
            review_handoff,
            submit_handoff,
            decline_handoff,
            get_preferences,
            save_preferences,
            get_credential_status,
            rotate_client_credential,
            rotate_operator_credential,
            copy_client_credential_to_clipboard,
            clear_diagnostics,
            siwc_get_status,
            siwc_start_sign_in,
            siwc_cancel_sign_in,
            siwc_disconnect,
            siwc_refresh_token,
            siwc_list_models,
            siwc_test_connection,
        ])
        .build(tauri::generate_context!())
        .expect("error while building LIBERTY desktop application");

    app.run(move |_app_handle, event| {
        if matches!(
            event,
            tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit
        ) {
            let _ = shutdown_gateway.stop();
        }
    });
}

#[cfg(test)]
mod model_catalog_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn catalog_classifies_real_models_by_owner_and_evidence() {
        let models = parse_model_catalog(&json!({"data": [
            {"id":"liberty/mock-v1","owned_by":"liberty-local-fixture"},
            {"id":"liberty/manual-handoff-v1","owned_by":"liberty-human-handoff"},
            {"id":"gpt-6.2-astra","owned_by":"openai-siwc"},
            {"id":"gpt-6.3-astra","owned_by":"openai-siwc"}
        ]}))
        .unwrap();
        assert_eq!(models.len(), 4);
        assert_eq!(models[0].access_mode, "deterministic_fixture");
        assert_eq!(models[1].tool_calling, "human_translated");
        assert_eq!(models[2].access_mode, "openai_siwc_plan");
        assert_eq!(models[2].tool_calling, "translated");
        assert_eq!(models[3].readiness, "experimental");
        assert_eq!(models[3].tool_calling, "unverified");
    }

    #[test]
    fn catalog_rejects_ambiguous_and_unsafe_ids() {
        let models = parse_model_catalog(&json!({"data": [
            {"id":"duplicate","owned_by":"openai-siwc"},
            {"id":"duplicate","owned_by":"unknown"},
            {"id":"../unsafe","owned_by":"openai-siwc"},
            {"id":"bad name","owned_by":"openai-siwc"},
            {"id":"gpt-6.2-astra","owned_by":"unknown"},
            {"id":"liberty/mock-v1","owned_by":"openai-siwc"},
            {"id":"unknown-model","owned_by":"liberty-local-fixture"}
        ]}))
        .unwrap();
        assert_eq!(models.len(), 3);
        assert!(models.iter().all(|m| m.readiness == "unavailable"));
        assert!(parse_model_catalog(&json!({})).is_err());
    }

    #[test]
    fn generic_smoke_test_never_selects_account_or_auto_models() {
        assert!(permits_local_smoke_test("liberty/mock-v1"));
        assert!(permits_local_smoke_test("liberty/nexus-fixture-v1"));
        assert!(permits_local_smoke_test("liberty/local-phi4-mini"));
        assert!(!permits_local_smoke_test("gpt-6.2-astra"));
        assert!(!permits_local_smoke_test("liberty/auto"));
        assert!(!permits_local_smoke_test("unknown"));
    }
}
