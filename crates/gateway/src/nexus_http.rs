//! Two wire protocols, one typed stateless agent contract. No tool execution.
use super::*;
use liberty_core::nexus::{
    self as n, Call, Choice, Contract, Finish, Item, Request as AgentRequest, Tool,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Chat {
    model: String,
    messages: Vec<ChatMessage>,
    #[serde(default)]
    stream: bool,
    #[serde(default)]
    tools: Vec<ChatTool>,
    tool_choice: Option<Value>,
    parallel_tool_calls: Option<bool>,
    max_tokens: Option<u32>,
    max_completion_tokens: Option<u32>,
    temperature: Option<f64>,
    top_p: Option<f64>,
    n: Option<u32>,
    stream_options: Option<StreamOptions>,
    response_format: Option<Value>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChatTool {
    #[serde(rename = "type")]
    kind: String,
    function: Tool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChatMessage {
    role: String,
    content: Option<Content>,
    tool_calls: Option<Vec<Call>>,
    tool_call_id: Option<String>,
}
fn text(content: Content) -> String {
    match content {
        Content::Text(s) => s,
        Content::Parts(p) => p
            .into_iter()
            .map(|Part::Text { text }| text)
            .collect::<Vec<_>>()
            .join("\n"),
    }
}
fn role(value: &str) -> Result<Role, ApiError> {
    match value {
        "system" => Ok(Role::System),
        "developer" => Ok(Role::Developer),
        "user" => Ok(Role::User),
        "assistant" => Ok(Role::Assistant),
        _ => Err(ApiError::invalid("unsupported message role")),
    }
}
fn choice(value: Option<Value>, responses: bool) -> Result<Choice, ApiError> {
    match value {
        None | Some(Value::Null) => Ok(Choice::Auto),
        Some(Value::String(s)) => match s.as_str() {
            "auto" => Ok(Choice::Auto),
            "none" => Ok(Choice::None),
            "required" => Ok(Choice::Required),
            _ => Err(ApiError::invalid("unknown tool choice")),
        },
        Some(v) => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Name {
                name: String,
            }
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct ChatChoice {
                #[serde(rename = "type")]
                kind: String,
                function: Name,
            }
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct ResponseChoice {
                #[serde(rename = "type")]
                kind: String,
                name: String,
            }
            let (kind, name) = if responses {
                let c: ResponseChoice = serde_json::from_value(v)
                    .map_err(|_| ApiError::invalid("invalid named tool choice"))?;
                (c.kind, c.name)
            } else {
                let c: ChatChoice = serde_json::from_value(v)
                    .map_err(|_| ApiError::invalid("invalid named tool choice"))?;
                (c.kind, c.function.name)
            };
            if kind != "function" {
                return Err(ApiError::unsupported(
                    "only client-side function tools are supported",
                ));
            }
            Ok(Choice::Named(name))
        }
    }
}
fn unsupported_parameters(
    temp: Option<f64>,
    top_p: Option<f64>,
    parallel: Option<bool>,
) -> Result<(), ApiError> {
    if temp.is_some_and(|t| t != 0.0) || top_p.is_some_and(|p| p != 1.0) || parallel == Some(true) {
        Err(ApiError::unsupported(
            "fixture supports temperature=0, top_p=1 and serial tool calls only",
        ))
    } else {
        Ok(())
    }
}
fn model_gate(state: &GatewayState, model: &str) -> Result<Arc<dyn n::Adapter>, ApiError> {
    if model != n::MODEL {
        state.registry.resolve(model)?;
        return Err(ApiError::unsupported(
            "Responses and agent tool calls require the NEXUS fixture",
        ));
    }
    state.nexus.clone().ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            "model_not_found",
            "NEXUS fixture is not installed",
        )
    })
}
pub(super) async fn chat(state: GatewayState, value: &str) -> Result<Response, ApiError> {
    let wire: Chat =
        serde_json::from_str(value).map_err(|_| ApiError::invalid("invalid agent chat request"))?;
    let adapter = model_gate(&state, &wire.model)?;
    unsupported_parameters(wire.temperature, wire.top_p, wire.parallel_tool_calls)?;
    let include_usage = wire.stream_options.is_some_and(|x| x.include_usage);
    if wire.n.is_some_and(|x| x != 1)
        || wire
            .response_format
            .is_some_and(|v| v != json!({"type":"text"}) && !v.is_null())
    {
        return Err(ApiError::unsupported(
            "fixture supports one text/tool response without structured output",
        ));
    }
    if wire.max_tokens.is_some() && wire.max_completion_tokens.is_some() {
        return Err(ApiError::invalid("specify only one output budget"));
    }
    let mut items = Vec::new();
    for msg in wire.messages {
        if msg.role == "tool" {
            if msg.tool_calls.is_some() {
                return Err(ApiError::invalid("tool result cannot contain calls"));
            }
            items.push(Item::Result {
                id: msg
                    .tool_call_id
                    .ok_or_else(|| ApiError::invalid("tool result needs call ID"))?,
                output: text(
                    msg.content
                        .ok_or_else(|| ApiError::invalid("tool result needs content"))?,
                ),
            });
        } else {
            let r = role(&msg.role)?;
            if msg.tool_call_id.is_some() || (r != Role::Assistant && msg.tool_calls.is_some()) {
                return Err(ApiError::invalid("invalid role/call fields"));
            }
            let has_calls = msg.tool_calls.as_ref().is_some_and(|c| !c.is_empty());
            if let Some(c) = msg.content {
                let t = text(c);
                if !t.is_empty() || !has_calls {
                    items.push(Item::Text { role: r, text: t });
                }
            } else if !has_calls {
                return Err(ApiError::invalid("message content is required"));
            }
            if let Some(calls) = msg.tool_calls {
                items.extend(calls.into_iter().map(Item::Call));
            }
        }
    }
    let tools = wire
        .tools
        .into_iter()
        .map(|t| {
            if t.kind == "function" {
                Ok(t.function)
            } else {
                Err(ApiError::unsupported("only function tools are supported"))
            }
        })
        .collect::<Result<_, _>>()?;
    let request = AgentRequest {
        id: String::new(),
        items,
        tools,
        choice: choice(wire.tool_choice, false)?,
        output_units: wire
            .max_completion_tokens
            .or(wire.max_tokens)
            .unwrap_or(512),
    };
    run(
        state,
        adapter,
        request,
        wire.stream,
        Wire::Chat,
        include_usage,
    )
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Responses {
    model: String,
    input: ResponseInput,
    instructions: Option<String>,
    #[serde(default)]
    stream: bool,
    #[serde(default)]
    tools: Vec<ResponseTool>,
    tool_choice: Option<Value>,
    max_output_tokens: Option<u32>,
    parallel_tool_calls: Option<bool>,
    temperature: Option<f64>,
    top_p: Option<f64>,
    store: Option<bool>,
    previous_response_id: Option<String>,
    text: Option<Value>,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum ResponseInput {
    Text(String),
    Items(Vec<ResponseItem>),
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResponseTool {
    #[serde(rename = "type")]
    kind: String,
    name: String,
    description: Option<String>,
    parameters: Value,
    strict: Option<bool>,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum ResponseItem {
    Typed(TypedItem),
    Message(EasyMessage),
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EasyMessage {
    role: String,
    content: ResponseContent,
}
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum TypedItem {
    Message {
        role: String,
        content: ResponseContent,
        id: Option<String>,
        status: Option<String>,
    },
    FunctionCall {
        call_id: String,
        name: String,
        arguments: String,
        id: Option<String>,
        status: Option<String>,
    },
    FunctionCallOutput {
        call_id: String,
        output: String,
        id: Option<String>,
        status: Option<String>,
    },
}
#[derive(Deserialize)]
#[serde(untagged)]
enum ResponseContent {
    String(String),
    Parts(Vec<ResponsePart>),
}
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum ResponsePart {
    InputText {
        text: String,
    },
    OutputText {
        text: String,
        #[serde(default)]
        annotations: Vec<Value>,
        #[serde(default)]
        logprobs: Vec<Value>,
    },
}
fn response_text(c: ResponseContent, role: &Role) -> Result<String, ApiError> {
    match c {
        ResponseContent::String(s) => Ok(s),
        ResponseContent::Parts(parts) => parts
            .into_iter()
            .map(|p| match p {
                ResponsePart::InputText { text } if *role != Role::Assistant => Ok(text),
                ResponsePart::OutputText {
                    text,
                    annotations,
                    logprobs,
                } if *role == Role::Assistant && annotations.is_empty() && logprobs.is_empty() => {
                    Ok(text)
                }
                _ => Err(ApiError::unsupported("unsupported text part or role")),
            })
            .collect::<Result<Vec<_>, _>>()
            .map(|v| v.join("\n")),
    }
}
fn history_metadata(id: Option<String>, status: Option<String>) -> Result<(), ApiError> {
    if id.is_some_and(|s| s.is_empty() || s.len() > 128) || status.is_some_and(|s| s != "completed")
    {
        return Err(ApiError::invalid(
            "only completed history items are accepted",
        ));
    }
    Ok(())
}
pub(super) async fn responses(
    State(state): State<GatewayState>,
    body: Result<Json<Box<serde_json::value::RawValue>>, JsonRejection>,
) -> Result<Response, ApiError> {
    if state.nexus.is_none()
        && state.runtime.is_none()
        && state.handoff.is_none()
        && state.siwc.is_none()
    {
        return Err(not_found().await);
    }
    let Json(raw_val) = body.map_err(|e| {
        ApiError::new(
            e.status(),
            if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
                "payload_too_large"
            } else {
                "invalid_request"
            },
            "invalid Responses request",
        )
    })?;
    if let Some(siwc) = &state.siwc {
        if siwc.cached_models().is_empty() {
            let _ = siwc.refresh_models().await;
        }
        if let Ok(hint) = serde_json::from_str::<Value>(raw_val.get())
            && let Some(model) = hint.get("model").and_then(Value::as_str)
            && siwc.owns_model(model)
        {
            return siwc_bridge::responses(state, raw_val.get()).await;
        }
    }
    let wire: Responses = serde_json::from_str(raw_val.get())
        .map_err(|_| ApiError::invalid("invalid Responses request"))?;
    unsupported_parameters(wire.temperature, wire.top_p, wire.parallel_tool_calls)?;
    if wire.store == Some(true)
        || wire.previous_response_id.is_some()
        || wire
            .text
            .is_some_and(|v| v != json!({"format":{"type":"text"}}))
    {
        return Err(ApiError::unsupported(
            "stateless text-only Responses: store=false, replay full history, no structured output",
        ));
    }
    let mut items = Vec::new();
    if let Some(text) = wire.instructions {
        items.push(Item::Text {
            role: if wire.model == prometheus::LOCAL_MODEL {
                Role::System
            } else {
                Role::Developer
            },
            text,
        });
    }
    match wire.input {
        ResponseInput::Text(text) => items.push(Item::Text {
            role: Role::User,
            text,
        }),
        ResponseInput::Items(history) => {
            for item in history {
                match item {
                    ResponseItem::Message(m) => {
                        let r = role(&m.role)?;
                        let text = response_text(m.content, &r)?;
                        items.push(Item::Text { role: r, text });
                    }
                    ResponseItem::Typed(TypedItem::Message {
                        role: r,
                        content,
                        id,
                        status,
                    }) => {
                        history_metadata(id, status)?;
                        let r = role(&r)?;
                        let text = response_text(content, &r)?;
                        items.push(Item::Text { role: r, text });
                    }
                    ResponseItem::Typed(TypedItem::FunctionCall {
                        call_id,
                        name,
                        arguments,
                        id,
                        status,
                    }) => {
                        history_metadata(id, status)?;
                        items.push(Item::Call(Call {
                            id: call_id,
                            kind: "function".into(),
                            function: n::Function { name, arguments },
                        }));
                    }
                    ResponseItem::Typed(TypedItem::FunctionCallOutput {
                        call_id,
                        output,
                        id,
                        status,
                    }) => {
                        history_metadata(id, status)?;
                        items.push(Item::Result {
                            id: call_id,
                            output,
                        });
                    }
                }
            }
        }
    }
    let tools: Vec<Tool> = wire
        .tools
        .into_iter()
        .map(|t| {
            if t.kind == "function" {
                Ok(Tool {
                    name: t.name,
                    description: t.description,
                    parameters: t.parameters,
                    strict: t.strict,
                })
            } else {
                Err(ApiError::unsupported("only function tools are supported"))
            }
        })
        .collect::<Result<_, _>>()?;
    let choice = choice(wire.tool_choice, true)?;
    if matches!(
        wire.model.as_str(),
        prometheus::HANDOFF_MODEL | prometheus::LOCAL_MODEL
    ) {
        if !tools.is_empty() || !matches!(choice, Choice::Auto | Choice::None) {
            return Err(ApiError::unsupported(
                "PROMETHEUS providers are text-only; no tool calling",
            ));
        }
        let messages = items
            .into_iter()
            .map(|item| match item {
                Item::Text { role, text } => Ok(Message { role, text }),
                _ => Err(ApiError::unsupported(
                    "PROMETHEUS providers do not accept tool history",
                )),
            })
            .collect::<Result<Vec<_>, _>>()?;
        // The local Ollama-compatible runtime uses system, not developer messages.
        // Keep explicit developer-role messages unsupported; instructions use system semantics.
        let request = TurnRequest {
            request_id: String::new(),
            model: wire.model,
            messages,
            output_units: wire.max_output_tokens.unwrap_or(512),
        };
        return text_responses(state, request, wire.stream).await;
    }
    let adapter = model_gate(&state, &wire.model)?;
    let request = AgentRequest {
        id: String::new(),
        items,
        tools,
        choice,
        output_units: wire.max_output_tokens.unwrap_or(512),
    };
    run(state, adapter, request, wire.stream, Wire::Responses, false).await
}

#[derive(Clone, Copy)]
enum Wire {
    Chat,
    Responses,
}
fn response_object(
    id: &str,
    ts: u64,
    status: &str,
    output: Vec<Value>,
    finish: Option<Finish>,
) -> Value {
    response_object_for(n::MODEL, id, ts, status, output, finish)
}
fn response_object_for(
    model: &str,
    id: &str,
    ts: u64,
    status: &str,
    output: Vec<Value>,
    finish: Option<Finish>,
) -> Value {
    json!({"id":id,"object":"response","created_at":ts,"status":status,"model":model,"output":output,
        "error":null,"incomplete_details":if finish==Some(Finish::Length){json!({"reason":"max_output_tokens"})}else{Value::Null},
        "usage":null,"store":false,"parallel_tool_calls":false})
}
async fn text_responses(
    state: GatewayState,
    mut request: TurnRequest,
    stream: bool,
) -> Result<Response, ApiError> {
    request.validate()?;
    let (provider, turn_deadline, provenance) = state.text_provider(&request.model)?;
    let mut lease = state.claim()?;
    lease.record_start(&request.model, stream, provenance);
    let turn_id = lease.id.clone();
    request.request_id = turn_id.clone();
    let id = format!("resp_{}", Uuid::new_v4().simple());
    let model = request.model.clone();
    let ts = created();
    let cancel = lease.cancellation.clone();
    let deadline = Instant::now() + turn_deadline;
    let mut upstream = provider.start(request, cancel.clone());
    let finish_response = |finish: FinishReason| match finish {
        FinishReason::Stop => Finish::Stop,
        FinishReason::Length => Finish::Length,
    };
    if !stream {
        let mut contract = EventContract::default();
        let mut text = String::new();
        while let Some(event) = next_event(&mut upstream, &cancel, deadline).await? {
            contract.accept(&event)?;
            if let ProviderEvent::TextDelta(t) = event {
                text.push_str(&t);
            }
        }
        let finish = finish_response(contract.finish()?);
        let status = if finish == Finish::Length {
            "incomplete"
        } else {
            "completed"
        };
        let output = if text.is_empty() {
            vec![]
        } else {
            vec![message_item(&id, &text, status)]
        };
        lease.record_finish("completed");
        let mut r = Json(response_object_for(
            &model,
            &id,
            ts,
            status,
            output,
            Some(finish),
        ))
        .into_response();
        request_header(&mut r, &turn_id);
        r.headers_mut()
            .insert("x-liberty-provenance", HeaderValue::from_static(provenance));
        return Ok(r);
    }
    let events = async_stream::stream! {
        let _lease=lease;
        let mut seq=0u64;let mut contract=EventContract::default();let mut text=String::new();
        let item_id=format!("msg_{id}");
        let base=response_object_for(&model,&id,ts,"in_progress",vec![],None);
        yield Ok::<Event,Infallible>(response_event(&mut seq,"response.created",json!({"response":base})));
        yield Ok(response_event(&mut seq,"response.in_progress",json!({"response":base})));
        let failure=loop {
            match next_event(&mut upstream,&cancel,deadline).await{
                Err(e)=>break Some(e),
                Ok(Some(event))=>{
                    if let Err(e)=contract.accept(&event){break Some(e);}
                    if let ProviderEvent::TextDelta(t)=event{
                        if text.is_empty(){
                            yield Ok(response_event(&mut seq,"response.output_item.added",json!({"output_index":0,"item":{"type":"message","id":item_id,"role":"assistant","status":"in_progress","content":[]}})));
                            yield Ok(response_event(&mut seq,"response.content_part.added",json!({"item_id":item_id,"output_index":0,"content_index":0,"part":{"type":"output_text","text":"","annotations":[],"logprobs":[]}})));
                        }
                        text.push_str(&t);
                        yield Ok(response_event(&mut seq,"response.output_text.delta",json!({"item_id":item_id,"output_index":0,"content_index":0,"delta":t,"logprobs":[]})));
                    }
                }
                Ok(None)=>{
                    let finish=match contract.finish(){Ok(f)=>finish_response(f),Err(e)=>break Some(e)};
                    let (kind,status)=if finish==Finish::Length{("response.incomplete","incomplete")}else{("response.completed","completed")};
                    let mut output=vec![];
                    if !text.is_empty(){
                        yield Ok(response_event(&mut seq,"response.output_text.done",json!({"item_id":item_id,"output_index":0,"content_index":0,"text":text,"logprobs":[]})));
                        yield Ok(response_event(&mut seq,"response.content_part.done",json!({"item_id":item_id,"output_index":0,"content_index":0,"part":{"type":"output_text","text":text,"annotations":[],"logprobs":[]}})));
                        let item=message_item(&id,&text,status);output.push(item.clone());
                        yield Ok(response_event(&mut seq,"response.output_item.done",json!({"output_index":0,"item":item})));
                    }
                    if cancel.is_cancelled(){break Some(CoreError::Cancelled);}
                    if Instant::now()>=deadline{break Some(CoreError::Deadline);}
                    yield Ok(response_event(&mut seq,kind,json!({"response":response_object_for(&model,&id,ts,status,output,Some(finish))})));
                    break None;
                }
            }
        };
        if let Some(e)=failure{_lease.record_finish(if matches!(e, CoreError::Cancelled) { "cancelled" } else { "error" });let e=ApiError::from(e);yield Ok(response_event(&mut seq,"error",json!({"code":e.code,"message":e.message,"param":null})));} else {_lease.record_finish("completed");}
    };
    let mut r = Sse::new(events)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(5))
                .text("liberty-heartbeat"),
        )
        .into_response();
    request_header(&mut r, &turn_id);
    r.headers_mut()
        .insert("x-liberty-provenance", HeaderValue::from_static(provenance));
    Ok(r)
}
fn message_item(id: &str, text: &str, status: &str) -> Value {
    json!({"type":"message","id":format!("msg_{id}"),"role":"assistant","status":status,
        "content":[{"type":"output_text","text":text,"annotations":[],"logprobs":[]}]})
}
fn function_item(id: &str, call: &Call, args: &str, status: &str) -> Value {
    json!({"type":"function_call","id":format!("fc_{id}"),"call_id":call.id,"name":call.function.name,"arguments":args,"status":status})
}
fn output(id: &str, contract: &Contract<'_>, finish: Finish) -> Vec<Value> {
    if let Some(call) = &contract.call {
        vec![function_item(
            id,
            call,
            &call.function.arguments,
            "completed",
        )]
    } else if !contract.text.is_empty() {
        vec![message_item(
            id,
            &contract.text,
            if finish == Finish::Length {
                "incomplete"
            } else {
                "completed"
            },
        )]
    } else {
        vec![]
    }
}
fn chat_chunk(id: &str, ts: u64, delta: Value, finish: Option<Finish>) -> Event {
    Event::default().data(json!({"id":id,"object":"chat.completion.chunk","created":ts,"model":n::MODEL,"choices":[{"index":0,"delta":delta,"finish_reason":finish.map(Finish::chat)}]}).to_string())
}
fn response_event(sequence: &mut u64, kind: &str, mut value: Value) -> Event {
    value["type"] = json!(kind);
    value["sequence_number"] = json!(*sequence);
    *sequence += 1;
    Event::default().event(kind).data(value.to_string())
}
async fn next(
    stream: &mut n::AgentStream,
    cancel: &CancellationToken,
    deadline: Instant,
) -> Result<Option<n::Event>, CoreError> {
    tokio::select! { biased; _=cancel.cancelled()=>Err(CoreError::Cancelled),_=tokio::time::sleep_until(deadline)=>Err(CoreError::Deadline),v=stream.next()=>v.transpose() }
}
async fn run(
    state: GatewayState,
    adapter: Arc<dyn n::Adapter>,
    mut request: AgentRequest,
    stream: bool,
    wire: Wire,
    include_usage: bool,
) -> Result<Response, ApiError> {
    request.validate()?;
    let mut lease = state.claim()?;
    lease.record_start(n::MODEL, stream, "deterministic_fixture");
    request.id = Uuid::new_v4().simple().to_string();
    let id = match wire {
        Wire::Chat => lease.id.clone(),
        Wire::Responses => format!("resp_{}", request.id),
    };
    let turn_id = lease.id.clone();
    let cancellation = lease.cancellation.clone();
    let deadline = Instant::now() + state.deadline;
    let ts = created();
    let mut upstream = adapter.start(request.clone(), cancellation.clone());
    if !stream {
        let mut contract = Contract::new(&request);
        while let Some(event) = next(&mut upstream, &cancellation, deadline).await? {
            contract.accept(&event)?;
        }
        let finish = contract.finish()?;
        let value = match wire {
            Wire::Chat => {
                let message = if let Some(c) = contract.call {
                    json!({"role":"assistant","content":null,"tool_calls":[c]})
                } else {
                    json!({"role":"assistant","content":contract.text})
                };
                json!({"id":id,"object":"chat.completion","created":ts,"model":n::MODEL,"choices":[{"index":0,"message":message,"finish_reason":finish.chat()}],"usage":null})
            }
            Wire::Responses => response_object(
                &id,
                ts,
                if finish == Finish::Length {
                    "incomplete"
                } else {
                    "completed"
                },
                output(&id, &contract, finish),
                Some(finish),
            ),
        };
        let mut response = Json(value).into_response();
        lease.record_finish("completed");
        request_header(&mut response, &turn_id);
        return Ok(response);
    }
    let events = async_stream::stream! {
        let _lease=lease;
        let mut contract=Contract::new(&request);
        let mut seq=0u64;let mut text_started=false;
        match wire {
            Wire::Chat=>yield Ok::<Event,Infallible>(chat_chunk(&id,ts,json!({"role":"assistant"}),None)),
            Wire::Responses=>{
                let base=response_object(&id,ts,"in_progress",vec![],None);
                yield Ok(response_event(&mut seq,"response.created",json!({"response":base})));
                yield Ok(response_event(&mut seq,"response.in_progress",json!({"response":base})));
            }
        }
        let failure='upstream: loop {
            match next(&mut upstream,&cancellation,deadline).await {
                Err(e)=>break Some(e),
                Ok(Some(event))=>{
                    if let Err(e)=contract.accept(&event){break Some(e);}
                    match (wire,event) {
                        (Wire::Chat,n::Event::Text(t))=>yield Ok(chat_chunk(&id,ts,json!({"content":t}),None)),
                        (Wire::Responses,n::Event::Text(t))=>{
                            let item_id=format!("msg_{id}");
                            if !text_started {
                                text_started=true;
                                yield Ok(response_event(&mut seq,"response.output_item.added",json!({"output_index":0,"item":{"type":"message","id":item_id,"role":"assistant","status":"in_progress","content":[]}})));
                                yield Ok(response_event(&mut seq,"response.content_part.added",json!({"item_id":item_id,"output_index":0,"content_index":0,"part":{"type":"output_text","text":"","annotations":[],"logprobs":[]}})));
                            }
                            yield Ok(response_event(&mut seq,"response.output_text.delta",json!({"item_id":item_id,"output_index":0,"content_index":0,"delta":t,"logprobs":[]})));
                        }
                        // Calls are withheld until the upstream terminal and EOF have been validated.
                        _=>{}
                    }
                }
                Ok(None)=>{
                    let finish=match contract.finish(){Ok(f)=>f,Err(e)=>break Some(e)};
                    // Recheck after every suspension in the final call serialization. A client
                    // may cancel while consuming argument fragments; partial calls are not success.
                    macro_rules! check_live {
                        ($label:lifetime) => {
                            if cancellation.is_cancelled() { break $label Some(CoreError::Cancelled); }
                            if Instant::now() >= deadline { break $label Some(CoreError::Deadline); }
                        };
                    }
                    match wire {
                        Wire::Chat=>{
                            if let Some(c)=&contract.call {
                                yield Ok(chat_chunk(&id,ts,json!({"tool_calls":[{"index":0,"id":c.id,"type":"function","function":{"name":c.function.name,"arguments":""}}]}),None));
                                for part in c.function.arguments.chars().collect::<Vec<_>>().chunks(12) {
                                    check_live!('upstream);
                                    let delta:String=part.iter().collect();
                                    yield Ok(chat_chunk(&id,ts,json!({"tool_calls":[{"index":0,"function":{"arguments":delta}}]}),None));
                                }
                            }
                            check_live!('upstream);
                            yield Ok(chat_chunk(&id,ts,json!({}),Some(finish)));
                            if include_usage { yield Ok(Event::default().data(json!({"id":id,"object":"chat.completion.chunk","created":ts,"model":n::MODEL,"choices":[],"usage":null}).to_string())); }
                            check_live!('upstream);
                            yield Ok(Event::default().data("[DONE]"));
                        }
                        Wire::Responses=>{
                            let out=output(&id,&contract,finish);
                            if let Some(c)=&contract.call {
                                let item_id=format!("fc_{id}");
                                yield Ok(response_event(&mut seq,"response.output_item.added",json!({"output_index":0,"item":function_item(&id,c,"","in_progress")})));
                                for part in c.function.arguments.chars().collect::<Vec<_>>().chunks(12) {
                                    check_live!('upstream);
                                    let delta:String=part.iter().collect();
                                    yield Ok(response_event(&mut seq,"response.function_call_arguments.delta",json!({"item_id":item_id,"output_index":0,"delta":delta})));
                                }
                                check_live!('upstream);
                                yield Ok(response_event(&mut seq,"response.function_call_arguments.done",json!({"item_id":item_id,"output_index":0,"arguments":c.function.arguments,"name":c.function.name})));
                            } else if text_started {
                                let item_id=format!("msg_{id}");
                                yield Ok(response_event(&mut seq,"response.output_text.done",json!({"item_id":item_id,"output_index":0,"content_index":0,"text":contract.text,"logprobs":[]})));
                                yield Ok(response_event(&mut seq,"response.content_part.done",json!({"item_id":item_id,"output_index":0,"content_index":0,"part":{"type":"output_text","text":contract.text,"annotations":[],"logprobs":[]}})));
                            }
                            check_live!('upstream);
                            if let Some(item)=out.first() {yield Ok(response_event(&mut seq,"response.output_item.done",json!({"output_index":0,"item":item})));}
                            check_live!('upstream);
                            let (kind,status)=if finish==Finish::Length{("response.incomplete","incomplete")}else{("response.completed","completed")};
                            yield Ok(response_event(&mut seq,kind,json!({"response":response_object(&id,ts,status,out,Some(finish))})));
                        }
                    }
                    break None;
                }
            }
        };
        if let Some(e)=failure {
            _lease.record_finish(if matches!(e, CoreError::Cancelled) { "cancelled" } else { "error" });
            let err=ApiError::from(e);
            match wire {
                Wire::Chat=>yield Ok(Event::default().data(err.payload().to_string())),
                Wire::Responses=>yield Ok(response_event(&mut seq,"error",json!({"code":err.code,"message":err.message,"param":null}))),
            }
        } else {
            _lease.record_finish("completed");
        }
    };
    let mut response = Sse::new(events)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(5))
                .text("liberty-heartbeat"),
        )
        .into_response();
    request_header(&mut response, &turn_id);
    Ok(response)
}
