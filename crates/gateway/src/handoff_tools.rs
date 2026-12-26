//! Human-assisted tool-call translation for `liberty/manual-handoff-v1`.
//! Allows OpenCode and other Chat Completions coding agents to send tool definitions
//! and receive validated, explicitly labeled structured tool proposals from a human-reviewed
//! browser-chat reply. Never fabricates tool calls or executes commands inside LIBERTY.
use super::*;
use liberty_core::nexus::Call;
use serde_json::Map;

const HANDOFF_TOOL_OUTPUT_DEFAULT: u32 = 4096;
const MAX_HANDOFF_PROMPT_BYTES: usize = 196_608;

#[derive(Deserialize)]
struct HandoffChatRequest {
    model: String,
    messages: Vec<HandoffWireMessage>,
    #[serde(default)]
    stream: bool,
    #[serde(default)]
    tools: Vec<HandoffToolDef>,
    tool_choice: Option<Value>,
    max_tokens: Option<u32>,
    max_completion_tokens: Option<u32>,
    stream_options: Option<StreamOptions>,
    #[allow(dead_code)]
    temperature: Option<f64>,
    #[allow(dead_code)]
    top_p: Option<f64>,
    #[allow(dead_code)]
    n: Option<u32>,
    #[allow(dead_code)]
    parallel_tool_calls: Option<bool>,
    #[allow(dead_code)]
    stop: Option<Value>,
    response_format: Option<Value>,
}

#[derive(Deserialize)]
struct HandoffToolDef {
    #[serde(rename = "type")]
    kind: String,
    function: HandoffFunctionDef,
}

#[derive(Deserialize, Clone)]
struct HandoffFunctionDef {
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    parameters: Value,
}

#[derive(Deserialize)]
struct HandoffWireMessage {
    role: String,
    #[serde(default)]
    content: Option<Value>,
    #[serde(default)]
    tool_calls: Option<Vec<Value>>,
    #[serde(default)]
    tool_call_id: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

fn content_to_text(content: Option<&Value>) -> String {
    match content {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        Some(other) => other.to_string(),
    }
}

fn tool_choice_forbids_calls(choice: Option<&Value>) -> bool {
    matches!(choice, Some(Value::String(s)) if s == "none")
}

fn format_handoff_messages(
    wire: &HandoffChatRequest,
) -> Result<(Vec<Message>, Vec<HandoffFunctionDef>), ApiError> {
    if wire.messages.is_empty() {
        return Err(ApiError::invalid("messages must contain at least 1 entry"));
    }
    if wire
        .response_format
        .as_ref()
        .is_some_and(|v| !v.is_null() && v != &json!({"type": "text"}))
    {
        return Err(ApiError::unsupported(
            "manual handoff supports text or structured tool proposal envelopes only",
        ));
    }

    let mut declared = Vec::new();
    for t in &wire.tools {
        if t.kind != "function" {
            return Err(ApiError::unsupported(
                "manual handoff only supports function tool definitions",
            ));
        }
        if t.function.name.trim().is_empty() || t.function.name.len() > 128 {
            return Err(ApiError::invalid("invalid function tool name"));
        }
        declared.push(t.function.clone());
    }

    let mut out = Vec::new();
    let mut total_bytes = 0usize;

    for m in &wire.messages {
        let mut parts = Vec::new();
        let text = content_to_text(m.content.as_ref());
        if !text.is_empty() {
            parts.push(text);
        }
        if let Some(calls) = &m.tool_calls {
            for c in calls {
                let cid = c.get("id").and_then(Value::as_str).unwrap_or("call");
                let fname = c
                    .pointer("/function/name")
                    .and_then(Value::as_str)
                    .unwrap_or("tool");
                let fargs = c
                    .pointer("/function/arguments")
                    .and_then(Value::as_str)
                    .unwrap_or("{}");
                parts.push(format!(
                    "[assistant proposed tool_call id={cid} name={fname} arguments={fargs}]"
                ));
            }
        }
        let body = if m.role == "tool" {
            let cid = m.tool_call_id.as_deref().unwrap_or("unknown");
            let name = m.name.as_deref().unwrap_or("tool");
            format!(
                "[tool_result tool_call_id={cid} name={name}]\n{}",
                parts.join("\n")
            )
        } else {
            parts.join("\n")
        };
        if body.is_empty() {
            continue;
        }
        let role = match m.role.as_str() {
            "system" => Role::System,
            "developer" => Role::Developer,
            "assistant" => Role::Assistant,
            "user" | "tool" => Role::User,
            _ => return Err(ApiError::invalid("unsupported message role")),
        };
        total_bytes = total_bytes.saturating_add(body.len());
        out.push(Message { role, text: body });
    }

    if !declared.is_empty() && !tool_choice_forbids_calls(wire.tool_choice.as_ref()) {
        let mut schema_lines = vec![
            "=== LIBERTY HUMAN-ASSISTED TOOL PROPOSAL PROTOCOL ===".to_string(),
            "You may reply with normal text OR a SINGLE JSON object to propose a client-side tool call:".to_string(),
            r#"{"liberty_tool_call":{"name":"<tool_name>","arguments":{...}}}"#.to_string(),
            "LIBERTY does NOT execute tools. The coding agent validates and requests user approval.".to_string(),
            "Declared tools:".to_string(),
        ];
        for f in &declared {
            let desc = f.description.as_deref().unwrap_or("");
            let params = serde_json::to_string(&f.parameters).unwrap_or_else(|_| "{}".into());
            schema_lines.push(format!("- {} — {}\n  parameters: {}", f.name, desc, params));
        }
        let guide = schema_lines.join("\n");
        total_bytes = total_bytes.saturating_add(guide.len());
        out.insert(
            0,
            Message {
                role: Role::System,
                text: guide,
            },
        );
    }

    if total_bytes > MAX_HANDOFF_PROMPT_BYTES {
        return Err(ApiError::invalid(
            "manual handoff prompt with tool definitions exceeds 192 KiB limit",
        ));
    }
    if !out.iter().any(|m| m.role == Role::User) {
        return Err(ApiError::invalid("a non-empty user message is required"));
    }
    Ok((out, declared))
}

#[derive(Debug, PartialEq, Eq)]
enum ParsedReply {
    Text(String),
    ToolProposal(Call),
}

fn extract_json_object(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    if trimmed.starts_with('{') && trimmed.ends_with('}') {
        return Some(trimmed);
    }
    // Support ```json ... ``` fenced block returned by browser chatbots
    let start_fence = trimmed.find("```json")?;
    let after = trimmed[start_fence + 7..].trim_start();
    let end_fence = after.find("```")?;
    let inner = after[..end_fence].trim();
    if inner.starts_with('{') && inner.ends_with('}') {
        Some(inner)
    } else {
        None
    }
}

fn validate_args_against_schema(args: &Map<String, Value>, schema: &Value) -> Result<(), ApiError> {
    if let Some(required) = schema.get("required").and_then(Value::as_array) {
        for r in required {
            if let Some(key) = r.as_str()
                && !args.contains_key(key)
            {
                return Err(ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "invalid_tool_proposal",
                    format!("translated tool proposal missing required argument '{key}'"),
                ));
            }
        }
    }
    if schema.get("additionalProperties").and_then(Value::as_bool) == Some(false)
        && let Some(props) = schema.get("properties").and_then(Value::as_object)
    {
        for k in args.keys() {
            if !props.contains_key(k) {
                return Err(ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "invalid_tool_proposal",
                    format!("translated tool proposal includes undeclared argument '{k}'"),
                ));
            }
        }
    }
    Ok(())
}

/// Parses a human-supplied reply: if it contains a `liberty_tool_call` envelope, validates it
/// strictly against the request's declared tool schemas before emitting to the coding agent.
fn parse_and_validate_reply(
    raw: &str,
    declared: &[HandoffFunctionDef],
    forbid_calls: bool,
) -> Result<ParsedReply, ApiError> {
    if let Some(candidate) = extract_json_object(raw)
        && let Ok(val) = serde_json::from_str::<Value>(candidate)
        && let Some(envelope) = val.get("liberty_tool_call")
    {
        if forbid_calls {
            return Err(ApiError::new(
                StatusCode::BAD_GATEWAY,
                "tool_call_forbidden",
                "tool_choice=none forbids translated tool proposals",
            ));
        }
        let name = envelope
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "invalid_tool_proposal",
                    "liberty_tool_call requires a string 'name'",
                )
            })?;
        let args = envelope
            .get("arguments")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "invalid_tool_proposal",
                    "liberty_tool_call requires a JSON object 'arguments'",
                )
            })?;
        let tool = declared.iter().find(|t| t.name == name).ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "undeclared_tool_proposal",
                format!("translated tool proposal '{name}' was not declared in request"),
            )
        })?;
        validate_args_against_schema(args, &tool.parameters)?;
        let arguments = serde_json::to_string(args)
            .map_err(|_| ApiError::invalid("failed to serialize validated tool arguments"))?;
        return Ok(ParsedReply::ToolProposal(Call {
            id: format!("call_{}", Uuid::new_v4().simple()),
            kind: "function".into(),
            function: liberty_core::nexus::Function {
                name: name.to_string(),
                arguments,
            },
        }));
    }
    Ok(ParsedReply::Text(raw.to_string()))
}

pub(super) async fn chat(
    state: GatewayState,
    headers: HeaderMap,
    raw_json: &str,
) -> Result<Response, ApiError> {
    let wire: HandoffChatRequest = serde_json::from_str(raw_json)
        .map_err(|_| ApiError::invalid("invalid handoff chat request"))?;
    let (provider, turn_deadline, provenance) = state.text_provider(&wire.model)?;
    let (messages, declared) = format_handoff_messages(&wire)?;
    let forbid_calls = tool_choice_forbids_calls(wire.tool_choice.as_ref());
    let include_usage = wire
        .stream_options
        .as_ref()
        .is_some_and(|s| s.include_usage);
    let output_units = wire
        .max_completion_tokens
        .or(wire.max_tokens)
        .unwrap_or(HANDOFF_TOOL_OUTPUT_DEFAULT)
        .clamp(1, 4096);

    let mut lease = state.claim()?;
    lease.record_start(&wire.model, wire.stream, provenance);
    let id = lease.id.clone();
    let model = wire.model.clone();
    let ts = created();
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

    let request = TurnRequest {
        request_id: id.clone(),
        model: model.clone(),
        messages,
        output_units,
    };
    let cancellation = lease.cancellation.clone();
    let deadline = Instant::now() + turn_deadline;
    let mut upstream = provider.start(request, cancellation.clone());

    if !wire.stream {
        let mut contract = EventContract::default();
        let mut raw_reply = String::new();
        while let Some(event) = next_event(&mut upstream, &cancellation, deadline).await? {
            contract.accept(&event)?;
            if let ProviderEvent::TextDelta(s) = event {
                raw_reply.push_str(&s);
            }
        }
        let finish = contract.finish()?;
        let parsed = parse_and_validate_reply(&raw_reply, &declared, forbid_calls)?;
        let digest = sha256_hex(raw_reply.as_bytes());
        lease.record_finish("completed");
        if let Some(ref sid) = session_id {
            use liberty_core::session::TurnState;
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
        let (msg, finish_reason, tool_mode) = match parsed {
            ParsedReply::ToolProposal(call) => (
                json!({"role": "assistant", "content": null, "tool_calls": [call]}),
                "tool_calls",
                "human_translated_proposal",
            ),
            ParsedReply::Text(text) => (
                json!({"role": "assistant", "content": text}),
                finish.as_str(),
                "human_supplied_text",
            ),
        };
        let mut res = Json(json!({
            "id": id,
            "object": "chat.completion",
            "created": ts,
            "model": model,
            "choices": [{"index": 0, "message": msg, "finish_reason": finish_reason}],
            "usage": null
        }))
        .into_response();
        request_header(&mut res, &id);
        res.headers_mut()
            .insert("x-liberty-provenance", HeaderValue::from_static(provenance));
        res.headers_mut()
            .insert("x-liberty-tool-mode", HeaderValue::from_static(tool_mode));
        return Ok(res);
    }

    let stream_id = id.clone();
    let stream_session_id = session_id.clone();
    let stream_sessions = Arc::clone(&state.sessions);
    let has_declared_tools = !declared.is_empty();
    let events = async_stream::stream! {
        let _lease = lease;
        let mut contract = EventContract::default();
        let mut raw_reply = String::new();
        yield Ok::<Event, Infallible>(Event::default().data(chunk(&stream_id, &model, ts, json!({"role": "assistant"}), None).to_string()));
        loop {
            match next_event(&mut upstream, &cancellation, deadline).await {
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
                    if let ProviderEvent::TextDelta(t) = event {
                        raw_reply.push_str(&t);
                    }
                }
                Ok(None) => {
                    let finish = match contract.finish() {
                        Ok(f) => f,
                        Err(e) => {
                            _lease.record_finish("error");
                            if let Some(ref sid) = stream_session_id {
                                let mut store = stream_sessions.lock().unwrap_or_else(|p| p.into_inner());
                                let _ = store.transition(sid, &stream_id, liberty_core::session::TurnState::Failed);
                            }
                            yield Ok(Event::default().data(ApiError::from(e).payload().to_string()));
                            break;
                        }
                    };
                    let parsed = match parse_and_validate_reply(&raw_reply, &declared, forbid_calls) {
                        Ok(p) => p,
                        Err(e) => {
                            _lease.record_finish("error");
                            if let Some(ref sid) = stream_session_id {
                                let mut store = stream_sessions.lock().unwrap_or_else(|p| p.into_inner());
                                let _ = store.transition(sid, &stream_id, liberty_core::session::TurnState::Failed);
                            }
                            yield Ok(Event::default().data(e.payload().to_string()));
                            break;
                        }
                    };
                    _lease.record_finish("completed");
                    if let Some(ref sid) = stream_session_id {
                        use liberty_core::session::TurnState;
                        let digest = sha256_hex(raw_reply.as_bytes());
                        let mut store = stream_sessions.lock().unwrap_or_else(|p| p.into_inner());
                        let _ = store.record_reply(sid, &stream_id, &format!("nonce-{stream_id}"), digest);
                        let _ = store.transition(sid, &stream_id, TurnState::Delivered);
                        let _ = store.transition(sid, &stream_id, TurnState::Completed);
                    }
                    match parsed {
                        ParsedReply::ToolProposal(c) => {
                            yield Ok(Event::default().data(json!({
                                "id": stream_id, "object": "chat.completion.chunk", "created": ts, "model": model,
                                "choices": [{"index": 0, "delta": {"tool_calls": [{"index": 0, "id": c.id, "type": "function", "function": {"name": c.function.name, "arguments": ""}}]}, "finish_reason": null}]
                            }).to_string()));
                            yield Ok(Event::default().data(json!({
                                "id": stream_id, "object": "chat.completion.chunk", "created": ts, "model": model,
                                "choices": [{"index": 0, "delta": {"tool_calls": [{"index": 0, "function": {"arguments": c.function.arguments}}]}, "finish_reason": null}]
                            }).to_string()));
                            yield Ok(Event::default().data(json!({
                                "id": stream_id, "object": "chat.completion.chunk", "created": ts, "model": model,
                                "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]
                            }).to_string()));
                        }
                        ParsedReply::Text(text) => {
                            yield Ok(Event::default().data(chunk(&stream_id, &model, ts, json!({"content": text}), None).to_string()));
                            yield Ok(Event::default().data(chunk(&stream_id, &model, ts, json!({}), Some(finish)).to_string()));
                        }
                    }
                    if include_usage {
                        yield Ok(Event::default().data(json!({
                            "id": stream_id, "object": "chat.completion.chunk", "created": ts, "model": model,
                            "choices": [], "usage": null
                        }).to_string()));
                    }
                    yield Ok(Event::default().data("[DONE]"));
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
    res.headers_mut().insert(
        "x-liberty-tool-mode",
        HeaderValue::from_static(if !has_declared_tools || forbid_calls {
            "human_supplied_text"
        } else {
            "human_translated_proposal_enabled"
        }),
    );
    Ok(res)
}
