use liberty_desktop_lib::{
    agents,
    config::{self, AppPreferences},
    credentials::{CredentialStore, mask_fingerprint, valid_token},
    diagnostics::{DiagnosticLog, sanitize_message},
    gateway_mgr::{GatewayManager, GatewayPhase, LaunchConfig, check_port_available},
    runtime_probe, static_provider_policy,
};
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener};
use uuid::Uuid;

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "liberty-titan-test-{name}-{}",
        Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn free_port() -> u16 {
    let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.local_addr().unwrap().port()
}

#[test]
fn diagnostics_redact_secrets_and_truncate() {
    let redacted = sanitize_message("Auth failed: Bearer abcdef1234567890secret extra");
    assert!(!redacted.contains("abcdef1234567890secret"));
    assert!(redacted.contains("[REDACTED]"));

    let env_redacted = sanitize_message("LIBERTY_HANDOFF_TOKEN=supersecretvalue123");
    assert!(!env_redacted.contains("supersecretvalue123"));
    assert!(env_redacted.contains("[REDACTED]"));

    let long = "x".repeat(500);
    let truncated = sanitize_message(&long);
    assert!(truncated.chars().count() <= 241);

    let log = DiagnosticLog::default();
    log.error("auth", "bad header Bearer secret999");
    let snap = log.snapshot();
    assert_eq!(snap.len(), 1);
    assert!(!snap[0].message.contains("secret999"));
}

#[test]
fn preferences_validate_and_recover_from_corruption() {
    let dir = temp_dir("prefs");
    let mut prefs = AppPreferences::default();
    assert!(prefs.validate().is_ok());

    prefs.theme = "neon".into();
    assert!(prefs.validate().is_err());

    prefs = AppPreferences::default();
    prefs.port = 80;
    assert!(prefs.validate().is_err());

    prefs = AppPreferences::default();
    prefs.enable_local_runtime = true;
    prefs.local_runtime_port = prefs.port;
    assert!(prefs.validate().is_err());

    prefs = AppPreferences::default();
    prefs.request_timeout_secs = 1;
    assert!(prefs.validate().is_err());

    let valid = AppPreferences {
        theme: "light".into(),
        port: 9123,
        ..AppPreferences::default()
    };
    config::save_preferences(&dir, &valid).unwrap();
    assert_eq!(config::load_preferences(&dir), valid);

    // Corrupt file recovers safely to defaults
    std::fs::write(dir.join("preferences.json"), b"{not valid json").unwrap();
    assert_eq!(config::load_preferences(&dir), AppPreferences::default());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn credentials_are_distinct_valid_and_rotatable() {
    let store = CredentialStore::ephemeral_for_test();
    let c1 = store.client_token();
    let o1 = store.operator_token();
    assert!(valid_token(&c1));
    assert!(valid_token(&o1));
    assert_ne!(c1, o1);

    let masked = mask_fingerprint(&c1);
    assert!(!masked.contains(&c1));
    assert!(masked.contains("••••••••"));

    let _ = store.rotate_client();
    let c2 = store.client_token();
    assert_ne!(c1, c2);
    assert_ne!(c2, store.operator_token());

    let _ = store.rotate_operator();
    let o2 = store.operator_token();
    assert_ne!(o1, o2);
    assert_ne!(c2, o2);
}

#[test]
fn static_provider_policy_keeps_web_providers_disabled() {
    let cards = static_provider_policy();
    let web: Vec<_> = cards
        .iter()
        .filter(|c| c.access_mode == "unapproved_web")
        .collect();
    assert_eq!(web.len(), 7);
    assert!(
        web.iter()
            .all(|c| !c.enabled && c.ui_state == "permission_required")
    );

    let fixtures: Vec<_> = cards
        .iter()
        .filter(|c| c.access_mode == "deterministic_fixture")
        .collect();
    assert_eq!(fixtures.len(), 2);
    assert!(fixtures.iter().all(|c| c.enabled));
}

#[test]
fn port_conflict_is_detected_without_killing_owner() {
    let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let err = check_port_available(port).unwrap_err();
    assert!(err.contains("already in use"));
    drop(listener);
}

#[test]
fn agent_config_backup_and_restore_roundtrip() {
    let dir = temp_dir("backup");
    let target = dir.join("opencode.json");
    let original = r#"{"model":"original"}"#;
    std::fs::write(&target, original).unwrap();

    let entry =
        agents::backup_and_write(&dir, "opencode", &target, r#"{"model":"updated"}"#).unwrap();
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        r#"{"model":"updated"}"#
    );
    assert_eq!(agents::list_backups(&dir).len(), 1);

    agents::restore_backup(&dir, &entry.id).unwrap();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), original);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn agent_profiles_contain_expected_clients() {
    let profiles = agents::generate_agent_profiles(
        "http://127.0.0.1:8787",
        "liberty/nexus-fixture-v1",
        "deterministic_fixture",
    );
    let ids: Vec<_> = profiles.iter().map(|p| p.id).collect();
    for expected in [
        "opencode",
        "codex-compat",
        "cline",
        "roo-code",
        "aider",
        "generic-sdk",
    ] {
        assert!(ids.contains(&expected), "missing agent profile {expected}");
    }
}

#[tokio::test]
async fn runtime_probe_reports_unavailable_honestly() {
    let port = free_port();
    let status = runtime_probe::probe_local_runtime(port, false).await;
    assert!(!status.reachable);
    assert!(!status.phi4_mini_available);
    assert!(status.detail.contains("No"));
}

#[tokio::test]
async fn gateway_manager_starts_prevents_duplicates_and_stops_cleanly() {
    let diag = DiagnosticLog::default();
    let port = free_port();
    let mgr = GatewayManager::new(port, diag);
    let creds = CredentialStore::ephemeral_for_test();
    let cfg = LaunchConfig {
        port,
        client_token: creds.client_token(),
        operator_token: Some(creds.operator_token()),
        local_runtime_port: None,
        local_runtime_confirmed: false,
        siwc_bridge_url: None,
        siwc_bridge_token: None,
    };

    // Reject unconfirmed local runtime attachment
    let mut bad_cfg = cfg.clone();
    bad_cfg.local_runtime_port = Some(free_port());
    bad_cfg.local_runtime_confirmed = false;
    assert!(mgr.start(bad_cfg).await.is_err());

    // Start owned gateway
    let pid = mgr.start(cfg.clone()).await.expect("gateway should start");
    assert!(pid > 0);
    let (phase, bound_port, snap_pid, _) = mgr.snapshot();
    assert_eq!(phase, GatewayPhase::Running);
    assert_eq!(bound_port, port);
    assert_eq!(snap_pid, Some(pid));

    // Duplicate instance rejected
    assert!(mgr.start(cfg).await.is_err());

    // Stop cleanly
    mgr.stop().unwrap();
    let (phase_after, _, pid_after, _) = mgr.snapshot();
    assert_eq!(phase_after, GatewayPhase::Stopped);
    assert_eq!(pid_after, None);
}

#[test]
fn os_credential_manager_roundtrip_works_on_windows() {
    let account = format!("omega-probe-{}", Uuid::new_v4().simple());
    let ok = liberty_desktop_lib::credentials::verify_os_vault_roundtrip(&account)
        .expect("Windows Credential Manager roundtrip must succeed");
    assert!(ok, "stored and retrieved OS vault credential must match");
}

#[test]
fn backup_rejects_path_traversal_and_tampered_sha256() {
    let dir = temp_dir("tamper");
    let target = dir.join("config.json");
    std::fs::write(&target, r#"{"safe":true}"#).unwrap();

    // Reject path traversal in agent_id
    assert!(agents::backup_and_write(&dir, "../evil", &target, r#"{"bad":true}"#).is_err());
    assert!(agents::backup_and_write(&dir, "a/b", &target, r#"{"bad":true}"#).is_err());

    // Valid backup
    let entry = agents::backup_and_write(&dir, "opencode", &target, r#"{"v":2}"#).unwrap();
    // Tamper with backup bytes on disk
    std::fs::write(&entry.backup_path, r#"{"tampered":true}"#).unwrap();
    let err = agents::restore_backup(&dir, &entry.id).unwrap_err();
    assert!(
        err.contains("SHA-256"),
        "expected SHA-256 mismatch error, got: {err}"
    );
    // Reject path traversal in backup_id
    assert!(agents::restore_backup(&dir, "../manifest").is_err());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn concurrent_start_allows_only_one_owned_gateway() {
    let diag = DiagnosticLog::default();
    let port = free_port();
    let mgr = GatewayManager::new(port, diag);
    let creds = CredentialStore::ephemeral_for_test();
    let cfg = LaunchConfig {
        port,
        client_token: creds.client_token(),
        operator_token: None,
        local_runtime_port: None,
        local_runtime_confirmed: false,
        siwc_bridge_url: None,
        siwc_bridge_token: None,
    };

    let m1 = mgr.clone();
    let m2 = mgr.clone();
    let c1 = cfg.clone();
    let c2 = cfg.clone();
    let (r1, r2) = tokio::join!(m1.start(c1), m2.start(c2));
    let successes = usize::from(r1.is_ok()) + usize::from(r2.is_ok());
    assert_eq!(successes, 1, "exactly one concurrent start must succeed");
    mgr.stop_async().await.unwrap();
}

#[tokio::test]
async fn credential_rotation_synchronizes_gateway_and_invalidates_old_token() {
    let diag = DiagnosticLog::default();
    let port = free_port();
    let mgr = GatewayManager::new(port, diag);
    let creds = CredentialStore::ephemeral_for_test();
    let old_token = creds.client_token();

    let cfg = LaunchConfig {
        port,
        client_token: old_token.clone(),
        operator_token: None,
        local_runtime_port: None,
        local_runtime_confirmed: false,
        siwc_bridge_url: None,
        siwc_bridge_token: None,
    };
    mgr.start(cfg.clone()).await.unwrap();

    // Rotate token and sync gateway
    let snap = creds.prepare_rotation("client").unwrap();
    let _ = creds.commit_rotation(&snap).unwrap();
    let new_token = creds.client_token();
    assert_ne!(old_token, new_token);

    let new_cfg = LaunchConfig {
        port,
        client_token: new_token.clone(),
        operator_token: None,
        local_runtime_port: None,
        local_runtime_confirmed: false,
        siwc_bridge_url: None,
        siwc_bridge_token: None,
    };
    mgr.restart_with_rollback(new_cfg, cfg).await.unwrap();

    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let status_url = format!("http://127.0.0.1:{port}/v1/liberty/status");
    let old_resp = client
        .get(&status_url)
        .bearer_auth(&old_token)
        .send()
        .await
        .unwrap();
    assert_eq!(
        old_resp.status().as_u16(),
        401,
        "old token must be invalidated"
    );

    let new_resp = client
        .get(&status_url)
        .bearer_auth(&new_token)
        .send()
        .await
        .unwrap();
    assert_eq!(
        new_resp.status().as_u16(),
        200,
        "new token must work immediately"
    );

    mgr.stop_async().await.unwrap();
}

#[tokio::test]
async fn manager_detects_unexpected_crash_and_recovers() {
    let diag = DiagnosticLog::default();
    let port = free_port();
    let mgr = GatewayManager::new(port, diag);
    let creds = CredentialStore::ephemeral_for_test();
    let cfg = LaunchConfig {
        port,
        client_token: creds.client_token(),
        operator_token: None,
        local_runtime_port: None,
        local_runtime_confirmed: false,
        siwc_bridge_url: None,
        siwc_bridge_token: None,
    };
    let pid = mgr.start(cfg.clone()).await.unwrap();

    // Simulate unexpected external termination of the owned child PID
    let killed = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/F"])
        .output()
        .expect("taskkill invocation failed");
    assert!(
        killed.status.success(),
        "taskkill failed: {}",
        String::from_utf8_lossy(&killed.stderr)
    );

    let mut detected_error = false;
    for _ in 0..20 {
        if mgr.snapshot().0 == GatewayPhase::Error {
            detected_error = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(detected_error, "expected manager to detect crashed gateway");
    let (phase, _, snap_pid, err) = mgr.snapshot();
    assert_eq!(phase, GatewayPhase::Error);
    assert_eq!(snap_pid, None);
    assert!(err.is_some());

    // Recover cleanly
    let pid2 = mgr.start(cfg).await.unwrap();
    assert!(pid2 > 0);
    assert_eq!(mgr.snapshot().0, GatewayPhase::Running);
    mgr.stop_async().await.unwrap();
}

#[tokio::test]
async fn tx_lock_serializes_concurrent_rotations_and_lifecycle_ops() {
    let dir = temp_dir("txlock");
    let port = free_port();
    let state = liberty_desktop_lib::AppState::ephemeral_for_test(dir.clone(), port);

    // Start gateway inside tx_lock
    {
        let _tx = state.tx_lock.lock().await;
        state.gateway.start(state.launch_config()).await.unwrap();
    }
    let initial = state.creds.client_token();

    // Two simultaneous client rotations must serialize cleanly and leave gateway synced with final token
    let s1 = state.clone();
    let s2 = state.clone();
    let (r1, r2) = tokio::join!(
        liberty_desktop_lib::rotate_credential_tx(&s1, "client"),
        liberty_desktop_lib::rotate_credential_tx(&s2, "client"),
    );
    assert!(r1.is_ok() && r2.is_ok());

    let final_tok = state.creds.client_token();
    assert_ne!(initial, final_tok);
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let url = format!("http://127.0.0.1:{port}/v1/liberty/status");
    assert_eq!(
        client
            .get(&url)
            .bearer_auth(&initial)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        401,
        "initial token must be rejected after concurrent rotations"
    );
    assert_eq!(
        client
            .get(&url)
            .bearer_auth(&final_tok)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        200,
        "final committed token must be accepted by running gateway"
    );

    // Concurrent stop + rotate must leave consistent state (either stopped with rotated token ready, never split-brain)
    let stop_state = state.clone();
    let rot_state = state.clone();
    let (_rs, _rr) = tokio::join!(
        async {
            stop_state.gateway.request_cancel_startup();
            let _tx = stop_state.tx_lock.lock().await;
            stop_state.gateway.stop_async().await
        },
        liberty_desktop_lib::rotate_credential_tx(&rot_state, "client"),
    );
    assert_eq!(state.gateway.snapshot().0, GatewayPhase::Stopped);

    // Restarting after concurrent stop+rotate must accept the latest token
    let after_stop_tok = state.creds.client_token();
    {
        let _tx = state.tx_lock.lock().await;
        state.gateway.start(state.launch_config()).await.unwrap();
    }
    assert_eq!(
        client
            .get(&url)
            .bearer_auth(&after_stop_tok)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        200
    );

    state.gateway.stop_async().await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn example_sdk_adapter_passes_conformance_kit() {
    let adapter = liberty_core::sdk::ExampleEchoAdapter;
    let mut reg = liberty_core::sdk::UniversalRegistry::new();
    reg.register(
        liberty_core::sdk::ExampleEchoAdapter::spec(),
        std::sync::Arc::new(liberty_core::sdk::ExampleEchoAdapter),
    )
    .expect("reference adapter must register cleanly");
    liberty_core::sdk::run_adapter_conformance_suite(&adapter, "liberty/example-echo-v1")
        .await
        .expect("reference adapter must pass conformance kit");
}
