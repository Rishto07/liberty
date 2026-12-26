//! Official Sign in with ChatGPT (SIWC) OAuth 2.0 + Responses API contract (LIBERTY v0.9.0).
//! Uses ONLY documented public OpenAI endpoints and granted OAuth scopes.
//! Never accesses browser cookies, private chat history, or credentials from unrelated apps.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub const SIWC_ISSUER: &str = "https://auth.openai.com";
pub const SIWC_DISCOVERY_URL: &str = "https://auth.openai.com/.well-known/openid-configuration";
pub const SIWC_AUTHORIZE_URL: &str = "https://auth.openai.com/api/accounts/authorize";
pub const SIWC_TOKEN_URL: &str = "https://auth.openai.com/api/accounts/oauth/token";
pub const SIWC_RESOURCE: &str = "https://api.openai.com/v1";
pub const SIWC_MODELS_URL: &str = "https://api.openai.com/v1/models";
pub const SIWC_RESPONSES_URL: &str = "https://api.openai.com/v1/responses";
pub const SIWC_DYNAMIC_CLIENT_ID: &str = "dynamic_agent_client";
pub const SIWC_AGENT_NAME_HINT: &str = "LIBERTY";
pub const SIWC_PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
pub const SIWC_SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";

/// Preview-limited fields rejected by SIWC `POST /v1/responses` per official documentation.
const UNSUPPORTED_PREVIEW_FIELDS: &[&str] = &[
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PkcePair {
    pub verifier: String,
    pub challenge: String,
    pub method: &'static str,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VerifiedIdClaims {
    pub sub: String,
    pub email: Option<String>,
    pub name: Option<String>,
    pub iss: String,
    pub aud: String,
    pub exp: u64,
    pub nonce: String,
}

/// Base64url encoding without padding (RFC 7636).
pub fn base64url_nopad(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 63) as usize] as char);
        }
    }
    out
}

/// Generates an RFC 7636 S256 PKCE verifier/challenge pair using OS CSPRNG UUID v4 entropy.
pub fn generate_pkce_pair() -> PkcePair {
    let verifier = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let mut hasher = Sha256::new();
    hasher.update(verifier.as_bytes());
    let challenge = base64url_nopad(&hasher.finalize());
    PkcePair {
        verifier,
        challenge,
        method: "S256",
    }
}

/// Generates a stable opaque device host ID in the documented `urn:uuid:...` format.
pub fn generate_host_id() -> String {
    format!("urn:uuid:{}", Uuid::new_v4())
}

/// Generates a fresh opaque state or nonce value (256 bits).
pub fn generate_nonce() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Builds the official "Continue with ChatGPT" authorization URL for open-source/local apps.
/// Includes `ext_agent_host_id`, `agent_name_hint`, `nonce`, `state`, and PKCE `S256`.
pub fn build_authorize_url(
    client_id: Option<&str>,
    host_id: &str,
    redirect_uri: &str,
    state: &str,
    nonce: &str,
    pkce: &PkcePair,
) -> String {
    let cid = client_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(SIWC_DYNAMIC_CLIENT_ID);
    format!(
        "{SIWC_AUTHORIZE_URL}?response_type=code&client_id={}&agent_name_hint={}&ext_agent_host_id={}&redirect_uri={}&scope={}&resource={}&state={}&nonce={}&code_challenge={}&code_challenge_method={}",
        percent_encode(cid),
        percent_encode(SIWC_AGENT_NAME_HINT),
        percent_encode(host_id),
        percent_encode(redirect_uri),
        percent_encode(SIWC_SCOPES),
        percent_encode(SIWC_RESOURCE),
        percent_encode(state),
        percent_encode(nonce),
        percent_encode(&pkce.challenge),
        pkce.method
    )
}

/// Verifies standard OIDC ID-token claims (`iss`, `aud`, `exp`, `nonce`) after signature validation.
pub fn validate_id_token_claims(
    claims: &Value,
    expected_aud: &str,
    expected_nonce: &str,
    now_epoch_secs: u64,
) -> Result<VerifiedIdClaims, String> {
    let iss = claims
        .get("iss")
        .and_then(Value::as_str)
        .ok_or_else(|| "ID token missing 'iss'.".to_string())?;
    if iss != SIWC_ISSUER {
        return Err(format!("ID token issuer mismatch: got '{iss}'."));
    }

    let aud_match = match claims.get("aud") {
        Some(Value::String(s)) => s == expected_aud,
        Some(Value::Array(arr)) => arr.iter().any(|v| v.as_str() == Some(expected_aud)),
        _ => false,
    };
    if !aud_match {
        return Err("ID token audience does not match issued client_id.".into());
    }

    let exp = claims
        .get("exp")
        .and_then(Value::as_u64)
        .ok_or_else(|| "ID token missing numeric 'exp'.".to_string())?;
    if exp <= now_epoch_secs {
        return Err("ID token has expired.".into());
    }

    let nonce = claims
        .get("nonce")
        .and_then(Value::as_str)
        .ok_or_else(|| "ID token missing 'nonce'.".to_string())?;
    if nonce != expected_nonce {
        return Err("ID token nonce mismatch (possible replay).".into());
    }

    let sub = claims
        .get("sub")
        .and_then(Value::as_str)
        .ok_or_else(|| "ID token missing 'sub'.".to_string())?
        .to_string();

    Ok(VerifiedIdClaims {
        sub,
        email: claims
            .get("email")
            .and_then(Value::as_str)
            .map(String::from),
        name: claims.get("name").and_then(Value::as_str).map(String::from),
        iss: iss.to_string(),
        aud: expected_aud.to_string(),
        exp,
        nonce: nonce.to_string(),
    })
}

/// Validates granted scopes include the required `chatgpt.tokens.use.direct` plan-usage scope.
pub fn has_plan_usage_scope(scope_str: &str) -> bool {
    scope_str.split_whitespace().any(|s| s == SIWC_PLAN_SCOPE)
}

/// Validates a Responses API request body against official SIWC preview limitations.
pub fn validate_siwc_responses_payload(payload: &Value) -> Result<(), String> {
    let obj = payload
        .as_object()
        .ok_or_else(|| "SIWC payload must be a JSON object.".to_string())?;
    if obj.get("store").and_then(Value::as_bool) != Some(false) {
        return Err("SIWC requires store=false.".into());
    }
    if obj.get("stream").and_then(Value::as_bool) != Some(true) {
        return Err("SIWC requires stream=true.".into());
    }
    for field in UNSUPPORTED_PREVIEW_FIELDS {
        if obj.contains_key(*field) && !obj[*field].is_null() {
            return Err(format!(
                "subscription_sharing_unsupported_capability: field '{field}' is not supported in SIWC preview."
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn authorize_url_includes_nonce_agent_hint_and_dynamic_client_id() {
        let pkce = generate_pkce_pair();
        assert_eq!(pkce.verifier.len(), 64);
        assert_eq!(pkce.challenge.len(), 43);
        let host = generate_host_id();
        assert!(host.starts_with("urn:uuid:"));
        let url = build_authorize_url(
            None,
            &host,
            "http://127.0.0.1:8788/oauth/callback",
            "state-123",
            "nonce-456",
            &pkce,
        );
        assert!(url.starts_with(SIWC_AUTHORIZE_URL));
        assert!(url.contains("client_id=dynamic_agent_client"));
        assert!(url.contains("agent_name_hint=LIBERTY"));
        assert!(url.contains("nonce=nonce-456"));
        assert!(url.contains("state=state-123"));
        assert!(url.contains("chatgpt.tokens.use.direct"));
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains("ext_agent_host_id=urn%3Auuid%3A"));
    }

    #[test]
    fn validates_id_token_claims_strictly() {
        let claims = json!({
            "iss": SIWC_ISSUER,
            "aud": "client-abc",
            "exp": 2000,
            "nonce": "nonce-ok",
            "sub": "user-1",
            "email": "dev@example.com"
        });
        assert!(validate_id_token_claims(&claims, "client-abc", "nonce-ok", 1000).is_ok());
        assert!(validate_id_token_claims(&claims, "wrong-aud", "nonce-ok", 1000).is_err());
        assert!(validate_id_token_claims(&claims, "client-abc", "wrong-nonce", 1000).is_err());
        assert!(validate_id_token_claims(&claims, "client-abc", "nonce-ok", 2500).is_err());
        assert!(has_plan_usage_scope(
            "openid email chatgpt.tokens.use.direct"
        ));
        assert!(!has_plan_usage_scope("openid email profile"));
    }

    #[test]
    fn validates_siwc_preview_limitations_strictly() {
        let ok = json!({"model": "gpt-5", "input": "hi", "store": false, "stream": true});
        assert!(validate_siwc_responses_payload(&ok).is_ok());

        let missing_stream = json!({"model": "gpt-5", "input": "hi", "store": false});
        assert!(validate_siwc_responses_payload(&missing_stream).is_err());

        let bad_store = json!({"model": "gpt-5", "input": "hi", "store": true, "stream": true});
        assert!(validate_siwc_responses_payload(&bad_store).is_err());

        let bad_temp = json!({"model": "gpt-5", "input": "hi", "store": false, "stream": true, "temperature": 0.2});
        assert!(
            validate_siwc_responses_payload(&bad_temp)
                .unwrap_err()
                .contains("temperature")
        );
    }
}
