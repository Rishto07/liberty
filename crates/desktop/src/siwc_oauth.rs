//! Official Sign in with ChatGPT (SIWC) OAuth 2.0 flow for LIBERTY Desktop.
//! Uses ONLY documented public endpoints, RFC 7636 PKCE S256, real RS256 JWKS verification,
//! and Windows Credential Manager storage. Never touches browser cookies or chat history.
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const SIWC_ENCRYPTED_FILE: &str = "siwc_credentials.dpapi";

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

#[derive(Clone, Debug, Serialize, Deserialize)]
struct HostMeta {
    ext_agent_host_id: String,
    #[serde(default)]
    issued_client_id: Option<String>,
}

/// Stored securely in Windows Credential Manager — never returned to frontend IPC or logged.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct SiwcCredentialBundle {
    client_id: String,
    access_token: String,
    refresh_token: Option<String>,
    expires_at_secs: u64,
    scopes: String,
    email: Option<String>,
    name: Option<String>,
    sub: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct SiwcStatus {
    pub state: &'static str, // "disconnected" | "signing_in" | "connected" | "error"
    pub host_id: String,
    pub email: Option<String>,
    pub name: Option<String>,
    pub has_plan_usage_scope: bool,
    pub expires_at_secs: Option<u64>,
    pub last_error: Option<String>,
    pub plan_note: &'static str,
}

#[derive(Clone, Debug, Serialize)]
pub struct SiwcStartResult {
    pub authorize_url: String,
    pub redirect_uri: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct SiwcModel {
    pub id: String,
    pub display_name: String,
    pub owned_by: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct SiwcTestResult {
    pub ok: bool,
    pub model: String,
    pub latency_ms: u64,
    pub saw_response_completed: bool,
    pub output_preview: String,
    pub error: Option<String>,
    pub plan_usage_note: &'static str,
}

#[derive(Clone)]
pub struct SiwcManager {
    config_dir: PathBuf,
    inner: Arc<Mutex<SiwcInner>>,
}

struct SiwcInner {
    state: &'static str,
    cancel_signin: Option<CancellationToken>,
    last_error: Option<String>,
    cached_meta: Option<SiwcCredentialBundle>,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn load_or_create_host(config_dir: &Path) -> HostMeta {
    let path = config_dir.join("siwc_host.json");
    if let Ok(bytes) = fs::read(&path)
        && let Ok(meta) = serde_json::from_slice::<HostMeta>(&bytes)
        && meta.ext_agent_host_id.starts_with("urn:uuid:")
    {
        return meta;
    }
    let meta = HostMeta {
        ext_agent_host_id: format!("urn:uuid:{}", Uuid::new_v4()),
        issued_client_id: None,
    };
    let _ = fs::create_dir_all(config_dir);
    if let Ok(data) = serde_json::to_vec_pretty(&meta) {
        let _ = fs::write(&path, data);
    }
    meta
}

fn save_host(config_dir: &Path, meta: &HostMeta) {
    let _ = fs::create_dir_all(config_dir);
    if let Ok(data) = serde_json::to_vec_pretty(meta) {
        let _ = fs::write(config_dir.join("siwc_host.json"), data);
    }
}

#[cfg(windows)]
mod dpapi {
    use std::ptr;

    #[repr(C)]
    struct CryptoApiBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CryptProtectData(
            data_in: *const CryptoApiBlob,
            data_descr: *const u16,
            optional_entropy: *const CryptoApiBlob,
            reserved: *mut std::ffi::c_void,
            prompt_struct: *mut std::ffi::c_void,
            flags: u32,
            data_out: *mut CryptoApiBlob,
        ) -> i32;

        fn CryptUnprotectData(
            data_in: *const CryptoApiBlob,
            data_descr: *mut *mut u16,
            optional_entropy: *const CryptoApiBlob,
            reserved: *mut std::ffi::c_void,
            prompt_struct: *mut std::ffi::c_void,
            flags: u32,
            data_out: *mut CryptoApiBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(hmem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
    }

    pub fn encrypt(plaintext: &[u8]) -> Result<Vec<u8>, String> {
        let mut in_buf = plaintext.to_vec();
        let in_blob = CryptoApiBlob {
            cb_data: u32::try_from(in_buf.len())
                .map_err(|_| "Credential bundle too large for DPAPI.".to_string())?,
            pb_data: in_buf.as_mut_ptr(),
        };
        let mut out_blob = CryptoApiBlob {
            cb_data: 0,
            pb_data: ptr::null_mut(),
        };
        let ok = unsafe {
            CryptProtectData(
                &in_blob,
                ptr::null(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 || out_blob.pb_data.is_null() {
            return Err("Windows DPAPI CryptProtectData failed.".into());
        }
        let slice =
            unsafe { std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize) };
        let result = slice.to_vec();
        unsafe {
            LocalFree(out_blob.pb_data as *mut std::ffi::c_void);
        }
        Ok(result)
    }

    pub fn decrypt(ciphertext: &[u8]) -> Result<Vec<u8>, String> {
        let mut in_buf = ciphertext.to_vec();
        let in_blob = CryptoApiBlob {
            cb_data: u32::try_from(in_buf.len())
                .map_err(|_| "Encrypted credential file too large.".to_string())?,
            pb_data: in_buf.as_mut_ptr(),
        };
        let mut out_blob = CryptoApiBlob {
            cb_data: 0,
            pb_data: ptr::null_mut(),
        };
        let ok = unsafe {
            CryptUnprotectData(
                &in_blob,
                ptr::null_mut(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 || out_blob.pb_data.is_null() {
            return Err("Windows DPAPI CryptUnprotectData failed.".into());
        }
        let slice =
            unsafe { std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize) };
        let result = slice.to_vec();
        unsafe {
            LocalFree(out_blob.pb_data as *mut std::ffi::c_void);
        }
        Ok(result)
    }
}

fn bundle_path(config_dir: &Path) -> PathBuf {
    config_dir.join(SIWC_ENCRYPTED_FILE)
}

fn read_bundle_from_vault(config_dir: &Path) -> Option<SiwcCredentialBundle> {
    #[cfg(windows)]
    {
        let ciphertext = fs::read(bundle_path(config_dir)).ok()?;
        let plaintext = dpapi::decrypt(&ciphertext).ok()?;
        serde_json::from_slice(&plaintext).ok()
    }
    #[cfg(not(windows))]
    {
        let _ = config_dir;
        None
    }
}

fn write_bundle_to_vault(config_dir: &Path, bundle: &SiwcCredentialBundle) -> Result<(), String> {
    #[cfg(windows)]
    {
        fs::create_dir_all(config_dir)
            .map_err(|e| format!("Failed to create config directory: {e}"))?;
        let plaintext = serde_json::to_vec(bundle).map_err(|e| format!("Serialize error: {e}"))?;
        let ciphertext = dpapi::encrypt(&plaintext)?;
        let target = bundle_path(config_dir);
        let tmp = config_dir.join(format!(".{}.tmp", Uuid::new_v4().simple()));
        let res = (|| {
            let mut f = fs::File::create(&tmp)
                .map_err(|e| format!("Failed to create temp credential file: {e}"))?;
            f.write_all(&ciphertext)
                .map_err(|e| format!("Failed to write encrypted credentials: {e}"))?;
            f.sync_all()
                .map_err(|e| format!("Failed to sync encrypted credentials: {e}"))?;
            drop(f);
            fs::rename(&tmp, &target)
                .map_err(|e| format!("Failed to replace encrypted credentials: {e}"))
        })();
        if res.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        res
    }
    #[cfg(not(windows))]
    {
        let _ = (config_dir, bundle);
        Err("Windows DPAPI credential storage is only available on Windows.".into())
    }
}

fn delete_bundle_from_vault(config_dir: &Path) {
    let _ = fs::remove_file(bundle_path(config_dir));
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

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn parse_query_decoded(query: &str) -> HashMap<String, String> {
    query
        .split('&')
        .filter_map(|pair| {
            let (k, v) = pair.split_once('=')?;
            Some((percent_decode(k), percent_decode(v)))
        })
        .collect()
}

/// Builds the official SIWC authorization URL.
/// Includes `agent_name_hint=LIBERTY` ONLY on first-time dynamic registration; omits it for returning accounts.
pub fn build_authorize_url(
    issued_client_id: Option<&str>,
    host_id: &str,
    redirect_uri: &str,
    state: &str,
    nonce: &str,
    code_challenge: &str,
) -> String {
    let is_first_time = issued_client_id.is_none_or(|s| s.trim().is_empty());
    let cid = if is_first_time {
        SIWC_DYNAMIC_CLIENT_ID
    } else {
        issued_client_id.unwrap_or(SIWC_DYNAMIC_CLIENT_ID)
    };
    let hint_param = if is_first_time {
        format!("&agent_name_hint={}", percent_encode(SIWC_AGENT_NAME_HINT))
    } else {
        String::new()
    };
    format!(
        "{SIWC_AUTHORIZE_URL}?response_type=code&client_id={}{}&ext_agent_host_id={}&redirect_uri={}&scope={}&resource={}&state={}&nonce={}&code_challenge={}&code_challenge_method=S256",
        percent_encode(cid),
        hint_param,
        percent_encode(host_id),
        percent_encode(redirect_uri),
        percent_encode(SIWC_SCOPES),
        percent_encode(SIWC_RESOURCE),
        percent_encode(state),
        percent_encode(nonce),
        percent_encode(code_challenge),
    )
}

/// Verifies an RS256 JWT ID token signature using OpenAI's official JWKS, plus `iss`, `aud`, `exp`, `nonce`.
async fn verify_id_token_rs256(
    http: &reqwest::Client,
    id_token: &str,
    expected_aud: &str,
    expected_nonce: &str,
) -> Result<Value, String> {
    let parts: Vec<&str> = id_token.split('.').collect();
    if parts.len() != 3 {
        return Err("Malformed ID token (expected 3 JWT segments).".into());
    }
    let header_bytes = URL_SAFE_NO_PAD
        .decode(parts[0])
        .map_err(|_| "Invalid JWT header encoding.".to_string())?;
    let header: Value = serde_json::from_slice(&header_bytes)
        .map_err(|_| "Invalid JWT header JSON.".to_string())?;
    if header.get("alg").and_then(Value::as_str) != Some("RS256") {
        return Err("ID token must use RS256 algorithm.".into());
    }
    let kid = header.get("kid").and_then(Value::as_str);

    // Fetch official OpenID discovery -> jwks_uri
    let disc: Value = http
        .get(SIWC_DISCOVERY_URL)
        .send()
        .await
        .map_err(|e| format!("Failed to fetch OpenID discovery: {e}"))?
        .json()
        .await
        .map_err(|_| "Invalid OpenID discovery JSON.".to_string())?;
    let jwks_uri = disc
        .get("jwks_uri")
        .and_then(Value::as_str)
        .ok_or_else(|| "OpenID discovery missing jwks_uri.".to_string())?;
    let jwks: Value = http
        .get(jwks_uri)
        .send()
        .await
        .map_err(|e| format!("Failed to fetch JWKS: {e}"))?
        .json()
        .await
        .map_err(|_| "Invalid JWKS JSON.".to_string())?;
    let keys = jwks
        .get("keys")
        .and_then(Value::as_array)
        .ok_or_else(|| "JWKS missing 'keys' array.".to_string())?;
    let jwk = keys
        .iter()
        .find(|k| {
            k.get("kty").and_then(Value::as_str) == Some("RSA")
                && (kid.is_none() || k.get("kid").and_then(Value::as_str) == kid)
        })
        .ok_or_else(|| "Matching RSA signing key not found in official JWKS.".to_string())?;

    let n = URL_SAFE_NO_PAD
        .decode(
            jwk.get("n")
                .and_then(Value::as_str)
                .ok_or_else(|| "JWK missing modulus 'n'.".to_string())?,
        )
        .map_err(|_| "Invalid JWK 'n' base64url.".to_string())?;
    let e = URL_SAFE_NO_PAD
        .decode(
            jwk.get("e")
                .and_then(Value::as_str)
                .ok_or_else(|| "JWK missing exponent 'e'.".to_string())?,
        )
        .map_err(|_| "Invalid JWK 'e' base64url.".to_string())?;
    let sig = URL_SAFE_NO_PAD
        .decode(parts[2])
        .map_err(|_| "Invalid JWT signature encoding.".to_string())?;
    let signed_msg = format!("{}.{}", parts[0], parts[1]);

    RsaPublicKeyComponents { n: &n, e: &e }
        .verify(&RSA_PKCS1_2048_8192_SHA256, signed_msg.as_bytes(), &sig)
        .map_err(|_| "ID token RS256 signature verification FAILED.".to_string())?;

    let payload_bytes = URL_SAFE_NO_PAD
        .decode(parts[1])
        .map_err(|_| "Invalid JWT payload encoding.".to_string())?;
    let claims: Value = serde_json::from_slice(&payload_bytes)
        .map_err(|_| "Invalid JWT payload JSON.".to_string())?;

    if claims.get("iss").and_then(Value::as_str) != Some(SIWC_ISSUER) {
        return Err("ID token issuer mismatch.".into());
    }
    let aud_ok = match claims.get("aud") {
        Some(Value::String(s)) => s == expected_aud,
        Some(Value::Array(arr)) => arr.iter().any(|v| v.as_str() == Some(expected_aud)),
        _ => false,
    };
    if !aud_ok {
        return Err("ID token audience does not match issued client_id.".into());
    }
    let exp = claims
        .get("exp")
        .and_then(Value::as_u64)
        .ok_or_else(|| "ID token missing 'exp'.".to_string())?;
    if exp <= now_secs() {
        return Err("ID token has expired.".into());
    }
    if claims.get("nonce").and_then(Value::as_str) != Some(expected_nonce) {
        return Err("ID token nonce mismatch (possible replay).".into());
    }
    Ok(claims)
}

impl SiwcManager {
    pub fn init(config_dir: PathBuf) -> Self {
        let cached_meta = read_bundle_from_vault(&config_dir);
        let state = if cached_meta.is_some() {
            "connected"
        } else {
            "disconnected"
        };
        Self {
            config_dir,
            inner: Arc::new(Mutex::new(SiwcInner {
                state,
                cancel_signin: None,
                last_error: None,
                cached_meta,
            })),
        }
    }

    pub fn status(&self) -> SiwcStatus {
        let host = load_or_create_host(&self.config_dir);
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let has_plan_usage_scope = g
            .cached_meta
            .as_ref()
            .is_some_and(|b| b.scopes.split_whitespace().any(|s| s == SIWC_PLAN_SCOPE));
        SiwcStatus {
            state: g.state,
            host_id: host.ext_agent_host_id,
            email: g.cached_meta.as_ref().and_then(|b| b.email.clone()),
            name: g.cached_meta.as_ref().and_then(|b| b.name.clone()),
            has_plan_usage_scope,
            expires_at_secs: g.cached_meta.as_ref().map(|b| b.expires_at_secs),
            last_error: g.last_error.clone(),
            plan_note: "Requires eligible ChatGPT Plus/Pro account. Free-plan eligibility is not guaranteed.",
        }
    }

    pub fn cancel_sign_in(&self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tok) = g.cancel_signin.take() {
            tok.cancel();
        }
        if g.state == "signing_in" {
            g.state = if g.cached_meta.is_some() {
                "connected"
            } else {
                "disconnected"
            };
            g.last_error = Some("Sign-in cancelled by user.".into());
        }
    }

    pub fn disconnect(&self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tok) = g.cancel_signin.take() {
            tok.cancel();
        }
        delete_bundle_from_vault(&self.config_dir);
        g.cached_meta = None;
        g.state = "disconnected";
        g.last_error = None;
    }

    pub async fn start_sign_in(&self) -> Result<SiwcStartResult, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| format!("Failed to bind local OAuth callback listener: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|_| "Failed to read callback port.".to_string())?
            .port();
        let redirect_uri = format!("http://127.0.0.1:{port}/oauth/callback");

        let host = load_or_create_host(&self.config_dir);
        let client_id = host
            .issued_client_id
            .as_deref()
            .unwrap_or(SIWC_DYNAMIC_CLIENT_ID)
            .to_string();
        let state = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let nonce = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let verifier = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let mut hasher = Sha256::new();
        hasher.update(verifier.as_bytes());
        let challenge = URL_SAFE_NO_PAD.encode(hasher.finalize());

        let authorize_url = build_authorize_url(
            host.issued_client_id.as_deref(),
            &host.ext_agent_host_id,
            &redirect_uri,
            &state,
            &nonce,
            &challenge,
        );

        let cancel = CancellationToken::new();
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(old) = g.cancel_signin.take() {
                old.cancel();
            }
            g.cancel_signin = Some(cancel.clone());
            g.state = "signing_in";
            g.last_error = None;
        }

        // Open official OpenAI consent screen in default browser
        let _ = open::that(&authorize_url);

        let mgr = self.clone();
        let expected_state = state.clone();
        let expected_nonce = nonce.clone();
        let redirect_clone = redirect_uri.clone();
        let host_clone = host.clone();

        tokio::spawn(async move {
            let res = tokio::select! {
                biased;
                _ = cancel.cancelled() => Err("Sign-in cancelled.".to_string()),
                _ = tokio::time::sleep(Duration::from_secs(300)) => Err("Sign-in timed out after 5 minutes.".to_string()),
                r = handle_callback(listener, &mgr.config_dir, &host_clone, &client_id, &redirect_clone, &verifier, &expected_state, &expected_nonce) => r,
            };
            let mut g = mgr.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.cancel_signin = None;
            match res {
                Ok(bundle) => {
                    g.cached_meta = Some(bundle);
                    g.state = "connected";
                    g.last_error = None;
                }
                Err(err) => {
                    g.state = if g.cached_meta.is_some() {
                        "connected"
                    } else {
                        "error"
                    };
                    g.last_error = Some(err);
                }
            }
        });

        Ok(SiwcStartResult {
            authorize_url,
            redirect_uri,
        })
    }

    pub async fn refresh_tokens(&self) -> Result<SiwcStatus, String> {
        let current = {
            let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.cached_meta
                .clone()
                .ok_or_else(|| "No connected ChatGPT account.".to_string())?
        };
        let refresh = current
            .refresh_token
            .clone()
            .ok_or_else(|| "No refresh token stored; please sign in again.".to_string())?;
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|_| "HTTP client init failed.".to_string())?;
        let resp = http
            .post(SIWC_TOKEN_URL)
            .form(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh.as_str()),
                ("client_id", current.client_id.as_str()),
                ("resource", SIWC_RESOURCE),
            ])
            .send()
            .await
            .map_err(|e| format!("Token refresh request failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!(
                "Token refresh rejected (HTTP {}). Please sign in again.",
                resp.status()
            ));
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|_| "Invalid token refresh JSON.".to_string())?;
        let new_access = body
            .get("access_token")
            .and_then(Value::as_str)
            .ok_or_else(|| "Refresh response missing access_token.".to_string())?
            .to_string();
        let new_refresh = body
            .get("refresh_token")
            .and_then(Value::as_str)
            .map(String::from)
            .or(current.refresh_token);
        let new_scopes = body
            .get("scope")
            .and_then(Value::as_str)
            .map(String::from)
            .unwrap_or(current.scopes);
        let expires_in = body
            .get("expires_in")
            .and_then(Value::as_u64)
            .unwrap_or(3600);
        let updated = SiwcCredentialBundle {
            access_token: new_access,
            refresh_token: new_refresh,
            scopes: new_scopes,
            expires_at_secs: now_secs() + expires_in,
            ..current
        };
        write_bundle_to_vault(&self.config_dir, &updated)?;
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.cached_meta = Some(updated);
            g.state = "connected";
            g.last_error = None;
        }
        Ok(self.status())
    }

    pub async fn valid_access_token(&self) -> Result<String, String> {
        let (tok, exp) = {
            let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let b = g
                .cached_meta
                .as_ref()
                .ok_or_else(|| "No connected ChatGPT account.".to_string())?;
            if !b.scopes.split_whitespace().any(|s| s == SIWC_PLAN_SCOPE) {
                return Err(
                    "Connected account does not have chatgpt.tokens.use.direct plan-usage scope."
                        .into(),
                );
            }
            (b.access_token.clone(), b.expires_at_secs)
        };
        if exp <= now_secs() + 60 {
            let _ = self.refresh_tokens().await?;
            let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let b = g
                .cached_meta
                .as_ref()
                .ok_or_else(|| "No connected ChatGPT account after refresh.".to_string())?;
            return Ok(b.access_token.clone());
        }
        Ok(tok)
    }

    /// Queries the official authenticated `/v1/models` catalog using the DPAPI-stored OAuth token.
    pub async fn discover_models(&self) -> Result<Vec<SiwcModel>, String> {
        let token = self.valid_access_token().await?;
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|_| "HTTP client init failed.".to_string())?;
        let resp = http
            .get(SIWC_MODELS_URL)
            .bearer_auth(&token)
            .send()
            .await
            .map_err(|e| format!("Model catalog request failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!(
                "Model catalog rejected (HTTP {}). Check plan eligibility or refresh token.",
                resp.status()
            ));
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|_| "Invalid model catalog JSON.".to_string())?;
        Ok(parse_siwc_models(&body))
    }

    /// Runs ONE genuine streaming `POST https://api.openai.com/v1/responses` check
    /// strictly honoring SIWC preview limitations (`store: false`, `stream: true`, message-array input).
    pub async fn test_connection(&self, model: &str) -> Result<SiwcTestResult, String> {
        let model_trimmed = model.trim();
        if model_trimmed.is_empty() {
            return Err("Select a discovered model first.".into());
        }
        let token = self.valid_access_token().await?;
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .build()
            .map_err(|_| "HTTP client init failed.".to_string())?;
        let payload = serde_json::json!({
            "model": model_trimmed,
            "input": [{
                "role": "user",
                "content": [{
                    "type": "input_text",
                    "text": "Reply with exactly: LIBERTY SIWC OK"
                }]
            }],
            "store": false,
            "stream": true
        });
        let started = std::time::Instant::now();
        let resp = http
            .post(SIWC_RESPONSES_URL)
            .bearer_auth(&token)
            .json(&payload)
            .send()
            .await
            .map_err(|e| format!("Responses API request failed: {e}"))?;
        let status = resp.status();
        let raw = resp
            .text()
            .await
            .map_err(|e| format!("Failed reading Responses SSE stream: {e}"))?;
        let latency_ms = started.elapsed().as_millis() as u64;

        if !status.is_success() {
            return Ok(SiwcTestResult {
                ok: false,
                model: model_trimmed.to_string(),
                latency_ms,
                saw_response_completed: false,
                output_preview: String::new(),
                error: Some(format!(
                    "HTTP {status}: {}",
                    raw.chars().take(400).collect::<String>()
                )),
                plan_usage_note: "Uses eligible ChatGPT plan allowance; never uses paid API billing.",
            });
        }

        let mut text = String::new();
        let mut saw_completed = false;
        let mut stream_err: Option<String> = None;
        for line in raw.lines() {
            let Some(data) = line.strip_prefix("data: ") else {
                continue;
            };
            if data == "[DONE]" {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<Value>(data) {
                match v.get("type").and_then(Value::as_str) {
                    Some("response.output_text.delta") => {
                        if let Some(d) = v.get("delta").and_then(Value::as_str) {
                            text.push_str(d);
                        }
                    }
                    Some("response.completed") => saw_completed = true,
                    Some("error") => {
                        let msg = v
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("Stream error event");
                        stream_err = Some(msg.to_string());
                    }
                    _ => {}
                }
            }
        }
        Ok(SiwcTestResult {
            ok: saw_completed && stream_err.is_none(),
            model: model_trimmed.to_string(),
            latency_ms,
            saw_response_completed: saw_completed,
            output_preview: text.chars().take(400).collect(),
            error: stream_err,
            plan_usage_note: "Consumed eligible ChatGPT plan allowance; never uses paid API billing.",
        })
    }
}

/// Parses official SIWC model catalog (`models[].slug`, `display_name`, `visibility == "list"`),
/// preserving server ordering.
pub fn parse_siwc_models(body: &Value) -> Vec<SiwcModel> {
    body.get("models")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|m| m.get("visibility").and_then(Value::as_str) == Some("list"))
                .filter_map(|m| {
                    let slug = m.get("slug")?.as_str()?.to_string();
                    if slug.is_empty()
                        || slug.len() > 128
                        || slug.starts_with('.')
                        || slug.contains("..")
                        || !slug
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
                    {
                        return None;
                    }
                    let display_name = m
                        .get("display_name")
                        .and_then(Value::as_str)
                        .unwrap_or(&slug)
                        .to_string();
                    Some(SiwcModel {
                        id: slug,
                        display_name,
                        owned_by: "openai-siwc".to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

#[allow(clippy::too_many_arguments)]
async fn handle_callback(
    listener: TcpListener,
    config_dir: &Path,
    host: &HostMeta,
    requested_client_id: &str,
    redirect_uri: &str,
    code_verifier: &str,
    expected_state: &str,
    expected_nonce: &str,
) -> Result<SiwcCredentialBundle, String> {
    let (mut stream, _) = listener
        .accept()
        .await
        .map_err(|e| format!("Callback accept failed: {e}"))?;
    let mut buf = [0u8; 4096];
    let n = stream
        .read(&mut buf)
        .await
        .map_err(|e| format!("Callback read failed: {e}"))?;
    let req_line = String::from_utf8_lossy(&buf[..n])
        .lines()
        .next()
        .unwrap_or("")
        .to_string();
    let target = req_line.split_whitespace().nth(1).unwrap_or("");
    let query = target.split_once('?').map(|(_, q)| q).unwrap_or("");
    let params = parse_query_decoded(query);

    let reply_html = |msg: &str| {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nConnection: close\r\n\r\n<!doctype html><html><body style='font-family:system-ui;background:#0c0e12;color:#e6ebf2;padding:32px'><h2>LIBERTY — Sign in with ChatGPT</h2><p>{msg}</p><p>You may close this tab.</p></body></html>"
        )
    };

    if let Some(err) = params.get("error") {
        let msg = format!("Authorization declined or failed ({err}).");
        let _ = stream.write_all(reply_html(&msg).as_bytes()).await;
        return Err(msg);
    }
    if params.get("state").map(String::as_str) != Some(expected_state) {
        let _ = stream
            .write_all(reply_html("Invalid OAuth state parameter.").as_bytes())
            .await;
        return Err("OAuth state mismatch (possible CSRF).".into());
    }
    let code = params
        .get("code")
        .ok_or_else(|| "OAuth callback missing authorization code.".to_string())?;

    // Use the issued client_id returned in the callback during code exchange (never dynamic_agent_client).
    let exchange_client_id = if requested_client_id == SIWC_DYNAMIC_CLIENT_ID {
        params
            .get("client_id")
            .filter(|s| !s.trim().is_empty() && s.as_str() != SIWC_DYNAMIC_CLIENT_ID)
            .cloned()
            .ok_or_else(|| "Dynamic registration callback missing issued client_id.".to_string())?
    } else {
        params
            .get("client_id")
            .filter(|s| !s.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| requested_client_id.to_string())
    };

    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|_| "HTTP client init failed.".to_string())?;
    let token_resp = http
        .post(SIWC_TOKEN_URL)
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", redirect_uri),
            ("client_id", exchange_client_id.as_str()),
            ("code_verifier", code_verifier),
            ("resource", SIWC_RESOURCE),
        ])
        .send()
        .await
        .map_err(|e| format!("Token exchange failed: {e}"))?;
    if !token_resp.status().is_success() {
        let st = token_resp.status();
        let _ = stream
            .write_all(reply_html("Token exchange was rejected by OpenAI.").as_bytes())
            .await;
        return Err(format!("Token exchange rejected (HTTP {st})."));
    }
    let token_json: Value = token_resp
        .json()
        .await
        .map_err(|_| "Invalid token response JSON.".to_string())?;
    let issued_client_id = token_json
        .get("client_id")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(String::from)
        .unwrap_or(exchange_client_id);
    let access_token = token_json
        .get("access_token")
        .and_then(Value::as_str)
        .ok_or_else(|| "Missing access_token in response.".to_string())?
        .to_string();
    let refresh_token = token_json
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(String::from);
    let id_token = token_json
        .get("id_token")
        .and_then(Value::as_str)
        .ok_or_else(|| "Missing id_token in response.".to_string())?;
    let scope = token_json
        .get("scope")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let expires_in = token_json
        .get("expires_in")
        .and_then(Value::as_u64)
        .unwrap_or(3600);

    // Genuine RS256 signature + issuer + audience + expiration + nonce check
    let claims = match verify_id_token_rs256(&http, id_token, &issued_client_id, expected_nonce)
        .await
    {
        Ok(c) => c,
        Err(err) => {
            let _ = stream
                .write_all(reply_html(&format!("ID token verification failed: {err}")).as_bytes())
                .await;
            return Err(err);
        }
    };

    // Persist issued client_id for future sign-ins
    let mut updated_host = host.clone();
    updated_host.issued_client_id = Some(issued_client_id.clone());
    save_host(config_dir, &updated_host);

    let bundle = SiwcCredentialBundle {
        client_id: issued_client_id,
        access_token,
        refresh_token,
        expires_at_secs: now_secs() + expires_in,
        scopes: scope,
        email: claims
            .get("email")
            .and_then(Value::as_str)
            .map(String::from),
        name: claims.get("name").and_then(Value::as_str).map(String::from),
        sub: claims
            .get("sub")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    };
    if let Err(err) = write_bundle_to_vault(config_dir, &bundle) {
        let _ = stream
            .write_all(reply_html(&format!("Secure credential storage failed: {err}")).as_bytes())
            .await;
        return Err(err);
    }
    let _ = stream
        .write_all(
            reply_html(
                "Sign-in verified and encrypted securely with Windows DPAPI (current user).",
            )
            .as_bytes(),
        )
        .await;
    Ok(bundle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_time_dynamic_registration_includes_agent_name_hint() {
        let url = build_authorize_url(
            None,
            "urn:uuid:11111111-1111-1111-1111-111111111111",
            "http://127.0.0.1:9000/oauth/callback",
            "st1",
            "nc1",
            "ch1",
        );
        assert!(url.contains("client_id=dynamic_agent_client"));
        assert!(url.contains("agent_name_hint=LIBERTY"));
    }

    #[test]
    fn returning_account_uses_issued_client_id_and_omits_agent_name_hint() {
        let url = build_authorize_url(
            Some("client_issued_xyz"),
            "urn:uuid:11111111-1111-1111-1111-111111111111",
            "http://127.0.0.1:9000/oauth/callback",
            "st2",
            "nc2",
            "ch2",
        );
        assert!(url.contains("client_id=client_issued_xyz"));
        assert!(!url.contains("dynamic_agent_client"));
        assert!(!url.contains("agent_name_hint"));
    }

    #[test]
    fn parse_query_decodes_percent_encoding_and_plus() {
        let q = "code=abc%2B123%3D&state=st_1&client_id=cid%3Aissued&note=hello+world";
        let m = parse_query_decoded(q);
        assert_eq!(m.get("code").map(String::as_str), Some("abc+123="));
        assert_eq!(m.get("state").map(String::as_str), Some("st_1"));
        assert_eq!(m.get("client_id").map(String::as_str), Some("cid:issued"));
        assert_eq!(m.get("note").map(String::as_str), Some("hello world"));
    }

    #[cfg(windows)]
    #[test]
    fn dpapi_encrypt_decrypt_handles_oversized_credential_bundle() {
        let dir =
            std::env::temp_dir().join(format!("liberty-dpapi-test-{}", Uuid::new_v4().simple()));
        let oversized_access = format!("eyJ.{}", "A".repeat(4500));
        let oversized_refresh = format!("rt_{}", "B".repeat(3500));
        let bundle = SiwcCredentialBundle {
            client_id: "client_issued_123".into(),
            access_token: oversized_access.clone(),
            refresh_token: Some(oversized_refresh.clone()),
            expires_at_secs: 9_999_999_999,
            scopes: SIWC_SCOPES.into(),
            email: Some("dev@example.com".into()),
            name: Some("LIBERTY Tester".into()),
            sub: "user_sub_1".into(),
        };
        write_bundle_to_vault(&dir, &bundle).expect("DPAPI write must succeed for >8KB bundle");

        // Verify disk file is encrypted (contains no plaintext token fragment)
        let raw_disk = fs::read(bundle_path(&dir)).expect("encrypted file must exist");
        assert!(!String::from_utf8_lossy(&raw_disk).contains(&oversized_access[..40]));
        assert!(!String::from_utf8_lossy(&raw_disk).contains("dev@example.com"));

        // Verify full lossless decryption (no truncation)
        let loaded = read_bundle_from_vault(&dir).expect("DPAPI decrypt must succeed");
        assert_eq!(loaded.access_token, oversized_access);
        assert_eq!(
            loaded.refresh_token.as_deref(),
            Some(oversized_refresh.as_str())
        );
        assert_eq!(loaded.client_id, "client_issued_123");

        delete_bundle_from_vault(&dir);
        assert!(read_bundle_from_vault(&dir).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_official_siwc_model_catalog_and_preserves_order() {
        let sample = serde_json::json!({
            "models": [
                {"slug": "zeta-model", "display_name": "Zeta Model", "visibility": "list"},
                {"slug": "hidden-model", "display_name": "Hidden", "visibility": "hide"},
                {"slug": "alpha-model", "display_name": "Alpha Model", "visibility": "list"}
            ]
        });
        let parsed = parse_siwc_models(&sample);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].id, "zeta-model");
        assert_eq!(parsed[0].display_name, "Zeta Model");
        assert_eq!(parsed[1].id, "alpha-model");
        assert_eq!(parsed[1].display_name, "Alpha Model");
    }
}
