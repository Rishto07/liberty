use axum::{
    Json, Router,
    body::Body,
    http::{Request, StatusCode, header},
    response::Response,
    routing::{get, post},
};
use http_body_util::BodyExt;
use liberty_gateway::{
    GatewayState,
    prometheus::{HANDOFF_MODEL, LOCAL_MODEL, LOCAL_TAG},
    router,
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tower::ServiceExt;

const CLIENT: &str = "prometheus_test_client_credential_not_real_12345678";
const OPERATOR: &str = "prometheus_test_operator_credential_not_real_12345678";
const CHAT: &str = "/v1/chat/completions";
const RESP: &str = "/v1/responses";
const QUEUE: &str = "/v1/liberty/handoffs";
fn default_state() -> GatewayState {
    GatewayState::new(CLIENT.into(), 8787).unwrap()
}
fn handoff() -> GatewayState {
    default_state().with_handoff(OPERATOR.into()).unwrap()
}
fn request(path: &str, method: &str, bearer: &str, body: Option<Value>) -> Request<Body> {
    let b = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "127.0.0.1:8787")
        .header(header::AUTHORIZATION, format!("Bearer {bearer}"));
    if let Some(v) = body {
        b.header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(v.to_string()))
            .unwrap()
    } else {
        b.body(Body::empty()).unwrap()
    }
}
async fn send(
    s: &GatewayState,
    path: &str,
    method: &str,
    token: &str,
    body: Option<Value>,
) -> Response {
    router(s.clone())
        .oneshot(request(path, method, token, body))
        .await
        .unwrap()
}
async fn value(r: Response) -> Value {
    serde_json::from_slice(&r.into_body().collect().await.unwrap().to_bytes()).unwrap()
}
async fn raw(r: Response) -> String {
    String::from_utf8(r.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap()
}
fn chat(model: &str, stream: bool, text: &str) -> Value {
    json!({"model":model,"messages":[{"role":"user","content":text}],"stream":stream,"max_tokens":128})
}
fn responses(model: &str, stream: bool, text: &str) -> Value {
    json!({"model":model,"input":text,"stream":stream,"store":false,"max_output_tokens":128})
}
async fn wait_pending(s: &GatewayState, count: usize) -> Vec<Value> {
    for _ in 0..100 {
        let j = value(send(s, QUEUE, "GET", OPERATOR, None).await).await;
        let records = j["handoffs"].as_array().unwrap();
        if records.len() == count {
            return records.clone();
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("handoff did not reach expected count {count}")
}
async fn review(s: &GatewayState, id: &str) -> Value {
    let r = send(s, &format!("{QUEUE}/{id}/review"), "POST", OPERATOR, None).await;
    assert_eq!(r.status(), 200);
    value(r).await
}
async fn submit(s: &GatewayState, id: &str, text: &str, confirm: bool) -> Response {
    send(
        s,
        &format!("{QUEUE}/{id}/submit"),
        "POST",
        OPERATOR,
        Some(json!({"text":text,"confirmed":confirm})),
    )
    .await
}
fn spawn_turn(
    s: &GatewayState,
    path: &'static str,
    body: Value,
) -> tokio::task::JoinHandle<(StatusCode, String, String)> {
    let s = s.clone();
    tokio::spawn(async move {
        let r = send(&s, path, "POST", CLIENT, Some(body)).await;
        let status = r.status();
        let provenance = r
            .headers()
            .get("x-liberty-provenance")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        (status, provenance, raw(r).await)
    })
}
async fn completed(
    task: tokio::task::JoinHandle<(StatusCode, String, String)>,
) -> (StatusCode, String, String) {
    tokio::time::timeout(Duration::from_secs(3), task)
        .await
        .unwrap()
        .unwrap()
}
#[tokio::test]
async fn opt_in_models_default_disabled_and_unlisted() {
    let s = default_state();
    let j = value(send(&s, "/v1/models", "GET", CLIENT, None).await).await;
    assert_eq!(j["data"].as_array().unwrap().len(), 2);
    for model in [HANDOFF_MODEL, LOCAL_MODEL] {
        assert_eq!(
            send(&s, CHAT, "POST", CLIENT, Some(chat(model, false, "hi")))
                .await
                .status(),
            403
        );
        assert_eq!(
            send(
                &s,
                RESP,
                "POST",
                CLIENT,
                Some(responses(model, false, "hi"))
            )
            .await
            .status(),
            403
        );
    }
}
#[test]
fn separate_operator_token_required() {
    assert!(default_state().with_handoff(CLIENT.into()).is_err());
    assert!(default_state().with_handoff("weak".into()).is_err());
}
#[tokio::test]
async fn operator_and_caller_permissions_are_separate() {
    let s = handoff();
    assert_eq!(send(&s, QUEUE, "GET", CLIENT, None).await.status(), 401);
    assert_eq!(
        send(
            &s,
            CHAT,
            "POST",
            OPERATOR,
            Some(chat(HANDOFF_MODEL, false, "hi"))
        )
        .await
        .status(),
        401
    );
    let j = value(send(&s, QUEUE, "GET", OPERATOR, None).await).await;
    assert_eq!(j["handoffs"], json!([]));
}
#[tokio::test]
async fn human_handoff_requires_review_confirmation_and_one_time_submission() {
    let s = handoff();
    let t = spawn_turn(
        &s,
        CHAT,
        chat(HANDOFF_MODEL, false, "synthetic private draft"),
    );
    let pending = wait_pending(&s, 1).await;
    let id = pending[0]["id"].as_str().unwrap();
    assert!(!pending[0].to_string().contains("synthetic private draft"));
    assert_eq!(submit(&s, id, "reply", true).await.status(), 409);
    let shown = review(&s, id).await;
    assert_eq!(shown["messages"][0]["text"], "synthetic private draft");
    assert_eq!(submit(&s, id, "reply", false).await.status(), 400);
    assert_eq!(submit(&s, id, &"x".repeat(129), true).await.status(), 400);
    assert_eq!(submit(&s, id, "reviewed reply", true).await.status(), 200);
    assert_eq!(submit(&s, id, "second reply", true).await.status(), 404);
    let (status, provenance, body) = completed(t).await;
    assert_eq!(status, 200);
    assert_eq!(provenance, "human_supplied_unverified");
    let j: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(j["choices"][0]["message"]["content"], "reviewed reply");
    assert_eq!(j["usage"], Value::Null);
    wait_pending(&s, 0).await;
    assert_eq!(s.active_turns(), 0);
}
#[tokio::test]
async fn handoff_responses_sse_buffered_and_truthful() {
    let s = handoff();
    let t = spawn_turn(&s, RESP, responses(HANDOFF_MODEL, true, "review sample"));
    let pending = wait_pending(&s, 1).await;
    let id = pending[0]["id"].as_str().unwrap();
    review(&s, id).await;
    assert_eq!(submit(&s, id, "manual text", true).await.status(), 200);
    let (status, provenance, body) = completed(t).await;
    assert_eq!(status, 200);
    assert_eq!(provenance, "human_supplied_unverified");
    let frames: Vec<Value> = body
        .lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(
        frames
            .iter()
            .filter(|f| f["type"] == "response.output_text.delta")
            .count(),
        1
    );
    assert_eq!(frames.last().unwrap()["type"], "response.completed");
    assert_eq!(frames.last().unwrap()["response"]["model"], HANDOFF_MODEL);
    assert_eq!(
        frames.last().unwrap()["response"]["output"][0]["content"][0]["text"],
        "manual text"
    );
}
#[tokio::test]
async fn operator_decline_does_not_return_synthetic_success() {
    let s = handoff();
    let t = spawn_turn(&s, CHAT, chat(HANDOFF_MODEL, true, "decline me"));
    let pending = wait_pending(&s, 1).await;
    let id = pending[0]["id"].as_str().unwrap();
    assert_eq!(
        send(&s, &format!("{QUEUE}/{id}/decline"), "POST", OPERATOR, None)
            .await
            .status(),
        200
    );
    let (_, _, body) = completed(t).await;
    assert!(body.contains("handoff_declined"));
    assert!(!body.contains("[DONE]"));
    assert_eq!(s.active_turns(), 0);
}
#[tokio::test]
async fn caller_cancel_revokes_operator_queue() {
    let s = handoff();
    let t = spawn_turn(&s, RESP, responses(HANDOFF_MODEL, true, "cancel me"));
    let pending = wait_pending(&s, 1).await;
    let id = pending[0]["id"].as_str().unwrap();
    assert_eq!(
        send(
            &s,
            &format!("/v1/liberty/turns/{id}/cancel"),
            "POST",
            CLIENT,
            None
        )
        .await
        .status(),
        200
    );
    let (_, _, body) = completed(t).await;
    assert!(body.contains("turn_cancelled"));
    assert!(!body.contains("response.completed"));
    assert_eq!(submit(&s, id, "late", true).await.status(), 404);
    wait_pending(&s, 0).await;
}
#[tokio::test]
async fn disconnect_removes_review_queue_and_releases_slot() {
    let s = handoff();
    let r = send(
        &s,
        CHAT,
        "POST",
        CLIENT,
        Some(chat(HANDOFF_MODEL, true, "disconnect")),
    )
    .await;
    let mut body = r.into_body();
    assert!(body.frame().await.is_some());
    // Poll until the adapter registers then wait for operator; drop the pending frame future.
    assert!(
        tokio::time::timeout(Duration::from_millis(25), body.frame())
            .await
            .is_err()
    );
    wait_pending(&s, 1).await;
    drop(body);
    wait_pending(&s, 0).await;
    assert_eq!(s.active_turns(), 0);
}
#[tokio::test]
async fn handoff_concurrent_turns_do_not_mix() {
    let s = handoff();
    let a = spawn_turn(&s, CHAT, chat(HANDOFF_MODEL, false, "ALPHA"));
    let b = spawn_turn(&s, CHAT, chat(HANDOFF_MODEL, false, "BETA"));
    let records = wait_pending(&s, 2).await;
    for r in records {
        let id = r["id"].as_str().unwrap();
        let shown = review(&s, id).await;
        let text = shown["messages"][0]["text"].as_str().unwrap();
        assert_eq!(
            submit(&s, id, &format!("reply {text}"), true)
                .await
                .status(),
            200
        );
    }
    assert!(completed(a).await.2.contains("reply ALPHA"));
    assert!(completed(b).await.2.contains("reply BETA"));
}
#[tokio::test]
async fn manual_tool_execution_and_forced_choices_rejected() {
    let s = handoff();
    let mut b = responses(HANDOFF_MODEL, false, "hi");
    b["tools"] = json!([{"type":"function","name":"shell","parameters":{"type":"object"}}]);
    assert_eq!(send(&s, RESP, "POST", CLIENT, Some(b)).await.status(), 400);
    // Non-function tool types remain rejected on Chat Completions manual handoff.
    let mut c = chat(HANDOFF_MODEL, false, "hi");
    c["tools"] = json!([{"type":"shell","function":{"name":"shell"}}]);
    assert_eq!(send(&s, CHAT, "POST", CLIENT, Some(c)).await.status(), 400);
    wait_pending(&s, 0).await;
}

struct Server {
    port: u16,
    handle: tokio::task::JoinHandle<()>,
    seen: Arc<Mutex<Vec<Value>>>,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.handle.abort();
    }
}
fn tags() -> Value {
    json!({"models":[{"name":LOCAL_TAG,"size":123}]})
}
fn frame(text: &str, done: bool) -> String {
    json!({"model":LOCAL_TAG,"message":{"role":"assistant","content":text},"done":done,"done_reason":if done{json!("stop")}else{Value::Null}}).to_string()+"\n"
}
async fn upstream(catalog: Value, body: String) -> Server {
    let seen = Arc::new(Mutex::new(vec![]));
    let captured = seen.clone();
    let app = Router::new()
        .route(
            "/api/tags",
            get(move || {
                let catalog = catalog.clone();
                async move { Json(catalog) }
            }),
        )
        .route(
            "/api/chat",
            post(
                move |headers: axum::http::HeaderMap, Json(request): Json<Value>| {
                    let seen = captured.clone();
                    let body = body.clone();
                    async move {
                        assert!(!headers.contains_key(header::AUTHORIZATION));
                        seen.lock().unwrap().push(request);
                        // Deliberately fragment the byte stream at awkward boundaries.
                        let chunks: Vec<_> = body
                            .as_bytes()
                            .chunks(7)
                            .map(|x| {
                                Ok::<_, std::convert::Infallible>(
                                    axum::body::Bytes::copy_from_slice(x),
                                )
                            })
                            .collect();
                        Body::from_stream(futures_util::stream::iter(chunks))
                    }
                },
            ),
        );
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Server { port, handle, seen }
}
#[tokio::test]
async fn local_runtime_probe_requires_pinned_installed_model() {
    let server = upstream(
        json!({"models":[{"name":"some-cloud-model","size":123}]}),
        String::new(),
    )
    .await;
    assert!(
        default_state()
            .with_local_runtime(server.port)
            .await
            .is_err()
    );
    let server = upstream(
        json!({"models":[{"name":LOCAL_TAG,"size":123,"remote_host":"example.test"}]}),
        String::new(),
    )
    .await;
    assert!(
        default_state()
            .with_local_runtime(server.port)
            .await
            .is_err()
    );
    assert!(default_state().with_local_runtime(8787).await.is_err());
}
#[tokio::test]
async fn local_runtime_ndjson_to_chat_and_responses() {
    let server = upstream(
        tags(),
        frame("hello ", false) + &frame("local", false) + &frame("", true),
    )
    .await;
    let s = default_state()
        .with_local_runtime(server.port)
        .await
        .unwrap();
    let r = send(
        &s,
        CHAT,
        "POST",
        CLIENT,
        Some(chat(LOCAL_MODEL, true, "fixture input")),
    )
    .await;
    assert_eq!(r.headers()["x-liberty-provenance"], "local_runtime");
    let body = raw(r).await;
    assert!(body.contains("hello "));
    assert!(body.contains("local"));
    assert_eq!(body.matches("[DONE]").count(), 1);
    let r = send(
        &s,
        RESP,
        "POST",
        CLIENT,
        Some(responses(LOCAL_MODEL, false, "second fixture")),
    )
    .await;
    assert_eq!(r.status(), 200);
    let j = value(r).await;
    assert_eq!(j["output"][0]["content"][0]["text"], "hello local");
    assert_eq!(j["model"], LOCAL_MODEL);
    assert_eq!(j["usage"], Value::Null);
    let seen = server.seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0]["model"], LOCAL_TAG);
    assert_eq!(seen[0]["options"]["num_predict"], 128);
    assert_eq!(seen[0]["messages"][0]["content"], "fixture input");
}
#[tokio::test]
async fn local_malformed_wrong_model_tool_and_missing_terminal_fail_closed() {
    let bad=[
        "{invalid}\n".into(),
        frame("partial",false),
        frame("",true)+&frame("",true),
        frame("wrong",true).replace(LOCAL_TAG,"other-model"),
        json!({"model":LOCAL_TAG,"message":{"role":"assistant","content":"","tool_calls":[{"function":{"name":"shell"}}]},"done":true,"done_reason":"stop"}).to_string(),
        "x".repeat(131073)
    ];
    for data in bad {
        let server = upstream(tags(), data).await;
        let s = default_state()
            .with_local_runtime(server.port)
            .await
            .unwrap();
        let r = send(
            &s,
            CHAT,
            "POST",
            CLIENT,
            Some(chat(LOCAL_MODEL, false, "fixture")),
        )
        .await;
        assert_eq!(r.status(), 502);
        assert_eq!(s.active_turns(), 0);
    }
}
#[tokio::test]
async fn local_runtime_error_frame_has_no_success_terminal() {
    let server = upstream(
        tags(),
        json!({"error":"private runtime message"}).to_string(),
    )
    .await;
    let s = default_state()
        .with_local_runtime(server.port)
        .await
        .unwrap();
    let r = send(
        &s,
        RESP,
        "POST",
        CLIENT,
        Some(responses(LOCAL_MODEL, true, "fixture")),
    )
    .await;
    let body = raw(r).await;
    assert!(body.contains("provider_unavailable"));
    assert!(!body.contains("private runtime message"));
    assert!(!body.contains("response.completed"));
}
#[tokio::test]
async fn local_input_limits_prevent_upstream_request() {
    let server = upstream(tags(), frame("hello", true)).await;
    let s = default_state()
        .with_local_runtime(server.port)
        .await
        .unwrap();
    let r = send(
        &s,
        CHAT,
        "POST",
        CLIENT,
        Some(chat(LOCAL_MODEL, false, &"x".repeat(4097))),
    )
    .await;
    assert_eq!(r.status(), 400);
    assert!(server.seen.lock().unwrap().is_empty());
}
