use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use http_body_util::BodyExt;
use liberty_gateway::{GatewayState, json_body, router};
use serde_json::{Value, json};
use tower::ServiceExt;

const CLIENT: &str = "client_token_123456789012345678901234";
const OPERATOR: &str = "op_token_1234567890123456789012345678";

fn app() -> axum::Router {
    let state = GatewayState::new(CLIENT.into(), 8787)
        .unwrap()
        .with_handoff(OPERATOR.into())
        .unwrap();
    router(state)
}

async fn wait_for_one_handoff(app: &axum::Router) -> String {
    for _ in 0..100 {
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/v1/liberty/handoffs")
                    .header(header::HOST, "127.0.0.1:8787")
                    .header(header::AUTHORIZATION, format!("Bearer {OPERATOR}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let bytes = r.into_body().collect().await.unwrap().to_bytes();
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        if let Some(id) = v["handoffs"][0]["id"].as_str() {
            return id.to_string();
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("handoff did not appear in queue");
}

#[tokio::test]
async fn opencode_tool_call_translation_nonstream_and_tool_result_turn() {
    let router = app();
    let r_client = router.clone();
    let req_body = json!({
        "model": "liberty/manual-handoff-v1",
        "messages": [{"role": "user", "content": "Inspect py/calc.py"}],
        "tools": [{
            "type": "function",
            "function": {
                "name": "read",
                "description": "Read a workspace file",
                "parameters": {
                    "type": "object",
                    "properties": {"filePath": {"type": "string"}},
                    "required": ["filePath"],
                    "additionalProperties": false
                }
            }
        }],
        "tool_choice": "auto",
        "temperature": 0.2,
        "stream": false
    });

    let task = tokio::spawn(async move {
        r_client
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/chat/completions")
                    .header(header::HOST, "127.0.0.1:8787")
                    .header(header::AUTHORIZATION, format!("Bearer {CLIENT}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(json_body(&req_body))
                    .unwrap(),
            )
            .await
            .unwrap()
    });

    let id = wait_for_one_handoff(&router).await;
    let rev = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/v1/liberty/handoffs/{id}/review"))
                .header(header::HOST, "127.0.0.1:8787")
                .header(header::AUTHORIZATION, format!("Bearer {OPERATOR}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let rev_bytes = rev.into_body().collect().await.unwrap().to_bytes();
    let rev_json: Value = serde_json::from_slice(&rev_bytes).unwrap();
    let prompt_dump = rev_json["messages"].to_string();
    assert!(prompt_dump.contains("liberty_tool_call"));
    assert!(prompt_dump.contains("filePath"));

    let submit_reply = "```json\n{\"liberty_tool_call\":{\"name\":\"read\",\"arguments\":{\"filePath\":\"py/calc.py\"}}}\n```";
    let sub = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/v1/liberty/handoffs/{id}/submit"))
                .header(header::HOST, "127.0.0.1:8787")
                .header(header::AUTHORIZATION, format!("Bearer {OPERATOR}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(json_body(&json!({"text": submit_reply, "confirmed": true})))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sub.status(), StatusCode::OK);

    let res = task.await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers()
            .get("x-liberty-tool-mode")
            .and_then(|v| v.to_str().ok()),
        Some("human_translated_proposal")
    );
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(
        v["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
        "read"
    );
    let call_id = v["choices"][0]["message"]["tool_calls"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Turn 2: replay assistant tool_calls + role=tool result
    let r2_client = router.clone();
    let turn2 = json!({
        "model": "liberty/manual-handoff-v1",
        "messages": [
            {"role": "user", "content": "Inspect py/calc.py"},
            {"role": "assistant", "content": null, "tool_calls": v["choices"][0]["message"]["tool_calls"]},
            {"role": "tool", "tool_call_id": call_id, "name": "read", "content": "def calculate_discount(p, d): return p + p*d/100"}
        ],
        "stream": true
    });
    let t2 = tokio::spawn(async move {
        let resp = r2_client
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/chat/completions")
                    .header(header::HOST, "127.0.0.1:8787")
                    .header(header::AUTHORIZATION, format!("Bearer {CLIENT}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(json_body(&turn2))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let raw = String::from_utf8(
            resp.into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .to_vec(),
        )
        .unwrap();
        (status, raw)
    });
    let id2 = wait_for_one_handoff(&router).await;
    let _ = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/v1/liberty/handoffs/{id2}/review"))
                .header(header::HOST, "127.0.0.1:8787")
                .header(header::AUTHORIZATION, format!("Bearer {OPERATOR}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let _ = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/v1/liberty/handoffs/{id2}/submit"))
                .header(header::HOST, "127.0.0.1:8787")
                .header(header::AUTHORIZATION, format!("Bearer {OPERATOR}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(json_body(
                    &json!({"text": "Subtract instead of adding.", "confirmed": true}),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let (status2, raw) = t2.await.unwrap();
    assert_eq!(status2, StatusCode::OK);
    assert!(raw.contains("Subtract instead of adding."));
    assert!(raw.contains("[DONE]"));
}

#[tokio::test]
async fn undeclared_or_missing_required_tool_proposal_rejected() {
    let router = app();
    let r_client = router.clone();
    let body = json!({
        "model": "liberty/manual-handoff-v1",
        "messages": [{"role": "user", "content": "test"}],
        "tools": [{
            "type": "function",
            "function": {
                "name": "read",
                "parameters": {"type": "object", "properties": {"filePath": {"type": "string"}}, "required": ["filePath"]}
            }
        }],
        "stream": false
    });
    let task = tokio::spawn(async move {
        r_client
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/chat/completions")
                    .header(header::HOST, "127.0.0.1:8787")
                    .header(header::AUTHORIZATION, format!("Bearer {CLIENT}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(json_body(&body))
                    .unwrap(),
            )
            .await
            .unwrap()
    });
    let id = wait_for_one_handoff(&router).await;
    let _ = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/v1/liberty/handoffs/{id}/review"))
                .header(header::HOST, "127.0.0.1:8787")
                .header(header::AUTHORIZATION, format!("Bearer {OPERATOR}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let _ = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/v1/liberty/handoffs/{id}/submit"))
                .header(header::HOST, "127.0.0.1:8787")
                .header(header::AUTHORIZATION, format!("Bearer {OPERATOR}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(json_body(&json!({
                    "text": r#"{"liberty_tool_call":{"name":"shell_exec","arguments":{"cmd":"whoami"}}}"#,
                    "confirmed": true
                })))
                .unwrap(),
        )
        .await
        .unwrap();
    let res = task.await.unwrap();
    assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
}
