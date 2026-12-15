mod config;
mod headroom;
mod oauth;
mod prompt_savers;
mod quota;
mod server;
mod store;
mod streaming;
mod token_count;
mod tool_compaction;
mod translate;
mod webhook;

use std::{env, net::IpAddr};
use store::AppState;
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let host = env::var("D_ROUTER_HOST").unwrap_or_else(|_| "127.0.0.1".to_owned());
    let port = env::var("D_ROUTER_PORT")
        .ok()
        .and_then(|p| p.parse::<u16>().ok())
        .unwrap_or(20128);
    let ip: IpAddr = host.parse()?;
    let state = AppState::load()?;

    if !ip.is_loopback() && (!state.api_auth_configured().await || state.0.admin_token.is_none()) {
        anyhow::bail!(
            "Refusing non-loopback bind: configure an active API key and D_ROUTER_ADMIN_TOKEN first"
        );
    }

    let address = format!("{host}:{port}");
    let listener = TcpListener::bind(&address).await?;
    tracing::info!("D-router listening at http://{address}");
    tracing::info!("Dashboard: http://{address}/  | OpenAI API: http://{address}/v1");
    tracing::info!("Config file: {}", state.0.config_path.display());

    axum::serve(listener, server::app(state))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
            tracing::info!("shutdown signal received");
        })
        .await?;
    Ok(())
}
