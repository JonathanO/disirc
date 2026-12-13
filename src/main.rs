use std::process::ExitCode;
use std::time::Duration;

use tokio::sync::mpsc;
use tracing_subscriber::EnvFilter;

use disirc::bridge::run_bridge;
use disirc::config;
use disirc::discord::connection::run_discord;
use disirc::irc::unreal::run_connection;
use disirc::signal::spawn_signal_handler;

// mutants::skip — entry point requiring full runtime environment
#[mutants::skip]
#[tokio::main]
async fn main() -> ExitCode {
    // --- Logging ---
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    // --- Config ---
    let config_path = config::config_path_from_args();
    let cfg = match config::load_and_validate(&config_path) {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("Failed to load config: {e}");
            return ExitCode::FAILURE;
        }
    };

    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        config = %config_path.display(),
        "disirc starting"
    );

    // --- Channels ---
    // Buffer of 256 commands/events each direction; the bridge loop drains them promptly.
    let (irc_event_tx, irc_event_rx) = mpsc::channel(256);
    let (irc_cmd_tx, irc_cmd_rx) = mpsc::channel(256);
    let (discord_event_tx, discord_event_rx) = mpsc::channel(256);
    let (discord_cmd_tx, discord_cmd_rx) = mpsc::channel(256);

    // --- Signal handler ---
    let control_rx = spawn_signal_handler();

    // --- Spawn IRC connection task ---
    let mut irc_handle = {
        let irc_config = cfg.irc.clone();
        tokio::spawn(async move {
            run_connection(&irc_config, irc_cmd_rx, irc_event_tx).await;
        })
    };

    // --- Spawn Discord connection task ---
    let mut discord_handle = {
        let discord_config = cfg.discord.clone();
        let bridges = cfg.bridges.clone();
        tokio::spawn(async move {
            run_discord(&discord_config, &bridges, discord_event_tx, discord_cmd_rx).await
        })
    };

    // --- Bridge loop (exits on Shutdown signal or when either connection exits) ---
    run_bridge(
        &cfg,
        &config_path,
        irc_event_rx,
        irc_cmd_tx,
        discord_event_rx,
        discord_cmd_tx,
        control_rx,
    )
    .await;

    // Wait briefly for connection tasks to drain and shut down cleanly after
    // `run_bridge` drops `irc_cmd_tx` and `discord_cmd_tx`.
    let grace = Duration::from_secs(5);
    let mut exit_code = ExitCode::SUCCESS;

    match tokio::time::timeout(grace, &mut discord_handle).await {
        Ok(Ok(Ok(()))) => {}
        Ok(Ok(Err(_))) => {
            exit_code = ExitCode::FAILURE;
        }
        Ok(Err(join_err)) => {
            tracing::error!(error = %join_err, "Discord task panicked");
            exit_code = ExitCode::FAILURE;
        }
        Err(_) => {
            discord_handle.abort();
        }
    }

    match tokio::time::timeout(grace, &mut irc_handle).await {
        Ok(Ok(())) => {}
        Ok(Err(join_err)) => {
            tracing::error!(error = %join_err, "IRC task panicked");
            exit_code = ExitCode::FAILURE;
        }
        Err(_) => {
            irc_handle.abort();
        }
    }

    tracing::info!("disirc shutting down");
    exit_code
}
