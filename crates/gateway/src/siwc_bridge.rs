//! Authorized Sign in with ChatGPT (SIWC) backend bridge for `liberty-gateway`.
//! Communicates ONLY with the loopback-only internal bridge hosted by `liberty-desktop`.
//! OAuth tokens NEVER enter `liberty-gateway`, coding agents, or frontend IPC.
use super::*;
use reqwest::header::CONTENT_TYPE;
use serde::Serialize;

pub const SIWC_PROVENANCE: &str = "openai_siwc_plan";
pub const SIWC_DEADLINE: Duration = Duration::from_secs(120);

/// Preview-limited fields that SIWC `POST /v1/responses` rejects.
/// When translating standard coding-agent Chat Completions requests, these are omitted.
const SIWC_UNSUPPORTED_FIELDS: &[&str] = &[
    "temperature",
    "top_p",
    "max_output_tokens",
    "prompt",
    "user",
    "background",
    "conversation",
    "metadata",
    "moderation",
];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SiwcCatalogModel {
    pub id: String,
    pub display_name: String,
    #[serde(default = "default_owned_by")]
    pub owned_by: String,
}

fn default_owned_by() -> String {
    "openai-siwc".to_string()
}

#[derive(Clone)]
pub struct SiwcBridge {
    bridge_url: String,
    bridge_token: Arc<str>,
    http: reqwest::Client,
    models: Arc<Mutex<Vec<SiwcCatalogModel>>>,
}

fn is_loopback_http_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let host_port = rest.split('/').next().unwrap_or("");
    let Some((host, port_str)) = host_port.rsplit_once(':') else {
        return false;
    };
    host == "127.0.0.1" && port_str.parse::<u16>().is_ok_and(|p| p > 0)
}

impl SiwcBridge {
    pub fn connect(bridge_url: String, bridge_token: String) -> Result<Self, &'static str> {
        let url = bridge_url.trim_end_matches('/').to_string();
        if !is_loopback_http_url(&url) {
            return Err("LIBERTY_SIWC_BRIDGE_URL must be a loopback http://127.0.0.1:<port> URL");
        }
        if !valid_token(&bridge_token) {
            return Err(
                "LIBERTY_SIWC_BRIDGE_TOKEN must be a 32-128 character URL-safe internal credential",
            );
        }
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .build()
            .map_err(|_| "failed to build SIWC loopback bridge HTTP client")?;
        Ok(Self {
            bridge_url: url,
            bridge_token: bridge_token.into(),
            http,
            models: Arc::new(Mutex::new(Vec::new())),
        })
    }

    pub async fn refresh_models(&self) -> Result<Vec<SiwcCatalogModel>, String> {
        let resp = self
            .http
            .get(format!("{}/internal/siwc/models", self.bridge_url))
            .bearer_auth(self.bridge_token.as_ref())
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .map_err(|e| format!("SIWC bridge model lookup failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(format!(
                "SIWC bridge model lookup rejected (HTTP {status}): {}",
                text.chars().take(240).collect::<String>()
            ));
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|_| "invalid SIWC bridge model JSON".to_string())?;
        let models: Vec<SiwcCatalogModel> = body
            .get("models")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| serde_json::from_value::<SiwcCatalogModel>(m.clone()).ok())
                    .collect()
            })
            .unwrap_or_default();
        *self.models.lock().unwrap_or_else(|e| e.into_inner()) = models.clone();
        Ok(models)
    }

    pub fn cached_models(&self) -> Vec<SiwcCatalogModel> {
        self.models
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn owns_model(&self, model: &str) -> bool {
        let g = self.models.lock().unwrap_or_else(|e| e.into_inner());
        g.iter().any(|m| m.id == model)
    }

    pub fn descriptor(&self) -> Value {
        let models: Vec<String> = self.cached_models().into_iter().map(|m| m.id).collect();
        json!({
            "model": models.first().cloned().unwrap_or_else(|| "openai-siwc".to_string()),
            "models": models,
            "provider": "ChatGPT Plan (Sign in with ChatGPT)",
            "access": "openai_siwc",
            "enabled": true,
            "reason": "Authorized ChatGPT plan usage via official OAuth; consumes eligible plan allowance, never paid API billing.",
            "text": true,
            "streaming": true,
            "native_tools": true,
            "simulated_tool_calls": false,
            "responses": true,
            "official_token_usage": false,
            "buffered_sse": false,
            "provenance": SIWC_PROVENANCE
        })
    }

    async fn stream_responses(&self, payload: &Value) -> Result<reqwest::Response, ApiError> {
        let resp = self
            .http
            .post(format!("{}/internal/siwc/responses", self.bridge_url))
            .bearer_auth(self.bridge_token.as_ref())
            .header(CONTENT_TYPE, "application/json")
            .json(payload)
            .timeout(SIWC_DEADLINE)
            .send()
            .await
            .map_err(|e| {
                ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "siwc_bridge_unreachable",
                    format!("SIWC backend bridge unreachable: {e}"),
                )
            })?;
        if !resp.status().is_success() {
            let st = resp.status();
            let raw = resp.text().await.unwrap_or_default();
            let msg = extract_error_message(&raw).unwrap_or_else(|| {
                format!(
                    "SIWC upstream rejected request (HTTP {st}): {}",
                    raw.chars().take(300).collect::<String>()
                )
            });
            let mapped = if st == StatusCode::UNAUTHORIZED || st == StatusCode::FORBIDDEN {
                StatusCode::UNAUTHORIZED
            } else if st == StatusCode::TOO_MANY_REQUESTS {
                StatusCode::TOO_MANY_REQUESTS
            } else if st.is_client_error() {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::BAD_GATEWAY
            };
            return Err(ApiError::new(mapped, "siwc_upstream_error", msg));
        }
        Ok(resp)
    }
}

fn extract_error_message(raw: &str) -> Option<String> {
    let v: Value = serde_json::from_str(raw).ok()?;
    v.get("error")
        .and_then(|e| {
            e.get("message")
                .and_then(Value::as_str)
                .or_else(|| e.as_str())
        })
        .or_else(|| v.get("message").and_then(Value::as_str))
        .map(|s| s.chars().take(400).collect())
}

/// Converts a flexible Chat Completions request body into a SIWC-compliant Responses API payload.
/// Always enforces `store: false`, `stream: true`, and omits unsupported SIWC preview fields.
pub(crate) fn translate_chat_to_siwc_responses(
    raw: &Value,
) -> Result<(String, bool, Value), ApiError> {
    let obj = raw
        .as_object()
        .ok_or_else(|| ApiError::invalid("request body must be a JSON object"))?;
    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| ApiError::invalid("missing or invalid model"))?
        .to_string();
    let stream = obj.get("stream").and_then(Value::as_bool).unwrap_or(false);
    if obj.get("store").and_then(Value::as_bool) == Some(true) {
        return Err(ApiError::unsupported(
            "SIWC preview requires store=false; persistent server storage is unsupported",
        ));
    }
    let messages = obj
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| ApiError::invalid("messages array is required"))?;

    let mut instructions_parts: Vec<String> = Vec::new();
    let mut input_items: Vec<Value> = Vec::new();

    for msg in messages {
        let Some(mobj) = msg.as_object() else {
            return Err(ApiError::invalid("each message must be an object"));
        };
        let role = mobj
            .get("role")
            .and_then(Value::as_str)
            .ok_or_else(|| ApiError::invalid("message missing role"))?;
        match role {
            "system" | "developer" => {
                let text = extract_content_text(mobj.get("content"));
                if !text.is_empty() {
                    instructions_parts.push(text);
                }
            }
            "user" => {
                let text = extract_content_text(mobj.get("content"));
                input_items.push(json!({
                    "role": "user",
                    "content": [{"type": "input_text", "text": text}]
                }));
            }
            "assistant" => {
                let text = extract_content_text(mobj.get("content"));
                if !text.is_empty() {
                    input_items.push(json!({
                        "role": "assistant",
                        "content": [{"type": "output_text", "text": text}]
                    }));
                }
                if let Some(calls) = mobj.get("tool_calls").and_then(Value::as_array) {
                    for call in calls {
                        let call_id = call
                            .get("id")
                            .and_then(Value::as_str)
                            .ok_or_else(|| ApiError::invalid("assistant tool_call missing id"))?;
                        let func =
                            call.get("function")
                                .and_then(Value::as_object)
                                .ok_or_else(|| {
                                    ApiError::invalid("assistant tool_call missing function object")
                                })?;
                        let name = func.get("name").and_then(Value::as_str).ok_or_else(|| {
                            ApiError::invalid("assistant tool_call missing function.name")
                        })?;
                        let arguments = match func.get("arguments") {
                            Some(Value::String(s)) => s.clone(),
                            Some(other) => other.to_string(),
                            None => "{}".to_string(),
                        };
                        input_items.push(json!({
                            "type": "function_call",
                            "call_id": call_id,
                            "name": name,
                            "arguments": arguments
                        }));
                    }
                }
            }
            "tool" => {
                let call_id = mobj
                    .get("tool_call_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| ApiError::invalid("tool message missing tool_call_id"))?;
                let output = extract_content_text(mobj.get("content"));
                input_items.push(json!({
                    "type": "function_call_output",
                    "call_id": call_id,
                    "output": output
                }));
            }
            other => {
                return Err(ApiError::invalid(format!(
                    "unsupported message role '{other}'"
                )));
            }
        }
    }

    if input_items.is_empty() {
        return Err(ApiError::invalid(
            "at least one non-system input message is required",
        ));
    }

    let mut payload = json!({
        "model": model,
        "input": input_items,
        "store": false,
        "stream": true
    });

    if !instructions_parts.is_empty() {
        payload["instructions"] = json!(instructions_parts.join("\n\n"));
    }

    if let Some(tools_arr) = obj.get("tools").and_then(Value::as_array)
        && !tools_arr.is_empty()
    {
        let mut resp_tools = Vec::with_capacity(tools_arr.len());
        for t in tools_arr {
            let kind = t.get("type").and_then(Value::as_str).unwrap_or("");
            if kind != "function" {
                return Err(ApiError::unsupported(
                    "SIWC bridge supports function tools only",
                ));
            }
            let func = t
                .get("function")
                .and_then(Value::as_object)
                .ok_or_else(|| ApiError::invalid("function tool missing 'function' object"))?;
            let name = func
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ApiError::invalid("function tool missing name"))?;
            let mut rt = json!({
                "type": "function",
                "name": name,
                "parameters": func.get("parameters").cloned().unwrap_or_else(|| json!({"type": "object", "properties": {}}))
            });
            if let Some(desc) = func.get("description").and_then(Value::as_str) {
                rt["description"] = json!(desc);
            }
            if let Some(strict) = func.get("strict").and_then(Value::as_bool) {
                rt["strict"] = json!(strict);
            }
            resp_tools.push(rt);
        }
        payload["tools"] = Value::Array(resp_tools);
    }

    if let Some(tc) = obj.get("tool_choice")
        && !tc.is_null()
    {
        match tc {
            Value::String(s) if matches!(s.as_str(), "auto" | "none" | "required") => {
                payload["tool_choice"] = json!(s);
            }
            Value::Object(tc_obj) => {
                if tc_obj.get("type").and_then(Value::as_str) != Some("function") {
                    return Err(ApiError::unsupported(
                        "SIWC bridge supports function tool_choice only",
                    ));
                }
                let name = tc_obj
                    .get("function")
                    .and_then(|f| f.get("name"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| ApiError::invalid("named tool_choice missing function.name"))?;
                payload["tool_choice"] = json!({"type": "function", "name": name});
            }
            _ => return Err(ApiError::invalid("invalid tool_choice")),
        }
    }

    // Defensive: guarantee no preview-rejected field leaks into the payload.
    if let Some(pobj) = payload.as_object_mut() {
        for field in SIWC_UNSUPPORTED_FIELDS {
            pobj.remove(*field);
        }
    }

    Ok((model, stream, payload))
}

fn extract_content_text(content: Option<&Value>) -> String {
    match content {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| {
                p.get("text").and_then(Value::as_str).or_else(|| {
                    (p.get("type").and_then(Value::as_str) == Some("text"))
                        .then(|| p.get("content").and_then(Value::as_str))
                        .flatten()
                })
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Some(other) => other.to_string(),
    }
}

/// Parses SSE `data: ...` lines out of an incremental byte buffer.
struct SseLineParser {
    buf: Vec<u8>,
}

impl SseLineParser {
    fn new() -> Self {
        Self { buf: Vec::new() }
    }

    fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(chunk);
        let mut events = Vec::new();
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let mut line_bytes: Vec<u8> = self.buf.drain(..=pos).collect();
            while matches!(line_bytes.last(), Some(b'\n' | b'\r')) {
                line_bytes.pop();
            }
            let line = String::from_utf8_lossy(&line_bytes);
            if let Some(data) = line.strip_prefix("data: ") {
                events.push(data.to_string());
            } else if let Some(data) = line.strip_prefix("data:") {
                events.push(data.trim_start().to_string());
            }
        }
        events
    }
}

#[derive(Default)]
struct ToolCallTracker {
    /// Maps Responses `output_index` -> Chat Completions `tool_calls` index.
    by_output_index: HashMap<u64, usize>,
    /// Ordered tool calls captured (used for non-streaming responses and final state).
    calls: Vec<TrackedCall>,
}

struct TrackedCall {
    id: String,
    name: String,
    arguments: String,
}

impl ToolCallTracker {
    fn register(&mut self, output_index: u64, call_id: String, name: String) -> usize {
        if let Some(&idx) = self.by_output_index.get(&output_index) {
            return idx;
        }
        let idx = self.calls.len();
        self.calls.push(TrackedCall {
            id: call_id,
            name,
            arguments: String::new(),
        });
        self.by_output_index.insert(output_index, idx);
        idx
    }

    fn append_args(&mut self, output_index: u64, delta: &str) -> Option<usize> {
        let &idx = self.by_output_index.get(&output_index)?;
        if let Some(tc) = self.calls.get_mut(idx) {
            tc.arguments.push_str(delta);
        }
        Some(idx)
    }

    fn set_final_args(&mut self, output_index: u64, args: &str) {
        if let Some(&idx) = self.by_output_index.get(&output_index)
            && let Some(tc) = self.calls.get_mut(idx)
        {
            tc.arguments = args.to_string();
        }
    }

    fn has_calls(&self) -> bool {
        !self.calls.is_empty()
    }
}

fn chat_chunk_event(id: &str, model: &str, ts: u64, delta: Value, finish: Option<&str>) -> Event {
    Event::default().data(
        json!({
            "id": id,
            "object": "chat.completion.chunk",
            "created": ts,
            "model": model,
            "choices": [{
                "index": 0,
                "delta": delta,
                "finish_reason": finish
            }]
        })
        .to_string(),
    )
}

pub(super) async fn chat(
    state: GatewayState,
    headers: HeaderMap,
    raw_str: &str,
) -> Result<Response, ApiError> {
    let bridge = state.siwc.clone().ok_or_else(|| {
        ApiError::new(
            StatusCode::FORBIDDEN,
            "provider_not_authorized",
            "Sign in with ChatGPT is not connected",
        )
    })?;
    let raw: Value =
        serde_json::from_str(raw_str).map_err(|_| ApiError::invalid("invalid JSON request"))?;
    let include_usage = raw
        .get("stream_options")
        .and_then(|s| s.get("include_usage"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let (model, stream, payload) = translate_chat_to_siwc_responses(&raw)?;

    let mut lease = state.claim()?;
    lease.record_start(&model, stream, SIWC_PROVENANCE);
    let id = lease.id.clone();
    let ts = created();
    let cancel = lease.cancellation.clone();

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
            .create_turn(sid, id.clone(), SIWC_DEADLINE)
            .map_err(session_api_error)?;
        store
            .transition(sid, &id, TurnState::WaitingForReview)
            .map_err(session_api_error)?;
        store
            .transition(sid, &id, TurnState::WaitingForResponse)
            .map_err(session_api_error)?;
    }

    let upstream = bridge.stream_responses(&payload).await?;

    if !stream {
        let mut byte_stream = upstream.bytes_stream();
        let mut parser = SseLineParser::new();
        let mut text = String::new();
        let mut tools = ToolCallTracker::default();
        let mut saw_completed = false;
        let mut finish_reason = "stop";
        let mut stream_err: Option<String> = None;

        while let Some(chunk_res) = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(ApiError::from(CoreError::Cancelled)),
            item = byte_stream.next() => item,
        } {
            let chunk = chunk_res.map_err(|e| {
                ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "siwc_stream_error",
                    format!("upstream stream read failed: {e}"),
                )
            })?;
            for data in parser.push(&chunk) {
                if data == "[DONE]" {
                    continue;
                }
                let Ok(ev) = serde_json::from_str::<Value>(&data) else {
                    continue;
                };
                match ev.get("type").and_then(Value::as_str) {
                    Some("response.output_text.delta") => {
                        if let Some(d) = ev.get("delta").and_then(Value::as_str) {
                            text.push_str(d);
                        }
                    }
                    Some("response.output_item.added") => {
                        if let Some(item) = ev.get("item")
                            && item.get("type").and_then(Value::as_str) == Some("function_call")
                        {
                            let out_idx =
                                ev.get("output_index").and_then(Value::as_u64).unwrap_or(0);
                            let call_id = item
                                .get("call_id")
                                .and_then(Value::as_str)
                                .unwrap_or("call_0")
                                .to_string();
                            let name = item
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            tools.register(out_idx, call_id, name);
                        }
                    }
                    Some("response.function_call_arguments.delta") => {
                        let out_idx = ev.get("output_index").and_then(Value::as_u64).unwrap_or(0);
                        if let Some(d) = ev.get("delta").and_then(Value::as_str) {
                            tools.append_args(out_idx, d);
                        }
                    }
                    Some("response.function_call_arguments.done") => {
                        let out_idx = ev.get("output_index").and_then(Value::as_u64).unwrap_or(0);
                        if let Some(args) = ev.get("arguments").and_then(Value::as_str) {
                            tools.set_final_args(out_idx, args);
                        }
                    }
                    Some("response.completed") => saw_completed = true,
                    Some("response.incomplete") => {
                        saw_completed = true;
                        finish_reason = "length";
                    }
                    Some("error") | Some("response.failed") => {
                        stream_err = Some(
                            ev.get("message")
                                .or_else(|| ev.get("error").and_then(|e| e.get("message")))
                                .and_then(Value::as_str)
                                .unwrap_or("SIWC stream error")
                                .to_string(),
                        );
                    }
                    _ => {}
                }
            }
        }
        if let Some(msg) = stream_err {
            lease.record_finish("error");
            return Err(ApiError::new(
                StatusCode::BAD_GATEWAY,
                "siwc_stream_error",
                msg,
            ));
        }
        if !saw_completed {
            lease.record_finish("error");
            return Err(ApiError::new(
                StatusCode::BAD_GATEWAY,
                "siwc_incomplete_stream",
                "SIWC stream ended without response.completed",
            ));
        }
        let message = if tools.has_calls() {
            finish_reason = "tool_calls";
            let tc_json: Vec<Value> = tools
                .calls
                .iter()
                .map(|c| {
                    json!({
                        "id": c.id,
                        "type": "function",
                        "function": {"name": c.name, "arguments": c.arguments}
                    })
                })
                .collect();
            json!({
                "role": "assistant",
                "content": if text.is_empty() { Value::Null } else { json!(text) },
                "tool_calls": tc_json
            })
        } else {
            json!({"role": "assistant", "content": text})
        };
        lease.record_finish("completed");
        if let Some(ref sid) = session_id {
            use liberty_core::session::TurnState;
            let digest = sha256_hex(message.to_string().as_bytes());
            let mut store = state.sessions.lock().unwrap_or_else(|e| e.into_inner());
            let _ = store.record_reply(sid, &id, &format!("nonce-{id}"), digest);
            let _ = store.transition(sid, &id, TurnState::Delivered);
            let _ = store.transition(sid, &id, TurnState::Completed);
        }
        let mut res = Json(json!({
            "id": id,
            "object": "chat.completion",
            "created": ts,
            "model": model,
            "choices": [{
                "index": 0,
                "message": message,
                "finish_reason": finish_reason
            }],
            "usage": null
        }))
        .into_response();
        request_header(&mut res, &id);
        res.headers_mut().insert(
            "x-liberty-provenance",
            HeaderValue::from_static(SIWC_PROVENANCE),
        );
        return Ok(res);
    }

    // Streaming Chat Completions SSE translation
    let stream_id = id.clone();
    let stream_model = model.clone();
    let stream_session_id = session_id.clone();
    let stream_sessions = Arc::clone(&state.sessions);
    let mut byte_stream = upstream.bytes_stream();

    let events = async_stream::stream! {
        let _lease = lease;
        let mut parser = SseLineParser::new();
        let mut tools = ToolCallTracker::default();
        let mut accumulated_text = String::new();
        let mut saw_completed = false;
        let mut finish_reason = "stop";
        let mut failed: Option<(String, &'static str)> = None;

        yield Ok::<Event, Infallible>(chat_chunk_event(
            &stream_id,
            &stream_model,
            ts,
            json!({"role": "assistant"}),
            None,
        ));

        'outer: loop {
            let next_item = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    failed = Some(("turn cancelled".to_string(), "cancelled"));
                    break 'outer;
                }
                item = byte_stream.next() => item,
            };
            let Some(chunk_res) = next_item else {
                break;
            };
            let chunk = match chunk_res {
                Ok(c) => c,
                Err(e) => {
                    failed = Some((format!("upstream stream read failed: {e}"), "error"));
                    break;
                }
            };
            for data in parser.push(&chunk) {
                if data == "[DONE]" {
                    continue;
                }
                let Ok(ev) = serde_json::from_str::<Value>(&data) else {
                    continue;
                };
                match ev.get("type").and_then(Value::as_str) {
                    Some("response.output_text.delta") => {
                        if let Some(d) = ev.get("delta").and_then(Value::as_str) {
                            accumulated_text.push_str(d);
                            yield Ok(chat_chunk_event(
                                &stream_id,
                                &stream_model,
                                ts,
                                json!({"content": d}),
                                None,
                            ));
                        }
                    }
                    Some("response.output_item.added") => {
                        if let Some(item) = ev.get("item")
                            && item.get("type").and_then(Value::as_str) == Some("function_call")
                        {
                            let out_idx = ev
                                .get("output_index")
                                .and_then(Value::as_u64)
                                .unwrap_or(0);
                            let call_id = item
                                .get("call_id")
                                .and_then(Value::as_str)
                                .unwrap_or("call_0")
                                .to_string();
                            let name = item
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let idx = tools.register(out_idx, call_id.clone(), name.clone());
                            yield Ok(chat_chunk_event(
                                &stream_id,
                                &stream_model,
                                ts,
                                json!({
                                    "tool_calls": [{
                                        "index": idx,
                                        "id": call_id,
                                        "type": "function",
                                        "function": {"name": name, "arguments": ""}
                                    }]
                                }),
                                None,
                            ));
                        }
                    }
                    Some("response.function_call_arguments.delta") => {
                        let out_idx = ev
                            .get("output_index")
                            .and_then(Value::as_u64)
                            .unwrap_or(0);
                        if let Some(d) = ev.get("delta").and_then(Value::as_str)
                            && let Some(idx) = tools.append_args(out_idx, d)
                        {
                            yield Ok(chat_chunk_event(
                                &stream_id,
                                &stream_model,
                                ts,
                                json!({
                                    "tool_calls": [{
                                        "index": idx,
                                        "function": {"arguments": d}
                                    }]
                                }),
                                None,
                            ));
                        }
                    }
                    Some("response.completed") => {
                        saw_completed = true;
                        if tools.has_calls() {
                            finish_reason = "tool_calls";
                        }
                    }
                    Some("response.incomplete") => {
                        saw_completed = true;
                        finish_reason = "length";
                    }
                    Some("error") | Some("response.failed") => {
                        let msg = ev
                            .get("message")
                            .or_else(|| ev.get("error").and_then(|e| e.get("message")))
                            .and_then(Value::as_str)
                            .unwrap_or("SIWC stream error")
                            .to_string();
                        failed = Some((msg, "error"));
                        break 'outer;
                    }
                    _ => {}
                }
            }
        }

        if let Some((msg, st)) = failed {
            _lease.record_finish(st);
            if let Some(ref sid) = stream_session_id {
                let mut store = stream_sessions.lock().unwrap_or_else(|p| p.into_inner());
                let tstate = if st == "cancelled" {
                    liberty_core::session::TurnState::Cancelled
                } else {
                    liberty_core::session::TurnState::Failed
                };
                let _ = store.transition(sid, &stream_id, tstate);
            }
            yield Ok(Event::default().data(
                ApiError::new(StatusCode::BAD_GATEWAY, "siwc_stream_error", msg)
                    .payload()
                    .to_string(),
            ));
        } else if !saw_completed {
            _lease.record_finish("error");
            if let Some(ref sid) = stream_session_id {
                let mut store = stream_sessions.lock().unwrap_or_else(|p| p.into_inner());
                let _ = store.transition(sid, &stream_id, liberty_core::session::TurnState::Failed);
            }
            yield Ok(Event::default().data(
                ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "siwc_incomplete_stream",
                    "SIWC stream ended without response.completed",
                )
                .payload()
                .to_string(),
            ));
        } else {
            _lease.record_finish("completed");
            if let Some(ref sid) = stream_session_id {
                use liberty_core::session::TurnState;
                let digest = sha256_hex(accumulated_text.as_bytes());
                let mut store = stream_sessions.lock().unwrap_or_else(|p| p.into_inner());
                let _ = store.record_reply(sid, &stream_id, &format!("nonce-{stream_id}"), digest);
                let _ = store.transition(sid, &stream_id, TurnState::Delivered);
                let _ = store.transition(sid, &stream_id, TurnState::Completed);
            }
            yield Ok(chat_chunk_event(
                &stream_id,
                &stream_model,
                ts,
                json!({}),
                Some(finish_reason),
            ));
            if include_usage {
                yield Ok(Event::default().data(
                    json!({
                        "id": stream_id,
                        "object": "chat.completion.chunk",
                        "created": ts,
                        "model": stream_model,
                        "choices": [],
                        "usage": null
                    })
                    .to_string(),
                ));
            }
            yield Ok(Event::default().data("[DONE]"));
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
    if let Some(ref sid) = session_id
        && let Ok(v) = HeaderValue::from_str(sid)
    {
        res.headers_mut().insert("x-liberty-session-id", v);
    }
    res.headers_mut().insert(
        "x-liberty-provenance",
        HeaderValue::from_static(SIWC_PROVENANCE),
    );
    Ok(res)
}

/// Direct streaming pass-through for `/v1/responses` when targeting a discovered SIWC model.
pub(super) async fn responses(state: GatewayState, raw_str: &str) -> Result<Response, ApiError> {
    let bridge = state.siwc.clone().ok_or_else(|| {
        ApiError::new(
            StatusCode::FORBIDDEN,
            "provider_not_authorized",
            "Sign in with ChatGPT is not connected",
        )
    })?;
    let mut payload: Value =
        serde_json::from_str(raw_str).map_err(|_| ApiError::invalid("invalid JSON request"))?;
    let model = payload
        .get("model")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::invalid("missing model"))?
        .to_string();
    let wants_stream = payload
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if payload.get("store").and_then(Value::as_bool) == Some(true) {
        return Err(ApiError::unsupported("SIWC preview requires store=false"));
    }
    payload["store"] = json!(false);
    payload["stream"] = json!(true);
    // If input is a plain string, normalize to message-array format required by SIWC.
    if let Some(s) = payload
        .get("input")
        .and_then(Value::as_str)
        .map(String::from)
    {
        payload["input"] = json!([{
            "role": "user",
            "content": [{"type": "input_text", "text": s}]
        }]);
    }
    if let Some(pobj) = payload.as_object_mut() {
        for field in SIWC_UNSUPPORTED_FIELDS {
            pobj.remove(*field);
        }
    }

    let mut lease = state.claim()?;
    lease.record_start(&model, wants_stream, SIWC_PROVENANCE);
    let id = lease.id.clone();
    let cancel = lease.cancellation.clone();

    let upstream = bridge.stream_responses(&payload).await?;
    let mut byte_stream = upstream.bytes_stream();

    if !wants_stream {
        let mut parser = SseLineParser::new();
        let mut final_response: Option<Value> = None;
        while let Some(chunk_res) = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(ApiError::from(CoreError::Cancelled)),
            item = byte_stream.next() => item,
        } {
            let chunk = chunk_res.map_err(|e| {
                ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "siwc_stream_error",
                    format!("upstream stream read failed: {e}"),
                )
            })?;
            for data in parser.push(&chunk) {
                if let Ok(ev) = serde_json::from_str::<Value>(&data)
                    && matches!(
                        ev.get("type").and_then(Value::as_str),
                        Some("response.completed" | "response.incomplete")
                    )
                {
                    final_response = ev.get("response").cloned();
                }
            }
        }
        let Some(resp_obj) = final_response else {
            lease.record_finish("error");
            return Err(ApiError::new(
                StatusCode::BAD_GATEWAY,
                "siwc_incomplete_stream",
                "SIWC stream ended without response.completed",
            ));
        };
        lease.record_finish("completed");
        let mut res = Json(resp_obj).into_response();
        request_header(&mut res, &id);
        res.headers_mut().insert(
            "x-liberty-provenance",
            HeaderValue::from_static(SIWC_PROVENANCE),
        );
        return Ok(res);
    }

    let events = async_stream::stream! {
        let _lease = lease;
        let mut parser = SseLineParser::new();
        let mut completed = false;
        loop {
            let next_item = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    _lease.record_finish("cancelled");
                    break;
                }
                item = byte_stream.next() => item,
            };
            let Some(chunk_res) = next_item else {
                break;
            };
            let Ok(chunk) = chunk_res else {
                _lease.record_finish("error");
                break;
            };
            for data in parser.push(&chunk) {
                if data == "[DONE]" {
                    continue;
                }
                let kind = serde_json::from_str::<Value>(&data)
                    .ok()
                    .and_then(|v| v.get("type").and_then(Value::as_str).map(String::from));
                if matches!(kind.as_deref(), Some("response.completed" | "response.incomplete")) {
                    completed = true;
                }
                let mut ev = Event::default().data(data);
                if let Some(k) = kind {
                    ev = ev.event(k);
                }
                yield Ok::<Event, Infallible>(ev);
            }
        }
        _lease.record_finish(if completed { "completed" } else { "error" });
    };

    let mut res = Sse::new(events)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(5))
                .text("liberty-heartbeat"),
        )
        .into_response();
    request_header(&mut res, &id);
    res.headers_mut().insert(
        "x-liberty-provenance",
        HeaderValue::from_static(SIWC_PROVENANCE),
    );
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_chat_completions_tools_and_history_to_siwc_responses() {
        let raw = json!({
            "model": "gpt-6.2-astra",
            "stream": true,
            "temperature": 0.7,
            "max_tokens": 1024,
            "messages": [
                {"role": "system", "content": "Be concise."},
                {"role": "user", "content": "Read calc.py"},
                {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": {"name": "read_file", "arguments": "{\"path\":\"calc.py\"}"}
                    }]
                },
                {"role": "tool", "tool_call_id": "call_1", "content": "def f(): pass"}
            ],
            "tools": [{
                "type": "function",
                "function": {
                    "name": "read_file",
                    "description": "Reads a file",
                    "parameters": {"type": "object", "properties": {"path": {"type": "string"}}}
                }
            }],
            "tool_choice": {"type": "function", "function": {"name": "read_file"}}
        });
        let (model, stream, payload) =
            translate_chat_to_siwc_responses(&raw).expect("translation should succeed");
        assert_eq!(model, "gpt-6.2-astra");
        assert!(stream);
        assert_eq!(payload["store"], json!(false));
        assert_eq!(payload["stream"], json!(true));
        assert!(payload.get("temperature").is_none());
        assert!(payload.get("max_output_tokens").is_none());
        assert_eq!(payload["instructions"], json!("Be concise."));
        let input = payload["input"].as_array().expect("input must be array");
        assert_eq!(input.len(), 3);
        assert_eq!(input[0]["role"], json!("user"));
        assert_eq!(input[1]["type"], json!("function_call"));
        assert_eq!(input[1]["call_id"], json!("call_1"));
        assert_eq!(input[2]["type"], json!("function_call_output"));
        assert_eq!(input[2]["call_id"], json!("call_1"));
        assert_eq!(payload["tools"][0]["type"], json!("function"));
        assert_eq!(payload["tools"][0]["name"], json!("read_file"));
        assert_eq!(
            payload["tool_choice"],
            json!({"type": "function", "name": "read_file"})
        );
    }

    #[test]
    fn rejects_non_function_tools_and_store_true() {
        let store_true = json!({
            "model": "gpt-6.2-astra",
            "store": true,
            "messages": [{"role": "user", "content": "hi"}]
        });
        assert!(translate_chat_to_siwc_responses(&store_true).is_err());

        let shell_tool = json!({
            "model": "gpt-6.2-astra",
            "messages": [{"role": "user", "content": "hi"}],
            "tools": [{"type": "shell", "name": "bash"}]
        });
        assert!(translate_chat_to_siwc_responses(&shell_tool).is_err());
    }

    #[test]
    fn validates_loopback_only_bridge_url() {
        assert!(SiwcBridge::connect("http://127.0.0.1:9999".into(), "a".repeat(48)).is_ok());
        assert!(SiwcBridge::connect("https://example.com:443".into(), "a".repeat(48)).is_err());
        assert!(SiwcBridge::connect("http://0.0.0.0:9999".into(), "a".repeat(48)).is_err());
    }
}
