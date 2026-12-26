//! Crash-safe atomic preferences persistence. Contains zero secrets or credentials.
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppPreferences {
    pub theme: String,
    pub port: u16,
    pub auto_start_gateway: bool,
    pub enable_manual_handoff: bool,
    pub enable_local_runtime: bool,
    pub local_runtime_port: u16,
    pub local_runtime_confirmed: bool,
    pub request_timeout_secs: u64,
    pub store_credentials_in_os_vault: bool,
    pub redact_diagnostics: bool,
}

impl Default for AppPreferences {
    fn default() -> Self {
        Self {
            theme: "dark".into(),
            port: 8787,
            auto_start_gateway: false,
            enable_manual_handoff: false,
            enable_local_runtime: false,
            local_runtime_port: 11434,
            local_runtime_confirmed: false,
            request_timeout_secs: 30,
            store_credentials_in_os_vault: true,
            redact_diagnostics: true,
        }
    }
}

impl AppPreferences {
    pub fn validate(&self) -> Result<(), String> {
        if self.theme != "dark" && self.theme != "light" {
            return Err("Theme must be 'dark' or 'light'.".into());
        }
        if self.port < 1024 {
            return Err("Gateway port must be between 1024 and 65535.".into());
        }
        if self.local_runtime_port < 1024 {
            return Err("Local runtime port must be between 1024 and 65535.".into());
        }
        if self.enable_local_runtime && self.local_runtime_port == self.port {
            return Err("Local runtime port must differ from the gateway port.".into());
        }
        if !(5..=300).contains(&self.request_timeout_secs) {
            return Err("Request timeout must be between 5 and 300 seconds.".into());
        }
        Ok(())
    }
}

pub fn default_config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("LIBERTY")
}

pub fn load_preferences(dir: &Path) -> AppPreferences {
    let path = dir.join("preferences.json");
    let Ok(bytes) = fs::read(&path) else {
        return AppPreferences::default();
    };
    match serde_json::from_slice::<AppPreferences>(&bytes) {
        Ok(p) if p.validate().is_ok() => p,
        _ => AppPreferences::default(),
    }
}

pub fn save_preferences(dir: &Path, prefs: &AppPreferences) -> Result<(), String> {
    prefs.validate()?;
    fs::create_dir_all(dir).map_err(|e| format!("Failed to create config directory: {e}"))?;
    let target = dir.join("preferences.json");
    let tmp = dir.join("preferences.json.tmp");
    let data = serde_json::to_vec_pretty(prefs)
        .map_err(|e| format!("Failed to serialize preferences: {e}"))?;
    {
        let mut file =
            fs::File::create(&tmp).map_err(|e| format!("Failed to write temp preferences: {e}"))?;
        file.write_all(&data)
            .map_err(|e| format!("Failed to flush preferences: {e}"))?;
        file.sync_all()
            .map_err(|e| format!("Failed to sync preferences: {e}"))?;
    }
    fs::rename(&tmp, &target).map_err(|e| format!("Failed to replace preferences file: {e}"))?;
    Ok(())
}
