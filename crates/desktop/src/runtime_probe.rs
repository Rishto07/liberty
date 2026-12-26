//! Loopback-only local runtime (xOllama) detection and catalog probe.
//! Never downloads model weights, modifies global config, or accesses cloud endpoints.
use serde::Serialize;
use serde_json::Value;
use std::{path::PathBuf, time::Duration};

pub const PINNED_LOCAL_MODEL_TAG: &str = "phi4-mini:latest";

#[derive(Clone, Debug, Serialize)]
pub struct RuntimeStatus {
    pub configured_port: Option<u16>,
    pub confirmed_local_only: bool,
    pub detected_binary: Option<String>,
    pub detected_models_dir: Option<String>,
    pub reachable: bool,
    pub phi4_mini_available: bool,
    pub detail: String,
}

pub fn detect_xollama_binary() -> Option<String> {
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        let candidate = PathBuf::from(local_app_data)
            .join("Programs")
            .join("xOllama")
            .join("xollama.exe");
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let exe = dir.join(if cfg!(windows) {
                "xollama.exe"
            } else {
                "xollama"
            });
            if exe.is_file() {
                return Some(exe.to_string_lossy().into_owned());
            }
        }
    }
    None
}

pub fn detect_models_dir() -> Option<String> {
    if let Some(home) = dirs::home_dir() {
        let ollama_models = home.join(".ollama").join("models");
        if ollama_models.is_dir() {
            return Some(ollama_models.to_string_lossy().into_owned());
        }
    }
    None
}

pub async fn probe_local_runtime(port: u16, confirmed_local_only: bool) -> RuntimeStatus {
    let detected_binary = detect_xollama_binary();
    let detected_models_dir = detect_models_dir();
    let mut status = RuntimeStatus {
        configured_port: Some(port),
        confirmed_local_only,
        detected_binary,
        detected_models_dir,
        reachable: false,
        phi4_mini_available: false,
        detail: String::new(),
    };

    if port < 1024 {
        status.detail = "Invalid runtime port (must be 1024–65535).".into();
        return status;
    }

    let client = match reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(2))
        .build()
    {
        Ok(c) => c,
        Err(_) => {
            status.detail = "Unable to initialize loopback HTTP probe.".into();
            return status;
        }
    };

    let url = format!("http://127.0.0.1:{port}/api/tags");
    let resp = match client.get(&url).send().await {
        Ok(r) => r,
        Err(_) => {
            status.detail = if status.detected_binary.is_some() {
                format!("No runtime listening on 127.0.0.1:{port} (start xOllama local-only).")
            } else {
                format!("No local runtime listening on 127.0.0.1:{port}.")
            };
            return status;
        }
    };

    if !resp.status().is_success() {
        status.detail = format!("Runtime returned HTTP {} on /api/tags.", resp.status());
        return status;
    }

    status.reachable = true;
    let body: Value = match resp.json().await {
        Ok(v) => v,
        Err(_) => {
            status.detail = "Runtime responded with invalid JSON catalog.".into();
            return status;
        }
    };

    let found_local = body
        .get("models")
        .and_then(Value::as_array)
        .is_some_and(|models| {
            models.iter().any(|m| {
                let name = m
                    .get("name")
                    .or_else(|| m.get("model"))
                    .and_then(Value::as_str);
                name == Some(PINNED_LOCAL_MODEL_TAG)
                    && m.get("remote_model").is_none_or(Value::is_null)
                    && m.get("remote_host").is_none_or(Value::is_null)
                    && m.get("size").and_then(Value::as_u64).is_some_and(|n| n > 0)
            })
        });

    status.phi4_mini_available = found_local;
    status.detail = if found_local && confirmed_local_only {
        "Verified local phi4-mini:latest ready on loopback.".into()
    } else if found_local {
        "phi4-mini:latest detected; confirm local-only mode in Settings to enable.".into()
    } else {
        "Runtime reachable, but pinned local phi4-mini:latest model is missing or remote-tagged."
            .into()
    };
    status
}
