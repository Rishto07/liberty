use axum::{
    body::Body,
    http::{Request, StatusCode, header},
    response::Response,
};
use futures_util::stream;
use http_body_util::BodyExt;
use liberty_core::{
    CoreError, MockAdapter,
    nexus::{self as n, Call, Event, Finish, Function},
};
use liberty_gateway::{GatewayState, router};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

const TOKEN: &str = "nexus_fixture_credential_not_a_real_secret_123456789";
fn state() -> GatewayState {
    GatewayState::with_adapter(
        TOKEN.into(),
        8787,
        Arc::new(MockAdapter::new(Duration::ZERO)),
        4,
        Duration::from_millis(250),
    )
    .unwrap()
    .with_nexus(Arc::new(n::Fixture {
        delay: Duration::ZERO,
    }))
}
fn req(path: &str, method: &str, body: Option<&Value>, auth: bool) -> Request<Body> {
    let mut r = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "127.0.0.1:8787");
    if auth {
        r = r.header(header::AUTHORIZATION, format!("Bearer {TOKEN}"));
    }
    if let Some(b) = body {
        r.header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(b.to_string()))
            .unwrap()
    } else {
        r.body(Body::empty()).unwrap()
    }
}
async fn send(s: &GatewayState, path: &str, body: Value) -> Response {
    router(s.clone())
        .oneshot(req(path, "POST", Some(&body), true))
        .await
        .unwrap()
}
async fn value(r: Response) -> Value {
    serde_json::from_slice(&r.into_body().collect().await.unwrap().to_bytes()).unwrap()
}
async fn stream_frames(r: Response) -> (Vec<Value>, usize) {
    assert_eq!(r.status(), 200);
    let raw =
        String::from_utf8(r.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    let mut frames = Vec::new();
    let mut done = 0;
    for l in raw.lines().filter_map(|l| l.strip_prefix("data: ")) {
        if l == "[DONE]" {
            done += 1
        } else {
            frames.push(serde_json::from_str(l).unwrap());
        }
    }
    (frames, done)
}
fn tool(name: &str) -> Value {
    json!({"name":name,"parameters":n::fixture_schema(name).unwrap(),"strict":true})
}
fn ctool(name: &str) -> Value {
    json!({"type":"function","function":tool(name)})
}
fn rtool(name: &str) -> Value {
    let mut t = tool(name);
    t["type"] = json!("function");
    t
}
fn chat(stream: bool) -> Value {
    json!({"model":n::MODEL,"messages":[{"role":"user","content":"Inspect the fixture"}],"tools":[ctool(n::READ),ctool(n::TEST)],"stream":stream,"parallel_tool_calls":false})
}
fn responses(stream: bool) -> Value {
    json!({"model":n::MODEL,"input":[{"role":"user","content":[{"type":"input_text","text":"Inspect the fixture"}]}],"tools":[rtool(n::READ),rtool(n::TEST)],"stream":stream,"store":false,"parallel_tool_calls":false})
}
async fn reject(s: &GatewayState, path: &str, v: Value, status: StatusCode) {
    let r = send(s, path, v).await;
    assert_eq!(r.status(), status);
    assert!(value(r).await["error"]["code"].is_string());
    assert_eq!(s.active_turns(), 0);
}
const CHAT: &str = "/v1/chat/completions";
const RESP: &str = "/v1/responses";

#[tokio::test]
async fn production_registry_contains_two_fixtures_only() {
    let s = GatewayState::new(TOKEN.into(), 8787).unwrap();
    let r = router(s.clone())
        .oneshot(req("/v1/models", "GET", None, true))
        .await
        .unwrap();
    let j = value(r).await;
    assert_eq!(j["data"].as_array().unwrap().len(), 2);
    assert_eq!(j["data"][1]["id"], n::MODEL);
    let r = router(s)
        .oneshot(req("/v1/liberty/providers", "GET", None, true))
        .await
        .unwrap();
    let j = value(r).await;
    let p = j["providers"].as_array().unwrap();
    assert_eq!(p.len(), 9);
    assert_eq!(p.iter().filter(|p| p["enabled"] == true).count(), 2);
    assert_eq!(p.last().unwrap()["simulated_tool_calls"], true);
    assert_eq!(p.last().unwrap()["native_tools"], false);
}
#[tokio::test]
async fn responses_auth_required() {
    let s = state();
    let r = router(s)
        .oneshot(req(RESP, "POST", Some(&responses(false)), false))
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
}
#[tokio::test]
async fn chat_two_tool_rounds_then_text() {
    let s = state();
    let mut body = chat(false);
    for name in [n::READ, n::TEST] {
        let r = send(&s, CHAT, body.clone()).await;
        assert_eq!(r.status(), 200);
        let j = value(r).await;
        assert_eq!(j["usage"], Value::Null);
        let c = &j["choices"][0];
        assert_eq!(c["finish_reason"], "tool_calls");
        let call = &c["message"]["tool_calls"][0];
        assert_eq!(call["function"]["name"], name);
        body["messages"]
            .as_array_mut()
            .unwrap()
            .push(c["message"].clone());
        body["messages"].as_array_mut().unwrap().push(
            json!({"role":"tool","tool_call_id":call["id"],"content":"client fixture result"}),
        );
    }
    let j = value(send(&s, CHAT, body).await).await;
    assert_eq!(j["choices"][0]["finish_reason"], "stop");
    assert!(
        j["choices"][0]["message"]["content"]
            .as_str()
            .unwrap()
            .contains("client-supplied")
    );
    assert_eq!(s.active_turns(), 0);
}
#[tokio::test]
async fn responses_stateless_two_tool_rounds_then_text() {
    let s = state();
    let mut body = responses(false);
    for name in [n::READ, n::TEST] {
        let r = send(&s, RESP, body.clone()).await;
        assert_eq!(r.status(), 200);
        let j = value(r).await;
        assert_eq!(j["status"], "completed");
        assert_eq!(j["usage"], Value::Null);
        let item = &j["output"][0];
        assert_eq!(item["type"], "function_call");
        assert_eq!(item["name"], name);
        body["input"].as_array_mut().unwrap().push(item.clone());
        body["input"].as_array_mut().unwrap().push(json!({"type":"function_call_output","call_id":item["call_id"],"output":"client fixture result"}));
    }
    let j = value(send(&s, RESP, body).await).await;
    assert_eq!(j["status"], "completed");
    assert_eq!(j["output"][0]["type"], "message");
    assert!(
        j["output"][0]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("client-supplied")
    );
}
#[tokio::test]
async fn chat_stream_reassembles_tool_arguments() {
    let s = state();
    let (f, done) = stream_frames(send(&s, CHAT, chat(true)).await).await;
    assert_eq!(done, 1);
    assert_eq!(f[0]["choices"][0]["delta"]["role"], "assistant");
    assert_eq!(
        f[1]["choices"][0]["delta"]["tool_calls"][0]["function"]["name"],
        n::READ
    );
    let args = f
        .iter()
        .filter_map(|v| v["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"].as_str())
        .collect::<String>();
    assert_eq!(
        serde_json::from_str::<Value>(&args).unwrap(),
        json!({"path":"src/math.js"})
    );
    assert_eq!(
        f.last().unwrap()["choices"][0]["finish_reason"],
        "tool_calls"
    );
}
#[tokio::test]
async fn requested_chat_usage_is_explicitly_unknown() {
    let s = state();
    let mut body = chat(true);
    body["stream_options"] = json!({"include_usage":true});
    let (frames, done) = stream_frames(send(&s, CHAT, body).await).await;
    assert_eq!(done, 1);
    let last = frames.last().unwrap();
    assert_eq!(last["choices"], json!([]));
    assert_eq!(last["usage"], Value::Null);
}
#[tokio::test]
async fn responses_stream_order_matches_output() {
    let s = state();
    let (f, done) = stream_frames(send(&s, RESP, responses(true)).await).await;
    assert_eq!(done, 0);
    for (i, event) in f.iter().enumerate() {
        assert_eq!(event["sequence_number"], i);
    }
    assert_eq!(f[0]["type"], "response.created");
    assert_eq!(f[1]["type"], "response.in_progress");
    assert_eq!(f[2]["type"], "response.output_item.added");
    let args = f
        .iter()
        .filter(|v| v["type"] == "response.function_call_arguments.delta")
        .map(|v| v["delta"].as_str().unwrap())
        .collect::<String>();
    assert_eq!(
        serde_json::from_str::<Value>(&args).unwrap(),
        json!({"path":"src/math.js"})
    );
    let end = f.last().unwrap();
    assert_eq!(end["type"], "response.completed");
    assert_eq!(end["response"]["output"][0]["arguments"], args);
}
#[tokio::test]
async fn responses_text_stream_matches_final_item() {
    let s = state();
    let mut b = responses(true);
    b["tool_choice"] = json!("none");
    let (f, done) = stream_frames(send(&s, RESP, b).await).await;
    assert_eq!(done, 0);
    let text = f
        .iter()
        .filter(|v| v["type"] == "response.output_text.delta")
        .map(|v| v["delta"].as_str().unwrap())
        .collect::<String>();
    assert!(text.starts_with("[LIBERTY NEXUS fixture]"));
    let last = f.last().unwrap();
    assert_eq!(last["type"], "response.completed");
    assert_eq!(last["response"]["output"][0]["content"][0]["text"], text);
    assert!(f.iter().any(|v| v["type"] == "response.content_part.done"));
}
#[tokio::test]
async fn named_choice_and_required() {
    let s = state();
    let mut b = chat(false);
    b["tool_choice"] = json!({"type":"function","function":{"name":n::TEST}});
    let j = value(send(&s, CHAT, b).await).await;
    assert_eq!(
        j["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
        n::TEST
    );
    let mut b = responses(false);
    b["tool_choice"] = json!("required");
    let j = value(send(&s, RESP, b).await).await;
    assert_eq!(j["output"][0]["name"], n::READ);
}
#[tokio::test]
async fn forced_unknown_and_undeclared_tool_denied() {
    let s = state();
    let mut b = chat(false);
    b["tool_choice"] = json!({"type":"function","function":{"name":"shell"}});
    reject(&s, CHAT, b, StatusCode::BAD_REQUEST).await;
    let mut b = responses(false);
    b["tools"] = json!([]);
    b["tool_choice"] = json!("required");
    reject(&s, RESP, b, StatusCode::BAD_REQUEST).await;
}
#[tokio::test]
async fn arbitrary_tool_declared_but_not_selected() {
    let s = state();
    let mut b = chat(false);
    b["tools"] =
        json!([{"type":"function","function":{"name":"shell","parameters":{"type":"object"}}}]);
    let j = value(send(&s, CHAT, b).await).await;
    assert_eq!(j["choices"][0]["finish_reason"], "stop");
    assert!(j["choices"][0]["message"]["tool_calls"].is_null());
}
#[tokio::test]
async fn duplicate_and_wrong_fixture_schemas_rejected() {
    let s = state();
    let mut b = chat(false);
    b["tools"] = json!([ctool(n::READ), ctool(n::READ)]);
    reject(&s, CHAT, b, StatusCode::BAD_REQUEST).await;
    let mut b = responses(false);
    b["tools"][0]["parameters"]["additionalProperties"] = json!(true);
    reject(&s, RESP, b, StatusCode::BAD_REQUEST).await;
}
#[tokio::test]
async fn orphan_tool_result_rejected_both_protocols() {
    let s = state();
    let mut b = chat(false);
    b["messages"]
        .as_array_mut()
        .unwrap()
        .push(json!({"role":"tool","tool_call_id":"call_forged","content":"ok"}));
    reject(&s, CHAT, b, StatusCode::BAD_REQUEST).await;
    let mut b = responses(false);
    b["input"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"function_call_output","call_id":"call_forged","output":"ok"}));
    reject(&s, RESP, b, StatusCode::BAD_REQUEST).await;
}
#[tokio::test]
async fn unresolved_duplicate_and_wrong_call_ids_rejected() {
    let s = state();
    let mut b = chat(false);
    let j = value(send(&s, CHAT, b.clone()).await).await;
    let msg = j["choices"][0]["message"].clone();
    let id = msg["tool_calls"][0]["id"].clone();
    b["messages"].as_array_mut().unwrap().push(msg.clone());
    reject(&s, CHAT, b.clone(), StatusCode::BAD_REQUEST).await;
    let mut wrong = b.clone();
    wrong["messages"]
        .as_array_mut()
        .unwrap()
        .push(json!({"role":"tool","tool_call_id":"wrong","content":"fake"}));
    reject(&s, CHAT, wrong, StatusCode::BAD_REQUEST).await;
    b["messages"]
        .as_array_mut()
        .unwrap()
        .push(json!({"role":"tool","tool_call_id":id,"content":"ok"}));
    let mut dup = b.clone();
    dup["messages"].as_array_mut().unwrap().push(msg);
    reject(&s, CHAT, dup, StatusCode::BAD_REQUEST).await;
    b["messages"]
        .as_array_mut()
        .unwrap()
        .push(json!({"role":"tool","tool_call_id":id,"content":"replayed"}));
    reject(&s, CHAT, b, StatusCode::BAD_REQUEST).await;
}
#[tokio::test]
async fn pending_calls_cannot_be_interrupted_by_message() {
    let s = state();
    let mut b = responses(false);
    let j = value(send(&s, RESP, b.clone()).await).await;
    b["input"]
        .as_array_mut()
        .unwrap()
        .push(j["output"][0].clone());
    b["input"]
        .as_array_mut()
        .unwrap()
        .push(json!({"role":"user","content":"skip result"}));
    reject(&s, RESP, b, StatusCode::BAD_REQUEST).await;
}
#[tokio::test]
async fn responses_storage_previous_id_and_unsupported_features_denied() {
    let s = state();
    for (field, val) in [
        ("store", json!(true)),
        ("previous_response_id", json!("resp_x")),
        ("parallel_tool_calls", json!(true)),
        ("text", json!({"format":{"type":"json_schema"}})),
        ("temperature", json!(1.0)),
    ] {
        let mut b = responses(false);
        b[field] = val;
        reject(&s, RESP, b, StatusCode::BAD_REQUEST).await;
    }
}
#[tokio::test]
async fn responses_disabled_and_unknown_models_denied() {
    let s = state();
    let mut b = responses(false);
    b["model"] = json!("chatgpt-web");
    reject(&s, RESP, b, StatusCode::FORBIDDEN).await;
    let mut b = responses(false);
    b["model"] = json!("never-exists");
    reject(&s, RESP, b, StatusCode::NOT_FOUND).await;
    let mut b = responses(false);
    b["model"] = json!(liberty_core::MOCK_MODEL);
    reject(&s, RESP, b, StatusCode::BAD_REQUEST).await;
}
#[tokio::test]
async fn tiny_budget_returns_incomplete_without_call() {
    let s = state();
    let mut b = responses(true);
    b["max_output_tokens"] = json!(1);
    let (f, done) = stream_frames(send(&s, RESP, b).await).await;
    assert_eq!(done, 0);
    let last = f.last().unwrap();
    assert_eq!(last["type"], "response.incomplete");
    assert_eq!(last["response"]["output"], json!([]));
    assert!(!f.iter().any(|v| v["type"] == "response.output_item.added"));
}
#[tokio::test]
async fn oversized_history_and_duplicate_wire_model_rejected() {
    let s = state();
    let mut b = chat(false);
    b["messages"][0]["content"] = json!("x".repeat(65537));
    reject(&s, CHAT, b, StatusCode::BAD_REQUEST).await;
    let raw = format!(
        r#"{{"model":"{}","model":"{}","messages":[{{"role":"user","content":"hi"}}]}}"#,
        n::MODEL,
        n::MODEL
    );
    let r = Request::builder()
        .method("POST")
        .uri(CHAT)
        .header(header::HOST, "127.0.0.1:8787")
        .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(raw))
        .unwrap();
    assert_eq!(router(s).oneshot(r).await.unwrap().status(), 400);
}

struct Fault(Option<Vec<Result<Event, CoreError>>>);
impl n::Adapter for Fault {
    fn start(&self, _: n::Request, _: CancellationToken) -> n::AgentStream {
        match &self.0 {
            Some(v) => Box::pin(stream::iter(v.clone())),
            None => Box::pin(stream::pending()),
        }
    }
}
fn call(name: &str, args: &str) -> Event {
    Event::Call(Call {
        id: "call_test".into(),
        kind: "function".into(),
        function: Function {
            name: name.into(),
            arguments: args.into(),
        },
    })
}
fn fault(events: Option<Vec<Result<Event, CoreError>>>) -> GatewayState {
    state().with_nexus(Arc::new(Fault(events)))
}
#[tokio::test]
async fn forged_provider_call_never_emitted() {
    let s = fault(Some(vec![
        Ok(call("shell", "{}")),
        Ok(Event::Finished(Finish::ToolCalls)),
    ]));
    let (f, done) = stream_frames(send(&s, CHAT, chat(true)).await).await;
    assert_eq!(done, 0);
    assert_eq!(
        f.last().unwrap()["error"]["code"],
        "provider_protocol_error"
    );
    assert!(
        !f.iter()
            .any(|v| v["choices"][0]["delta"]["tool_calls"].is_array())
    );
}
#[tokio::test]
async fn duplicate_json_keys_in_provider_arguments_rejected() {
    let s = fault(Some(vec![
        Ok(call(n::READ, r#"{"path":"wrong","path":"src/math.js"}"#)),
        Ok(Event::Finished(Finish::ToolCalls)),
    ]));
    reject(&s, CHAT, chat(false), StatusCode::BAD_GATEWAY).await;
}
#[tokio::test]
async fn valid_call_without_terminal_withheld() {
    let s = fault(Some(vec![Ok(call(n::READ, r#"{"path":"src/math.js"}"#))]));
    let (f, done) = stream_frames(send(&s, RESP, responses(true)).await).await;
    assert_eq!(done, 0);
    assert_eq!(f.last().unwrap()["type"], "error");
    assert!(!f.iter().any(|v| v["type"] == "response.output_item.added"));
}
#[tokio::test]
async fn duplicate_terminal_withholds_call() {
    let s = fault(Some(vec![
        Ok(call(n::READ, r#"{"path":"src/math.js"}"#)),
        Ok(Event::Finished(Finish::ToolCalls)),
        Ok(Event::Finished(Finish::ToolCalls)),
    ]));
    let (f, done) = stream_frames(send(&s, CHAT, chat(true)).await).await;
    assert_eq!(done, 0);
    assert!(
        !f.iter()
            .any(|v| v["choices"][0]["delta"]["tool_calls"].is_array())
    );
}
#[tokio::test]
async fn no_tool_call_when_choice_none_even_if_provider_bad() {
    let s = fault(Some(vec![
        Ok(call(n::READ, r#"{"path":"src/math.js"}"#)),
        Ok(Event::Finished(Finish::ToolCalls)),
    ]));
    let mut b = responses(false);
    b["tool_choice"] = json!("none");
    reject(&s, RESP, b, StatusCode::BAD_GATEWAY).await;
}
#[tokio::test]
async fn response_stream_timeout_is_error_not_completed() {
    let s = fault(None);
    let (f, done) = stream_frames(send(&s, RESP, responses(true)).await).await;
    assert_eq!(done, 0);
    assert_eq!(f.last().unwrap()["code"], "turn_timeout");
    assert_eq!(s.active_turns(), 0);
}
#[tokio::test]
async fn response_stream_cancel_releases_slot_without_success() {
    let s = fault(None);
    let r = send(&s, RESP, responses(true)).await;
    let id = r.headers()["x-liberty-request-id"].to_str().unwrap();
    let cancel = router(s.clone())
        .oneshot(req(
            &format!("/v1/liberty/turns/{id}/cancel"),
            "POST",
            None,
            true,
        ))
        .await
        .unwrap();
    assert_eq!(cancel.status(), 200);
    let (f, done) = stream_frames(r).await;
    assert_eq!(done, 0);
    assert_eq!(f.last().unwrap()["code"], "turn_cancelled");
    assert_eq!(s.active_turns(), 0);
}
#[tokio::test]
async fn response_disconnect_releases_slot() {
    let s = fault(None);
    let r = send(&s, RESP, responses(true)).await;
    assert_eq!(s.active_turns(), 1);
    drop(r);
    assert_eq!(s.active_turns(), 0);
}
