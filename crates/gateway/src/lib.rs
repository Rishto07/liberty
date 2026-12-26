//! Loopback-only authenticated gateway. No external provider traffic.
mod handoff_tools;
mod nexus_http;
pub mod prometheus;
pub mod siwc;
pub mod siwc_bridge;
use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Path, Request, State, rejection::JsonRejection},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{
        IntoResponse, Response, Sse,
        sse::{Event, KeepAlive},
    },
    routing::{get, post},
};
use futures_util::StreamExt;
use liberty_core::{
    CoreError, EventContract, FinishReason, Message, MockAdapter, ProviderAdapter, ProviderEvent,
    ProviderRegistry, ProviderStream, Role, TurnRequest,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    convert::Infallible,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    time::Instant,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub const DEFAULT_PORT: u16 = 8787;
pub const MAX_REQUEST_BYTES: usize = 262_144;
pub const MAX_ACTIVE_TURNS: usize = 4;
pub const TURN_DEADLINE: Duration = Duration::from_secs(30);

pub const MAX_RECENT_TURNS: usize = 64;

#[derive(Clone, Debug, serde::Serialize)]
pub struct TurnSnapshot {
    pub id: String,
    pub model: String,
    pub started_at_ms: u64,
    pub elapsed_ms: u64,
    pub state: &'static str,
    pub streaming: bool,
    pub access_mode: &'static str,
}

struct TurnRecord {
    id: String,
    model: String,
    started_at_ms: u64,
    started_instant: Instant,
    elapsed_ms: Option<u64>,
    state: &'static str,
    streaming: bool,
    access_mode: &'static str,
}

impl TurnRecord {
    fn snapshot(&self) -> TurnSnapshot {
        TurnSnapshot {
            id: self.id.clone(),
            model: self.model.clone(),
            started_at_ms: self.started_at_ms,
            elapsed_ms: self
                .elapsed_ms
                .unwrap_or_else(|| self.started_instant.elapsed().as_millis() as u64),
            state: self.state,
            streaming: self.streaming,
            access_mode: self.access_mode,
        }
    }
}

#[derive(Clone)]
pub struct GatewayState {
    registry: Arc<ProviderRegistry>,
    secret: Arc<str>,
    port: u16,
    turns: Arc<Mutex<HashMap<String, CancellationToken>>>,
    history: Arc<Mutex<VecDeque<TurnRecord>>>,
    sessions: Arc<Mutex<liberty_core::session::SessionStore>>,
    slots: Arc<Semaphore>,
    deadline: Duration,
    nexus: Option<Arc<dyn liberty_core::nexus::Adapter>>,
    handoff: Option<Arc<prometheus::HandoffQueue>>,
    operator_secret: Option<Arc<str>>,
    companion_secret: Option<Arc<str>>,
    runtime: Option<Arc<prometheus::LocalRuntime>>,
    siwc: Option<Arc<siwc_bridge::SiwcBridge>>,
}

fn valid_token(token: &str) -> bool {
    (32..=128).contains(&token.len())
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
impl GatewayState {
    pub fn new(token: String, port: u16) -> Result<Self, &'static str> {
        let mut state = Self::with_adapter(
            token,
            port,
            Arc::new(MockAdapter::default()),
            MAX_ACTIVE_TURNS,
            TURN_DEADLINE,
        )?;
        state.nexus = Some(Arc::new(liberty_core::nexus::Fixture::default()));
        Ok(state)
    }
    pub fn with_adapter(
        token: String,
        port: u16,
        adapter: Arc<dyn ProviderAdapter>,
        concurrency: usize,
        deadline: Duration,
    ) -> Result<Self, &'static str> {
        if !valid_token(&token) {
            return Err("LIBERTY_LOCAL_TOKEN must be a 32–128 character URL-safe local credential");
        }
        if port == 0 || !(1..=32).contains(&concurrency) || deadline.is_zero() {
            return Err("invalid server limits");
        }
        Ok(Self {
            registry: Arc::new(ProviderRegistry::new(adapter)),
            secret: token.into(),
            port,
            turns: Arc::new(Mutex::new(HashMap::new())),
            history: Arc::new(Mutex::new(VecDeque::new())),
            sessions: Arc::new(Mutex::new(liberty_core::session::SessionStore::new())),
            slots: Arc::new(Semaphore::new(concurrency)),
            deadline,
            nexus: None,
            handoff: None,
            operator_secret: None,
            companion_secret: None,
            runtime: None,
            siwc: None,
        })
    }
    /// Trusted in-process fixture/test seam; no remote adapter installation.
    pub fn with_nexus(mut self, adapter: Arc<dyn liberty_core::nexus::Adapter>) -> Self {
        self.nexus = Some(adapter);
        self
    }
    /// Separate operator credential; client bearer never grants draft review or reply authority.
    pub fn with_handoff(mut self, token: String) -> Result<Self, &'static str> {
        if !valid_token(&token) || token == self.secret.as_ref() {
            return Err(
                "LIBERTY_HANDOFF_TOKEN must be a separate 32-128 character URL-safe credential",
            );
        }
        self.operator_secret = Some(token.into());
        self.handoff = Some(Arc::new(prometheus::HandoffQueue::default()));
        Ok(self)
    }
    /// Dedicated revocable credential for the local Chromium companion on `/v1/liberty/handoffs*` only.
    /// Must be distinct from both client and operator credentials.
    pub fn with_companion(mut self, token: String) -> Result<Self, &'static str> {
        if !valid_token(&token)
            || token == self.secret.as_ref()
            || self.operator_secret.as_deref() == Some(token.as_str())
        {
            return Err(
                "LIBERTY_COMPANION_TOKEN must be a distinct 32-128 character URL-safe credential",
            );
        }
        self.companion_secret = Some(token.into());
        Ok(self)
    }
    /// Explicit trusted startup configuration. Only the pinned local model is advertised after probing.
    pub async fn with_local_runtime(mut self, port: u16) -> Result<Self, CoreError> {
        if port == self.port {
            return Err(CoreError::Invalid(
                "runtime port must differ from gateway port",
            ));
        }
        self.runtime = Some(Arc::new(prometheus::LocalRuntime::connect(port).await?));
        Ok(self)
    }
    /// Connects to the loopback-only internal SIWC backend bridge hosted by `liberty-desktop`.
    /// OAuth credentials never enter `liberty-gateway`.
    pub async fn with_siwc_bridge(
        mut self,
        bridge_url: String,
        bridge_token: String,
    ) -> Result<Self, String> {
        let bridge = Arc::new(
            siwc_bridge::SiwcBridge::connect(bridge_url, bridge_token)
                .map_err(|e| e.to_string())?,
        );
        // Best-effort initial catalog refresh so models appear immediately when connected.
        let _ = bridge.refresh_models().await;
        self.siwc = Some(bridge);
        Ok(self)
    }
    fn text_provider(
        &self,
        model: &str,
    ) -> Result<(Arc<dyn ProviderAdapter>, Duration, &'static str), CoreError> {
        Ok(match model {
            prometheus::HANDOFF_MODEL => (
                self.handoff.clone().ok_or(CoreError::ProviderDisabled)?,
                prometheus::HANDOFF_DEADLINE,
                "human_supplied_unverified",
            ),
            prometheus::LOCAL_MODEL => (
                self.runtime.clone().ok_or(CoreError::ProviderDisabled)?,
                prometheus::LOCAL_DEADLINE,
                "local_runtime",
            ),
            _ => (
                self.registry.resolve(model)?,
                self.deadline,
                "deterministic_fixture",
            ),
        })
    }
    pub fn active_turns(&self) -> usize {
        self.turns.lock().unwrap_or_else(|p| p.into_inner()).len()
    }
    pub fn turn_snapshots(&self) -> Vec<TurnSnapshot> {
        let history = self.history.lock().unwrap_or_else(|p| p.into_inner());
        history.iter().rev().map(TurnRecord::snapshot).collect()
    }
    fn claim(&self) -> Result<TurnLease, ApiError> {
        let permit = self.slots.clone().try_acquire_owned().map_err(|_| {
            ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "gateway_busy",
                "local gateway concurrency limit reached",
            )
        })?;
        let id = format!("chatcmpl-{}", Uuid::new_v4().simple());
        let cancellation = CancellationToken::new();
        self.turns
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id.clone(), cancellation.clone());
        Ok(TurnLease {
            id,
            cancellation,
            turns: Arc::clone(&self.turns),
            history: Arc::clone(&self.history),
            recorded: false,
            _permit: permit,
        })
    }
}

struct TurnLease {
    id: String,
    cancellation: CancellationToken,
    turns: Arc<Mutex<HashMap<String, CancellationToken>>>,
    history: Arc<Mutex<VecDeque<TurnRecord>>>,
    recorded: bool,
    _permit: OwnedSemaphorePermit,
}
impl TurnLease {
    fn record_start(&mut self, model: &str, streaming: bool, access_mode: &'static str) {
        let started_at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let mut history = self.history.lock().unwrap_or_else(|p| p.into_inner());
        if history.len() >= MAX_RECENT_TURNS {
            history.pop_front();
        }
        history.push_back(TurnRecord {
            id: self.id.clone(),
            model: model.to_string(),
            started_at_ms,
            started_instant: Instant::now(),
            elapsed_ms: None,
            state: "active",
            streaming,
            access_mode,
        });
        self.recorded = true;
    }
    fn record_finish(&self, state: &'static str) {
        if !self.recorded {
            return;
        }
        let mut history = self.history.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(rec) = history.iter_mut().rev().find(|r| r.id == self.id)
            && rec.state == "active"
        {
            rec.state = state;
            rec.elapsed_ms = Some(rec.started_instant.elapsed().as_millis() as u64);
        }
    }
}
impl Drop for TurnLease {
    fn drop(&mut self) {
        let was_cancelled = self.cancellation.is_cancelled();
        self.cancellation.cancel();
        self.turns
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&self.id);
        if self.recorded {
            self.record_finish(if was_cancelled { "cancelled" } else { "error" });
        }
    }
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
}
impl ApiError {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }
    fn invalid(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid_request", message)
    }
    fn unsupported(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "unsupported_capability", message)
    }
    fn payload(&self) -> Value {
        json!({"error":{"message": self.message, "type": if self.status.is_server_error() {"server_error"} else {"invalid_request_error"}, "code": self.code}})
    }
}
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut res = (self.status, Json(self.payload())).into_response();
        if self.status == StatusCode::UNAUTHORIZED {
            res.headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        protect_response(res)
    }
}
impl From<CoreError> for ApiError {
    fn from(e: CoreError) -> Self {
        let (status, code) = match e {
            CoreError::Invalid(_) => (StatusCode::BAD_REQUEST, "invalid_request"),
            CoreError::ProviderDisabled => (StatusCode::FORBIDDEN, "provider_not_authorized"),
            CoreError::UnknownModel => (StatusCode::NOT_FOUND, "model_not_found"),
            CoreError::Protocol(_) => (StatusCode::BAD_GATEWAY, "provider_protocol_error"),
            CoreError::Cancelled => (StatusCode::CONFLICT, "turn_cancelled"),
            CoreError::Deadline => (StatusCode::GATEWAY_TIMEOUT, "turn_timeout"),
            CoreError::Unavailable => (StatusCode::SERVICE_UNAVAILABLE, "provider_unavailable"),
            CoreError::Declined => (StatusCode::CONFLICT, "handoff_declined"),
        };
        Self::new(status, code, e.to_string())
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn session_api_error(err: liberty_core::session::SessionError) -> ApiError {
    use liberty_core::session::SessionError;
    match err {
        SessionError::InvalidId => ApiError::invalid("invalid session or turn identifier"),
        SessionError::NotFound => ApiError::new(
            StatusCode::NOT_FOUND,
            "session_not_found",
            "session not found",
        ),
        SessionError::Closed => ApiError::new(
            StatusCode::CONFLICT,
            "session_closed",
            "session has been closed",
        ),
        SessionError::InvalidTransition => ApiError::new(
            StatusCode::CONFLICT,
            "invalid_session_transition",
            "illegal session state transition",
        ),
        SessionError::DuplicateReply => ApiError::new(
            StatusCode::CONFLICT,
            "duplicate_reply",
            "turn already received a reply",
        ),
        SessionError::CrossSessionMismatch => ApiError::new(
            StatusCode::CONFLICT,
            "cross_session_mismatch",
            "turn does not belong to this session",
        ),
        SessionError::ReplayDetected => ApiError::new(
            StatusCode::CONFLICT,
            "replay_detected",
            "duplicate session/turn/nonce rejected",
        ),
        SessionError::Expired => ApiError::new(
            StatusCode::GONE,
            "session_turn_expired",
            "turn deadline expired",
        ),
        SessionError::CapacityExceeded => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "session_capacity_exceeded",
            "maximum concurrent session limit reached",
        ),
    }
}

async fn authorize(State(state): State<GatewayState>, req: Request, next: Next) -> Response {
    let h = req.headers();
    let path = req.uri().path();
    let handoff_route = path == "/v1/liberty/handoffs" || path.starts_with("/v1/liberty/handoffs/");
    // Reject DNS rebinding, foreign hostnames, duplicate Host/Authorization, and browser origins.
    // Narrow exception: authenticated `chrome-extension://` companion token on `/v1/liberty/handoffs*` only.
    let valid_host = h.get_all(header::HOST).iter().count() == 1
        && h.get(header::HOST)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| {
                matches!(s, "127.0.0.1" | "localhost")
                    || s == format!("127.0.0.1:{}", state.port)
                    || s == format!("localhost:{}", state.port)
            });
    let provided = h
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    let single_auth = h.get_all(header::AUTHORIZATION).iter().count() == 1;
    let is_companion_bearer = single_auth
        && provided
            .zip(state.companion_secret.as_deref())
            .is_some_and(|(v, s)| v.as_bytes().ct_eq(s.as_bytes()).into());
    let is_extension_origin = h
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|o| o.starts_with("chrome-extension://"));
    let allowed_companion_browser_call =
        handoff_route && is_companion_bearer && is_extension_origin;

    if !valid_host
        || (!allowed_companion_browser_call
            && (h.contains_key(header::ORIGIN) || h.contains_key("sec-fetch-site")))
    {
        return ApiError::new(
            StatusCode::FORBIDDEN,
            "local_access_required",
            "only authenticated non-browser loopback clients are supported",
        )
        .into_response();
    }
    if path != "/health" {
        let valid = if handoff_route {
            let is_operator = single_auth
                && provided
                    .zip(state.operator_secret.as_deref())
                    .is_some_and(|(v, s)| v.as_bytes().ct_eq(s.as_bytes()).into());
            is_operator || is_companion_bearer
        } else {
            single_auth
                && provided.is_some_and(|v| v.as_bytes().ct_eq(state.secret.as_bytes()).into())
        };
        if !valid {
            return ApiError::new(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "valid local gateway credential required",
            )
            .into_response();
        }
    }
    protect_response(next.run(req).await)
}
fn protect_response(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response.headers_mut().insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    response
}

pub fn router(state: GatewayState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/v1/models", get(models))
        .route("/v1/liberty/providers", get(providers))
        .route("/v1/liberty/route", post(route_provider))
        .route("/v1/liberty/sessions", get(list_sessions))
        .route("/v1/liberty/sessions/{id}", get(get_session))
        .route("/v1/liberty/sessions/{id}/close", post(close_session))
        .route("/v1/liberty/status", get(status))
        .route("/v1/liberty/turns", get(list_turns))
        .route("/v1/chat/completions", post(chat))
        .route("/v1/responses", post(nexus_http::responses))
        .route("/v1/liberty/handoffs", get(prometheus::list))
        .route("/v1/liberty/handoffs/{id}/review", post(prometheus::review))
        .route("/v1/liberty/handoffs/{id}/submit", post(prometheus::submit))
        .route(
            "/v1/liberty/handoffs/{id}/decline",
            post(prometheus::decline),
        )
        .route("/v1/liberty/turns/{id}/cancel", post(cancel))
        .fallback(not_found)
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BYTES))
        .layer(middleware::from_fn_with_state(state.clone(), authorize))
        .with_state(state)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RouteQuery {
    #[serde(default = "default_true")]
    required_text: bool,
    #[serde(default)]
    required_streaming: bool,
    #[serde(default)]
    required_tools: bool,
    #[serde(default)]
    estimated_input_bytes: usize,
    #[serde(default)]
    allow_external: bool,
    #[serde(default)]
    allow_paid: bool,
    #[serde(default)]
    allow_fixtures: bool,
    preferred_provider: Option<String>,
}
fn default_true() -> bool {
    true
}

impl GatewayState {
    /// Builds the live capability specs used by the production capability-aware router.
    pub fn routing_specs(&self) -> Vec<liberty_core::sdk::ProviderContractSpec> {
        use liberty_core::sdk::{
            AuthRequirement, Availability, ProviderContractSpec, ToolCallingMode,
        };
        let mut specs = Vec::new();
        for d in self.registry.descriptors() {
            specs.push(ProviderContractSpec {
                provider_id: d.model.clone(),
                display_name: d.provider.clone(),
                access_mode: d.access,
                supported_models: vec![d.model.clone()],
                availability: if d.enabled {
                    Availability::Available
                } else if d.access == liberty_core::AccessMode::UnapprovedWeb {
                    Availability::PermissionRequired
                } else {
                    Availability::Disabled
                },
                auth_requirement: if d.access == liberty_core::AccessMode::UnapprovedWeb {
                    AuthRequirement::ExplicitPermissionRequired
                } else {
                    AuthRequirement::LocalLoopbackToken
                },
                text_generation: d.text,
                streaming: d.streaming,
                tool_calling: if d.native_tools {
                    ToolCallingMode::Native
                } else {
                    ToolCallingMode::None
                },
                context_limit_tokens: None,
                max_input_bytes: liberty_core::MAX_INPUT_BYTES,
                supports_cancellation: true,
                concurrency_limit: MAX_ACTIVE_TURNS,
                provenance: match d.access {
                    liberty_core::AccessMode::DeterministicFixture => "deterministic_fixture",
                    liberty_core::AccessMode::LocalRuntime => "local_runtime",
                    liberty_core::AccessMode::ManualHandoff => "human_supplied_unverified",
                    liberty_core::AccessMode::UnapprovedWeb => "unapproved_web",
                },
                is_external: d.access == liberty_core::AccessMode::UnapprovedWeb,
                is_paid: false,
                error_semantics: "CoreError mapped to HTTP status codes",
                config_schema: json!({"type":"object"}),
            });
        }
        if self.nexus.is_some() {
            specs.push(ProviderContractSpec {
                provider_id: liberty_core::nexus::MODEL.into(),
                display_name: "LIBERTY NEXUS Fixture".into(),
                access_mode: liberty_core::AccessMode::DeterministicFixture,
                supported_models: vec![liberty_core::nexus::MODEL.into()],
                availability: Availability::Available,
                auth_requirement: AuthRequirement::LocalLoopbackToken,
                text_generation: true,
                streaming: true,
                tool_calling: ToolCallingMode::SimulatedFixture,
                context_limit_tokens: None,
                max_input_bytes: liberty_core::MAX_INPUT_BYTES,
                supports_cancellation: true,
                concurrency_limit: MAX_ACTIVE_TURNS,
                provenance: "deterministic_fixture",
                is_external: false,
                is_paid: false,
                error_semantics: "Validates tool schemas and exact fixture arguments",
                config_schema: json!({"type":"object"}),
            });
        }
        if self.handoff.is_some() {
            specs.push(ProviderContractSpec {
                provider_id: prometheus::HANDOFF_MODEL.into(),
                display_name: "Manual Text Handoff".into(),
                access_mode: liberty_core::AccessMode::ManualHandoff,
                supported_models: vec![prometheus::HANDOFF_MODEL.into()],
                availability: Availability::Configured,
                auth_requirement: AuthRequirement::SeparateOperatorToken,
                text_generation: true,
                streaming: false,
                tool_calling: ToolCallingMode::None,
                context_limit_tokens: None,
                max_input_bytes: liberty_core::MAX_INPUT_BYTES,
                supports_cancellation: true,
                concurrency_limit: MAX_ACTIVE_TURNS,
                provenance: "human_supplied_unverified",
                is_external: false,
                is_paid: false,
                error_semantics: "Requires operator review and explicit confirmation",
                config_schema: json!({"type":"object"}),
            });
        }
        if self.runtime.is_some() {
            specs.push(ProviderContractSpec {
                provider_id: prometheus::LOCAL_MODEL.into(),
                display_name: "Loopback Phi-4 Mini (xOllama)".into(),
                access_mode: liberty_core::AccessMode::LocalRuntime,
                supported_models: vec![prometheus::LOCAL_MODEL.into()],
                availability: Availability::Experimental,
                auth_requirement: AuthRequirement::LocalLoopbackToken,
                text_generation: true,
                streaming: true,
                tool_calling: ToolCallingMode::None,
                context_limit_tokens: Some(8192),
                max_input_bytes: 4096,
                supports_cancellation: true,
                concurrency_limit: 1,
                provenance: "local_runtime",
                is_external: false,
                is_paid: false,
                error_semantics: "Loopback NDJSON validated; no redirects/retries",
                config_schema: json!({"type":"object"}),
            });
        }
        if let Some(siwc) = &self.siwc {
            for m in siwc.cached_models() {
                specs.push(ProviderContractSpec {
                    provider_id: m.id.clone(),
                    display_name: format!("{} (ChatGPT Plan)", m.display_name),
                    access_mode: liberty_core::AccessMode::UnapprovedWeb,
                    supported_models: vec![m.id],
                    availability: Availability::Available,
                    auth_requirement: AuthRequirement::LocalLoopbackToken,
                    text_generation: true,
                    streaming: true,
                    tool_calling: ToolCallingMode::Native,
                    context_limit_tokens: None,
                    max_input_bytes: MAX_REQUEST_BYTES,
                    supports_cancellation: true,
                    concurrency_limit: MAX_ACTIVE_TURNS,
                    provenance: siwc_bridge::SIWC_PROVENANCE,
                    is_external: true,
                    is_paid: false,
                    error_semantics: "Authorized SIWC OAuth; consumes eligible ChatGPT plan allowance",
                    config_schema: json!({"type":"object"}),
                });
            }
        }
        specs
    }
}

async fn route_provider(
    State(state): State<GatewayState>,
    body: Result<Json<RouteQuery>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(q) = body.map_err(|e| {
        ApiError::new(
            e.status(),
            "invalid_request",
            "invalid routing query payload",
        )
    })?;
    let specs = state.routing_specs();
    let refs: Vec<_> = specs.iter().collect();
    let req = liberty_core::router::RoutingRequirements {
        required_text: q.required_text,
        required_streaming: q.required_streaming,
        required_tools: q.required_tools,
        estimated_input_bytes: q.estimated_input_bytes,
        allow_external: q.allow_external,
        allow_paid: q.allow_paid,
        allow_fixtures: q.allow_fixtures,
        preferred_provider: q.preferred_provider,
    };
    let decision = liberty_core::router::route(&refs, &req)
        .map_err(|e| ApiError::new(StatusCode::CONFLICT, "no_eligible_provider", e.0))?;
    Ok(Json(json!(decision)))
}

async fn list_sessions(State(state): State<GatewayState>) -> Json<Value> {
    let list = state
        .sessions
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .list();
    Json(json!({"sessions": list}))
}

async fn get_session(
    State(state): State<GatewayState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let snap = state
        .sessions
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                "session_not_found",
                "no such session",
            )
        })?;
    Ok(Json(json!(snap)))
}

async fn close_session(
    State(state): State<GatewayState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let snap = state
        .sessions
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .close_session(&id)
        .map_err(session_api_error)?;
    // Explicitly cancel all active in-flight provider turns belonging to this session.
    let turns = state.turns.lock().unwrap_or_else(|e| e.into_inner());
    for turn in &snap.turns {
        if let Some(cancel_tok) = turns.get(&turn.turn_id) {
            cancel_tok.cancel();
        }
    }
    Ok(Json(json!(snap)))
}

async fn not_found() -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "endpoint_not_found",
        "endpoint not implemented in LIBERTY",
    )
}
async fn health(State(state): State<GatewayState>) -> Json<Value> {
    Json(
        json!({"status":"ok","service":"liberty","mode":if state.runtime.is_some()||state.handoff.is_some(){"opt_in_local"}else{"deterministic_fixture"},"version":env!("CARGO_PKG_VERSION")}),
    )
}
async fn status(State(state): State<GatewayState>) -> Json<Value> {
    Json(
        json!({"active_turns":state.active_turns(),"available_slots":state.slots.available_permits(),"max_slots":MAX_ACTIVE_TURNS,"provider_network_access":state.siwc.is_some(),"siwc_connected":state.siwc.is_some(),"local_runtime_configured":state.runtime.is_some(),"manual_handoff_enabled":state.handoff.is_some(),"version":env!("CARGO_PKG_VERSION")}),
    )
}
async fn list_turns(State(state): State<GatewayState>) -> Json<Value> {
    Json(json!({"turns": state.turn_snapshots()}))
}
async fn models(State(state): State<GatewayState>) -> Json<Value> {
    let mut data: Vec<_> = state.registry.descriptors().iter().filter(|d| d.enabled).map(|d| json!({"id":d.model,"object":"model","created":0,"owned_by":"liberty-local-fixture"})).collect();
    if state.nexus.is_some() {
        data.push(json!({"id":liberty_core::nexus::MODEL,"object":"model","created":0,"owned_by":"liberty-local-fixture"}));
    }
    if state.handoff.is_some() {
        data.push(json!({"id":prometheus::HANDOFF_MODEL,"object":"model","created":0,"owned_by":"liberty-human-handoff"}));
    }
    if state.runtime.is_some() {
        data.push(json!({"id":prometheus::LOCAL_MODEL,"object":"model","created":0,"owned_by":"liberty-local-runtime"}));
    }
    if let Some(siwc) = &state.siwc {
        // Refresh if empty so newly connected accounts show models without restart.
        let mut list = siwc.cached_models();
        if list.is_empty()
            && let Ok(fresh) = siwc.refresh_models().await
        {
            list = fresh;
        }
        for m in list {
            data.push(json!({
                "id": m.id,
                "display_name": m.display_name,
                "object": "model",
                "created": 0,
                "owned_by": m.owned_by
            }));
        }
    }
    Json(json!({"object":"list","data":data}))
}
async fn providers(State(state): State<GatewayState>) -> Json<Value> {
    let mut providers: Vec<_> = state
        .registry
        .descriptors()
        .iter()
        .map(|p| json!(p))
        .collect();
    if state.nexus.is_some() {
        providers.push(json!({"model":liberty_core::nexus::MODEL,"provider":"LIBERTY NEXUS fixture","access":"deterministic_fixture","enabled":true,"reason":"scripted agent protocol; not an AI model","text":true,"streaming":true,"native_tools":false,"simulated_tool_calls":true,"responses":true,"official_token_usage":false}));
    }
    if let Some(h) = &state.handoff {
        let mut descriptor = json!(h.descriptor());
        descriptor["buffered_sse"] = json!(true);
        descriptor["provenance"] = json!("human_supplied_unverified");
        providers.push(descriptor);
    }
    if let Some(r) = &state.runtime {
        providers.push(json!(r.descriptor()));
    }
    if let Some(s) = &state.siwc {
        providers.push(s.descriptor());
    }
    Json(json!({"providers":providers}))
}
async fn cancel(
    State(state): State<GatewayState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let cancellation = state
        .turns
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&id)
        .cloned()
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                "turn_not_found",
                "no active turn for this identifier",
            )
        })?;
    cancellation.cancel();
    Ok(Json(json!({"id":id,"status":"cancellation_requested"})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChatRequest {
    model: String,
    messages: Vec<WireMessage>,
    #[serde(default)]
    stream: bool,
    max_tokens: Option<u32>,
    max_completion_tokens: Option<u32>,
    temperature: Option<f64>,
    top_p: Option<f64>,
    n: Option<u32>,
    tools: Option<Vec<Value>>,
    tool_choice: Option<Value>,
    response_format: Option<Value>,
    stream_options: Option<StreamOptions>,
    stop: Option<Value>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StreamOptions {
    #[serde(default)]
    include_usage: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireMessage {
    role: Role,
    content: Content,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum Content {
    Text(String),
    Parts(Vec<Part>),
}
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Part {
    Text { text: String },
}

impl ChatRequest {
    fn canonical(&self, request_id: String) -> Result<TurnRequest, ApiError> {
        if self.tools.as_ref().is_some_and(|v| !v.is_empty())
            || self
                .tool_choice
                .as_ref()
                .is_some_and(|v| v != "none" && !v.is_null())
        {
            return Err(ApiError::unsupported(
                "fixture does not support tool calling",
            ));
        }
        if self
            .response_format
            .as_ref()
            .is_some_and(|v| v != &json!({"type":"text"}) && !v.is_null())
        {
            return Err(ApiError::unsupported(
                "fixture does not support structured output",
            ));
        }
        if self
            .stream_options
            .as_ref()
            .is_some_and(|v| v.include_usage)
        {
            return Err(ApiError::unsupported("provider token usage is unavailable"));
        }
        if self.stop.as_ref().is_some_and(|v| !v.is_null())
            || self.n.is_some_and(|n| n != 1)
            || self.temperature.is_some_and(|t| t != 0.0)
            || self.top_p.is_some_and(|p| p != 1.0)
        {
            return Err(ApiError::unsupported(
                "fixture supports n=1, temperature=0, top_p=1 and no stop sequences",
            ));
        }
        if self.max_tokens.is_some() && self.max_completion_tokens.is_some() {
            return Err(ApiError::invalid("specify only one output budget field"));
        }
        let messages = self
            .messages
            .iter()
            .map(|m| Message {
                role: m.role.clone(),
                text: match &m.content {
                    Content::Text(s) => s.clone(),
                    Content::Parts(parts) => parts
                        .iter()
                        .map(|p| match p {
                            Part::Text { text } => text.as_str(),
                        })
                        .collect::<Vec<_>>()
                        .join("\n"),
                },
            })
            .collect();
        let request = TurnRequest {
            request_id,
            model: self.model.clone(),
            messages,
            output_units: self
                .max_completion_tokens
                .or(self.max_tokens)
                .unwrap_or(512),
        };
        request.validate()?;
        Ok(request)
    }
}

fn created() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn chunk(id: &str, model: &str, ts: u64, delta: Value, finish: Option<FinishReason>) -> Value {
    json!({"id":id,"object":"chat.completion.chunk","created":ts,"model":model,"choices":[{"index":0,"delta":delta,"finish_reason":finish.map(FinishReason::as_str)}]})
}
fn request_header(res: &mut Response, id: &str) {
    if let Ok(v) = HeaderValue::from_str(id) {
        res.headers_mut().insert("x-liberty-request-id", v);
    }
}

async fn next_event(
    stream: &mut ProviderStream,
    cancellation: &CancellationToken,
    deadline: Instant,
) -> Result<Option<ProviderEvent>, CoreError> {
    tokio::select! { biased; _ = cancellation.cancelled() => Err(CoreError::Cancelled), _ = tokio::time::sleep_until(deadline) => Err(CoreError::Deadline), item = stream.next() => item.transpose() }
}

async fn chat(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    body: Result<Json<Box<serde_json::value::RawValue>>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Json(value) = body.map_err(|e| {
        let status = e.status();
        ApiError::new(
            status,
            if status == StatusCode::PAYLOAD_TOO_LARGE {
                "payload_too_large"
            } else {
                "invalid_request"
            },
            "invalid or oversized JSON request; unsupported fields are rejected",
        )
    })?;
    #[derive(Deserialize)]
    struct ModelHint {
        model: String,
    }
    let hint: ModelHint = serde_json::from_str(value.get())
        .map_err(|_| ApiError::invalid("missing or invalid model"))?;
    if hint.model == liberty_core::nexus::MODEL {
        return nexus_http::chat(state, value.get()).await;
    }
    if hint.model == prometheus::HANDOFF_MODEL {
        return handoff_tools::chat(state, headers, value.get()).await;
    }
    if let Some(siwc) = &state.siwc {
        if siwc.cached_models().is_empty() {
            let _ = siwc.refresh_models().await;
        }
        if siwc.owns_model(&hint.model) {
            return siwc_bridge::chat(state, headers, value.get()).await;
        }
    }
    let mut wire: ChatRequest = serde_json::from_str(value.get())
        .map_err(|_| ApiError::invalid("invalid JSON request; unsupported fields are rejected"))?;
    let routed_from_auto = if wire.model == "liberty/auto" {
        let estimated_input_bytes = wire
            .messages
            .iter()
            .map(|m| match &m.content {
                Content::Text(s) => s.len(),
                Content::Parts(parts) => parts.iter().map(|Part::Text { text }| text.len()).sum(),
            })
            .sum();
        let specs = state.routing_specs();
        let refs: Vec<_> = specs.iter().collect();
        let req = liberty_core::router::RoutingRequirements {
            required_text: true,
            required_streaming: wire.stream,
            required_tools: false,
            estimated_input_bytes,
            allow_external: false,
            allow_paid: false,
            // Production auto-routing strictly excludes deterministic test fixtures.
            allow_fixtures: false,
            preferred_provider: None,
        };
        let decision = liberty_core::router::route(&refs, &req).map_err(|_| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "no_genuine_provider_available",
                "no genuine AI provider is enabled (deterministic fixtures are excluded from liberty/auto)",
            )
        })?;
        wire.model = decision.model.clone();
        Some(decision)
    } else {
        None
    };
    let (provider, turn_deadline, provenance) = state.text_provider(&wire.model)?;
    // Validate before claiming scarce resources or opening a provider stream.
    let mut request = wire.canonical(String::new())?;
    let mut lease = state.claim()?;
    lease.record_start(&wire.model, wire.stream, provenance);
    request.request_id = lease.id.clone();
    let id = lease.id.clone();
    let model = request.model.clone();
    let session_id = headers
        .get("x-liberty-session-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    if let Some(ref sid) = session_id {
        use liberty_core::session::TurnState;
        let mut store = state.sessions.lock().unwrap_or_else(|e| e.into_inner());
        if store.get(sid).is_none() {
            store
                .create_session(sid.clone(), model.clone())
                .map_err(session_api_error)?;
        }
        store
            .create_turn(sid, id.clone(), turn_deadline)
            .map_err(session_api_error)?;
        store
            .transition(sid, &id, TurnState::WaitingForReview)
            .map_err(session_api_error)?;
        store
            .transition(sid, &id, TurnState::WaitingForResponse)
            .map_err(session_api_error)?;
    }
    let ts = created();
    let cancellation = lease.cancellation.clone();
    let deadline = Instant::now() + turn_deadline;
    let mut upstream = provider.start(request, cancellation.clone());
    if !wire.stream {
        let mut contract = EventContract::default();
        let mut text = String::new();
        while let Some(event) = next_event(&mut upstream, &cancellation, deadline).await? {
            contract.accept(&event)?;
            if let ProviderEvent::TextDelta(s) = event {
                text.push_str(&s);
            }
        }
        let finish = contract.finish()?;
        lease.record_finish("completed");
        if let Some(ref sid) = session_id {
            use liberty_core::session::TurnState;
            let digest = sha256_hex(text.as_bytes());
            let mut store = state.sessions.lock().unwrap_or_else(|e| e.into_inner());
            store
                .record_reply(sid, &id, &format!("nonce-{id}"), digest)
                .map_err(session_api_error)?;
            store
                .transition(sid, &id, TurnState::Delivered)
                .map_err(session_api_error)?;
            store
                .transition(sid, &id, TurnState::Completed)
                .map_err(session_api_error)?;
        }
        let mut res = Json(json!({"id":id,"object":"chat.completion","created":ts,"model":model,"choices":[{"index":0,"message":{"role":"assistant","content":text},"finish_reason":finish.as_str()}],"usage":null})).into_response();
        request_header(&mut res, &id);
        if let Some(ref sid) = session_id
            && let Ok(v) = HeaderValue::from_str(sid)
        {
            res.headers_mut().insert("x-liberty-session-id", v);
        }
        res.headers_mut()
            .insert("x-liberty-provenance", HeaderValue::from_static(provenance));
        if let Some(dec) = &routed_from_auto {
            if let Ok(v) = HeaderValue::from_str(&dec.model) {
                res.headers_mut().insert("x-liberty-routed-model", v);
            }
            res.headers_mut().insert(
                "x-liberty-routing-fallback",
                HeaderValue::from_static(if dec.fallback_used { "true" } else { "false" }),
            );
        }
        return Ok(res);
    }
    let stream_id = id.clone();
    let stream_session_id = session_id.clone();
    let stream_sessions = Arc::clone(&state.sessions);
    let events = async_stream::stream! {
        // Lease captured by the response: dropping a disconnected stream revokes this turn.
        let _lease = lease;
        let mut contract = EventContract::default();
        let mut streamed_text = String::new();
        yield Ok::<Event,Infallible>(Event::default().data(chunk(&stream_id,&model,ts,json!({"role":"assistant"}),None).to_string()));
        loop {
            match next_event(&mut upstream,&cancellation,deadline).await {
                Ok(Some(event)) => {
                    if let Err(e) = contract.accept(&event) {
                        _lease.record_finish("error");
                        if let Some(ref sid) = stream_session_id {
                            let mut store = stream_sessions.lock().unwrap_or_else(|p| p.into_inner());
                            let _ = store.transition(sid, &stream_id, liberty_core::session::TurnState::Failed);
                        }
                        yield Ok(Event::default().data(ApiError::from(e).payload().to_string()));
                        break;
                    }
                    if let ProviderEvent::TextDelta(text) = event {
                        streamed_text.push_str(&text);
                        yield Ok(Event::default().data(chunk(&stream_id,&model,ts,json!({"content":text}),None).to_string()));
                    }
                }
                Ok(None) => {
                    match contract.finish() {
                        Ok(finish) => {
                            _lease.record_finish("completed");
                            if let Some(ref sid) = stream_session_id {
                                use liberty_core::session::TurnState;
                                let digest = sha256_hex(streamed_text.as_bytes());
                                let mut store = stream_sessions.lock().unwrap_or_else(|p| p.into_inner());
                                let _ = store.record_reply(sid, &stream_id, &format!("nonce-{stream_id}"), digest);
                                let _ = store.transition(sid, &stream_id, TurnState::Delivered);
                                let _ = store.transition(sid, &stream_id, TurnState::Completed);
                            }
                            yield Ok(Event::default().data(chunk(&stream_id,&model,ts,json!({}),Some(finish)).to_string()));
                            yield Ok(Event::default().data("[DONE]"));
                        }
                        Err(e) => {
                            _lease.record_finish("error");
                            if let Some(ref sid) = stream_session_id {
                                let mut store = stream_sessions.lock().unwrap_or_else(|p| p.into_inner());
                                let _ = store.transition(sid, &stream_id, liberty_core::session::TurnState::Failed);
                            }
                            yield Ok(Event::default().data(ApiError::from(e).payload().to_string()));
                        }
                    };
                    break;
                }
                Err(e) => {
                    let target_state = match e {
                        CoreError::Cancelled => liberty_core::session::TurnState::Cancelled,
                        CoreError::Deadline => liberty_core::session::TurnState::Expired,
                        _ => liberty_core::session::TurnState::Failed,
                    };
                    _lease.record_finish(if matches!(e, CoreError::Cancelled) { "cancelled" } else { "error" });
                    if let Some(ref sid) = stream_session_id {
                        let mut store = stream_sessions.lock().unwrap_or_else(|p| p.into_inner());
                        let _ = store.transition(sid, &stream_id, target_state);
                    }
                    yield Ok(Event::default().data(ApiError::from(e).payload().to_string()));
                    break;
                }
            }
        }
    };
    let mut res = Sse::new(events)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(5))
                .text("liberty-heartbeat"),
        )
        .into_response();
    request_header(&mut res, &id);
    res.headers_mut()
        .insert("x-liberty-provenance", HeaderValue::from_static(provenance));
    Ok(res)
}

/// Test helper: real HTTP body type, no network.
pub fn json_body(value: &Value) -> Body {
    Body::from(value.to_string())
}
