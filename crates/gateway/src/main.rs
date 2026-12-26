use liberty_gateway::{DEFAULT_PORT, GatewayState, router};
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener};

fn run_diagnose() {
    let port: u16 = std::env::var("LIBERTY_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(DEFAULT_PORT);
    let port_free = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)).is_ok();
    let local_token_set = std::env::var("LIBERTY_LOCAL_TOKEN")
        .map(|t| t.len() >= 32 && t.len() <= 128)
        .unwrap_or(false);
    let handoff_token_set = std::env::var("LIBERTY_HANDOFF_TOKEN")
        .map(|t| t.len() >= 32 && t.len() <= 128)
        .unwrap_or(false);
    let runtime_port = std::env::var("LIBERTY_LOCAL_RUNTIME_PORT").ok();
    let runtime_confirmed = std::env::var("LIBERTY_LOCAL_RUNTIME_CONFIRMED").as_deref() == Ok("1");
    println!(
        "{}",
        serde_json::json!({
            "service": "liberty-gateway",
            "version": env!("CARGO_PKG_VERSION"),
            "bind_host": "127.0.0.1",
            "port": port,
            "port_available": port_free,
            "client_token_valid_shape": local_token_set,
            "operator_token_valid_shape": handoff_token_set,
            "local_runtime_port_configured": runtime_port,
            "local_runtime_confirmed": runtime_confirmed,
            "external_web_automation": false,
            "secrets_printed": false
        })
    );
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().any(|a| a == "--diagnose") {
        run_diagnose();
        return Ok(());
    }
    let token = std::env::var("LIBERTY_LOCAL_TOKEN").map_err(|_| "Set LIBERTY_LOCAL_TOKEN to a strong randomly generated local credential (32–128 URL-safe characters). No provider API key is needed.")?;
    let port: u16 = std::env::var("LIBERTY_PORT").map_or(Ok(DEFAULT_PORT), |v| v.parse())?;
    let mut state = GatewayState::new(token, port)?;
    if let Ok(operator) = std::env::var("LIBERTY_HANDOFF_TOKEN") {
        state = state.with_handoff(operator)?;
    }
    if let Ok(companion) = std::env::var("LIBERTY_COMPANION_TOKEN") {
        state = state.with_companion(companion)?;
    }
    if let (Ok(siwc_url), Ok(siwc_token)) = (
        std::env::var("LIBERTY_SIWC_BRIDGE_URL"),
        std::env::var("LIBERTY_SIWC_BRIDGE_TOKEN"),
    ) {
        state = state.with_siwc_bridge(siwc_url, siwc_token).await?;
    }
    if let Ok(runtime_port) = std::env::var("LIBERTY_LOCAL_RUNTIME_PORT") {
        if std::env::var("LIBERTY_LOCAL_RUNTIME_CONFIRMED").as_deref() != Ok("1") {
            return Err("Set LIBERTY_LOCAL_RUNTIME_CONFIRMED=1 only after verifying the chosen loopback runtime is local-only with cloud disabled".into());
        }
        state = state.with_local_runtime(runtime_port.parse()?).await?;
    }
    let listener =
        tokio::net::TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)).await?;
    println!(
        "LIBERTY v{} listening on http://127.0.0.1:{port} - local-only gateway; no external provider traffic.",
        env!("CARGO_PKG_VERSION")
    );
    axum::serve(listener, router(state))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
