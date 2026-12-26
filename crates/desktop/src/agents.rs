//! Coding Agent Hub profile generator and hardened reversible config backup/restore store.
//! Enforces strict ID validation, symlink/reparse-point rejection, canonical containment,
//! SHA-256 integrity checks, and atomic writes. Never silently overwrites user configs.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

#[cfg(windows)]
use std::os::windows::fs::MetadataExt;

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

#[derive(Clone, Debug, Serialize)]
pub struct AgentProfile {
    pub id: &'static str,
    pub name: &'static str,
    pub protocol: &'static str,
    pub compatibility_status: &'static str,
    pub config_format: &'static str,
    pub config_path_hint: &'static str,
    pub snippet: String,
    pub limitations: &'static str,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct BackupEntry {
    pub id: String,
    pub agent_id: String,
    pub target_path: String,
    pub backup_path: String,
    pub sha256: String,
    pub created_at_ms: u64,
}

pub fn generate_agent_profiles(
    bind_address: &str,
    model: &str,
    access_mode: &str,
) -> Vec<AgentProfile> {
    let base_url = format!("{bind_address}/v1");
    if model.is_empty()
        || model.len() > 128
        || model.contains("..")
        || !model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'/'))
    {
        return Vec::new();
    }
    let (status, limitations) = match access_mode {
        "openai_siwc_plan" if model == "gpt-6.2-astra" => (
            "verified_live",
            "OpenCode v2.6.7 verified on Tasks A-D with this model in v0.9.0; v0.10.0 live regression pending. Requires an eligible signed-in account; subject to provider plan limits.",
        ),
        "openai_siwc_plan" => (
            "experimental_siwc",
            "Account-discovered SIWC model; not yet tested in a real coding-agent task. Plan limits apply.",
        ),
        "deterministic_fixture" => (
            "partial_fixture",
            "Deterministic test fixture, not a real AI model.",
        ),
        "local_runtime" => (
            "experimental_local",
            "Text-only local runtime; no native model tool calling.",
        ),
        "manual_handoff" => (
            "human_review",
            "Human-assisted tool proposals; every response requires operator review.",
        ),
        _ => return Vec::new(),
    };
    let fixture_status =
        if access_mode == "deterministic_fixture" && model == "liberty/nexus-fixture-v1" {
            "partial_fixture"
        } else {
            "unverified"
        };
    let supports_tool_protocol = matches!(access_mode, "openai_siwc_plan" | "manual_handoff")
        || model == "liberty/nexus-fixture-v1";
    let open_code_config = serde_json::json!({
        "$schema": "https://opencode.ai/config.json",
        "providers": {
            "liberty": {
                "package": "aisdk:@ai-sdk/openai-compatible",
                "name": "LIBERTY Local",
                "settings": {
                    "baseURL": base_url,
                    "apiKey": "{env:LIBERTY_LOCAL_TOKEN}"
                },
                "models": {
                    model: { "name": model, "capabilities": { "tools": supports_tool_protocol } }
                }
            }
        },
        "model": format!("liberty/{model}"),
        "policies": [
            {"action": "provider.use", "resource": "*", "effect": "deny"},
            {"action": "provider.use", "resource": "liberty", "effect": "allow"}
        ]
    });

    vec![
        AgentProfile {
            id: "opencode",
            name: "OpenCode",
            protocol: "OpenAI-compatible Chat Completions",
            compatibility_status: status,
            config_format: "json",
            config_path_hint: "opencode.json (OpenCode v2.6.7)",
            snippet: serde_json::to_string_pretty(&open_code_config).expect("valid config JSON"),
            limitations,
        },
        AgentProfile {
            id: "codex-compat",
            name: "Codex-compatible clients",
            protocol: "OpenAI Responses API subset (stateless)",
            compatibility_status: fixture_status,
            config_format: "toml",
            config_path_hint: "~/.codex/config.toml",
            snippet: format!(
                "model = \"{model}\"\nmodel_provider = \"liberty\"\n\n[model_providers.liberty]\nname = \"LIBERTY Local\"\nbase_url = \"{base_url}\"\nenv_key = \"LIBERTY_LOCAL_TOKEN\"\nwire_api = \"responses\"\n"
            ),
            limitations: "Responses protocol subset only. Requires store=false and full history replay; actual Codex client tasks are not yet verified.",
        },
        AgentProfile {
            id: "cline",
            name: "Cline",
            protocol: "OpenAI Compatible (Chat Completions)",
            compatibility_status: "unverified",
            config_format: "text",
            config_path_hint: "VS Code extension → API Provider: OpenAI Compatible",
            snippet: format!(
                "API Provider: OpenAI Compatible\nBase URL: {base_url}\nAPI Key: <copy LIBERTY_LOCAL_TOKEN>\nModel ID: {model}\n"
            ),
            limitations: "Unverified end-to-end. Cline expects autonomous tool/edit loops which local Phi-4 Mini does not support natively.",
        },
        AgentProfile {
            id: "roo-code",
            name: "Roo Code",
            protocol: "OpenAI Compatible (Chat Completions)",
            compatibility_status: "unverified",
            config_format: "text",
            config_path_hint: "VS Code extension → Provider: OpenAI Compatible",
            snippet: format!(
                "Provider: OpenAI Compatible\nBase URL: {base_url}\nAPI Key: <copy LIBERTY_LOCAL_TOKEN>\nModel: {model}\n"
            ),
            limitations: "Unverified end-to-end. Rejects unknown request fields and unsupported structured-output or parallel-tool flags.",
        },
        AgentProfile {
            id: "aider",
            name: "Aider",
            protocol: "OpenAI-compatible CLI",
            compatibility_status: "unverified",
            config_format: "powershell",
            config_path_hint: "PowerShell session environment",
            snippet: format!(
                "$env:OPENAI_API_BASE = \"{base_url}\"\n$env:OPENAI_API_KEY = $env:LIBERTY_LOCAL_TOKEN\naider --model openai/{model} --no-auto-commits\n"
            ),
            limitations: "Aider has not been verified end to end. Use an isolated terminal; the token is a local gateway credential, not an OpenAI key.",
        },
        AgentProfile {
            id: "generic-sdk",
            name: "Generic Native SDK Client",
            protocol: "Chat Completions & Responses",
            compatibility_status: fixture_status,
            config_format: "python",
            config_path_hint: "python client",
            snippet: format!(
                "from openai import OpenAI\nimport os\n\nclient = OpenAI(\n    base_url=\"{base_url}\",\n    api_key=os.environ[\"LIBERTY_LOCAL_TOKEN\"],\n)\nresp = client.chat.completions.create(\n    model=\"{model}\",\n    messages=[{{\"role\": \"user\", \"content\": \"Hello LIBERTY\"}}],\n)\nprint(resp.choices[0].message.content)\n"
            ),
            limitations: "Earlier SDK fixture conformance passed; this selected model has not been qualified with the generic SDK client.",
        },
    ]
}

fn valid_identifier(s: &str, max: usize) -> bool {
    !s.is_empty()
        && s.len() <= max
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn ensure_regular_non_reparse(path: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(path)
        .map_err(|_| "File does not exist or cannot be inspected.".to_string())?;
    if meta.file_type().is_symlink() {
        return Err("Refusing to operate on a symbolic link.".into());
    }
    #[cfg(windows)]
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err("Refusing to operate on a Windows reparse point.".into());
    }
    if !meta.is_file() {
        return Err("Target path is not a regular file.".into());
    }
    Ok(())
}

fn atomic_write_bytes(target: &Path, data: &[u8]) -> Result<(), String> {
    let parent = target
        .parent()
        .ok_or_else(|| "Target path has no parent directory.".to_string())?;
    fs::create_dir_all(parent).map_err(|e| format!("Failed to create directory: {e}"))?;
    let tmp = parent.join(format!(
        ".{}.{}.tmp",
        target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("liberty"),
        Uuid::new_v4().simple()
    ));
    let write_res = (|| {
        let mut f = fs::File::create(&tmp).map_err(|e| format!("Temp file create failed: {e}"))?;
        f.write_all(data)
            .map_err(|e| format!("Temp file write failed: {e}"))?;
        f.sync_all()
            .map_err(|e| format!("Temp file sync failed: {e}"))?;
        drop(f);
        fs::rename(&tmp, target).map_err(|e| format!("Atomic rename failed: {e}"))
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    write_res
}

fn manifest_path(config_dir: &Path) -> PathBuf {
    config_dir.join("backups").join("manifest.json")
}

pub fn list_backups(config_dir: &Path) -> Vec<BackupEntry> {
    let path = manifest_path(config_dir);
    if ensure_regular_non_reparse(&path).is_err() {
        return Vec::new();
    }
    let Ok(bytes) = fs::read(&path) else {
        return Vec::new();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

fn save_backups(config_dir: &Path, items: &[BackupEntry]) -> Result<(), String> {
    let data = serde_json::to_vec_pretty(items).map_err(|e| format!("Serialize error: {e}"))?;
    atomic_write_bytes(&manifest_path(config_dir), &data)
}

/// Safely backs up an existing regular non-symlink file before atomically writing updated content.
pub fn backup_and_write(
    config_dir: &Path,
    agent_id: &str,
    target: &Path,
    new_content: &str,
) -> Result<BackupEntry, String> {
    if !valid_identifier(agent_id, 48) {
        return Err("Invalid agent identifier (only ASCII alphanumeric, '_', '-' allowed).".into());
    }
    ensure_regular_non_reparse(target)?;
    let original_bytes =
        fs::read(target).map_err(|e| format!("Failed to read existing target config: {e}"))?;
    let digest = sha256_hex(&original_bytes);

    let backup_dir = config_dir.join("backups");
    fs::create_dir_all(&backup_dir).map_err(|e| format!("Failed to create backup dir: {e}"))?;
    let id = Uuid::new_v4().simple().to_string();
    let backup_path = backup_dir.join(format!("{agent_id}-{id}.bak"));

    atomic_write_bytes(&backup_path, &original_bytes)?;
    atomic_write_bytes(target, new_content.as_bytes())?;

    let entry = BackupEntry {
        id,
        agent_id: agent_id.to_string(),
        target_path: target.to_string_lossy().into_owned(),
        backup_path: backup_path.to_string_lossy().into_owned(),
        sha256: digest,
        created_at_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64,
    };
    let mut all = list_backups(config_dir);
    all.push(entry.clone());
    save_backups(config_dir, &all)?;
    Ok(entry)
}

/// Restores a previously created backup after verifying containment, non-symlink status, and SHA-256 integrity.
pub fn restore_backup(config_dir: &Path, backup_id: &str) -> Result<String, String> {
    if !valid_identifier(backup_id, 64) {
        return Err("Invalid backup identifier.".into());
    }
    let all = list_backups(config_dir);
    let entry = all
        .iter()
        .find(|b| b.id == backup_id)
        .ok_or_else(|| "Backup ID not found.".to_string())?;

    let backup_dir = config_dir
        .join("backups")
        .canonicalize()
        .map_err(|_| "Backup directory does not exist.".to_string())?;
    let backup_path = Path::new(&entry.backup_path);
    ensure_regular_non_reparse(backup_path)?;
    let canonical_backup = backup_path
        .canonicalize()
        .map_err(|_| "Backup file cannot be resolved.".to_string())?;
    if !canonical_backup.starts_with(&backup_dir) {
        return Err("Refusing to restore backup outside the LIBERTY backups directory.".into());
    }

    let backup_bytes =
        fs::read(&canonical_backup).map_err(|e| format!("Failed to read backup file: {e}"))?;
    let actual_digest = sha256_hex(&backup_bytes);
    if actual_digest != entry.sha256 {
        return Err(
            "Backup integrity check failed (SHA-256 mismatch); restoration aborted.".into(),
        );
    }

    let target = Path::new(&entry.target_path);
    if target.exists() {
        ensure_regular_non_reparse(target)?;
    }
    atomic_write_bytes(target, &backup_bytes)?;
    Ok(format!("Restored {} (SHA-256 verified)", entry.target_path))
}

#[cfg(test)]
mod profile_tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn verified_model_uses_native_opencode_v2_config_and_local_credential_reference() {
        let profiles =
            generate_agent_profiles("http://127.0.0.1:8787", "gpt-6.2-astra", "openai_siwc_plan");
        let profile = profiles.iter().find(|p| p.id == "opencode").unwrap();
        assert_eq!(profile.compatibility_status, "verified_live");
        let config: Value = serde_json::from_str(&profile.snippet).unwrap();
        assert_eq!(config["model"], "liberty/gpt-6.2-astra");
        assert_eq!(
            config["providers"]["liberty"]["settings"]["baseURL"],
            "http://127.0.0.1:8787/v1"
        );
        assert_eq!(
            config["providers"]["liberty"]["settings"]["apiKey"],
            "{env:LIBERTY_LOCAL_TOKEN}"
        );
        assert_eq!(
            config["providers"]["liberty"]["models"]["gpt-6.2-astra"]["capabilities"]["tools"],
            true
        );
        assert_eq!(config["policies"][0]["effect"], "deny");
        assert_eq!(config["policies"][1]["resource"], "liberty");
        assert!(
            profiles
                .iter()
                .filter(|p| p.id != "opencode")
                .all(|p| p.compatibility_status == "unverified")
        );
    }

    #[test]
    fn unsupported_models_are_not_promoted_to_verified_live() {
        let other =
            generate_agent_profiles("http://127.0.0.1:8787", "gpt-6.3-astra", "openai_siwc_plan");
        assert_eq!(other[0].compatibility_status, "experimental_siwc");
        let fixture = generate_agent_profiles(
            "http://127.0.0.1:8787",
            "liberty/mock-v1",
            "deterministic_fixture",
        );
        assert_eq!(fixture[0].compatibility_status, "partial_fixture");
        let config: Value = serde_json::from_str(&fixture[0].snippet).unwrap();
        assert_eq!(
            config["providers"]["liberty"]["models"]["liberty/mock-v1"]["capabilities"]["tools"],
            false
        );
        assert!(
            generate_agent_profiles("http://127.0.0.1:8787", "gpt-6.2-astra", "unknown").is_empty()
        );
        assert!(
            generate_agent_profiles("http://127.0.0.1:8787", "bad model", "openai_siwc_plan")
                .is_empty()
        );
    }
}
