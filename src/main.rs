mod cli;
mod config;
mod db_backup;
mod device_oauth;
mod diagnostics;
mod images;
mod native_prompt;
mod network;
mod oauth;
mod ollama;
mod ollama_tools;
mod quota;
mod server;
mod store;
mod streaming;
mod tool_compaction;
mod translate;
mod updater;
mod webhook;

use d_router::{
    json_schema, native_catalog, native_mcp, native_media, native_optimizer, native_search,
    native_token_count, native_usage,
};
use std::{env, ffi::OsStr, future::Future, net::IpAddr, thread};

use store::AppState;
use tokio::{net::TcpListener, sync::oneshot};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args = env::args_os().skip(1);
    let command = args.next();
    match command.as_deref() {
        Some(arg) if arg == OsStr::new("doctor") => {
            if args.next().is_some() {
                anyhow::bail!("Usage: d-router doctor");
            }
            let config = store::load_config_read_only()?;
            let (host, port) = store::configured_bind();
            let api_key = env::var("D_ROUTER_API_KEY").ok();
            let report = diagnostics::doctor_report(
                &config,
                &host,
                port,
                AppState::api_auth_configured_for(&config, api_key.as_deref()),
                env::var("D_ROUTER_ADMIN_TOKEN").is_ok_and(|token| !token.is_empty()),
                store::read_only_database_readiness(&store::configured_usage_db_path()),
            );
            print!("{}", report.render_text());
            if report.has_errors() {
                anyhow::bail!("Doctor found blocking issues");
            }
            return Ok(());
        }
        Some(arg) if arg == OsStr::new("update") => {
            if args.next().is_some() {
                anyhow::bail!("Usage: d-router update");
            }
            updater::run().await?;
            return Ok(());
        }
        Some(arg) if arg == OsStr::new("restore") => {
            let backup_path = args.next().ok_or_else(|| {
                anyhow::anyhow!("Usage: d-router restore <backup-path> [database-path]")
            })?;
            let database_path = args
                .next()
                .map(std::path::PathBuf::from)
                .unwrap_or_else(store::configured_usage_db_path);
            if args.next().is_some() {
                anyhow::bail!("Usage: d-router restore <backup-path> [database-path]");
            }
            let backup_path = std::path::PathBuf::from(backup_path);
            db_backup::restore_usage_database(&backup_path, &database_path)?;
            println!(
                "Restored SQLite database {} from {}. Restart D-router to use it.",
                database_path.display(),
                backup_path.display()
            );
            return Ok(());
        }
        Some(arg) if arg == OsStr::new("--version") || arg == OsStr::new("-V") => {
            println!("d-router {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Some(arg) if arg == OsStr::new("--help") || arg == OsStr::new("-h") => {
            println!(
                "D-router {}\n\nUsage: d-router [update]\n       d-router doctor\n       d-router restore <backup-path> [database-path]\n       d-router --version\n\nDoctor reads configuration and SQLite without modifying them or contacting providers. Restore validates the backup checksum and SQLite integrity before replacing the database; stop the gateway first. Without a command, start the local gateway. An interactive menu appears when stdin and stdout are terminals; non-interactive runs continue as a server.",
                env!("CARGO_PKG_VERSION")
            );
            return Ok(());
        }
        None => {}
        Some(arg) => anyhow::bail!(
            "Unknown argument '{}'; run d-router --help",
            arg.to_string_lossy()
        ),
    }

    tracing_subscriber::fmt()
        .with_ansi(cli::stderr_color_enabled())
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let (host, port) = store::configured_bind();
    let ip: IpAddr = host.parse()?;
    let state = AppState::load()?;
    let config = state.config_snapshot().await;
    let diagnostics = diagnostics::diagnose_config(&config);
    for diagnostic in &diagnostics {
        tracing::warn!(
            code = diagnostic.code,
            "Configuration diagnostic: {}",
            diagnostic.message
        );
    }
    if !diagnostics.is_empty() {
        tracing::info!(
            count = diagnostics.len(),
            "Configuration checks found warning(s); continuing without modifying config"
        );
    }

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

    let (signal_ready_sender, signal_ready_receiver) = oneshot::channel();
    let (ctrl_c_sender, ctrl_c_receiver) = oneshot::channel();
    let mut ctrl_c_signal = Box::pin(tokio::signal::ctrl_c());
    tokio::spawn(async move {
        let mut signal_ready_sender = Some(signal_ready_sender);
        let result = std::future::poll_fn(|context| {
            if let Some(sender) = signal_ready_sender.take() {
                let _ = sender.send(());
            }
            ctrl_c_signal.as_mut().poll(context)
        })
        .await;
        if let Err(error) = result {
            tracing::warn!("Could not listen for Ctrl+C: {error}");
        }
        let _ = ctrl_c_sender.send(());
    });
    signal_ready_receiver.await?;

    let menu_receiver = if cli::is_interactive() {
        let (action_sender, action_receiver) = oneshot::channel();
        let dashboard_address = address.clone();
        let version = env!("CARGO_PKG_VERSION").to_owned();
        match thread::Builder::new()
            .name("d-router-cli-menu".to_owned())
            .spawn(move || {
                let action = match cli::run_menu(&dashboard_address, &version) {
                    Ok(action) => action,
                    Err(error) => {
                        eprintln!("D-router menu stopped: {error:#}");
                        cli::MenuAction::Stop
                    }
                };
                let _ = action_sender.send(action);
            }) {
            Ok(_) => Some(action_receiver),
            Err(error) => {
                tracing::warn!("Could not start the interactive menu: {error}");
                None
            }
        }
    } else {
        None
    };

    let (shutdown_reason_sender, shutdown_reason_receiver) = oneshot::channel();
    let graceful_shutdown = async move {
        let mut ctrl_c_receiver = ctrl_c_receiver;
        let reason = if let Some(mut menu_receiver) = menu_receiver {
            tokio::select! {
                _ = &mut ctrl_c_receiver => {
                    tracing::info!("shutdown signal received");
                    cli::MenuAction::Stop
                }
                action = &mut menu_receiver => action.unwrap_or(cli::MenuAction::Stop),
            }
        } else {
            let _ = ctrl_c_receiver.await;
            tracing::info!("shutdown signal received");
            cli::MenuAction::Stop
        };
        let _ = shutdown_reason_sender.send(reason);
    };

    axum::serve(
        listener,
        server::app(state).into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(graceful_shutdown)
    .await?;

    let shutdown_reason = shutdown_reason_receiver
        .await
        .unwrap_or(cli::MenuAction::Stop);
    if shutdown_reason == cli::MenuAction::Update {
        updater::run().await?;
    }
    Ok(())
}
