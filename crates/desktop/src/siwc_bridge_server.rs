//! Loopback-only internal SIWC backend bridge hosted inside `liberty-desktop`.
//! Keeps DPAPI-encrypted OAuth tokens strictly inside `liberty-desktop`.
//! `liberty-gateway` receives ONLY an ephemeral `127.0.0.1:<port>` URL and CSPRNG token.
use crate::siwc_oauth::{SIWC_RESPONSES_URL, SiwcManager};
use serde_json::Value;
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use uuid::Uuid;

const MAX_BRIDGE_REQUEST_BYTES: usize = 512 * 1024;

#[derive(Clone)]
pub struct SiwcBridgeHandle {
    pub url: String,
    pub token: String,
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub async fn start_internal_bridge(siwc: SiwcManager) -> Result<SiwcBridgeHandle, String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("Failed to bind internal SIWC bridge: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|_| "Failed to inspect internal SIWC bridge port.".to_string())?
        .port();
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let expected = token.clone();
    let url = format!("http://127.0.0.1:{port}");

    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let siwc_c = siwc.clone();
            let tok_c = expected.clone();
            tokio::spawn(async move {
                let _ = handle_conn(stream, siwc_c, tok_c).await;
            });
        }
    });

    Ok(SiwcBridgeHandle { url, token })
}

async fn write_json(stream: &mut TcpStream, status: &str, body: &Value) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(&bytes).await?;
    stream.flush().await
}

async fn read_http_request(
    stream: &mut TcpStream,
) -> Result<(String, String, Vec<(String, String)>, Vec<u8>), &'static str> {
    let mut buf = Vec::with_capacity(4096);
    let mut temp = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut temp).await.map_err(|_| "read failed")?;
        if n == 0 {
            return Err("empty request");
        }
        buf.extend_from_slice(&temp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if buf.len() > 32 * 1024 {
            return Err("headers too large");
        }
    };
    let header_str = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = header_str.split("\r\n");
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("").to_string();

    let mut headers = Vec::new();
    let mut content_length = 0usize;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let vt = v.trim().to_string();
            if kl == "content-length" {
                content_length = vt.parse::<usize>().unwrap_or(0);
            }
            headers.push((kl, vt));
        }
    }
    if content_length > MAX_BRIDGE_REQUEST_BYTES {
        return Err("body too large");
    }

    let mut body = buf[header_end + 4..].to_vec();
    while body.len() < content_length {
        let n = stream
            .read(&mut temp)
            .await
            .map_err(|_| "body read failed")?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&temp[..n]);
        if body.len() > MAX_BRIDGE_REQUEST_BYTES {
            return Err("body too large");
        }
    }
    body.truncate(content_length);
    Ok((method, path, headers, body))
}

async fn handle_conn(
    mut stream: TcpStream,
    siwc: SiwcManager,
    expected_token: String,
) -> Result<(), ()> {
    let (method, path, headers, body) = match read_http_request(&mut stream).await {
        Ok(r) => r,
        Err(msg) => {
            let _ = write_json(
                &mut stream,
                "400 Bad Request",
                &serde_json::json!({"error": msg}),
            )
            .await;
            return Ok(());
        }
    };

    let provided = headers
        .iter()
        .find(|(k, _)| k == "authorization")
        .and_then(|(_, v)| v.strip_prefix("Bearer "));
    if !provided.is_some_and(|p| ct_eq(p.as_bytes(), expected_token.as_bytes())) {
        let _ = write_json(
            &mut stream,
            "401 Unauthorized",
            &serde_json::json!({"error": "invalid internal bridge credential"}),
        )
        .await;
        return Ok(());
    }

    match (method.as_str(), path.as_str()) {
        ("GET", "/internal/siwc/models") => match siwc.discover_models().await {
            Ok(models) => {
                let _ = write_json(
                    &mut stream,
                    "200 OK",
                    &serde_json::json!({"models": models}),
                )
                .await;
            }
            Err(err) => {
                let _ = write_json(
                    &mut stream,
                    "502 Bad Gateway",
                    &serde_json::json!({"error": err}),
                )
                .await;
            }
        },
        ("POST", "/internal/siwc/responses") => {
            let Ok(mut payload) = serde_json::from_slice::<Value>(&body) else {
                let _ = write_json(
                    &mut stream,
                    "400 Bad Request",
                    &serde_json::json!({"error": "invalid JSON payload"}),
                )
                .await;
                return Ok(());
            };
            payload["store"] = serde_json::json!(false);
            payload["stream"] = serde_json::json!(true);

            let token = match siwc.valid_access_token().await {
                Ok(t) => t,
                Err(err) => {
                    let _ = write_json(
                        &mut stream,
                        "401 Unauthorized",
                        &serde_json::json!({"error": err}),
                    )
                    .await;
                    return Ok(());
                }
            };
            let Ok(http) = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(120))
                .build()
            else {
                let _ = write_json(
                    &mut stream,
                    "500 Internal Server Error",
                    &serde_json::json!({"error": "HTTP client init failed"}),
                )
                .await;
                return Ok(());
            };
            let resp = match http
                .post(SIWC_RESPONSES_URL)
                .bearer_auth(&token)
                .json(&payload)
                .send()
                .await
            {
                Ok(r) => r,
                Err(e) => {
                    let _ = write_json(
                        &mut stream,
                        "502 Bad Gateway",
                        &serde_json::json!({"error": format!("SIWC request failed: {e}")}),
                    )
                    .await;
                    return Ok(());
                }
            };
            let status = resp.status();
            if !status.is_success() {
                let raw = resp.text().await.unwrap_or_default();
                let st_line = format!(
                    "{} {}",
                    status.as_u16(),
                    status.canonical_reason().unwrap_or("Error")
                );
                let bytes = raw.as_bytes();
                let hdr = format!(
                    "HTTP/1.1 {st_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                    bytes.len()
                );
                let _ = stream.write_all(hdr.as_bytes()).await;
                let _ = stream.write_all(bytes).await;
                let _ = stream.flush().await;
                return Ok(());
            }

            // Stream raw SSE bytes back using HTTP/1.1 chunked encoding.
            let hdr = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nTransfer-Encoding: chunked\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n";
            if stream.write_all(hdr.as_bytes()).await.is_err() {
                return Ok(());
            }
            let mut resp = resp;
            while let Ok(Some(chunk)) = resp.chunk().await {
                if chunk.is_empty() {
                    continue;
                }
                let size_line = format!("{:x}\r\n", chunk.len());
                if stream.write_all(size_line.as_bytes()).await.is_err()
                    || stream.write_all(&chunk).await.is_err()
                    || stream.write_all(b"\r\n").await.is_err()
                {
                    return Ok(());
                }
                let _ = stream.flush().await;
            }
            let _ = stream.write_all(b"0\r\n\r\n").await;
            let _ = stream.flush().await;
        }
        _ => {
            let _ = write_json(
                &mut stream,
                "404 Not Found",
                &serde_json::json!({"error": "not found"}),
            )
            .await;
        }
    }
    Ok(())
}
