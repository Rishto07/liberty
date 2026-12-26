use axum::{
    body::Body,
    http::{Request, StatusCode, header},
    response::Response,
};
use futures_util::{StreamExt, stream};
use http_body_util::BodyExt;
use liberty_core::{
    CoreError, FinishReason, MOCK_MODEL, MockAdapter, ProviderAdapter, ProviderDescriptor,
    ProviderEvent, ProviderStream, TurnRequest,
};
use liberty_gateway::{GatewayState, MAX_REQUEST_BYTES, router};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

// Synthetic test-only local credential. Production generates a separate random credential.
const TOKEN: &str = "liberty_fixture_credential_not_a_real_secret_123456789";
const HOST: &str = "127.0.0.1:8787";
const CHAT: &str = "/v1/chat/completions";
fn state() -> GatewayState {
    GatewayState::with_adapter(
        TOKEN.into(),
        8787,
        Arc::new(MockAdapter::new(Duration::ZERO)),
        4,
        Duration::from_secs(2),
    )
    .unwrap()
}
fn request(method: &str, uri: &str, token: Option<&str>, content: Option<Value>) -> Request<Body> {
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, HOST);
    if let Some(token) = token {
        b = b.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    if let Some(v) = content {
        b.header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(v.to_string()))
            .unwrap()
    } else {
        b.body(Body::empty()).unwrap()
    }
}
fn input(stream: bool) -> Value {
    json!({"model":MOCK_MODEL,"messages":[{"role":"user","content":"Hello 🦀"}],"stream":stream})
}
async fn send(s: &GatewayState, r: Request<Body>) -> Response {
    router(s.clone()).oneshot(r).await.unwrap()
}
async fn read(r: Response) -> Value {
    let bytes = r.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}
async fn sse(r: Response) -> (Vec<Value>, usize) {
    let text =
        String::from_utf8(r.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    let mut values = vec![];
    let mut done = 0;
    for l in text.lines() {
        if let Some(v) = l.strip_prefix("data: ") {
            if v == "[DONE]" {
                done += 1
            } else {
                values.push(serde_json::from_str(v).unwrap())
            }
        }
    }
    (values, done)
}
async fn assert_error(s: &GatewayState, req: Request<Body>, status: StatusCode, code: &str) {
    let r = send(s, req).await;
    assert_eq!(r.status(), status);
    assert_eq!(read(r).await["error"]["code"], code);
}

#[tokio::test]
async fn health_public_minimal() {
    let r = send(&state(), request("GET", "/health", None, None)).await;
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(read(r).await["mode"], "deterministic_fixture");
}
#[tokio::test]
async fn missing_auth_denied() {
    assert_error(
        &state(),
        request("GET", "/v1/models", None, None),
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    )
    .await;
}
#[tokio::test]
async fn wrong_auth_denied() {
    assert_error(
        &state(),
        request("POST", CHAT, Some("wrong"), Some(input(false))),
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    )
    .await;
}
#[tokio::test]
async fn duplicate_auth_denied() {
    let mut r = request("POST", CHAT, Some(TOKEN), Some(input(false)));
    r.headers_mut().append(
        header::AUTHORIZATION,
        format!("Bearer {TOKEN}").parse().unwrap(),
    );
    assert_error(&state(), r, StatusCode::UNAUTHORIZED, "unauthorized").await;
}
#[tokio::test]
async fn foreign_host_denied() {
    let mut r = request("GET", "/v1/models", Some(TOKEN), None);
    r.headers_mut()
        .insert(header::HOST, "evil.example:8787".parse().unwrap());
    assert_error(&state(), r, StatusCode::FORBIDDEN, "local_access_required").await;
}
#[tokio::test]
async fn missing_host_denied() {
    let mut r = request("GET", "/v1/models", Some(TOKEN), None);
    r.headers_mut().remove(header::HOST);
    assert_error(&state(), r, StatusCode::FORBIDDEN, "local_access_required").await;
}
#[tokio::test]
async fn wrong_port_denied() {
    let mut r = request("POST", CHAT, Some(TOKEN), Some(input(false)));
    r.headers_mut()
        .insert(header::HOST, "127.0.0.1:80".parse().unwrap());
    assert_error(&state(), r, StatusCode::FORBIDDEN, "local_access_required").await;
}
#[tokio::test]
async fn malformed_and_duplicate_hosts_denied() {
    let s = state();
    for host in [
        "localhost:",
        "localhost:invalid",
        "localhost:99999",
        "u@localhost:8787",
        "localhost.",
        "127.0.0.1:08787",
    ] {
        let mut r = request("GET", "/v1/models", Some(TOKEN), None);
        r.headers_mut().insert(header::HOST, host.parse().unwrap());
        assert_error(&s, r, StatusCode::FORBIDDEN, "local_access_required").await;
    }
    let mut r = request("GET", "/v1/models", Some(TOKEN), None);
    r.headers_mut().append(header::HOST, HOST.parse().unwrap());
    assert_error(&s, r, StatusCode::FORBIDDEN, "local_access_required").await;
}
#[tokio::test]
async fn rejected_access_is_not_cacheable() {
    let r = send(&state(), request("GET", "/v1/models", None, None)).await;
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(r.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(r.headers()["x-content-type-options"], "nosniff");
}
#[tokio::test]
async fn browser_origin_denied_even_with_valid_token() {
    let mut r = request("POST", CHAT, Some(TOKEN), Some(input(false)));
    r.headers_mut()
        .insert(header::ORIGIN, "https://localhost:8787".parse().unwrap());
    assert_error(&state(), r, StatusCode::FORBIDDEN, "local_access_required").await;
}
#[tokio::test]
async fn browser_fetch_metadata_denied() {
    let mut r = request("GET", "/v1/models", Some(TOKEN), None);
    r.headers_mut()
        .insert("sec-fetch-site", "cross-site".parse().unwrap());
    assert_error(&state(), r, StatusCode::FORBIDDEN, "local_access_required").await;
}
#[tokio::test]
async fn catalog_exposes_only_fixture() {
    let r = send(&state(), request("GET", "/v1/models", Some(TOKEN), None)).await;
    assert_eq!(r.status(), 200);
    let j = read(r).await;
    assert_eq!(j["data"].as_array().unwrap().len(), 1);
    assert_eq!(j["data"][0]["id"], MOCK_MODEL);
}
#[tokio::test]
async fn provider_registry_explicitly_disabled() {
    let j = read(
        send(
            &state(),
            request("GET", "/v1/liberty/providers", Some(TOKEN), None),
        )
        .await,
    )
    .await;
    let providers = j["providers"].as_array().unwrap();
    assert_eq!(providers.len(), 8);
    assert_eq!(providers.iter().filter(|p| p["enabled"] == true).count(), 1);
    assert!(
        providers
            .iter()
            .filter(|p| p["model"] != MOCK_MODEL)
            .all(|p| p["access"] == "unapproved_web")
    );
}
#[tokio::test]
async fn unpermitted_provider_fails_closed() {
    let s = state();
    for p in [
        "chatgpt-web",
        "claude-web",
        "gemini-web",
        "qwen-web",
        "kimi-web",
        "arena-web",
        "deepseek-web",
    ] {
        let mut j = input(false);
        j["model"] = json!(p);
        assert_error(
            &s,
            request("POST", CHAT, Some(TOKEN), Some(j)),
            StatusCode::FORBIDDEN,
            "provider_not_authorized",
        )
        .await;
    }
    assert_eq!(s.active_turns(), 0);
}
#[tokio::test]
async fn unknown_model_rejected() {
    let mut j = input(false);
    j["model"] = json!("phantom-pro");
    assert_error(
        &state(),
        request("POST", CHAT, Some(TOKEN), Some(j)),
        StatusCode::NOT_FOUND,
        "model_not_found",
    )
    .await;
}
#[tokio::test]
async fn non_stream_shape_and_no_fake_usage() {
    let s = state();
    let r = send(&s, request("POST", CHAT, Some(TOKEN), Some(input(false)))).await;
    assert_eq!(r.status(), 200);
    let id = r.headers()["x-liberty-request-id"]
        .to_str()
        .unwrap()
        .to_owned();
    let j = read(r).await;
    assert_eq!(j["id"], id);
    assert_eq!(j["object"], "chat.completion");
    assert_eq!(
        j["choices"][0]["message"]["content"],
        "[LIBERTY deterministic mock] Hello 🦀"
    );
    assert_eq!(j["choices"][0]["finish_reason"], "stop");
    assert!(j["usage"].is_null());
    assert_eq!(s.active_turns(), 0);
}
#[tokio::test]
async fn text_parts_supported() {
    let mut j = input(false);
    j["messages"][0]["content"] =
        json!([{"type":"text","text":"one"},{"type":"text","text":"two"}]);
    let out = read(send(&state(), request("POST", CHAT, Some(TOKEN), Some(j))).await).await;
    assert_eq!(
        out["choices"][0]["message"]["content"],
        "[LIBERTY deterministic mock] one\ntwo"
    );
}
#[tokio::test]
async fn max_budget_length_is_honest() {
    let mut j = input(false);
    j["max_completion_tokens"] = json!(4);
    let out = read(send(&state(), request("POST", CHAT, Some(TOKEN), Some(j))).await).await;
    assert_eq!(out["choices"][0]["message"]["content"], "[LIB");
    assert_eq!(out["choices"][0]["finish_reason"], "length");
}
#[tokio::test]
async fn conflicting_budget_rejected() {
    let mut j = input(false);
    j["max_tokens"] = json!(6);
    j["max_completion_tokens"] = json!(7);
    assert_error(
        &state(),
        request("POST", CHAT, Some(TOKEN), Some(j)),
        StatusCode::BAD_REQUEST,
        "invalid_request",
    )
    .await;
}
#[tokio::test]
async fn unsupported_tool_rejected() {
    let mut j = input(true);
    j["tools"] = json!([{"type":"function","function":{"name":"shell"}}]);
    assert_error(
        &state(),
        request("POST", CHAT, Some(TOKEN), Some(j)),
        StatusCode::BAD_REQUEST,
        "unsupported_capability",
    )
    .await;
}
#[tokio::test]
async fn unsupported_usage_rejected() {
    let mut j = input(true);
    j["stream_options"] = json!({"include_usage":true});
    assert_error(
        &state(),
        request("POST", CHAT, Some(TOKEN), Some(j)),
        StatusCode::BAD_REQUEST,
        "unsupported_capability",
    )
    .await;
}
#[tokio::test]
async fn unsupported_structured_output_rejected() {
    let mut j = input(false);
    j["response_format"] = json!({"type":"json_object"});
    assert_error(
        &state(),
        request("POST", CHAT, Some(TOKEN), Some(j)),
        StatusCode::BAD_REQUEST,
        "unsupported_capability",
    )
    .await;
}
#[tokio::test]
async fn unknown_fields_rejected() {
    let mut j = input(false);
    j["mystery"] = json!(1);
    let r = send(&state(), request("POST", CHAT, Some(TOKEN), Some(j))).await;
    assert!(!r.status().is_success());
}
#[tokio::test]
async fn invalid_json_rejected() {
    let r = Request::builder()
        .method("POST")
        .uri(CHAT)
        .header(header::HOST, HOST)
        .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{not json"))
        .unwrap();
    assert_error(&state(), r, StatusCode::BAD_REQUEST, "invalid_request").await;
}
#[tokio::test]
async fn oversized_wire_body_rejected() {
    let r = Request::builder()
        .method("POST")
        .uri(CHAT)
        .header(header::HOST, HOST)
        .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("x".repeat(MAX_REQUEST_BYTES + 1)))
        .unwrap();
    assert_error(
        &state(),
        r,
        StatusCode::PAYLOAD_TOO_LARGE,
        "payload_too_large",
    )
    .await;
}
#[tokio::test]
async fn oversized_content_rejected() {
    let mut j = input(false);
    j["messages"][0]["content"] = json!("x".repeat(65_537));
    assert_error(
        &state(),
        request("POST", CHAT, Some(TOKEN), Some(j)),
        StatusCode::BAD_REQUEST,
        "invalid_request",
    )
    .await;
}
#[tokio::test]
async fn streaming_order_content_and_one_terminal() {
    let s = state();
    let r = send(&s, request("POST", CHAT, Some(TOKEN), Some(input(true)))).await;
    assert_eq!(r.status(), 200);
    assert!(
        r.headers()[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );
    let (events, done) = sse(r).await;
    assert_eq!(done, 1);
    assert_eq!(events[0]["choices"][0]["delta"]["role"], "assistant");
    let content = events
        .iter()
        .filter_map(|e| e["choices"][0]["delta"]["content"].as_str())
        .collect::<String>();
    assert_eq!(content, "[LIBERTY deterministic mock] Hello 🦀");
    assert_eq!(
        events
            .iter()
            .filter(|e| e["choices"][0]["finish_reason"].is_string())
            .count(),
        1
    );
    assert_eq!(
        events.last().unwrap()["choices"][0]["finish_reason"],
        "stop"
    );
    assert_eq!(s.active_turns(), 0);
}
#[tokio::test]
async fn independent_concurrent_sessions_do_not_mix() {
    let s = state();
    let mut a = input(true);
    a["messages"][0]["content"] = json!("ALPHA-ONLY");
    let mut b = input(true);
    b["messages"][0]["content"] = json!("BETA-ONLY");
    let (r1, r2) = tokio::join!(
        send(&s, request("POST", CHAT, Some(TOKEN), Some(a))),
        send(&s, request("POST", CHAT, Some(TOKEN), Some(b)))
    );
    assert_ne!(
        r1.headers()["x-liberty-request-id"],
        r2.headers()["x-liberty-request-id"]
    );
    let (a, b) = tokio::join!(sse(r1), sse(r2));
    fn text(e: &[Value]) -> String {
        e.iter()
            .filter_map(|v| v["choices"][0]["delta"]["content"].as_str())
            .collect()
    }
    assert!(text(&a.0).ends_with("ALPHA-ONLY"));
    assert!(text(&b.0).ends_with("BETA-ONLY"));
    assert_eq!(s.active_turns(), 0);
}
#[tokio::test]
async fn cancelled_turn_never_completes() {
    let s = state();
    let r = send(&s, request("POST", CHAT, Some(TOKEN), Some(input(true)))).await;
    let id = r.headers()["x-liberty-request-id"].to_str().unwrap();
    let c = send(
        &s,
        request(
            "POST",
            &format!("/v1/liberty/turns/{id}/cancel"),
            Some(TOKEN),
            None,
        ),
    )
    .await;
    assert_eq!(c.status(), 200);
    let (events, done) = sse(r).await;
    assert_eq!(done, 0);
    assert_eq!(events.last().unwrap()["error"]["code"], "turn_cancelled");
    assert_eq!(s.active_turns(), 0);
}
#[tokio::test]
async fn auto_model_refuses_fixtures_and_returns_503_when_no_real_provider() {
    let app = router(state());
    let res = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/chat/completions")
                .header(header::HOST, "127.0.0.1:8787")
                .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(liberty_gateway::json_body(&json!({
                    "model": "liberty/auto",
                    "messages": [{"role": "user", "content": "route me safely"}],
                    "stream": false
                })))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["error"]["code"], "no_genuine_provider_available");
}

#[tokio::test]
async fn companion_token_scoped_strictly_to_handoffs_and_extension_origin() {
    let operator = "op_token_123456789012345678901234567890";
    let companion = "cp_token_123456789012345678901234567890";
    let s = state()
        .with_handoff(operator.into())
        .unwrap()
        .with_companion(companion.into())
        .unwrap();
    let app = router(s);

    // Allowed: companion bearer + chrome-extension:// Origin on /v1/liberty/handoffs
    let ok = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/liberty/handoffs")
                .header(header::HOST, "127.0.0.1:8787")
                .header(header::ORIGIN, "chrome-extension://abcdefghijklmnop")
                .header(header::AUTHORIZATION, format!("Bearer {companion}"))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok.status(), StatusCode::OK);

    // Denied: website Origin even with valid companion bearer
    let web_denied = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/liberty/handoffs")
                .header(header::HOST, "127.0.0.1:8787")
                .header(header::ORIGIN, "https://evil.example")
                .header(header::AUTHORIZATION, format!("Bearer {companion}"))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(web_denied.status(), StatusCode::FORBIDDEN);

    // Denied: companion bearer cannot access /v1/liberty/sessions or /v1/chat/completions
    let sess_denied = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/liberty/sessions")
                .header(header::HOST, "127.0.0.1:8787")
                .header(header::AUTHORIZATION, format!("Bearer {companion}"))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sess_denied.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn session_rejects_invalid_id_and_records_real_sha256_digest() {
    let app = router(state());
    let bad = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/chat/completions")
                .header(header::HOST, "127.0.0.1:8787")
                .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
                .header("x-liberty-session-id", "../evil")
                .header(header::CONTENT_TYPE, "application/json")
                .body(liberty_gateway::json_body(&json!({
                    "model": "liberty/mock-v1",
                    "messages": [{"role": "user", "content": "hi"}],
                    "stream": false
                })))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    let ok = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/chat/completions")
                .header(header::HOST, "127.0.0.1:8787")
                .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
                .header("x-liberty-session-id", "sha-sess-1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(liberty_gateway::json_body(&json!({
                    "model": "liberty/mock-v1",
                    "messages": [{"role": "user", "content": "digest check"}],
                    "stream": true
                })))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok.status(), StatusCode::OK);
    // Drain SSE stream to trigger completion & SHA-256 recording
    let _ = ok.into_body().collect().await.unwrap();

    let sess = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/liberty/sessions/sha-sess-1")
                .header(header::HOST, "127.0.0.1:8787")
                .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sess.status(), StatusCode::OK);
    let bytes = sess.into_body().collect().await.unwrap().to_bytes();
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["turns"][0]["state"], "COMPLETED");
    let digest = v["turns"][0]["response_sha256"].as_str().unwrap();
    assert_eq!(digest.len(), 64, "expected real 64-hex SHA-256 digest");
    assert_ne!(digest, "validated");
}

#[tokio::test]
async fn two_sequential_turns_link_inside_one_live_session() {
    let app = router(state());
    for prompt in ["turn one", "turn two"] {
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/chat/completions")
                    .header(header::HOST, "127.0.0.1:8787")
                    .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
                    .header("x-liberty-session-id", "live-sess-1")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(liberty_gateway::json_body(&json!({
                        "model": "liberty/mock-v1",
                        "messages": [{"role": "user", "content": prompt}],
                        "stream": false
                    })))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(
            r.headers()
                .get("x-liberty-session-id")
                .and_then(|v| v.to_str().ok()),
            Some("live-sess-1")
        );
    }

    let get_sess = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/liberty/sessions/live-sess-1")
                .header(header::HOST, "127.0.0.1:8787")
                .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_sess.status(), StatusCode::OK);
    let bytes = get_sess.into_body().collect().await.unwrap().to_bytes();
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["turn_count"], 2);
    assert_eq!(v["turns"][0]["sequence"], 1);
    assert_eq!(v["turns"][0]["state"], "COMPLETED");
    assert_eq!(v["turns"][1]["sequence"], 2);
    assert_eq!(v["turns"][1]["state"], "COMPLETED");
}

#[tokio::test]
async fn route_endpoint_enforces_auth_and_never_selects_unapproved_web() {
    let app = router(state());
    let unauth = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/liberty/route")
                .header(header::HOST, "127.0.0.1:8787")
                .header(header::CONTENT_TYPE, "application/json")
                .body(liberty_gateway::json_body(&json!({"required_text": true})))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    let fallback = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/liberty/route")
                .header(header::HOST, "127.0.0.1:8787")
                .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(liberty_gateway::json_body(&json!({
                    "required_text": true,
                    "preferred_provider": "chatgpt-web",
                    "allow_external": true,
                    "allow_fixtures": true
                })))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(fallback.status(), StatusCode::OK);
    let bytes = fallback.into_body().collect().await.unwrap().to_bytes();
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["fallback_used"], true);
    assert_ne!(v["provider_id"], "chatgpt-web");

    let oversized = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/liberty/route")
                .header(header::HOST, "127.0.0.1:8787")
                .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(liberty_gateway::json_body(&json!({
                    "required_text": true,
                    "estimated_input_bytes": 999999,
                    "allow_fixtures": true
                })))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(oversized.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn cancelling_unknown_id_rejected() {
    assert_error(
        &state(),
        request(
            "POST",
            "/v1/liberty/turns/not-a-turn/cancel",
            Some(TOKEN),
            None,
        ),
        StatusCode::NOT_FOUND,
        "turn_not_found",
    )
    .await;
}
#[tokio::test]
async fn cancelling_one_turn_does_not_affect_other() {
    let s = state();
    let r1 = send(&s, request("POST", CHAT, Some(TOKEN), Some(input(true)))).await;
    let r2 = send(&s, request("POST", CHAT, Some(TOKEN), Some(input(true)))).await;
    let id = r1.headers()["x-liberty-request-id"].to_str().unwrap();
    assert_eq!(
        send(
            &s,
            request(
                "POST",
                &format!("/v1/liberty/turns/{id}/cancel"),
                Some(TOKEN),
                None
            )
        )
        .await
        .status(),
        200
    );
    let (a, b) = tokio::join!(sse(r1), sse(r2));
    assert_eq!(a.1, 0);
    assert_eq!(b.1, 1);
    assert_eq!(s.active_turns(), 0);
}
#[tokio::test]
async fn disconnect_releases_unpolled_and_polled_leases() {
    let s = state();
    let r = send(&s, request("POST", CHAT, Some(TOKEN), Some(input(true)))).await;
    assert_eq!(s.active_turns(), 1);
    drop(r);
    assert_eq!(s.active_turns(), 0);
    let r = send(&s, request("POST", CHAT, Some(TOKEN), Some(input(true)))).await;
    let mut body = r.into_body().into_data_stream();
    assert!(body.next().await.unwrap().is_ok());
    drop(body);
    assert_eq!(s.active_turns(), 0);
}
#[tokio::test]
async fn concurrency_cap_and_recovery() {
    let s = GatewayState::with_adapter(
        TOKEN.into(),
        8787,
        Arc::new(MockAdapter::default()),
        1,
        Duration::from_secs(2),
    )
    .unwrap();
    let first = send(&s, request("POST", CHAT, Some(TOKEN), Some(input(true)))).await;
    assert_error(
        &s,
        request("POST", CHAT, Some(TOKEN), Some(input(true))),
        StatusCode::TOO_MANY_REQUESTS,
        "gateway_busy",
    )
    .await;
    drop(first);
    assert_eq!(
        send(&s, request("POST", CHAT, Some(TOKEN), Some(input(false))))
            .await
            .status(),
        200
    );
}
#[tokio::test]
async fn unimplemented_responses_is_explicit() {
    assert_error(
        &state(),
        request("POST", "/v1/responses", Some(TOKEN), Some(input(false))),
        StatusCode::NOT_FOUND,
        "endpoint_not_found",
    )
    .await;
}
#[test]
fn insecure_local_token_rejected() {
    assert!(GatewayState::new("short".into(), 8787).is_err());
    assert!(GatewayState::new(TOKEN.into(), 0).is_err());
}

struct FaultAdapter {
    events: Option<Vec<Result<ProviderEvent, CoreError>>>,
}
impl ProviderAdapter for FaultAdapter {
    fn descriptor(&self) -> ProviderDescriptor {
        MockAdapter::default().descriptor()
    }
    fn start(&self, _: TurnRequest, _: CancellationToken) -> ProviderStream {
        match &self.events {
            Some(events) => Box::pin(stream::iter(events.clone())),
            None => Box::pin(stream::pending()),
        }
    }
}
fn fault(events: Option<Vec<Result<ProviderEvent, CoreError>>>) -> GatewayState {
    GatewayState::with_adapter(
        TOKEN.into(),
        8787,
        Arc::new(FaultAdapter { events }),
        1,
        Duration::from_millis(40),
    )
    .unwrap()
}
#[tokio::test]
async fn missing_terminal_nonstream_fails() {
    let s = fault(Some(vec![Ok(ProviderEvent::TextDelta("partial".into()))]));
    assert_error(
        &s,
        request("POST", CHAT, Some(TOKEN), Some(input(false))),
        StatusCode::BAD_GATEWAY,
        "provider_protocol_error",
    )
    .await;
    assert_eq!(s.active_turns(), 0);
}
#[tokio::test]
async fn duplicate_terminal_stream_fails_without_done() {
    let s = fault(Some(vec![
        Ok(ProviderEvent::Finished(FinishReason::Stop)),
        Ok(ProviderEvent::Finished(FinishReason::Stop)),
    ]));
    let (events, done) =
        sse(send(&s, request("POST", CHAT, Some(TOKEN), Some(input(true)))).await).await;
    assert_eq!(done, 0);
    assert_eq!(
        events.last().unwrap()["error"]["code"],
        "provider_protocol_error"
    );
    assert_eq!(s.active_turns(), 0);
}
#[tokio::test]
async fn stalled_nonstream_times_out() {
    let s = fault(None);
    assert_error(
        &s,
        request("POST", CHAT, Some(TOKEN), Some(input(false))),
        StatusCode::GATEWAY_TIMEOUT,
        "turn_timeout",
    )
    .await;
    assert_eq!(s.active_turns(), 0);
}
#[tokio::test]
async fn stalled_stream_times_out_without_done() {
    let s = fault(None);
    let (events, done) =
        sse(send(&s, request("POST", CHAT, Some(TOKEN), Some(input(true)))).await).await;
    assert_eq!(done, 0);
    assert_eq!(events.last().unwrap()["error"]["code"], "turn_timeout");
    assert_eq!(s.active_turns(), 0);
}
