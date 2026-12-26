//! Serialized, cancellable subprocess lifecycle state machine for `liberty-gateway`.
//! Enforces authenticated readiness verification, strict binary resolution in release builds,
//! duplicate-instance prevention, and safe cleanup without killing unrelated processes.
use crate::diagnostics::DiagnosticLog;
use serde::Serialize;
use serde_json::Value;
use std::{
    net::{Ipv4Addr, SocketAddrV4, TcpListener},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GatewayPhase {
    Stopped,
    Starting,
    Running,
    Error,
}

#[derive(Clone, Debug)]
pub struct LaunchConfig {
    pub port: u16,
    pub client_token: String,
    pub operator_token: Option<String>,
    pub local_runtime_port: Option<u16>,
    pub local_runtime_confirmed: bool,
    pub siwc_bridge_url: Option<String>,
    pub siwc_bridge_token: Option<String>,
}

struct ManagedChild {
    child: Child,
    port: u16,
    pid: u32,
}

#[derive(Clone)]
pub struct GatewayManager {
    op_lock: Arc<tokio::sync::Mutex<()>>,
    startup_cancel: Arc<Mutex<Option<CancellationToken>>>,
    inner: Arc<Mutex<ManagerInner>>,
    diagnostics: DiagnosticLog,
}

struct ManagerInner {
    phase: GatewayPhase,
    managed: Option<ManagedChild>,
    last_error: Option<String>,
    port: u16,
}

impl Drop for ManagerInner {
    fn drop(&mut self) {
        if let Some(mut mc) = self.managed.take() {
            let _ = mc.child.kill();
            let _ = mc.child.wait();
        }
    }
}

pub fn check_port_available(port: u16) -> Result<(), String> {
    if port < 1024 {
        return Err("Port must be between 1024 and 65535.".into());
    }
    match TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)) {
        Ok(listener) => {
            drop(listener);
            Ok(())
        }
        Err(_) => Err(format!(
            "Port 127.0.0.1:{port} is already in use. LIBERTY will not terminate unrelated processes. Choose another port in Settings."
        )),
    }
}

/// Resolves the `liberty-gateway` executable.
/// In release builds, strictly requires the sibling binary next to `liberty-desktop.exe`.
/// In debug/test builds, also checks `target/<profile>/` for development ergonomics.
pub fn locate_gateway_binary() -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "liberty-gateway.exe"
    } else {
        "liberty-gateway"
    };
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(name);
        if sibling.is_file() {
            return Some(sibling);
        }
        if cfg!(debug_assertions)
            && let Some(parent) = dir.parent()
        {
            let parent_bin = parent.join(name);
            if parent_bin.is_file() {
                return Some(parent_bin);
            }
            for profile in ["release", "debug"] {
                let candidate = parent.join(profile).join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    if cfg!(debug_assertions)
        && let Ok(cwd) = std::env::current_dir()
    {
        return [
            cwd.join("target").join("release").join(name),
            cwd.join("target").join("debug").join(name),
        ]
        .into_iter()
        .find(|candidate| candidate.is_file());
    }
    None
}

async fn wait_authenticated_readiness(
    child: &mut Child,
    port: u16,
    client_token: &str,
    cancel: &CancellationToken,
) -> Result<(), String> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_millis(800))
        .build()
        .map_err(|_| "Failed to create readiness probe client.".to_string())?;
    let health_url = format!("http://127.0.0.1:{port}/health");
    let status_url = format!("http://127.0.0.1:{port}/v1/liberty/status");
    let expected_version = env!("CARGO_PKG_VERSION");
    let deadline = Instant::now() + Duration::from_secs(12);

    while Instant::now() < deadline {
        if cancel.is_cancelled() {
            return Err("Startup cancelled by operator.".into());
        }
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!("Gateway exited before becoming ready ({status})."));
        }
        // Phase 1: public health identity & version match
        if let Ok(resp) = client.get(&health_url).send().await
            && resp.status().is_success()
            && let Ok(val) = resp.json::<Value>().await
            && val.get("service").and_then(Value::as_str) == Some("liberty")
            && val.get("version").and_then(Value::as_str) == Some(expected_version)
        {
            // Phase 2: authenticated status probe verifies this instance trusts our exact credential
            let auth_resp = client
                .get(&status_url)
                .bearer_auth(client_token)
                .send()
                .await;
            match auth_resp {
                Ok(r) if r.status().is_success() => return Ok(()),
                Ok(r) => {
                    return Err(format!(
                        "Gateway on port {port} rejected our session credential (HTTP {}).",
                        r.status()
                    ));
                }
                Err(_) => {}
            }
        }
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err("Startup cancelled by operator.".into()),
            _ = tokio::time::sleep(Duration::from_millis(60)) => {}
        }
    }
    Err("Gateway authenticated readiness probe timed out.".into())
}

impl GatewayManager {
    pub fn new(default_port: u16, diagnostics: DiagnosticLog) -> Self {
        Self {
            op_lock: Arc::new(tokio::sync::Mutex::new(())),
            startup_cancel: Arc::new(Mutex::new(None)),
            inner: Arc::new(Mutex::new(ManagerInner {
                phase: GatewayPhase::Stopped,
                managed: None,
                last_error: None,
                port: default_port,
            })),
            diagnostics,
        }
    }

    pub fn snapshot(&self) -> (GatewayPhase, u16, Option<u32>, Option<String>) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mc) = g.managed.as_mut()
            && let Ok(Some(status)) = mc.child.try_wait()
        {
            let msg = format!("Managed gateway exited unexpectedly ({status}).");
            g.managed = None;
            g.phase = GatewayPhase::Error;
            g.last_error = Some(msg.clone());
            self.diagnostics.error("gateway_mgr", &msg);
        }
        let pid = g.managed.as_ref().map(|m| m.pid);
        (g.phase, g.port, pid, g.last_error.clone())
    }

    pub fn is_running(&self) -> bool {
        matches!(self.snapshot().0, GatewayPhase::Running)
    }

    /// Cancels any in-flight startup probe immediately (non-blocking signal).
    pub fn request_cancel_startup(&self) {
        if let Some(tok) = self
            .startup_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            tok.cancel();
        }
    }

    pub async fn start(&self, cfg: LaunchConfig) -> Result<u32, String> {
        let _guard = self.op_lock.lock().await;
        self.start_locked(cfg).await
    }

    async fn start_locked(&self, cfg: LaunchConfig) -> Result<u32, String> {
        // Check existing owned process and configuration invariants
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(mc) = g.managed.as_mut() {
                if let Ok(None) = mc.child.try_wait() {
                    return Err(format!(
                        "LIBERTY gateway is already running (PID {}, port {}).",
                        mc.pid, mc.port
                    ));
                }
                g.managed = None;
            }
            if cfg.local_runtime_port.is_some() && !cfg.local_runtime_confirmed {
                let err = "Confirm local-only runtime mode in Settings before attaching xOllama."
                    .to_string();
                g.phase = GatewayPhase::Error;
                g.last_error = Some(err.clone());
                self.diagnostics.warn("gateway_mgr", &err);
                return Err(err);
            }
            if cfg.local_runtime_port == Some(cfg.port) {
                let err = "Local runtime port must differ from the gateway port.".to_string();
                g.phase = GatewayPhase::Error;
                g.last_error = Some(err.clone());
                return Err(err);
            }
            if let Err(err) = check_port_available(cfg.port) {
                g.phase = GatewayPhase::Error;
                g.last_error = Some(err.clone());
                self.diagnostics.error("gateway_mgr", &err);
                return Err(err);
            }
            g.phase = GatewayPhase::Starting;
            g.port = cfg.port;
            g.last_error = None;
        }

        let Some(binary) = locate_gateway_binary() else {
            let err =
                "Could not locate liberty-gateway executable. Ensure it is installed alongside liberty-desktop."
                    .to_string();
            self.set_error(&err);
            return Err(err);
        };

        let mut cmd = Command::new(&binary);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .env_clear();

        // Allowlist only essential OS runtime variables (no provider keys or proxy vars).
        for key in [
            "SYSTEMROOT",
            "WINDIR",
            "PATH",
            "PATHEXT",
            "COMSPEC",
            "SYSTEMDRIVE",
            "OS",
            "TEMP",
            "TMP",
            "USERPROFILE",
            "HOME",
            "LOCALAPPDATA",
            "APPDATA",
        ] {
            if let Ok(val) = std::env::var(key) {
                cmd.env(key, val);
            }
        }
        cmd.env("LIBERTY_PORT", cfg.port.to_string())
            .env("LIBERTY_LOCAL_TOKEN", &cfg.client_token);

        if let Some(op_token) = &cfg.operator_token {
            cmd.env("LIBERTY_HANDOFF_TOKEN", op_token);
        }
        if let Some(rt_port) = cfg.local_runtime_port
            && cfg.local_runtime_confirmed
        {
            cmd.env("LIBERTY_LOCAL_RUNTIME_PORT", rt_port.to_string())
                .env("LIBERTY_LOCAL_RUNTIME_CONFIRMED", "1");
        }
        if let (Some(url), Some(tok)) = (&cfg.siwc_bridge_url, &cfg.siwc_bridge_token) {
            cmd.env("LIBERTY_SIWC_BRIDGE_URL", url)
                .env("LIBERTY_SIWC_BRIDGE_TOKEN", tok);
        }

        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let err = format!("Failed to launch liberty-gateway: {e}");
                self.set_error(&err);
                return Err(err);
            }
        };
        let pid = child.id();

        let cancel = CancellationToken::new();
        *self
            .startup_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(cancel.clone());

        let ready_res =
            wait_authenticated_readiness(&mut child, cfg.port, &cfg.client_token, &cancel).await;

        *self
            .startup_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;

        if let Err(err) = ready_res {
            let _ = child.kill();
            let _ = child.wait();
            if cancel.is_cancelled() {
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                g.phase = GatewayPhase::Stopped;
                g.last_error = None;
                self.diagnostics
                    .info("gateway_mgr", "Cancelled in-progress gateway startup.");
            } else {
                self.set_error(&err);
            }
            return Err(err);
        }

        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.phase = GatewayPhase::Running;
        g.port = cfg.port;
        g.last_error = None;
        g.managed = Some(ManagedChild {
            child,
            port: cfg.port,
            pid,
        });
        self.diagnostics.info(
            "gateway_mgr",
            format!(
                "Started authenticated owned gateway PID {pid} on 127.0.0.1:{}.",
                cfg.port
            ),
        );
        Ok(pid)
    }

    /// Stops any in-flight startup and cleanly terminates only the owned gateway child.
    pub async fn stop_async(&self) -> Result<(), String> {
        self.request_cancel_startup();
        let _guard = self.op_lock.lock().await;
        self.stop_locked()
    }

    /// Synchronous stop suitable for `Drop` / Tauri exit handlers.
    pub fn stop(&self) -> Result<(), String> {
        self.request_cancel_startup();
        self.stop_locked()
    }

    fn stop_locked(&self) -> Result<(), String> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut mc) = g.managed.take() {
            let pid = mc.pid;
            let _ = mc.child.kill();
            let _ = mc.child.wait();
            g.phase = GatewayPhase::Stopped;
            g.last_error = None;
            self.diagnostics
                .info("gateway_mgr", format!("Stopped owned gateway PID {pid}."));
        } else {
            g.phase = GatewayPhase::Stopped;
        }
        Ok(())
    }

    pub async fn restart(&self, cfg: LaunchConfig) -> Result<u32, String> {
        self.request_cancel_startup();
        let _guard = self.op_lock.lock().await;
        let _ = self.stop_locked();
        tokio::time::sleep(Duration::from_millis(80)).await;
        self.start_locked(cfg).await
    }

    /// Atomic restart helper for credential rotation: if the new config fails, tries to restore `fallback_cfg`.
    pub async fn restart_with_rollback(
        &self,
        new_cfg: LaunchConfig,
        fallback_cfg: LaunchConfig,
    ) -> Result<u32, String> {
        self.request_cancel_startup();
        let _guard = self.op_lock.lock().await;
        let _ = self.stop_locked();
        tokio::time::sleep(Duration::from_millis(80)).await;
        match self.start_locked(new_cfg).await {
            Ok(pid) => Ok(pid),
            Err(err) => {
                self.diagnostics.warn(
                    "gateway_mgr",
                    "Credential sync restart failed; attempting rollback to previous credential.",
                );
                let _ = self.start_locked(fallback_cfg).await;
                Err(err)
            }
        }
    }

    fn set_error(&self, msg: &str) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.phase = GatewayPhase::Error;
        g.last_error = Some(msg.to_string());
        self.diagnostics.error("gateway_mgr", msg);
    }
}
