//! Full IRC server-link connection loop for `UnrealIRCd` S2S.
//!
//! The public entry point is [`run_connection`]. On link failure it emits
//! `S2SEvent::LinkDown`, waits with full-jitter exponential backoff, and
//! reconnects. It returns cleanly when the bridge closes `cmd_rx` or `event_tx`.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Context as _;
use tokio::sync::mpsc;

use super::irc_message::{IrcCommand, IrcMessage};
use crate::config::IrcConfig;

use super::super::types::{S2SCommand, S2SEvent};
use super::connect::{IrcReader, IrcWriter, connect};
use super::framing::WriteError;
use super::translation::{translate_inbound, translate_outbound};

// ── Timing constants (overridden in tests) ─────────────────────────────────

/// How often to send a keepalive PING to the uplink.
const PING_INTERVAL: Duration = Duration::from_secs(90);

/// How long to wait for a PONG before declaring the link dead.
const PONG_TIMEOUT: Duration = Duration::from_mins(1);

/// A "never-fire" duration used to arm timers that shouldn't trigger yet.
const FAR_FUTURE: Duration = Duration::from_hours(24);

// ── Internal types ─────────────────────────────────────────────────────────

/// Timing parameters for the session loop (parameterised so tests can use
/// short durations without real sleeps).
struct SessionTimings {
    ping_interval: Duration,
    pong_timeout: Duration,
}

impl SessionTimings {
    fn production() -> Self {
        Self {
            ping_interval: PING_INTERVAL,
            pong_timeout: PONG_TIMEOUT,
        }
    }
}

/// Capabilities negotiated during the `UnrealIRCd` handshake.
struct HandshakeResult {
    /// Whether the uplink advertised `MTAGS` — gates `@time=` tag emission.
    mtags_active: bool,
    /// Whether the uplink advertised `BIGLINES` — extends outbound body limit to 16,382 bytes.
    biglines_active: bool,
    /// Uplink SID from `PROTOCTL SID=...`, if advertised.
    #[allow(dead_code)]
    uplink_sid: Option<String>,
}

// ── Public API ─────────────────────────────────────────────────────────────

/// Compute the reconnect delay for the given attempt number (0-indexed).
///
/// Full-jitter exponential backoff: `jitter % min(5 × 2^attempt, 300)` seconds.
///
/// The random draw is a parameter so the arithmetic is deterministically
/// testable; [`backoff_delay`] supplies it from the thread RNG.
pub(crate) fn backoff_delay_from(attempt: u32, jitter: u64) -> Duration {
    const CAP_SECS: u64 = 300;
    const BASE_SECS: u64 = 5;
    let exp = BASE_SECS.saturating_mul(1u64.checked_shl(attempt).unwrap_or(u64::MAX));
    // BASE_SECS = 5, so capped is always >= 5; no zero-division guard needed.
    let capped = exp.min(CAP_SECS);
    Duration::from_secs(jitter % capped)
}

/// [`backoff_delay_from`] with the jitter drawn from the thread RNG.
pub(crate) fn backoff_delay(attempt: u32) -> Duration {
    backoff_delay_from(attempt, rand::random::<u64>())
}

/// Run the IRC connection, reconnecting on failure until shutdown.
///
/// Connects to `config.uplink:config.port`, runs the `UnrealIRCd` S2S
/// handshake, emits `S2SEvent::LinkUp`, then processes events until the link
/// fails. On failure emits `S2SEvent::LinkDown` and reconnects after a
/// full-jitter exponential backoff delay. Resets the backoff attempt counter
/// after a link is established. Returns when `cmd_rx` or `event_tx` closes.
pub async fn run_connection(
    config: &IrcConfig,
    mut cmd_rx: mpsc::Receiver<S2SCommand>,
    event_tx: mpsc::Sender<S2SEvent>,
) {
    let mut attempt: u32 = 0;
    loop {
        tracing::info!(
            attempt,
            uplink = %config.uplink,
            port = config.port,
            "Connecting to uplink"
        );
        match run_once(config, &mut cmd_rx, &event_tx, &mut attempt).await {
            Ok(()) => {
                tracing::info!("IRC connection task shutting down cleanly");
                return;
            }
            Err(e) => {
                tracing::error!("Link error: {e:#}");
            }
        }
        if event_tx.is_closed() {
            return;
        }

        let delay = backoff_delay(attempt);
        tracing::info!(
            attempt,
            delay_ms = delay.as_millis(),
            "Waiting before reconnect"
        );
        // Drain any commands arriving while the link is down, and exit
        // immediately if cmd_rx closes during backoff.
        if !sleep_and_drain_commands(delay, &mut cmd_rx).await {
            tracing::info!("IRC command channel closed during backoff; shutting down");
            return;
        }
        attempt = attempt.saturating_add(1);
    }
}

/// Wait for `delay` while discarding incoming commands. Returns `false` if
/// `cmd_rx` closes before the delay elapses.
async fn sleep_and_drain_commands(
    delay: Duration,
    cmd_rx: &mut mpsc::Receiver<S2SCommand>,
) -> bool {
    let sleep = tokio::time::sleep(delay);
    tokio::pin!(sleep);
    let mut dropped = 0usize;
    loop {
        tokio::select! {
            () = &mut sleep => {
                if dropped > 0 {
                    tracing::debug!(dropped, "Discarded queued commands while link was down");
                }
                return true;
            }
            maybe_cmd = cmd_rx.recv() => {
                if maybe_cmd.is_none() {
                    return false;
                }
                dropped += 1;
            }
        }
    }
}

// ── Internal implementation ────────────────────────────────────────────────

/// One full connection attempt: connect → handshake → session → error.
///
/// Resets `*attempt` to `0` once the handshake succeeds so that a future
/// disconnect starts from the base backoff delay.
async fn run_once(
    config: &IrcConfig,
    cmd_rx: &mut mpsc::Receiver<S2SCommand>,
    event_tx: &mpsc::Sender<S2SEvent>,
    attempt: &mut u32,
) -> anyhow::Result<()> {
    let (mut reader, mut writer) = connect(
        &config.uplink,
        config.port,
        config.tls,
        config.connect_timeout,
    )
    .await
    .context("TCP/TLS connect failed")?;

    let hs = do_handshake(&mut reader, &mut writer, config)
        .await
        .context("Handshake failed")?;

    // Drain any commands left in cmd_rx from before the link came up so they
    // cannot overtake the fresh LinkUp burst.
    let stale = std::iter::from_fn(|| cmd_rx.try_recv().ok()).count();
    if stale > 0 {
        tracing::debug!(stale, "Discarded stale commands before LinkUp");
    }

    // Handshake succeeded; reset backoff for any future disconnect.
    *attempt = 0;

    if event_tx.send(S2SEvent::LinkUp).await.is_err() {
        return Ok(());
    }

    let result = run_session(
        reader,
        writer,
        hs,
        cmd_rx,
        event_tx,
        &config.sid,
        &config.link_name,
        SessionTimings::production(),
    )
    .await;

    if let Err(ref e) = result {
        let _ = event_tx
            .send(S2SEvent::LinkDown {
                reason: e.to_string(),
            })
            .await;
    }
    result
}

/// Send our five-line S2S credential sequence to the uplink.
async fn send_credentials(writer: &mut IrcWriter, config: &IrcConfig) -> Result<(), WriteError> {
    // 1. PASS :<link_password>
    writer
        .write_message(&IrcMessage {
            tags: vec![],
            prefix: None,
            command: IrcCommand::Pass {
                password: config.link_password.clone(),
            },
        })
        .await?;

    // 2. PROTOCTL EAUTH=<link_name>   (must be first, alone on its own line)
    writer
        .write_message(&IrcMessage {
            tags: vec![],
            prefix: None,
            command: IrcCommand::Protoctl {
                tokens: vec![format!("EAUTH={}", config.link_name)],
            },
        })
        .await?;

    // 3. PROTOCTL <capability tokens>
    writer
        .write_message(&IrcMessage {
            tags: vec![],
            prefix: None,
            command: IrcCommand::Protoctl {
                tokens: vec![
                    "NOQUIT".into(),
                    "NICKv2".into(),
                    "SJOIN".into(),
                    "SJ3".into(),
                    "CLK".into(),
                    "TKLEXT2".into(),
                    "NICKIP".into(),
                    "ESVID".into(),
                    "MLOCK".into(),
                    "EXTSWHOIS".into(),
                    "MTAGS".into(),
                    "BIGLINES".into(),
                ],
            },
        })
        .await?;

    // 4. PROTOCTL SID=<our_sid>
    writer
        .write_message(&IrcMessage {
            tags: vec![],
            prefix: None,
            command: IrcCommand::Protoctl {
                tokens: vec![format!("SID={}", config.sid)],
            },
        })
        .await?;

    // 5. SERVER <link_name> 1 :<description>
    writer
        .write_message(&IrcMessage {
            tags: vec![],
            prefix: None,
            command: IrcCommand::Server {
                name: config.link_name.clone(),
                hop_count: 1,
                description: config.description.clone(),
            },
        })
        .await?;

    Ok(())
}

/// Run the `UnrealIRCd` S2S handshake with a timeout and return negotiated
/// capabilities.
///
/// Sends our credentials, then reads the uplink's credentials until `SERVER`
/// arrives. Returns `Err` if the uplink sends the wrong password, sends
/// `ERROR`, closes early, or times out.
async fn do_handshake(
    reader: &mut IrcReader,
    writer: &mut IrcWriter,
    config: &IrcConfig,
) -> anyhow::Result<HandshakeResult> {
    let timeout = Duration::from_secs(config.connect_timeout);
    tokio::time::timeout(timeout, do_handshake_inner(reader, writer, config))
        .await
        .map_err(|_| anyhow::anyhow!("Handshake timed out after {}s", config.connect_timeout))?
}

async fn do_handshake_inner(
    reader: &mut IrcReader,
    writer: &mut IrcWriter,
    config: &IrcConfig,
) -> anyhow::Result<HandshakeResult> {
    send_credentials(writer, config)
        .await
        .context("Sending handshake credentials")?;

    let mut mtags_active = false;
    let mut biglines_active = false;
    let mut uplink_sid = None;
    let mut pass_seen = false;

    loop {
        let line = reader
            .next_line()
            .await
            .context("Read during handshake")?
            .ok_or_else(|| anyhow::anyhow!("EOF during handshake"))?;

        let msg = match IrcMessage::parse(&line) {
            Ok(m) => m,
            Err(e) => {
                tracing::warn!("Unparseable line during handshake ({e}): {line:?}");
                continue;
            }
        };

        match &msg.command {
            IrcCommand::Pass { password } => {
                if *password != config.link_password {
                    let err_msg = IrcMessage {
                        tags: vec![],
                        prefix: None,
                        command: IrcCommand::Error {
                            message: "Bad password".into(),
                        },
                    };
                    let _ = writer.write_message(&err_msg).await;
                    anyhow::bail!("Uplink sent wrong link password — this is a misconfiguration");
                }
                pass_seen = true;
            }
            IrcCommand::Protoctl { tokens } => {
                for token in tokens {
                    if token == "MTAGS" {
                        mtags_active = true;
                    } else if token == "BIGLINES" {
                        biglines_active = true;
                    } else if let Some(sid) = token.strip_prefix("SID=") {
                        uplink_sid = Some(sid.to_string());
                    }
                }
            }
            // The direct uplink always introduces itself with SERVER.
            IrcCommand::Server { .. } => {
                if !pass_seen {
                    anyhow::bail!("SERVER received before PASS during handshake");
                }
                break;
            }
            IrcCommand::Error { message } => {
                anyhow::bail!("ERROR from uplink during handshake: {message}");
            }
            IrcCommand::Ping { token } => {
                // PING can arrive at any time; answer immediately.
                let pong = IrcMessage {
                    tags: vec![],
                    prefix: Some(config.sid.clone()),
                    command: IrcCommand::Pong {
                        server: config.sid.clone(),
                        token: token.clone(),
                    },
                };
                writer
                    .write_message_with_biglines(&pong, biglines_active)
                    .await
                    .context("Writing PONG during handshake")?;
            }
            _ => {
                tracing::debug!("Ignoring during handshake: {line:?}");
            }
        }
    }

    Ok(HandshakeResult {
        mtags_active,
        biglines_active,
        uplink_sid,
    })
}

/// Run the main session loop for a live link.
///
/// Handles:
/// - Inbound lines → parse → translate to `S2SEvent` → send on `event_tx`.
/// - Outbound `S2SCommand` → translate → write to wire.
/// - Inbound `PING` → immediate `PONG`.
/// - Keepalive: send `PING` every `ping_interval`; bail if no `PONG` within
///   `pong_timeout`.
#[allow(clippy::too_many_arguments)]
async fn run_session(
    mut reader: IrcReader,
    mut writer: IrcWriter,
    hs: HandshakeResult,
    cmd_rx: &mut mpsc::Receiver<S2SCommand>,
    event_tx: &mpsc::Sender<S2SEvent>,
    our_sid: &str,
    our_link_name: &str,
    timings: SessionTimings,
) -> anyhow::Result<()> {
    let ping_interval = timings.ping_interval;
    let pong_timeout = timings.pong_timeout;

    let mut ping_tick = tokio::time::interval(ping_interval);
    ping_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Consume the immediate first tick so we don't send a PING at t=0.
    ping_tick.tick().await;

    let mut waiting_for_pong = false;

    // PONG deadline: armed when we send a PING, reset when we receive a PONG.
    // Starts at FAR_FUTURE so it never fires before the first PING.
    let pong_sleep = tokio::time::sleep(FAR_FUTURE);
    tokio::pin!(pong_sleep);

    loop {
        tokio::select! {
            // Inbound line from the uplink.
            result = reader.next_line() => {
                let line = result
                    .context("Read error")?
                    .ok_or_else(|| anyhow::anyhow!("Connection closed by remote"))?;

                tracing::trace!(line = %line, "IRC ← inbound");

                let msg = match IrcMessage::parse(&line) {
                    Ok(m) => m,
                    Err(e) => {
                        tracing::warn!(line = ?line, "Failed to parse inbound line: {e}");
                        continue;
                    }
                };

                match &msg.command {
                    IrcCommand::Ping { token } => {
                        let pong = IrcMessage {
                            tags: vec![],
                            prefix: Some(our_sid.to_string()),
                            command: IrcCommand::Pong {
                                server: our_sid.to_string(),
                                token: token.clone(),
                            },
                        };
                        tracing::trace!(pong = %pong, "IRC → PONG");
                        writer
                            .write_message_with_biglines(&pong, hs.biglines_active)
                            .await
                            .context("Writing PONG")?;
                    }
                    IrcCommand::Pong { token, .. } => {
                        tracing::trace!(token = %token, "IRC ← PONG");
                        // UnrealIRCd echoes the link_name as the PONG token,
                        // not the SID we sent. Accept either.
                        if waiting_for_pong
                            && (token == our_sid || token == our_link_name)
                        {
                            waiting_for_pong = false;
                            pong_sleep
                                .as_mut()
                                .reset(tokio::time::Instant::now() + FAR_FUTURE);
                        }
                    }
                    IrcCommand::Error { message } => {
                        anyhow::bail!("ERROR from uplink: {message}");
                    }
                    _ => {
                        if let Some(event) = translate_inbound(&msg)
                            && event_tx.send(event).await.is_err()
                        {
                            return Ok(());
                        }
                    }
                }
            }

            // Outbound command from the processing task.
            maybe_cmd = cmd_rx.recv() => {
                match maybe_cmd {
                    None => return Ok(()), // channel closed = graceful shutdown
                    Some(cmd) => {
                        let is_chat_message = matches!(cmd, S2SCommand::SendMessage { .. });
                        let ts = SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_secs();
                        let msg = translate_outbound(&cmd, our_sid, hs.mtags_active, ts);
                        tracing::trace!(line = %msg, "IRC → outbound");
                        match writer
                            .write_message_with_biglines(&msg, hs.biglines_active)
                            .await
                        {
                            Ok(()) => {}
                            Err(WriteError::Serialize(e)) if is_chat_message => {
                                tracing::error!(
                                    error = %e,
                                    "Dropping unserializable outbound IRC message"
                                );
                            }
                            Err(WriteError::Serialize(e)) => {
                                return Err(e).context(
                                    "cannot serialize an outbound IRC control message; this is a bug in disirc",
                                );
                            }
                            Err(WriteError::Io(e)) => {
                                return Err(e).context("Write error");
                            }
                        }
                    }
                }
            }

            // Outgoing keepalive PING.
            _ = ping_tick.tick() => {
                let ping = IrcMessage {
                    tags: vec![],
                    prefix: None,
                    command: IrcCommand::Ping {
                        token: our_sid.to_string(),
                    },
                };
                tracing::trace!(ping = %ping, "IRC → PING");
                writer
                    .write_message_with_biglines(&ping, hs.biglines_active)
                    .await
                    .context("Writing PING")?;
                if !waiting_for_pong {
                    waiting_for_pong = true;
                    pong_sleep
                        .as_mut()
                        .reset(tokio::time::Instant::now() + pong_timeout);
                }
            }

            // PONG timeout.
            () = &mut pong_sleep, if waiting_for_pong => {
                anyhow::bail!("Ping timeout: no PONG received within {pong_timeout:?}");
            }
        }
    }
}

// ── Tests ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::irc::unreal::framing::{LineReader, LineWriter};
    use crate::test_util::within_deadline;
    use hegel::prelude::*;
    use tokio::io::AsyncWriteExt;

    // ── Helpers ──────────────────────────────────────────────────────────

    fn test_config() -> IrcConfig {
        IrcConfig {
            uplink: "127.0.0.1".into(),
            port: 6900,
            tls: false,
            link_name: "discord.test.org".into(),
            link_password: "hunter2".into(),
            sid: "002".into(),
            description: "Test Bridge".into(),
            connect_timeout: 15,
        }
    }

    /// Create an in-memory pair of (`IrcReader`, `IrcWriter`) for the "client"
    /// (our side) plus raw halves for the "uplink" (test harness) side.
    fn make_pair(
        buf: usize,
    ) -> (
        IrcReader,
        IrcWriter,
        tokio::io::ReadHalf<tokio::io::DuplexStream>,
        tokio::io::WriteHalf<tokio::io::DuplexStream>,
    ) {
        let (uplink_stream, client_stream) = tokio::io::duplex(buf);
        let (uplink_r, uplink_w) = tokio::io::split(uplink_stream);
        let (client_r, client_w) = tokio::io::split(client_stream);

        use tokio::io::{AsyncRead, AsyncWrite};
        let reader = LineReader::new(Box::new(client_r) as Box<dyn AsyncRead + Unpin + Send>);
        let writer = LineWriter::new(Box::new(client_w) as Box<dyn AsyncWrite + Unpin + Send>);
        (reader, writer, uplink_r, uplink_w)
    }

    // ── backoff_delay ─────────────────────────────────────────────────────

    /// The cap doubles per attempt and saturates at the 300s ceiling.
    ///
    /// Expected values are computed from the documented formula by hand rather
    /// than recomputed in the test — a test that re-derives `min(5 << n, 300)`
    /// agrees with a wrong implementation.
    #[test]
    fn backoff_cap_doubles_then_saturates() {
        assert_eq!(backoff_delay_from(0, 7).as_secs(), 2); // 7 % 5
        assert_eq!(backoff_delay_from(1, 7).as_secs(), 7); // 7 % 10
        assert_eq!(backoff_delay_from(2, 25).as_secs(), 5); // 25 % 20
        assert_eq!(backoff_delay_from(6, 301).as_secs(), 1); // 301 % 300, saturated
        // Shift overflow: checked_shl returns None past 63, so the cap must
        // still land on the ceiling rather than wrapping to something small.
        assert_eq!(backoff_delay_from(u32::MAX, 301).as_secs(), 1);
    }

    /// The ceiling holds for every attempt and every draw.  `attempt: u32`
    /// sweeps the shift-overflow domain that the example test above cannot
    /// exhaust.
    #[hegel::test]
    fn backoff_never_exceeds_ceiling(tc: TestCase) {
        let attempt: u32 = tc.draw(gs::integers::<u32>());
        let jitter = tc.draw(gs::integers::<u64>());
        assert!(backoff_delay_from(attempt, jitter) < Duration::from_mins(5));
    }

    /// The thread-RNG wrapper actually draws a varying jitter.
    ///
    /// Statistical rather than exact, because the draw is not injectable at
    /// this layer — that is the whole reason the arithmetic lives in
    /// `backoff_delay_from`, where it is pinned exactly above.
    #[test]
    fn backoff_delay_draws_varying_jitter() {
        // With cap=5s, rand(0,5) returns 0 with probability 1/5.
        // P(all 50 results are zero) ≈ (1/5)^50 ≈ 10^-35.
        let all_zero = (0..50).all(|_| backoff_delay(0) == Duration::ZERO);
        assert!(!all_zero, "backoff_delay returned zero on every trial");
    }

    // ── run_once ──────────────────────────────────────────────────────────

    /// `run_once` returns Err when the TCP connection is refused.
    #[tokio::test]
    async fn run_once_returns_error_on_refused_connection() {
        within_deadline(async {
            // Bind to get a free port, then drop the listener so nothing is listening.
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            drop(listener);

            let cfg = IrcConfig {
                port,
                ..test_config()
            };
            let (_cmd_tx, mut cmd_rx) = mpsc::channel::<S2SCommand>(1);
            let (event_tx, _event_rx) = mpsc::channel::<S2SEvent>(1);
            let mut attempt = 3;
            let result = run_once(&cfg, &mut cmd_rx, &event_tx, &mut attempt).await;
            assert!(result.is_err(), "expected connection error, got Ok");
            assert_eq!(attempt, 3, "attempt must not reset on failed connect");
        })
        .await;
    }

    // ── do_handshake ─────────────────────────────────────────────────────

    /// Verify the five outbound lines and that we correctly parse the uplink's
    /// credentials.
    #[tokio::test]
    async fn handshake_correct_outbound_sequence_and_parses_uplink_state() {
        within_deadline(async {
            let (mut client_r, mut client_w, uplink_r, mut uplink_w) = make_pair(65_536);

            // Server task: collect the 5 credential lines; reply with uplink creds.
            let server_task = tokio::spawn(async move {
                let mut lines = Vec::new();
                let mut reader = LineReader::new(uplink_r);
                for _ in 0..5 {
                    lines.push(reader.next_line().await.unwrap().unwrap());
                }
                uplink_w
                    .write_all(
                        b"PASS :hunter2\r\n\
                      PROTOCTL SID=001 MTAGS\r\n\
                      SERVER irc.server.org 1 :IRC Server\r\n",
                    )
                    .await
                    .unwrap();
                lines
            });

            let config = test_config();
            let result = do_handshake(&mut client_r, &mut client_w, &config)
                .await
                .unwrap();

            let sent = server_task.await.unwrap();
            assert_eq!(sent[0], "PASS :hunter2", "line 1: PASS");
            assert_eq!(
                sent[1], "PROTOCTL EAUTH=discord.test.org",
                "line 2: PROTOCTL EAUTH"
            );
            assert!(
                sent[2].starts_with("PROTOCTL NOQUIT"),
                "line 3: PROTOCTL caps; got {:?}",
                sent[2]
            );
            assert_eq!(sent[3], "PROTOCTL SID=002", "line 4: PROTOCTL SID");
            assert_eq!(
                sent[4], "SERVER discord.test.org 1 :Test Bridge",
                "line 5: SERVER"
            );

            assert!(result.mtags_active);
        })
        .await;
    }

    /// Uplink sends PROTOCTL without MTAGS → `mtags_active` is false.
    #[tokio::test]
    async fn handshake_no_mtags_if_not_advertised() {
        within_deadline(async {
            let (mut client_r, mut client_w, uplink_r, mut uplink_w) = make_pair(65_536);

            tokio::spawn(async move {
                // Read and discard the 5 outbound lines.
                let mut reader = LineReader::new(uplink_r);
                for _ in 0..5 {
                    reader.next_line().await.unwrap();
                }
                uplink_w
                    .write_all(
                        b"PASS :hunter2\r\n\
                      PROTOCTL SID=001\r\n\
                      SERVER irc.server.org 1 :IRC Server\r\n",
                    )
                    .await
                    .unwrap();
            });

            let config = test_config();
            let result = do_handshake(&mut client_r, &mut client_w, &config)
                .await
                .unwrap();

            assert!(!result.mtags_active);
        })
        .await;
    }

    /// A PING during the handshake is answered with a PONG immediately.
    #[tokio::test]
    async fn handshake_responds_to_ping() {
        within_deadline(async {
            let (mut client_r, mut client_w, uplink_r, mut uplink_w) = make_pair(65_536);

            let server_task = tokio::spawn(async move {
                let mut reader = LineReader::new(uplink_r);
                // Read the 5 credential lines.
                for _ in 0..5 {
                    reader.next_line().await.unwrap();
                }
                // Send a PING before SERVER.
                uplink_w.write_all(b"PING :testtoken\r\n").await.unwrap();
                // Read the PONG response.
                let pong_line = reader.next_line().await.unwrap().unwrap();
                // Then finish the handshake.
                uplink_w
                    .write_all(b"PASS :hunter2\r\nSERVER irc.server.org 1 :S\r\n")
                    .await
                    .unwrap();
                pong_line
            });

            let config = test_config();
            let _result = do_handshake(&mut client_r, &mut client_w, &config)
                .await
                .unwrap();

            let pong_line = server_task.await.unwrap();
            assert_eq!(pong_line, ":002 PONG 002 :testtoken");
        })
        .await;
    }

    /// `do_handshake` returns Err when the uplink sends ERROR.
    #[tokio::test]
    async fn handshake_error_message_returns_err() {
        within_deadline(async {
            let (mut client_r, mut client_w, _uplink_r, mut uplink_w) = make_pair(65_536);
            let cfg = test_config();

            // Write ERROR immediately; our 5 outbound credential lines fit in the
            // 65536-byte buffer so send_credentials won't block.
            let server_task = tokio::spawn(async move {
                uplink_w
                    .write_all(b"ERROR :Server closed connection\r\n")
                    .await
                    .unwrap();
            });

            let result = do_handshake(&mut client_r, &mut client_w, &cfg).await;
            server_task.await.unwrap();
            assert!(result.is_err(), "expected Err from do_handshake on ERROR");
            let err_msg = result.err().unwrap().to_string();
            assert!(
                err_msg.contains("ERROR"),
                "error message should mention ERROR, got: {err_msg}"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn handshake_bad_password_returns_err() {
        within_deadline(async {
            let (mut client_r, mut client_w, _uplink_r, mut uplink_w) = make_pair(65_536);
            let cfg = test_config();

            // Send a PASS with the wrong password.
            let server_task = tokio::spawn(async move {
                uplink_w
                    .write_all(b"PASS :wrong_password\r\n")
                    .await
                    .unwrap();
            });

            let result = do_handshake(&mut client_r, &mut client_w, &cfg).await;
            server_task.await.unwrap();
            assert!(
                result.is_err(),
                "bad password must return Err, not exit the process"
            );
            let err_msg = result.err().unwrap().to_string();
            assert!(
                err_msg.contains("password"),
                "error should mention password, got: {err_msg}"
            );
        })
        .await;
    }

    // ── run_session ───────────────────────────────────────────────────────

    fn default_hs() -> HandshakeResult {
        HandshakeResult {
            mtags_active: false,
            biglines_active: false,
            uplink_sid: None,
        }
    }

    /// Inbound PRIVMSG is translated and emitted as `S2SEvent::MessageReceived`.
    #[tokio::test]
    async fn session_inbound_privmsg_emits_event() {
        within_deadline(async {
            let (client_r, client_w, uplink_r, mut uplink_w) = make_pair(65_536);

            // Write a PRIVMSG then close BOTH halves of the uplink DuplexStream.
            // tokio::io::split shares the stream via Arc — we must drop both halves
            // to drop the DuplexStream, which signals EOF on client_r.
            tokio::spawn(async move {
                uplink_w
                    .write_all(b":ABC001 PRIVMSG #test :hello\r\n")
                    .await
                    .unwrap();
                drop(uplink_w);
                drop(uplink_r); // completes the Arc → DuplexStream dropped → EOF on client_r
            });

            let (cmd_tx, mut cmd_rx) = mpsc::channel::<S2SCommand>(4);
            let (event_tx, mut event_rx) = mpsc::channel::<S2SEvent>(16);
            let _keep_cmd_tx = cmd_tx; // keep alive so cmd_rx doesn't return None

            let _ = run_session(
                client_r,
                client_w,
                default_hs(),
                &mut cmd_rx,
                &event_tx,
                "002",
                "bridge.test",
                SessionTimings::production(),
            )
            .await;

            let event = event_rx.try_recv().expect("expected an event");
            match event {
                S2SEvent::MessageReceived {
                    from_uid,
                    target,
                    text,
                    ..
                } => {
                    assert_eq!(from_uid, "ABC001");
                    assert_eq!(target, "#test");
                    assert_eq!(text, "hello");
                }
                other => panic!("expected MessageReceived, got {other:?}"),
            }
        })
        .await;
    }

    /// An outbound `S2SCommand` is translated to an IRC wire line.
    #[tokio::test]
    async fn session_outbound_command_written_to_wire() {
        within_deadline(async {
            let (client_r, client_w, uplink_r, uplink_w) = make_pair(65_536);

            let (cmd_tx, mut cmd_rx) = mpsc::channel::<S2SCommand>(4);
            let (event_tx, _event_rx) = mpsc::channel::<S2SEvent>(4);

            // Send command then close uplink to terminate the session.
            let cmd_task = tokio::spawn(async move {
                cmd_tx
                    .send(S2SCommand::SendMessage {
                        from_uid: "002AAAAAA".into(),
                        target: "#test".into(),
                        text: "hi".into(),
                        timestamp: None,
                    })
                    .await
                    .unwrap();
                drop(cmd_tx); // cmd_rx will return None → session exits cleanly
                // Brief pause so the message is written before we check.
                tokio::time::sleep(Duration::from_millis(20)).await;
                drop(uplink_w);
            });

            // Read what the session writes to the wire.
            let read_task = tokio::spawn(async move {
                let mut reader = LineReader::new(uplink_r);
                let mut found: Option<String> = None;
                while let Ok(Some(line)) = reader.next_line().await {
                    if line.contains("PRIVMSG") {
                        found = Some(line);
                        break;
                    }
                }
                found
            });

            let _ = run_session(
                client_r,
                client_w,
                default_hs(),
                &mut cmd_rx,
                &event_tx,
                "002",
                "bridge.test",
                SessionTimings::production(),
            )
            .await;

            cmd_task.await.unwrap();
            let wire_line = read_task.await.unwrap();
            let line = wire_line.expect("expected PRIVMSG on the wire");
            assert!(
                line.contains(":002AAAAAA PRIVMSG #test :hi"),
                "unexpected wire line: {line:?}"
            );
        })
        .await;
    }

    /// An unserializable chat PRIVMSG is dropped without ending the session;
    /// subsequent valid messages continue to flow.
    #[tokio::test]
    async fn session_drops_unserializable_privmsg_without_disconnecting() {
        within_deadline(async {
            let (client_r, client_w, uplink_r, uplink_w) = make_pair(65_536);

            let (cmd_tx, mut cmd_rx) = mpsc::channel::<S2SCommand>(4);
            let (event_tx, _event_rx) = mpsc::channel::<S2SEvent>(4);

            let message = |text: &str| S2SCommand::SendMessage {
                from_uid: "002AAAAAA".into(),
                target: "#test".into(),
                text: text.into(),
                timestamp: None,
            };
            cmd_tx.send(message("bad\0text")).await.unwrap();
            cmd_tx.send(message("after")).await.unwrap();
            drop(cmd_tx);

            let read_task = tokio::spawn(async move {
                let mut reader = LineReader::new(uplink_r);
                let mut privmsgs = Vec::new();
                while let Ok(Some(line)) = reader.next_line().await {
                    if line.contains("PRIVMSG") {
                        privmsgs.push(line);
                    }
                }
                privmsgs
            });

            let result = run_session(
                client_r,
                client_w,
                default_hs(),
                &mut cmd_rx,
                &event_tx,
                "002",
                "bridge.test",
                SessionTimings::production(),
            )
            .await;
            drop(uplink_w);

            assert!(result.is_ok(), "bad chat message must not end the session");
            assert_eq!(
                read_task.await.unwrap(),
                vec![":002AAAAAA PRIVMSG #test :after".to_string()]
            );
        })
        .await;
    }

    /// An unserializable state-changing control command is a bug in disirc
    /// and ends the session so the reconnect burst re-syncs state.
    #[tokio::test]
    async fn session_ends_on_unserializable_control_command() {
        within_deadline(async {
            let (client_r, client_w, uplink_r, uplink_w) = make_pair(65_536);

            let (cmd_tx, mut cmd_rx) = mpsc::channel::<S2SCommand>(4);
            let (event_tx, _event_rx) = mpsc::channel::<S2SEvent>(4);

            cmd_tx
                .send(S2SCommand::JoinChannel {
                    uid: "002AAAAAA".into(),
                    channel: "#bad\0chan".into(),
                    ts: 1_700_000_000,
                })
                .await
                .unwrap();
            cmd_tx
                .send(S2SCommand::SendMessage {
                    from_uid: "002AAAAAA".into(),
                    target: "#test".into(),
                    text: "after".into(),
                    timestamp: None,
                })
                .await
                .unwrap();
            drop(cmd_tx);

            let read_task = tokio::spawn(async move {
                let mut reader = LineReader::new(uplink_r);
                let mut lines = Vec::new();
                while let Ok(Some(line)) = reader.next_line().await {
                    lines.push(line);
                }
                lines
            });

            let result = run_session(
                client_r,
                client_w,
                default_hs(),
                &mut cmd_rx,
                &event_tx,
                "002",
                "bridge.test",
                SessionTimings::production(),
            )
            .await;
            drop(uplink_w);

            let err = result.expect_err("a bad control command must end the session");
            assert!(
                format!("{err:#}").contains("this is a bug in disirc"),
                "unexpected error: {err:#}"
            );
            assert_eq!(read_task.await.unwrap(), Vec::<String>::new());
        })
        .await;
    }

    /// Handshake times out when the uplink never completes SERVER.
    #[tokio::test(start_paused = true)]
    async fn handshake_times_out_on_stalled_uplink() {
        let (mut client_r, mut client_w, _uplink_r, _uplink_w) = make_pair(65_536);
        let cfg = IrcConfig {
            connect_timeout: 1,
            ..test_config()
        };
        let result = do_handshake(&mut client_r, &mut client_w, &cfg).await;
        let err = result.err().expect("expected timeout error");
        assert!(err.to_string().contains("timed out"), "got: {err}");
    }

    /// Handshake negotiates BIGLINES and records uplink SID, and does not
    /// terminate early on a SID line before SERVER.
    #[tokio::test]
    async fn handshake_negotiates_biglines_and_waits_for_server() {
        within_deadline(async {
            let (mut client_r, mut client_w, uplink_r, mut uplink_w) = make_pair(65_536);

            let server_task = tokio::spawn(async move {
                let mut reader = LineReader::new(uplink_r);
                let mut caps_line = String::new();
                for i in 0..5 {
                    let line = reader.next_line().await.unwrap().unwrap();
                    if i == 2 {
                        caps_line = line;
                    }
                }
                uplink_w
                    .write_all(
                        b"PASS :hunter2\r\n\
                          PROTOCTL SID=001 MTAGS BIGLINES\r\n\
                          :001 SID leaf.net 2 003 :Leaf\r\n\
                          SERVER irc.server.org 1 :IRC Server\r\n",
                    )
                    .await
                    .unwrap();
                caps_line
            });

            let result = do_handshake(&mut client_r, &mut client_w, &test_config())
                .await
                .unwrap();
            let caps = server_task.await.unwrap();
            assert!(caps.contains("BIGLINES"), "must advertise BIGLINES: {caps}");
            assert!(result.mtags_active);
            assert!(result.biglines_active);
            assert_eq!(result.uplink_sid.as_deref(), Some("001"));
        })
        .await;
    }

    /// Closing `cmd_rx` during backoff exits `sleep_and_drain_commands` immediately.
    #[tokio::test]
    async fn sleep_and_drain_exits_when_cmd_rx_closes() {
        within_deadline(async {
            let (cmd_tx, mut cmd_rx) = mpsc::channel::<S2SCommand>(4);
            cmd_tx.send(S2SCommand::BurstComplete).await.unwrap();
            drop(cmd_tx);
            let keep_going = sleep_and_drain_commands(Duration::from_secs(60), &mut cmd_rx).await;
            assert!(!keep_going);
        })
        .await;
    }

    /// Inbound PING from the uplink is answered with PONG immediately.
    #[tokio::test]
    async fn session_ping_gets_immediate_pong() {
        within_deadline(async {
            let (client_r, client_w, uplink_r, mut uplink_w) = make_pair(65_536);

            let (cmd_tx, mut cmd_rx) = mpsc::channel::<S2SCommand>(4);
            let (event_tx, _event_rx) = mpsc::channel::<S2SEvent>(4);
            let _keep = cmd_tx;

            // Write PING then close.
            let write_task = tokio::spawn(async move {
                uplink_w.write_all(b"PING :pingtoken\r\n").await.unwrap();
                // Read PONG before closing.
                let mut reader = LineReader::new(uplink_r);
                let pong = reader.next_line().await.unwrap().unwrap();
                drop(uplink_w);
                pong
            });

            let _ = run_session(
                client_r,
                client_w,
                default_hs(),
                &mut cmd_rx,
                &event_tx,
                "002",
                "bridge.test",
                SessionTimings::production(),
            )
            .await;

            let pong_line = write_task.await.unwrap();
            assert_eq!(pong_line, ":002 PONG 002 :pingtoken");
        })
        .await;
    }

    /// After `ping_interval`, the session sends a PING to the uplink.
    #[tokio::test]
    async fn session_sends_keepalive_ping() {
        within_deadline(async {
            let (client_r, client_w, uplink_r, uplink_w) = make_pair(65_536);

            let (cmd_tx, mut cmd_rx) = mpsc::channel::<S2SCommand>(4);
            let (event_tx, _event_rx) = mpsc::channel::<S2SEvent>(4);
            let _keep = cmd_tx;

            // Read whatever the session sends.
            let read_task = tokio::spawn(async move {
                let mut reader = LineReader::new(uplink_r);
                let mut found = false;
                while let Ok(Some(line)) = reader.next_line().await {
                    if line.starts_with("PING :") {
                        found = true;
                        break;
                    }
                }
                found
            });

            // Close the uplink after 120ms (enough for a 50ms ping_interval).
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(120)).await;
                drop(uplink_w);
            });

            let _ = run_session(
                client_r,
                client_w,
                default_hs(),
                &mut cmd_rx,
                &event_tx,
                "002",
                "bridge.test",
                SessionTimings {
                    ping_interval: Duration::from_millis(50),
                    pong_timeout: Duration::from_mins(1),
                },
            )
            .await;

            let saw_ping = read_task.await.unwrap();
            assert!(
                saw_ping,
                "expected a PING to be sent after the ping interval"
            );
        })
        .await;
    }

    /// If no PONG is received within `pong_timeout`, the session returns Err.
    #[tokio::test]
    async fn session_ping_timeout_returns_error() {
        within_deadline(async {
            let (client_r, client_w, _uplink_r, _uplink_w) = make_pair(65_536);

            let (cmd_tx, mut cmd_rx) = mpsc::channel::<S2SCommand>(4);
            let (event_tx, _event_rx) = mpsc::channel::<S2SEvent>(4);
            let _keep = cmd_tx;
            // _uplink_r/_uplink_w stay bound (underscore-prefixed, not `_`), so the
            // connection is held open; the uplink just never sends a PONG.

            let result = run_session(
                client_r,
                client_w,
                default_hs(),
                &mut cmd_rx,
                &event_tx,
                "002",
                "bridge.test",
                SessionTimings {
                    ping_interval: Duration::from_millis(50),
                    pong_timeout: Duration::from_millis(30),
                },
            )
            .await;

            assert!(result.is_err(), "expected ping timeout error");
            let msg = result.unwrap_err().to_string();
            assert!(
                msg.contains("timeout") || msg.contains("Ping"),
                "unexpected error message: {msg}"
            );
        })
        .await;
    }

    // ── Additional integration tests ─────────────────────────────────────

    /// Uplink drops the connection (EOF) before completing the handshake.
    #[tokio::test]
    async fn handshake_eof_before_completion_returns_err() {
        within_deadline(async {
            let (mut client_r, mut client_w, uplink_r, uplink_w) = make_pair(65_536);

            // Read the 5 credential lines then close without sending SERVER.
            tokio::spawn(async move {
                let mut reader = LineReader::new(uplink_r);
                for _ in 0..5 {
                    reader.next_line().await.unwrap();
                }
                drop(reader);
                drop(uplink_w);
            });

            let result = do_handshake(&mut client_r, &mut client_w, &test_config()).await;
            assert!(
                result.is_err(),
                "expected Err from do_handshake on EOF, got Ok"
            );
        })
        .await;
    }

    /// Uplink sends ERROR during the session — `run_session` returns Err.
    #[tokio::test]
    async fn session_uplink_sends_error_returns_err() {
        within_deadline(async {
            let (client_r, client_w, uplink_r, mut uplink_w) = make_pair(65_536);

            tokio::spawn(async move {
                uplink_w.write_all(b"ERROR :Link closed\r\n").await.unwrap();
                drop(uplink_w);
                drop(uplink_r);
            });

            let (cmd_tx, mut cmd_rx) = mpsc::channel::<S2SCommand>(4);
            let (event_tx, _event_rx) = mpsc::channel::<S2SEvent>(4);
            let _keep = cmd_tx;

            let result = run_session(
                client_r,
                client_w,
                default_hs(),
                &mut cmd_rx,
                &event_tx,
                "002",
                "bridge.test",
                SessionTimings::production(),
            )
            .await;

            assert!(result.is_err(), "expected Err on ERROR command");
            let msg = result.unwrap_err().to_string();
            assert!(
                msg.contains("ERROR") || msg.contains("Link closed"),
                "error should mention ERROR or reason, got: {msg}"
            );
        })
        .await;
    }

    /// Inbound UID command emits `S2SEvent::UserIntroduced` with correct fields.
    #[tokio::test]
    async fn session_inbound_uid_emits_user_introduced() {
        within_deadline(async {
            let (client_r, client_w, uplink_r, mut uplink_w) = make_pair(65_536);

            tokio::spawn(async move {
                uplink_w
                    .write_all(
                        b":001 UID Alice 1 1700000000 alice discord.invalid \
                      001AAAAAA 0 +i * * * :Alice Smith\r\n",
                    )
                    .await
                    .unwrap();
                drop(uplink_w);
                drop(uplink_r);
            });

            let (cmd_tx, mut cmd_rx) = mpsc::channel::<S2SCommand>(4);
            let (event_tx, mut event_rx) = mpsc::channel::<S2SEvent>(16);
            let _keep = cmd_tx;

            let _ = run_session(
                client_r,
                client_w,
                default_hs(),
                &mut cmd_rx,
                &event_tx,
                "002",
                "bridge.test",
                SessionTimings::production(),
            )
            .await;

            let event = event_rx
                .try_recv()
                .expect("expected a UserIntroduced event");
            match event {
                S2SEvent::UserIntroduced {
                    uid,
                    nick,
                    ident,
                    host,
                    server_sid,
                    realname,
                } => {
                    assert_eq!(uid, "001AAAAAA");
                    assert_eq!(nick, "Alice");
                    assert_eq!(ident, "alice");
                    assert_eq!(host, "discord.invalid");
                    assert_eq!(server_sid, "001");
                    assert_eq!(realname, "Alice Smith");
                }
                other => panic!("expected UserIntroduced, got {other:?}"),
            }
        })
        .await;
    }

    #[tokio::test]
    async fn sleep_and_drain_returns_true_after_delay_and_discards_commands() {
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<S2SCommand>(4);
        cmd_tx.send(S2SCommand::BurstComplete).await.unwrap();
        let keep_open = sleep_and_drain_commands(Duration::from_millis(20), &mut cmd_rx).await;
        assert!(keep_open, "elapsed sleep with open cmd_rx must return true");
        assert!(
            cmd_rx.try_recv().is_err(),
            "queued command should have been discarded during sleep"
        );
        drop(cmd_tx);
    }

    #[tokio::test]
    #[tracing_test::traced_test]
    async fn run_connection_drains_stale_commands_and_emits_link_up() {
        use tokio::io::AsyncReadExt as _;
        within_deadline(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = tokio::spawn(async move {
                let (mut sock, _) = listener.accept().await.unwrap();
                sock.write_all(
                    b"PASS :secret\r\n\
                      PROTOCTL SID=001 MTAGS BIGLINES\r\n\
                      SERVER irc.test 1 :Test\r\n",
                )
                .await
                .unwrap();
                // Keep socket open briefly until bridge closes on cmd_rx drop.
                let mut buf = [0u8; 512];
                while let Ok(n) = sock.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                }
            });

            let mut cfg = test_config();
            cfg.uplink = "127.0.0.1".into();
            cfg.port = port;
            cfg.tls = false;
            cfg.link_password = "secret".into();

            let (cmd_tx, cmd_rx) = mpsc::channel::<S2SCommand>(4);
            let (event_tx, mut event_rx) = mpsc::channel::<S2SEvent>(8);
            // Queue one stale command before the link comes up.
            cmd_tx.send(S2SCommand::BurstComplete).await.unwrap();

            let conn = tokio::spawn(async move {
                run_connection(&cfg, cmd_rx, event_tx).await;
            });

            let ev = event_rx.recv().await.expect("expected LinkUp");
            assert_eq!(ev, S2SEvent::LinkUp);
            assert!(
                logs_contain("Discarded stale commands before LinkUp"),
                "stale command should be logged as discarded"
            );

            drop(cmd_tx);
            conn.await.unwrap();
            server.await.unwrap();
        })
        .await;
    }

    #[tokio::test]
    #[tracing_test::traced_test]
    async fn run_connection_clean_handshake_without_stale_commands_does_not_log_discard() {
        use tokio::io::AsyncReadExt as _;
        within_deadline(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = tokio::spawn(async move {
                let (mut sock, _) = listener.accept().await.unwrap();
                sock.write_all(
                    b"PASS :secret\r\n\
                      PROTOCTL SID=001 MTAGS BIGLINES\r\n\
                      SERVER irc.test 1 :Test\r\n",
                )
                .await
                .unwrap();
                let mut buf = [0u8; 512];
                while let Ok(n) = sock.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                }
            });

            let mut cfg = test_config();
            cfg.uplink = "127.0.0.1".into();
            cfg.port = port;
            cfg.tls = false;
            cfg.link_password = "secret".into();

            let (cmd_tx, cmd_rx) = mpsc::channel::<S2SCommand>(4);
            let (event_tx, mut event_rx) = mpsc::channel::<S2SEvent>(8);

            let conn = tokio::spawn(async move {
                run_connection(&cfg, cmd_rx, event_tx).await;
            });

            assert_eq!(event_rx.recv().await, Some(S2SEvent::LinkUp));
            assert!(
                !logs_contain("Discarded stale commands before LinkUp"),
                "empty queue must not log stale-command discard"
            );

            drop(cmd_tx);
            conn.await.unwrap();
            server.await.unwrap();
        })
        .await;
    }

    #[tokio::test]
    async fn run_connection_exits_when_cmd_rx_closes_during_backoff() {
        within_deadline(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            // Accept one connection and close immediately (triggers backoff).
            let server = tokio::spawn(async move {
                let (sock, _) = listener.accept().await.unwrap();
                drop(sock);
            });

            let mut cfg = test_config();
            cfg.uplink = "127.0.0.1".into();
            cfg.port = port;
            cfg.tls = false;
            cfg.link_password = "secret".into();

            let (cmd_tx, cmd_rx) = mpsc::channel::<S2SCommand>(4);
            let (event_tx, mut event_rx) = mpsc::channel::<S2SEvent>(8);
            // Close cmd_tx so backoff exits immediately via sleep_and_drain_commands == false.
            drop(cmd_tx);

            run_connection(&cfg, cmd_rx, event_tx).await;
            assert!(event_rx.try_recv().is_err());
            server.await.unwrap();
        })
        .await;
    }
}
