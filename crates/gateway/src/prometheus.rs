//! Explicitly opted-in access modes. Never connects to a consumer chatbot.
use super::*;
use liberty_core::{AccessMode, MAX_OUTPUT_BYTES, ProviderDescriptor};
use tokio::sync::oneshot;

pub const HANDOFF_MODEL: &str = "liberty/manual-handoff-v1";
pub const LOCAL_MODEL: &str = "liberty/local-phi4-mini";
pub const LOCAL_TAG: &str = "phi4-mini:latest";
pub const HANDOFF_DEADLINE: Duration = Duration::from_secs(300);
pub const LOCAL_DEADLINE: Duration = Duration::from_secs(180);
const MAX_NDJSON_LINE: usize = 131_072;
const MAX_TAGS_BODY: usize = 262_144;

#[derive(Clone, Default)]
pub struct HandoffQueue {
    entries: Arc<Mutex<HashMap<String, Pending>>>,
}
struct Pending {
    messages: Vec<Message>,
    output_units: u32,
    reviewed: bool,
    cancel: CancellationToken,
    reply: oneshot::Sender<Result<String, CoreError>>,
}
struct PendingGuard {
    entries: Arc<Mutex<HashMap<String, Pending>>>,
    id: String,
}
impl Drop for PendingGuard {
    fn drop(&mut self) {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.id);
    }
}
impl HandoffQueue {
    fn list(&self) -> Value {
        let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let mut out:Vec<_>=entries.iter().filter(|(_,entry)|!entry.cancel.is_cancelled()).map(|(id,entry)|{
            json!({"id":id,"state":if entry.reviewed{"reviewed"}else{"pending_review"},"message_count":entry.messages.len(),"input_bytes":entry.messages.iter().map(|m|m.text.len()).sum::<usize>(),"output_units":entry.output_units})
        }).collect();
        out.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        json!({"handoffs":out})
    }
    fn missing() -> ApiError {
        ApiError::new(
            StatusCode::NOT_FOUND,
            "handoff_not_found",
            "no pending handoff",
        )
    }
    fn review(&self, id: &str) -> Result<Value, ApiError> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = entries
            .get_mut(id)
            .filter(|p| !p.cancel.is_cancelled())
            .ok_or_else(Self::missing)?;
        entry.reviewed = true;
        Ok(
            json!({"id":id,"state":"reviewed","messages":entry.messages,"output_units":entry.output_units,
            "notice":"Review all text before sharing it. Paste only a reply you are authorized to use. No browser or provider connection is made."}),
        )
    }
    fn finish(&self, id: &str, result: Result<String, CoreError>) -> Result<Value, ApiError> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = entries
            .get(id)
            .filter(|p| !p.cancel.is_cancelled())
            .ok_or_else(Self::missing)?;
        if result.is_ok() && !entry.reviewed {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "review_required",
                "review the draft before submitting a reply",
            ));
        }
        if let Ok(text) = &result
            && (text.trim().is_empty()
                || text.len() > MAX_OUTPUT_BYTES
                || text.chars().count() > entry.output_units as usize)
        {
            return Err(ApiError::invalid(
                "response must be nonempty and within the displayed output-unit budget",
            ));
        }
        let entry = entries.remove(id).ok_or_else(Self::missing)?;
        let status = if result.is_ok() {
            "submitted"
        } else {
            "declined"
        };
        entry.reply.send(result).map_err(|_| Self::missing())?;
        Ok(json!({"id":id,"status":status}))
    }
}
impl ProviderAdapter for HandoffQueue {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            model: HANDOFF_MODEL.into(),
            provider: "User-supplied text handoff".into(),
            access: AccessMode::ManualHandoff,
            enabled: true,
            reason: "manual operator review and paste only; source unverified, no external provider connection",
            text: true,
            streaming: false,
            native_tools: false,
            official_token_usage: false,
        }
    }
    fn start(&self, request: TurnRequest, cancellation: CancellationToken) -> ProviderStream {
        let entries = self.entries.clone();
        Box::pin(async_stream::stream! {
            let total_bytes: usize = request.messages.iter().map(|m| m.text.len()).sum();
            if request.messages.is_empty() || request.messages.len() > liberty_core::MAX_MESSAGES {
                yield Err(CoreError::Invalid("messages must contain 1–128 entries"));
                return;
            }
            if total_bytes > 196_608 {
                yield Err(CoreError::Invalid("manual handoff prompt exceeds 192 KiB limit"));
                return;
            }
            if cancellation.is_cancelled(){yield Err(CoreError::Cancelled);return;}
            let (tx,rx)=oneshot::channel();
            let id=request.request_id;
            {
                let mut map=entries.lock().unwrap_or_else(|e|e.into_inner());
                map.insert(id.clone(),Pending{messages:request.messages,output_units:request.output_units,reviewed:false,cancel:cancellation.clone(),reply:tx});
            }
            let _guard=PendingGuard{entries,id};
            let reply=tokio::select!{biased;_=cancellation.cancelled()=>Err(CoreError::Cancelled),r=rx=>r.unwrap_or(Err(CoreError::Cancelled))};
            match reply {
                Ok(text)=>{yield Ok(ProviderEvent::TextDelta(text)); if cancellation.is_cancelled(){yield Err(CoreError::Cancelled);return;} yield Ok(ProviderEvent::Finished(FinishReason::Stop));}
                Err(e)=>yield Err(e)
            }
        })
    }
}
fn queue(state: &GatewayState) -> Result<&HandoffQueue, ApiError> {
    state.handoff.as_deref().ok_or_else(HandoffQueue::missing)
}
pub(super) async fn list(State(state): State<GatewayState>) -> Result<Json<Value>, ApiError> {
    Ok(Json(queue(&state)?.list()))
}
pub(super) async fn review(
    State(state): State<GatewayState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(queue(&state)?.review(&id)?))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Reply {
    text: String,
    confirmed: bool,
}
pub(super) async fn submit(
    State(state): State<GatewayState>,
    Path(id): Path<String>,
    body: Result<Json<Reply>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(body) = body
        .map_err(|e| ApiError::new(e.status(), "invalid_request", "invalid handoff submission"))?;
    if !body.confirmed {
        return Err(ApiError::invalid(
            "operator must explicitly confirm authorization and review",
        ));
    }
    Ok(Json(queue(&state)?.finish(&id, Ok(body.text))?))
}
pub(super) async fn decline(
    State(state): State<GatewayState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(queue(&state)?.finish(&id, Err(CoreError::Declined))?))
}

/// Pinned loopback Ollama-compatible transport. No arbitrary URL, proxy, redirect, cloud model or automatic retry.
#[derive(Clone)]
pub struct LocalRuntime {
    client: reqwest::Client,
    port: u16,
}
impl LocalRuntime {
    pub async fn connect(port: u16) -> Result<Self, CoreError> {
        if port == 0 {
            return Err(CoreError::Invalid("invalid local runtime port"));
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(3))
            .timeout(LOCAL_DEADLINE)
            .build()
            .map_err(|_| CoreError::Unavailable)?;
        let runtime = Self { client, port };
        runtime.probe().await?;
        Ok(runtime)
    }
    fn endpoint(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{}", self.port, path)
    }
    async fn probe(&self) -> Result<(), CoreError> {
        let response = self
            .client
            .get(self.endpoint("/api/tags"))
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .map_err(|_| CoreError::Unavailable)?;
        if !response.status().is_success() {
            return Err(CoreError::Unavailable);
        }
        let mut bytes = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|_| CoreError::Unavailable)?;
            if bytes.len().saturating_add(chunk.len()) > MAX_TAGS_BODY {
                return Err(CoreError::Protocol("local model list exceeds limit"));
            }
            bytes.extend_from_slice(&chunk);
        }
        let value: Value = serde_json::from_slice(&bytes)
            .map_err(|_| CoreError::Protocol("invalid local model catalog"))?;
        let present = value
            .get("models")
            .and_then(Value::as_array)
            .is_some_and(|models| {
                models.iter().any(|m| {
                    let name = m
                        .get("name")
                        .or_else(|| m.get("model"))
                        .and_then(Value::as_str);
                    name == Some(LOCAL_TAG)
                        && m.get("remote_model").is_none_or(Value::is_null)
                        && m.get("remote_host").is_none_or(Value::is_null)
                        && m.get("size").and_then(Value::as_u64).is_some_and(|n| n > 0)
                })
            });
        if !present {
            return Err(CoreError::Unavailable);
        }
        Ok(())
    }
}
#[derive(Deserialize)]
struct RuntimeFrame {
    model: Option<String>,
    message: Option<RuntimeMessage>,
    done: Option<bool>,
    done_reason: Option<String>,
    error: Option<String>,
}
#[derive(Deserialize)]
struct RuntimeMessage {
    role: String,
    content: String,
    tool_calls: Option<Vec<Value>>,
}
fn parse_frame(line: &[u8]) -> Result<Vec<ProviderEvent>, CoreError> {
    let frame: RuntimeFrame = serde_json::from_slice(line)
        .map_err(|_| CoreError::Protocol("invalid local NDJSON frame"))?;
    if frame.error.is_some() {
        return Err(CoreError::Unavailable);
    }
    if frame.model.as_deref() != Some(LOCAL_TAG) {
        return Err(CoreError::Protocol("unexpected local model identity"));
    }
    let terminal = frame
        .done
        .ok_or(CoreError::Protocol("missing local done flag"))?;
    let message = frame
        .message
        .ok_or(CoreError::Protocol("missing local assistant message"))?;
    if message.role != "assistant" || message.tool_calls.is_some_and(|t| !t.is_empty()) {
        return Err(CoreError::Protocol("unexpected local role or tool call"));
    }
    let mut events = Vec::new();
    if !message.content.is_empty() {
        events.push(ProviderEvent::TextDelta(message.content));
    }
    if terminal {
        let finish = match frame.done_reason.as_deref() {
            Some("stop") => FinishReason::Stop,
            Some("length") => FinishReason::Length,
            _ => return Err(CoreError::Protocol("unknown local finish reason")),
        };
        events.push(ProviderEvent::Finished(finish));
    } else if frame.done_reason.is_some() {
        return Err(CoreError::Protocol("nonterminal local finish reason"));
    }
    Ok(events)
}
impl ProviderAdapter for LocalRuntime {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            model: LOCAL_MODEL.into(),
            provider: "Loopback runtime (Phi-4 Mini)".into(),
            access: AccessMode::LocalRuntime,
            enabled: true,
            reason: "opt-in pinned installed model; runtime operator must ensure local-only mode",
            text: true,
            streaming: true,
            native_tools: false,
            official_token_usage: false,
        }
    }
    fn start(&self, request: TurnRequest, cancellation: CancellationToken) -> ProviderStream {
        let runtime = self.clone();
        Box::pin(async_stream::stream! {
            if let Err(e)=request.validate(){yield Err(e);return;}
            if cancellation.is_cancelled(){yield Err(CoreError::Cancelled);return;}
            if request.messages.iter().any(|m|m.role==Role::Developer){yield Err(CoreError::Invalid("local runtime does not accept developer role"));return;}
            if request.messages.len()>32||request.messages.iter().map(|m|m.text.len()).sum::<usize>()>4096 {
                yield Err(CoreError::Invalid("local runtime input is limited to 32 messages and 4 KiB"));return;
            }
            let messages:Vec<_>=request.messages.iter().map(|m|json!({"role":m.role,"content":m.text})).collect();
            let body=json!({"model":LOCAL_TAG,"messages":messages,"stream":true,"keep_alive":0,"options":{"temperature":0,"num_predict":request.output_units,"num_ctx":8192}});
            let response=tokio::select!{biased;_=cancellation.cancelled()=>{yield Err(CoreError::Cancelled);return;},r=runtime.client.post(runtime.endpoint("/api/chat")).json(&body).send()=>r};
            let response=match response {Ok(r) if r.status().is_success()=>r,_=>{yield Err(CoreError::Unavailable);return;}};
            let mut source=response.bytes_stream();
            let mut buffer=Vec::new();
            loop {
                let chunk=tokio::select!{biased;_=cancellation.cancelled()=>{yield Err(CoreError::Cancelled);return;},c=source.next()=>c};
                let chunk=match chunk {None=>break,Some(Ok(v))=>v,Some(Err(_))=>{yield Err(CoreError::Unavailable);return;}};
                // Process bytes incrementally, even if one network chunk contains several records.
                for byte in chunk {
                    if byte==b'\n' {
                        if !buffer.iter().all(u8::is_ascii_whitespace){
                            match parse_frame(&buffer){Ok(events)=>for e in events{yield Ok(e);},Err(e)=>{yield Err(e);return;}}
                        }
                        buffer.clear();
                    }else{
                        if buffer.len()>=MAX_NDJSON_LINE{yield Err(CoreError::Protocol("local NDJSON line exceeds limit"));return;}
                        buffer.push(byte);
                    }
                }
            }
            if !buffer.iter().all(u8::is_ascii_whitespace){
                match parse_frame(&buffer){Ok(events)=>for e in events{yield Ok(e);},Err(e)=>yield Err(e)}
            }
        })
    }
}
