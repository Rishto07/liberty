//! Separate client and operator credentials backed by native OS Credential Manager.
//! On Windows, `keyring` is built with `windows-native` so credentials persist across launches.
//! Never persists secrets in plaintext files, frontend localStorage, or logs.
use keyring::Entry;
use serde::Serialize;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

const SERVICE_NAME: &str = "dev.liberty.omega";
const CLIENT_ACCOUNT: &str = "client-bearer-token";
const OPERATOR_ACCOUNT: &str = "operator-handoff-token";

#[derive(Clone, Debug, Serialize)]
pub struct MaskedCredentialInfo {
    pub role: &'static str,
    pub present: bool,
    pub source: String,
    pub fingerprint: String,
}

#[derive(Clone, Debug)]
pub struct RotationSnapshot {
    pub role: &'static str,
    previous_token: String,
    previous_source: String,
    new_token: String,
    new_source: String,
}

#[derive(Clone)]
pub struct CredentialStore {
    inner: Arc<Mutex<InnerCredentials>>,
}

struct InnerCredentials {
    client_token: String,
    client_source: String,
    operator_token: String,
    operator_source: String,
    use_os_vault: bool,
}

/// Generates a 64-character lowercase hex credential (256 bits from OS CSPRNG via UUID v4).
pub fn generate_token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

pub fn valid_token(token: &str) -> bool {
    (32..=128).contains(&token.len())
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn mask_fingerprint(token: &str) -> String {
    if token.len() < 12 {
        return "invalid".into();
    }
    format!("{}••••••••{}", &token[..4], &token[token.len() - 4..])
}

fn read_vault(service: &str, account: &str) -> Option<String> {
    let entry = Entry::new(service, account).ok()?;
    let val = entry.get_password().ok()?;
    if valid_token(&val) { Some(val) } else { None }
}

fn write_vault(service: &str, account: &str, token: &str) -> Result<(), String> {
    let entry = Entry::new(service, account).map_err(|e| format!("Keyring init: {e}"))?;
    entry
        .set_password(token)
        .map_err(|e| format!("Keyring write failed: {e}"))
}

fn delete_vault(service: &str, account: &str) {
    if let Ok(entry) = Entry::new(service, account) {
        let _ = entry.delete_credential();
    }
}

/// Verifies genuine OS Credential Manager write/read/delete roundtrip under an isolated test entry.
pub fn verify_os_vault_roundtrip(test_account: &str) -> Result<bool, String> {
    let probe = generate_token();
    write_vault(SERVICE_NAME, test_account, &probe)?;
    let read_back = read_vault(SERVICE_NAME, test_account);
    delete_vault(SERVICE_NAME, test_account);
    Ok(read_back.as_deref() == Some(probe.as_str()))
}

impl CredentialStore {
    pub fn init(use_os_vault: bool) -> Self {
        let (client_token, client_source) = if use_os_vault {
            match read_vault(SERVICE_NAME, CLIENT_ACCOUNT) {
                Some(t) => (t, "Windows Credential Manager".to_string()),
                None => {
                    let fresh = generate_token();
                    match write_vault(SERVICE_NAME, CLIENT_ACCOUNT, &fresh) {
                        Ok(()) => (fresh, "Windows Credential Manager".to_string()),
                        Err(_) => (fresh, "Session memory (vault unavailable)".to_string()),
                    }
                }
            }
        } else {
            (generate_token(), "Session memory (ephemeral)".to_string())
        };

        let (operator_token, operator_source) = if use_os_vault {
            match read_vault(SERVICE_NAME, OPERATOR_ACCOUNT) {
                Some(t) if t != client_token => (t, "Windows Credential Manager".to_string()),
                _ => {
                    let mut fresh = generate_token();
                    while fresh == client_token {
                        fresh = generate_token();
                    }
                    match write_vault(SERVICE_NAME, OPERATOR_ACCOUNT, &fresh) {
                        Ok(()) => (fresh, "Windows Credential Manager".to_string()),
                        Err(_) => (fresh, "Session memory (vault unavailable)".to_string()),
                    }
                }
            }
        } else {
            let mut fresh = generate_token();
            while fresh == client_token {
                fresh = generate_token();
            }
            (fresh, "Session memory (ephemeral)".to_string())
        };

        Self {
            inner: Arc::new(Mutex::new(InnerCredentials {
                client_token,
                client_source,
                operator_token,
                operator_source,
                use_os_vault,
            })),
        }
    }

    /// Creates an isolated in-memory store for deterministic tests (never touches OS keyring).
    pub fn ephemeral_for_test() -> Self {
        Self::init(false)
    }

    pub fn set_use_os_vault(&self, enabled: bool) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.use_os_vault = enabled;
    }

    pub fn client_token(&self) -> String {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .client_token
            .clone()
    }

    pub fn operator_token(&self) -> String {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .operator_token
            .clone()
    }

    pub fn client_source(&self) -> String {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .client_source
            .clone()
    }

    pub fn operator_source(&self) -> String {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .operator_source
            .clone()
    }

    pub fn status(&self) -> Vec<MaskedCredentialInfo> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        vec![
            MaskedCredentialInfo {
                role: "client",
                present: valid_token(&g.client_token),
                source: g.client_source.clone(),
                fingerprint: mask_fingerprint(&g.client_token),
            },
            MaskedCredentialInfo {
                role: "operator",
                present: valid_token(&g.operator_token),
                source: g.operator_source.clone(),
                fingerprint: mask_fingerprint(&g.operator_token),
            },
        ]
    }

    /// Prepares a new candidate credential without committing to OS vault until gateway sync succeeds.
    pub fn prepare_rotation(&self, role: &'static str) -> Result<RotationSnapshot, String> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let (other, previous_token, previous_source) = match role {
            "client" => (
                &g.operator_token,
                g.client_token.clone(),
                g.client_source.clone(),
            ),
            "operator" => (
                &g.client_token,
                g.operator_token.clone(),
                g.operator_source.clone(),
            ),
            _ => return Err("Unknown credential role.".into()),
        };
        let mut new_token = generate_token();
        while &new_token == other || new_token == previous_token {
            new_token = generate_token();
        }
        let new_source = if g.use_os_vault {
            "Windows Credential Manager".to_string()
        } else {
            "Session memory (ephemeral)".to_string()
        };
        Ok(RotationSnapshot {
            role,
            previous_token,
            previous_source,
            new_token,
            new_source,
        })
    }

    /// Applies the candidate token to in-memory state (and OS vault when enabled).
    pub fn commit_rotation(&self, snap: &RotationSnapshot) -> Result<MaskedCredentialInfo, String> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let actual_source = if g.use_os_vault {
            let account = if snap.role == "client" {
                CLIENT_ACCOUNT
            } else {
                OPERATOR_ACCOUNT
            };
            match write_vault(SERVICE_NAME, account, &snap.new_token) {
                Ok(()) => "Windows Credential Manager".to_string(),
                Err(_) => "Session memory (vault unavailable)".to_string(),
            }
        } else {
            snap.new_source.clone()
        };
        if snap.role == "client" {
            g.client_token = snap.new_token.clone();
            g.client_source = actual_source.clone();
        } else {
            g.operator_token = snap.new_token.clone();
            g.operator_source = actual_source.clone();
        }
        Ok(MaskedCredentialInfo {
            role: snap.role,
            present: true,
            source: actual_source,
            fingerprint: mask_fingerprint(&snap.new_token),
        })
    }

    /// Rolls back both memory and OS vault to the snapshot's previous credential on failed gateway sync.
    pub fn rollback_rotation(&self, snap: &RotationSnapshot) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.use_os_vault {
            let account = if snap.role == "client" {
                CLIENT_ACCOUNT
            } else {
                OPERATOR_ACCOUNT
            };
            let _ = write_vault(SERVICE_NAME, account, &snap.previous_token);
        }
        if snap.role == "client" {
            g.client_token = snap.previous_token.clone();
            g.client_source = snap.previous_source.clone();
        } else {
            g.operator_token = snap.previous_token.clone();
            g.operator_source = snap.previous_source.clone();
        }
    }

    /// Convenience helper for non-running unit tests; runtime code should use prepare/commit/rollback via GatewayManager.
    pub fn rotate_client(&self) -> MaskedCredentialInfo {
        let snap = self.prepare_rotation("client").expect("valid client role");
        self.commit_rotation(&snap).expect("commit succeeds")
    }

    pub fn rotate_operator(&self) -> MaskedCredentialInfo {
        let snap = self
            .prepare_rotation("operator")
            .expect("valid operator role");
        self.commit_rotation(&snap).expect("commit succeeds")
    }
}
