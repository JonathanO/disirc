use tokio::sync::mpsc;

// ---------------------------------------------------------------------------
// Control events
// ---------------------------------------------------------------------------

/// Events sent from the OS signal handler to the main processing task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlEvent {
    /// Config file should be reloaded (`SIGHUP` received on Unix).
    Reload,
    /// Graceful shutdown requested (`SIGTERM` or `SIGINT`).
    Shutdown,
}

// ---------------------------------------------------------------------------
// Signal handler
// ---------------------------------------------------------------------------

/// Install OS signal handlers synchronously and spawn a background task that
/// forwards them as [`ControlEvent`]s.
///
/// Installing handlers before returning avoids a startup race where signals
/// arriving before the spawned task is polled would trigger default OS actions.
/// `SIGHUP` sends [`ControlEvent::Reload`]; `SIGTERM` / `SIGINT` send
/// [`ControlEvent::Shutdown`].
pub fn spawn_signal_handler() -> mpsc::Receiver<ControlEvent> {
    use tokio::signal::unix::{SignalKind, signal};

    let (tx, rx) = mpsc::channel(4);
    let sighup = signal(SignalKind::hangup())
        .inspect_err(|e| tracing::error!("failed to install SIGHUP handler: {e}"))
        .ok();
    let sigterm = signal(SignalKind::terminate())
        .inspect_err(|e| tracing::error!("failed to install SIGTERM handler: {e}"))
        .ok();
    let sigint = signal(SignalKind::interrupt())
        .inspect_err(|e| tracing::error!("failed to install SIGINT handler: {e}"))
        .ok();

    if let (Some(sighup), Some(sigterm), Some(sigint)) = (sighup, sigterm, sigint) {
        tokio::spawn(unix_signal_loop(tx, sighup, sigterm, sigint));
    }
    rx
}

async fn unix_signal_loop(
    tx: mpsc::Sender<ControlEvent>,
    mut sighup: tokio::signal::unix::Signal,
    mut sigterm: tokio::signal::unix::Signal,
    mut sigint: tokio::signal::unix::Signal,
) {
    loop {
        let event = tokio::select! {
            res = sighup.recv() => {
                if res.is_none() {
                    break;
                }
                tracing::info!("SIGHUP received — queuing config reload");
                ControlEvent::Reload
            }
            res = sigterm.recv() => {
                if res.is_none() {
                    break;
                }
                tracing::info!("SIGTERM received — initiating graceful shutdown");
                ControlEvent::Shutdown
            }
            res = sigint.recv() => {
                if res.is_none() {
                    break;
                }
                tracing::info!("SIGINT received — initiating graceful shutdown");
                ControlEvent::Shutdown
            }
        };
        if event == ControlEvent::Shutdown {
            let _ = tx.send(ControlEvent::Shutdown).await;
            break;
        }
        // Coalesce reload signals so back-to-back SIGHUPs cannot block Shutdown.
        match tx.try_send(ControlEvent::Reload) {
            Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => {}
            Err(mpsc::error::TrySendError::Closed(_)) => break,
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    use std::time::Duration;

    /// Send a signal to ourselves and wait up to 1s for the next event.
    async fn send_signal_and_recv(
        rx: &mut mpsc::Receiver<ControlEvent>,
        signal_name: &'static str,
    ) -> ControlEvent {
        let pid = std::process::id();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            std::process::Command::new("kill")
                .args(["-s", signal_name, &pid.to_string()])
                .status()
                .unwrap_or_else(|_| panic!("failed to send {signal_name}"));
        });

        tokio::time::timeout(Duration::from_secs(1), rx.recv())
            .await
            .expect("timed out waiting for signal")
            .expect("signal channel closed")
    }

    /// All signal-delivery assertions run in one test.
    ///
    /// Every `spawn_signal_handler` call installs its own handler, and
    /// every handler alive in the process receives every signal — so
    /// running these as separate tests in parallel is racy.  Keep all
    /// signal delivery checks here, sequentially.
    ///
    /// Order matters: SIGHUP (Reload) must come before SIGTERM/SIGINT,
    /// because Shutdown breaks the signal loop and closes the channel.
    #[tokio::test]
    async fn unix_signals_map_to_control_events() {
        // SIGHUP → Reload; loop keeps running.
        let mut rx = spawn_signal_handler();
        assert_eq!(
            send_signal_and_recv(&mut rx, "HUP").await,
            ControlEvent::Reload,
            "SIGHUP should yield Reload"
        );
        assert_eq!(
            send_signal_and_recv(&mut rx, "TERM").await,
            ControlEvent::Shutdown,
            "SIGTERM should yield Shutdown"
        );

        // Fresh handler: SIGINT yields Shutdown.  A new handler is needed
        // because the previous one broke out of its loop on SIGTERM.
        let mut rx = spawn_signal_handler();
        assert_eq!(
            send_signal_and_recv(&mut rx, "INT").await,
            ControlEvent::Shutdown,
            "SIGINT should yield Shutdown"
        );
    }
}
