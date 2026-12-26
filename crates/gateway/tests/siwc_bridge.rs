//! End-to-end integration tests for the loopback SIWC bridge in `liberty-gateway`.
use axum::{
    Json, Router,
    body::Body,
    extract::State,
    http::{Request, StatusCode, header},
    response::{
        IntoResponse, Sse,
        sse::{Event, KeepAlive},
    },
    routing::{get, post},
};
use http_body_util::BodyExt;
use liberty_gateway::{GatewayState, router};
use serde_json::{Value, json};
use std::{convert::Infallible, sync::Arc};
use tokio::{net::TcpListener, sync::Mutex};
use tower::ServiceExt;

const TEST_CLIENT_TOKEN: &str = "client_token_0123456789abcdef0123456789abcdef";
const TEST_BRIDGE_TOKEN: &str = "bridge_token_0123456789abcdef0123456789abcdef";

#[derive(Clone, Default)]
struct MockBridgeState {
    last_payload: Arc<Mutex<Option<Value>>>,
}

async fn mock_models(headers: axum::http::HeaderMap) -> impl IntoResponse {
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    if auth != Some(&format!("Bearer {TEST_BRIDGE_TOKEN}")) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "bad token"})),
        )
            .into_response();
    }
    Json(json!({
        "models": [
            {"id": "gpt-6.2-astra", "display_name": "GPT-6.2 Astra", "owned_by": "openai-siwc"}
        ]
    }))
    .into_response()
}

async fn mock_responses(
    State(st): State<MockBridgeState>,
    headers: axum::http::HeaderMap,
    Json(payload): Json<Value>,
) -> impl IntoResponse {
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    if auth != Some(&format!("Bearer {TEST_BRIDGE_TOKEN}")) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "bad token"})),
        )
            .into_response();
    }
    assert_eq!(payload["store"], json!(false));
    assert_eq!(payload["stream"], json!(true));
    assert!(payload.get("temperature").is_none());
    *st.last_payload.lock().await = Some(payload.clone());

    let wants_tool = payload
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|t| !t.is_empty())
        && !payload["input"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|i| i["type"] == "function_call_output"));

    let events: Vec<Value> = if wants_tool {
        vec![
            json!({"type": "response.created", "response": {"id": "resp_1", "status": "in_progress"}}),
            json!({
                "type": "response.output_item.added",
                "output_index": 0,
                "item": {"type": "function_call", "call_id": "call_abc", "name": "read_file", "arguments": ""}
            }),
            json!({"type": "response.function_call_arguments.delta", "output_index": 0, "delta": "{\"path\":"}),
            json!({"type": "response.function_call_arguments.delta", "output_index": 0, "delta": "\"py/calc.py\"}"}),
            json!({"type": "response.function_call_arguments.done", "output_index": 0, "arguments": "{\"path\":\"py/calc.py\"}"}),
            json!({"type": "response.completed", "response": {"id": "resp_1", "status": "completed", "output": []}}),
        ]
    } else {
        vec![
            json!({"type": "response.created", "response": {"id": "resp_2", "status": "in_progress"}}),
            json!({"type": "response.output_text.delta", "delta": "LIBERTY "}),
            json!({"type": "response.output_text.delta", "delta": "SIWC BRIDGE OK"}),
            json!({"type": "response.completed", "response": {"id": "resp_2", "status": "completed", "output": [{"type":"message","role":"assistant","content":[{"type":"output_text","text":"LIBERTY SIWC BRIDGE OK"}]}]}}),
        ]
    };

    let s = async_stream::stream! {
        for ev in events {
            let kind = ev["type"].as_str().unwrap_or("message").to_string();
            yield Ok::<Event, Infallible>(Event::default().event(kind).data(ev.to_string()));
        }
    };
    Sse::new(s).keep_alive(KeepAlive::default()).into_response()
}

async fn start_mock_bridge() -> (String, MockBridgeState) {
    let st = MockBridgeState::default();
    let app = Router::new()
        .route("/internal/siwc/models", get(mock_models))
        .route("/internal/siwc/responses", post(mock_responses))
        .with_state(st.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://127.0.0.1:{port}"), st)
}

fn authed_req(method: &str, uri: &str, body: Option<Value>) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "127.0.0.1:8787")
        .header(header::AUTHORIZATION, format!("Bearer {TEST_CLIENT_TOKEN}"));
    if body.is_some() {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
    }
    builder
        .body(match body {
            Some(v) => Body::from(v.to_string()),
            None => Body::empty(),
        })
        .unwrap()
}

#[tokio::test]
async fn siwc_bridge_models_providers_and_no_token_leak() {
    let (bridge_url, _) = start_mock_bridge().await;
    let state = GatewayState::new(TEST_CLIENT_TOKEN.into(), 8787)
        .unwrap()
        .with_siwc_bridge(bridge_url, TEST_BRIDGE_TOKEN.into())
        .await
        .unwrap();
    let app = router(state);

    let res = app
        .clone()
        .oneshot(authed_req("GET", "/v1/models", None))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body =
        String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(body.contains("gpt-6.2-astra"));
    assert!(body.contains("openai-siwc"));
    assert!(!body.contains(TEST_BRIDGE_TOKEN));

    let res = app
        .oneshot(authed_req("GET", "/v1/liberty/providers", None))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body =
        String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(body.contains("openai_siwc_plan"));
    assert!(!body.contains(TEST_BRIDGE_TOKEN));
}

#[tokio::test]
async fn siwc_bridge_chat_streaming_tools_and_tool_results() {
    let (bridge_url, mock_st) = start_mock_bridge().await;
    let state = GatewayState::new(TEST_CLIENT_TOKEN.into(), 8787)
        .unwrap()
        .with_siwc_bridge(bridge_url, TEST_BRIDGE_TOKEN.into())
        .await
        .unwrap();
    let app = router(state);

    // Turn 1: streaming chat completion with function tool definition -> tool_calls delta
    let req1 = json!({
        "model": "gpt-6.2-astra",
        "stream": true,
        "temperature": 0.4,
        "messages": [
            {"role": "system", "content": "You are a coding assistant."},
            {"role": "user", "content": "Inspect py/calc.py"}
        ],
        "tools": [{
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Read a workspace file",
                "parameters": {"type": "object", "properties": {"path": {"type": "string"}}}
            }
        }]
    });
    let res1 = app
        .clone()
        .oneshot(authed_req("POST", "/v1/chat/completions", Some(req1)))
        .await
        .unwrap();
    assert_eq!(res1.status(), StatusCode::OK);
    assert_eq!(
        res1.headers()
            .get("x-liberty-provenance")
            .and_then(|v| v.to_str().ok()),
        Some("openai_siwc_plan")
    );
    let sse1 = String::from_utf8(
        res1.into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(sse1.contains("\"name\":\"read_file\""));
    assert!(sse1.contains("call_abc"));
    assert!(sse1.contains("\"finish_reason\":\"tool_calls\""));
    assert!(sse1.contains("data: [DONE]"));

    // Turn 2: tool result fed back -> non-streaming final text response
    let req2 = json!({
        "model": "gpt-6.2-astra",
        "stream": false,
        "messages": [
            {"role": "user", "content": "Inspect py/calc.py"},
            {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_abc",
                    "type": "function",
                    "function": {"name": "read_file", "arguments": "{\"path\":\"py/calc.py\"}"}
                }]
            },
            {"role": "tool", "tool_call_id": "call_abc", "content": "return price + discount"}
        ]
    });
    let res2 = app
        .clone()
        .oneshot(authed_req("POST", "/v1/chat/completions", Some(req2)))
        .await
        .unwrap();
    assert_eq!(res2.status(), StatusCode::OK);
    let json2: Value =
        serde_json::from_slice(&res2.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(
        json2["choices"][0]["message"]["content"],
        json!("LIBERTY SIWC BRIDGE OK")
    );
    let last = mock_st.last_payload.lock().await.clone().unwrap();
    assert!(
        last["input"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["type"] == "function_call_output" && i["call_id"] == "call_abc")
    );

    // Direct /v1/responses streaming pass-through
    let req3 = json!({
        "model": "gpt-6.2-astra",
        "input": "hello",
        "stream": true
    });
    let res3 = app
        .oneshot(authed_req("POST", "/v1/responses", Some(req3)))
        .await
        .unwrap();
    assert_eq!(res3.status(), StatusCode::OK);
    assert_eq!(
        res3.headers()
            .get("x-liberty-provenance")
            .and_then(|v| v.to_str().ok()),
        Some("openai_siwc_plan")
    );
    let sse3 = String::from_utf8(
        res3.into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(sse3.contains("response.completed"));
    assert!(sse3.contains("LIBERTY "));
}
