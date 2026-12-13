//! Layer 3 e2e tests: real `UnrealIRCd` in Docker, Discord side mocked via mpsc.
//!
//! All tests are `#[ignore]` — they require Docker and are not run in the
//! normal `cargo test` suite. Run them explicitly with:
//!
//! ```text
//! cargo test --test e2e_irc -- --include-ignored --nocapture
//! ```

mod helpers;

use helpers::log_capture::init_tracing;
use std::path::Path;
use tokio::sync::mpsc;
use tokio::time::Duration;

use disirc::bridge::run_bridge;
use disirc::config::{BridgeEntry, Config, DiscordConfig, IrcConfig, PseudoclientConfig};
use disirc::discord::{DiscordCommand, DiscordEvent, DiscordPresence, MemberInfo};
use disirc::irc::unreal::run_connection;
use disirc::irc::{S2SCommand, S2SEvent};
use disirc::signal::ControlEvent;

// ---------------------------------------------------------------------------
// Test infrastructure
// ---------------------------------------------------------------------------

/// Build a test config pointing at the given S2S port, with a single bridge
/// entry mapping Discord channel 111 ↔ IRC channel `#e2e-test`.
fn e2e_config(host: &str, s2s_port: u16) -> Config {
    Config {
        discord: DiscordConfig {
            token: "fake-token".into(),
        },
        irc: IrcConfig {
            uplink: host.to_string(),
            port: s2s_port,
            tls: false,
            link_name: "bridge.test.net".into(),
            link_password: "testpassword".into(),
            sid: "002".into(),
            description: "E2E Test Bridge".into(),
            connect_timeout: 30,
        },
        pseudoclients: PseudoclientConfig {
            ident: "discord".into(),
            reintroduce_on_kill: false,
            dm_bridging: true,
            channel_idle_timeout_secs: 0,
            offline_timeout_secs: 0,
            state_file: None,
        },
        formatting: disirc::config::FormattingConfig::default(),
        bridges: vec![BridgeEntry {
            discord_channel_id: "111".into(),
            irc_channel: "#e2e-test".into(),
            webhook_url: None,
        }],
    }
}

/// Wiring returned by [`spawn_bridge`].
struct BridgeTasks {
    /// Inject Discord events into the bridge.
    discord_event_tx: mpsc::Sender<DiscordEvent>,
    /// Capture Discord commands emitted by the bridge.
    discord_cmd_rx: mpsc::Receiver<DiscordCommand>,
    bridge_handle: tokio::task::JoinHandle<()>,
    conn_handle: tokio::task::JoinHandle<()>,
    /// Kept alive to prevent the bridge from treating a closed control channel
    /// as a shutdown signal. Dropped when `abort()` is called.
    _control_tx: mpsc::Sender<ControlEvent>,
}

impl BridgeTasks {
    /// Wait for a `DiscordCommand::SendDm` whose `text` contains `needle`.
    /// Returns `(recipient_user_id, text)`. Ignores other commands. Panics on timeout.
    async fn expect_send_dm(&mut self, needle: &str, timeout: Duration) -> (u64, String) {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let remaining = deadline
                .checked_duration_since(tokio::time::Instant::now())
                .unwrap_or(Duration::ZERO);
            assert!(
                !remaining.is_zero(),
                "timed out waiting for DiscordCommand::SendDm containing {needle:?}"
            );
            match tokio::time::timeout(remaining, self.discord_cmd_rx.recv()).await {
                Ok(Some(DiscordCommand::SendDm {
                    recipient_user_id,
                    text,
                })) if text.contains(needle) => {
                    return (recipient_user_id, text);
                }
                Ok(Some(_)) => {} // other command type — keep waiting
                Ok(None) => {
                    panic!("discord_cmd_rx closed before receiving SendDm containing {needle:?}")
                }
                Err(e) => {
                    panic!(
                        "timed out ({e}) waiting for DiscordCommand::SendDm containing {needle:?}"
                    )
                }
            }
        }
    }

    /// Wait for a `DiscordCommand::SendBotDm` whose `text` contains `needle`.
    /// Returns `(recipient_user_id, text)`. Ignores other commands. Panics on timeout.
    async fn expect_bot_dm(&mut self, needle: &str, timeout: Duration) -> (u64, String) {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let remaining = deadline
                .checked_duration_since(tokio::time::Instant::now())
                .unwrap_or(Duration::ZERO);
            assert!(
                !remaining.is_zero(),
                "timed out waiting for DiscordCommand::SendBotDm containing {needle:?}"
            );
            match tokio::time::timeout(remaining, self.discord_cmd_rx.recv()).await {
                Ok(Some(DiscordCommand::SendBotDm {
                    recipient_user_id,
                    text,
                })) if text.contains(needle) => {
                    return (recipient_user_id, text);
                }
                Ok(Some(_)) => {} // other command type — keep waiting
                Ok(None) => {
                    panic!("discord_cmd_rx closed before receiving SendBotDm containing {needle:?}")
                }
                Err(e) => {
                    panic!(
                        "timed out ({e}) waiting for DiscordCommand::SendBotDm containing {needle:?}"
                    )
                }
            }
        }
    }

    /// Wait for a `DiscordCommand::SendMessage` whose `text` contains `needle`.
    /// Returns the full `text` field for further assertions.
    /// Ignores other commands. Panics on timeout.
    async fn expect_send_message(&mut self, needle: &str, timeout: Duration) -> String {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let remaining = deadline
                .checked_duration_since(tokio::time::Instant::now())
                .unwrap_or(Duration::ZERO);
            assert!(
                !remaining.is_zero(),
                "timed out waiting for DiscordCommand::SendMessage containing {needle:?}"
            );
            match tokio::time::timeout(remaining, self.discord_cmd_rx.recv()).await {
                Ok(Some(DiscordCommand::SendMessage { text, .. })) if text.contains(needle) => {
                    return text;
                }
                Ok(Some(_)) => {} // other command type — keep waiting
                Ok(None) => panic!(
                    "discord_cmd_rx closed before receiving SendMessage containing {needle:?}"
                ),
                Err(e) => panic!(
                    "timed out ({e}) waiting for DiscordCommand::SendMessage containing {needle:?}"
                ),
            }
        }
    }
}

impl Drop for BridgeTasks {
    fn drop(&mut self) {
        self.bridge_handle.abort();
        self.conn_handle.abort();
    }
}

/// Spawn `run_connection` and `run_bridge` wired together.
/// Returns handles plus the Discord-facing channel ends for test injection and
/// capture.
fn spawn_bridge(config: Config) -> BridgeTasks {
    let (irc_event_tx, irc_event_rx) = mpsc::channel::<S2SEvent>(256);
    let (irc_cmd_tx, irc_cmd_rx) = mpsc::channel::<S2SCommand>(256);
    let (discord_event_tx, discord_event_rx) = mpsc::channel::<DiscordEvent>(256);
    let (discord_cmd_tx, discord_cmd_rx) = mpsc::channel::<DiscordCommand>(256);
    // Keep the control sender alive for the duration of the test — dropping it
    // causes `run_bridge` to treat the closed channel as a shutdown signal.
    let (control_tx, control_rx) = mpsc::channel::<ControlEvent>(4);

    let config_for_bridge = config.clone();
    let bridge_handle = tokio::spawn(async move {
        run_bridge(
            &config_for_bridge,
            Path::new("/dev/null"),
            irc_event_rx,
            irc_cmd_tx,
            discord_event_rx,
            discord_cmd_tx,
            control_rx,
        )
        .await;
    });

    let config_for_conn = config;
    let conn_handle = tokio::spawn(async move {
        run_connection(&config_for_conn.irc, irc_cmd_rx, irc_event_tx).await;
    });

    BridgeTasks {
        discord_event_tx,
        discord_cmd_rx,
        bridge_handle,
        conn_handle,
        _control_tx: control_tx,
    }
}

/// A Discord channel message to inject as a relay probe.
struct Probe<'a> {
    author_id: u64,
    author_name: &'a str,
    author_display_name: &'a str,
    channel_id: u64,
    content: &'a str,
}

/// Inject a Discord channel message and wait for the resulting IRC line,
/// re-injecting it if it does not arrive.
///
/// A single injection is not sufficient: the bridge only routes Discord
/// messages once the S2S link reaches `LinkPhase::Ready`, and silently drops
/// those arriving earlier (netsplit semantics — see `orchestrator.rs`).
/// `wait_for_bridge_in_links` proves only that the *server* has registered the
/// link, not that the bridge has finished its burst, so a message sent
/// immediately afterwards can land in that window and be dropped with no
/// retry. Re-injecting makes the probe robust against that gap.
///
/// Waits for a line containing every fragment in `needles` — which need not be
/// the message content, since the observable effect may be a JOIN carrying the
/// pseudoclient's nick, or a PRIVMSG with mentions resolved. Returns the
/// matched line so callers can make further assertions on it.
///
/// Panics if `total` elapses without a matching line.
async fn relay_probe_until_seen(
    tasks: &BridgeTasks,
    client: &mut helpers::TestIrcClient,
    probe: &Probe<'_>,
    needles: &[&str],
    total: Duration,
) -> String {
    let deadline = tokio::time::Instant::now() + total;
    loop {
        let remaining = deadline
            .checked_duration_since(tokio::time::Instant::now())
            .unwrap_or(Duration::ZERO);
        assert!(
            !remaining.is_zero(),
            "timed out waiting for {needles:?} after relaying {:?}",
            probe.content
        );

        tasks
            .discord_event_tx
            .send(DiscordEvent::MessageReceived {
                channel_id: probe.channel_id,
                author_id: probe.author_id,
                author_name: probe.author_name.into(),
                author_display_name: probe.author_display_name.into(),
                content: probe.content.into(),
                attachments: vec![],
                timestamp: jiff::Timestamp::from_second(1_700_000_000).ok(),
            })
            .await
            .unwrap();

        // Wait a bounded slice for the relay, then re-inject if it was dropped.
        let attempt = remaining.min(Duration::from_secs(2));
        if let Some(line) = client.try_expect_line_matching(needles, attempt).await {
            return line;
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

/// Verify the bridge establishes an S2S link with `UnrealIRCd`.
/// The bridge's server name (`bridge.test.net`) should appear in LINKS.
#[tokio::test]
#[ignore = "requires Docker (testcontainers UnrealIRCd)"]
async fn e2e_bridge_connects_to_unrealircd() {
    init_tracing();
    let irc = helpers::start_unrealircd().await;
    let config = e2e_config(&irc.host, irc.s2s_port);
    let tasks = spawn_bridge(config);

    let mut client =
        helpers::TestIrcClient::connect(&format!("{}:{}", irc.host, irc.client_port), "testbot")
            .await;

    client.wait_for_bridge_in_links("bridge.test.net", 15).await;

    drop(tasks);
}

/// Inject a Discord message and verify the IRC client sees the corresponding
/// PRIVMSG in the bridged channel.
#[tokio::test]
#[ignore = "requires Docker (testcontainers UnrealIRCd)"]
async fn e2e_discord_to_irc_message_relay() {
    init_tracing();
    let irc = helpers::start_unrealircd().await;
    let config = e2e_config(&irc.host, irc.s2s_port);
    let tasks = spawn_bridge(config);

    let mut client =
        helpers::TestIrcClient::connect(&format!("{}:{}", irc.host, irc.client_port), "testbot")
            .await;
    client.join("#e2e-test").await;

    // Wait for the S2S link to be established.
    client.wait_for_bridge_in_links("bridge.test.net", 15).await;

    // Introduce Alice as an online Discord user in the guild that owns channel 111.
    tasks
        .discord_event_tx
        .send(DiscordEvent::MemberSnapshot {
            guild_id: 999,
            members: vec![MemberInfo {
                user_id: 1001,
                username: "alice".into(),
                display_name: "Alice".into(),
                presence: DiscordPresence::Online,
            }],
            channel_ids: vec![111],
            channel_names: std::collections::HashMap::new(),
            role_names: std::collections::HashMap::new(),
            bot_user_id: 0,
        })
        .await
        .unwrap();

    // Lazy channel membership: Alice is introduced but not in any channel
    // yet. She'll join when she speaks. Send a message to trigger the join.
    //
    // The IRC client should see a PRIVMSG from Alice's pseudoclient.
    relay_probe_until_seen(
        &tasks,
        &mut client,
        &Probe {
            author_id: 1001,
            author_name: "alice",
            author_display_name: "Alice",
            channel_id: 111,
            content: "hello from discord",
        },
        &["PRIVMSG", "alice", "hello from discord"],
        Duration::from_secs(20),
    )
    .await;

    drop(tasks);
}

/// Send a PRIVMSG from a test IRC client and verify the bridge emits a
/// `DiscordCommand::SendMessage` for the bridged Discord channel.
#[tokio::test]
#[ignore = "requires Docker (testcontainers UnrealIRCd)"]
async fn e2e_irc_to_discord_message_relay() {
    init_tracing();
    let irc = helpers::start_unrealircd().await;
    let config = e2e_config(&irc.host, irc.s2s_port);
    let mut tasks = spawn_bridge(config);

    let mut client =
        helpers::TestIrcClient::connect(&format!("{}:{}", irc.host, irc.client_port), "testbot")
            .await;
    client.join("#e2e-test").await;

    // Introduce the bot pseudoclient so the bridge joins #e2e-test and
    // therefore receives PRIVMSGs sent to that channel.
    client.wait_for_bridge_in_links("bridge.test.net", 15).await;

    tasks
        .discord_event_tx
        .send(DiscordEvent::MemberSnapshot {
            guild_id: 999,
            members: vec![MemberInfo {
                user_id: 1002,
                username: "bridgeuser".into(),
                display_name: "BridgeUser".into(),
                presence: DiscordPresence::Online,
            }],
            channel_ids: vec![111],
            channel_names: std::collections::HashMap::new(),
            role_names: std::collections::HashMap::new(),
            bot_user_id: 1002,
        })
        .await
        .unwrap();

    // Wait until the bot pseudoclient is registered on IRC and present in
    // #e2e-test (proves MemberSnapshot was processed).
    client
        .expect_names_contain("#e2e-test", Duration::from_secs(15))
        .await;

    // Send an IRC message from the test client.
    client.send_privmsg("#e2e-test", "hello from irc").await;

    // The bridge should produce a DiscordCommand::SendMessage for channel 111.
    // Plain path (no webhook): text is "**[nick]** content" with exactly one prefix.
    let text = tasks
        .expect_send_message("hello from irc", Duration::from_secs(10))
        .await;
    assert!(
        text.starts_with("**["),
        "plain message text must start with **[nick]** prefix; got: {text:?}"
    );
    assert_eq!(
        text.matches("**[").count(),
        1,
        "plain message text must have exactly one **[nick]** prefix; got: {text:?}"
    );

    drop(tasks);
}

/// Regression test: inject a `MemberSnapshot` **before** the S2S link is
/// established and verify the pseudoclient still appears on IRC via the burst.
///
/// Previously, pre-link commands were queued ahead of the burst, causing
/// `UnrealIRCd` to receive duplicate UID introductions and SQUIT the bridge.
/// After the fix the bridge suppresses live-introduce commands when the link
/// is down; `produce_burst_commands` on `LinkUp` is the sole introduction path.
#[tokio::test]
#[ignore = "requires Docker (testcontainers UnrealIRCd)"]
async fn e2e_snapshot_before_link_up_still_appears_in_burst() {
    init_tracing();
    let irc = helpers::start_unrealircd().await;
    let config = e2e_config(&irc.host, irc.s2s_port);
    let tasks = spawn_bridge(config);

    let mut client =
        helpers::TestIrcClient::connect(&format!("{}:{}", irc.host, irc.client_port), "testbot")
            .await;
    client.join("#e2e-test").await;

    // Inject MemberSnapshot immediately — before the S2S link is established.
    // The bridge has not yet seen LinkUp so it must not send UID/SJOIN now.
    tasks
        .discord_event_tx
        .send(DiscordEvent::MemberSnapshot {
            guild_id: 999,
            members: vec![MemberInfo {
                user_id: 3001,
                username: "earlyuser".into(),
                display_name: "EarlyUser".into(),
                presence: DiscordPresence::Online,
            }],
            channel_ids: vec![111],
            channel_names: std::collections::HashMap::new(),
            role_names: std::collections::HashMap::new(),
            bot_user_id: 0,
        })
        .await
        .unwrap();

    // Now wait for the link to come up (this triggers the burst).
    client.wait_for_bridge_in_links("bridge.test.net", 15).await;

    // Verify EarlyUser was introduced by the burst itself (WHOIS 311) without
    // injecting a message that could introduce them on demand.
    client
        .wait_for_whois("earlyuser", Duration::from_secs(15))
        .await;

    // Now send a message to confirm lazy channel join and message relay work.
    relay_probe_until_seen(
        &tasks,
        &mut client,
        &Probe {
            author_id: 3001,
            author_name: "earlyuser",
            author_display_name: "EarlyUser",
            channel_id: 111,
            content: "hello from early user",
        },
        &["PRIVMSG", "earlyuser", "hello from early user"],
        Duration::from_secs(20),
    )
    .await;

    drop(tasks);
}

/// Inject a `MemberSnapshot` and verify the pseudoclient's nick appears on IRC.
#[tokio::test]
#[ignore = "requires Docker (testcontainers UnrealIRCd)"]
async fn e2e_pseudoclient_appears_on_irc() {
    init_tracing();
    let irc = helpers::start_unrealircd().await;
    let config = e2e_config(&irc.host, irc.s2s_port);
    let tasks = spawn_bridge(config);

    let mut client =
        helpers::TestIrcClient::connect(&format!("{}:{}", irc.host, irc.client_port), "testbot")
            .await;
    client.join("#e2e-test").await;

    client.wait_for_bridge_in_links("bridge.test.net", 15).await;

    tasks
        .discord_event_tx
        .send(DiscordEvent::MemberSnapshot {
            guild_id: 999,
            members: vec![MemberInfo {
                user_id: 2001,
                username: "testuser".into(),
                display_name: "TestUser".into(),
                presence: DiscordPresence::Online,
            }],
            channel_ids: vec![111],
            channel_names: std::collections::HashMap::new(),
            role_names: std::collections::HashMap::new(),
            bot_user_id: 0,
        })
        .await
        .unwrap();

    // Verify TestUser is introduced directly from MemberSnapshot (WHOIS 311)
    // before any message is sent.
    client
        .wait_for_whois("testuser", Duration::from_secs(15))
        .await;

    drop(tasks);
}

/// Discord→IRC: a message containing `<@user_id>` should arrive on IRC with
/// the user's display name instead of the raw ID.
#[tokio::test]
#[ignore = "requires Docker (testcontainers UnrealIRCd)"]
async fn e2e_discord_mention_resolved_to_nick_on_irc() {
    init_tracing();
    let irc = helpers::start_unrealircd().await;
    let config = e2e_config(&irc.host, irc.s2s_port);
    let tasks = spawn_bridge(config);

    let mut client =
        helpers::TestIrcClient::connect(&format!("{}:{}", irc.host, irc.client_port), "testbot")
            .await;
    client.join("#e2e-test").await;
    client.wait_for_bridge_in_links("bridge.test.net", 15).await;

    // Introduce two users: Alice (who will send) and Bob (who will be mentioned).
    tasks
        .discord_event_tx
        .send(DiscordEvent::MemberSnapshot {
            guild_id: 999,
            members: vec![
                MemberInfo {
                    user_id: 5001,
                    username: "alice".into(),
                    display_name: "Alice".into(),
                    presence: DiscordPresence::Online,
                },
                MemberInfo {
                    user_id: 5002,
                    username: "bob".into(),
                    display_name: "Bob".into(),
                    presence: DiscordPresence::Online,
                },
            ],
            channel_ids: vec![111],
            // Include a channel and role for testing those mention types too.
            channel_names: [(200, "general".to_string())].into_iter().collect(),
            role_names: [(300, "Moderator".to_string())].into_iter().collect(),
            bot_user_id: 5001,
        })
        .await
        .unwrap();

    // Lazy channel membership: pseudoclients join when they speak.
    // Alice will join when her message is relayed below.
    //
    // IRC should see resolved names, not raw IDs.  Match on "@Bob" so we
    // land on the PRIVMSG rather than the JOIN.
    let line = relay_probe_until_seen(
        &tasks,
        &mut client,
        &Probe {
            author_id: 5001,
            author_name: "alice",
            author_display_name: "Alice",
            channel_id: 111,
            content: "hey <@5002> check <#200> and <@&300>",
        },
        &["@Bob"],
        Duration::from_secs(20),
    )
    .await;
    assert!(
        line.contains("#general"),
        "channel mention <#200> should resolve to #general; got: {line:?}"
    );
    assert!(
        line.contains("@Moderator"),
        "role mention <@&300> should resolve to @Moderator; got: {line:?}"
    );

    drop(tasks);
}

/// IRC→Discord: a message containing `@Nick` should be converted to a Discord
/// `<@user_id>` mention if the nick matches a pseudoclient.
#[tokio::test]
#[ignore = "requires Docker (testcontainers UnrealIRCd)"]
async fn e2e_irc_mention_resolved_to_discord_id() {
    init_tracing();
    let irc = helpers::start_unrealircd().await;
    let config = e2e_config(&irc.host, irc.s2s_port);
    let mut tasks = spawn_bridge(config);

    let mut client =
        helpers::TestIrcClient::connect(&format!("{}:{}", irc.host, irc.client_port), "testbot")
            .await;
    client.join("#e2e-test").await;
    client.wait_for_bridge_in_links("bridge.test.net", 15).await;

    // Introduce Bob as a pseudoclient.
    tasks
        .discord_event_tx
        .send(DiscordEvent::MemberSnapshot {
            guild_id: 999,
            members: vec![MemberInfo {
                user_id: 6001,
                username: "bob".into(),
                display_name: "Bob".into(),
                presence: DiscordPresence::Online,
            }],
            channel_ids: vec![111],
            channel_names: std::collections::HashMap::new(),
            role_names: std::collections::HashMap::new(),
            bot_user_id: 6001,
        })
        .await
        .unwrap();

    // Wait until the bot pseudoclient has joined #e2e-test so we know the
    // bridge has processed MemberSnapshot before sending the mention.
    client
        .expect_names_contain("#e2e-test", Duration::from_secs(15))
        .await;

    // IRC user mentions @Bob — should resolve to <@6001> in the Discord command.
    client
        .send_privmsg("#e2e-test", "hey @Bob are you there?")
        .await;

    let text = tasks
        .expect_send_message("are you there", Duration::from_secs(10))
        .await;
    assert!(
        text.contains("<@6001>"),
        "IRC @Bob should resolve to <@6001> in Discord text; got: {text:?}"
    );
    // The plain @Bob should NOT appear as literal text (it was converted).
    assert!(
        !text.contains("@Bob"),
        "@Bob should be converted to <@6001>, not left as literal; got: {text:?}"
    );

    drop(tasks);
}

// ---------------------------------------------------------------------------
// KILL handling tests
// ---------------------------------------------------------------------------

/// When a pseudoclient is `KILLed` and `reintroduce_on_kill` is true, it should
/// reappear on IRC.  Nick collision avoidance is covered by unit tests;
/// this L3 test verifies the end-to-end KILL→reintroduce flow.
#[tokio::test]
#[ignore = "requires Docker (testcontainers UnrealIRCd)"]
async fn e2e_killed_pseudoclient_reintroduced() {
    init_tracing();
    let irc = helpers::start_unrealircd().await;
    let mut config = e2e_config(&irc.host, irc.s2s_port);
    config.pseudoclients.reintroduce_on_kill = true;
    let tasks = spawn_bridge(config);

    let mut client =
        helpers::TestIrcClient::connect(&format!("{}:{}", irc.host, irc.client_port), "testbot")
            .await;
    client.join("#e2e-test").await;
    client.wait_for_bridge_in_links("bridge.test.net", 45).await;

    // Introduce a pseudoclient with a unique name (no collision risk).
    tasks
        .discord_event_tx
        .send(DiscordEvent::MemberSnapshot {
            guild_id: 999,
            members: vec![MemberInfo {
                user_id: 10_001,
                username: "killtarget".into(),
                display_name: "KillTarget".into(),
                presence: DiscordPresence::Online,
            }],
            channel_ids: vec![111],
            channel_names: std::collections::HashMap::new(),
            role_names: std::collections::HashMap::new(),
            bot_user_id: 0,
        })
        .await
        .unwrap();

    // Confirm the pseudoclient is introduced by having it speak.
    relay_probe_until_seen(
        &tasks,
        &mut client,
        &Probe {
            author_id: 10_001,
            author_name: "killtarget",
            author_display_name: "KillTarget",
            channel_id: 111,
            content: "pre-kill probe",
        },
        &["pre-kill probe"],
        Duration::from_secs(20),
    )
    .await;

    // Oper up (numeric 381 = RPL_YOUREOPER) and KILL the pseudoclient.
    client.send("OPER test test").await;
    client
        .expect_line_containing(" 381 ", Duration::from_secs(5))
        .await;
    client.send("KILL KillTarget :testing kill").await;

    // Wait for the QUIT notification to confirm UnrealIRCd executed the KILL.
    client
        .expect_line_containing("QUIT", Duration::from_secs(10))
        .await;

    // Verify automatic reintroduction (reintroduce_on_kill = true) via WHOIS
    // BEFORE injecting any Discord message.
    client
        .wait_for_whois("killtarget", Duration::from_secs(15))
        .await;

    // Also confirm the reintroduced pseudoclient can still relay messages.
    relay_probe_until_seen(
        &tasks,
        &mut client,
        &Probe {
            author_id: 10_001,
            author_name: "killtarget",
            author_display_name: "KillTarget",
            channel_id: 111,
            content: "post-kill probe",
        },
        &["PRIVMSG", "post-kill probe"],
        Duration::from_secs(20),
    )
    .await;

    drop(tasks);
}

// ---------------------------------------------------------------------------
// DM bridging tests
// ---------------------------------------------------------------------------

/// Config with `dm_bridging` enabled.
/// DM config — same as default (`dm_bridging` defaults to true).
fn e2e_dm_config(host: &str, s2s_port: u16) -> Config {
    e2e_config(host, s2s_port)
}

/// IRC→Discord DM: an IRC user /msg's a pseudoclient, and the bridge emits
/// a `SendDm` command to the Discord user.
#[tokio::test]
#[ignore = "requires Docker (testcontainers UnrealIRCd)"]
async fn e2e_irc_privmsg_to_pseudoclient_relays_as_dm() {
    init_tracing();
    let irc = helpers::start_unrealircd().await;
    let config = e2e_dm_config(&irc.host, irc.s2s_port);
    let mut tasks = spawn_bridge(config);

    let mut client =
        helpers::TestIrcClient::connect(&format!("{}:{}", irc.host, irc.client_port), "testbot")
            .await;
    client.join("#e2e-test").await;
    client.wait_for_bridge_in_links("bridge.test.net", 15).await;

    // Introduce Alice as a pseudoclient.
    tasks
        .discord_event_tx
        .send(DiscordEvent::MemberSnapshot {
            guild_id: 999,
            members: vec![MemberInfo {
                user_id: 7001,
                username: "alice".into(),
                display_name: "Alice".into(),
                presence: DiscordPresence::Online,
            }],
            channel_ids: vec![111],
            channel_names: std::collections::HashMap::new(),
            role_names: std::collections::HashMap::new(),
            bot_user_id: 0,
        })
        .await
        .unwrap();

    // Wait until Alice is registered on IRC before sending a DM to her.
    client
        .wait_for_whois("alice", Duration::from_secs(15))
        .await;

    // Send a /msg to Alice's pseudoclient nick. UnrealIRCd resolves nick→UID
    // and delivers the PRIVMSG to the bridge via S2S.
    client.send("PRIVMSG Alice :hello from irc dm").await;

    // The bridge should emit a SendDm to Alice's Discord user ID.
    let (recipient, text) = tasks
        .expect_send_dm("hello from irc dm", Duration::from_secs(10))
        .await;
    assert_eq!(
        recipient, 7001,
        "DM should be sent to Alice's Discord user ID"
    );
    assert!(
        text.contains("**["),
        "DM text should have **[nick]** prefix; got: {text:?}"
    );

    drop(tasks);
}

/// Discord→IRC DM: a Discord user DMs the bridge bot with nick-colon
/// addressing, and the bridge emits a PRIVMSG from the pseudoclient to the
/// IRC user.
#[tokio::test]
#[ignore = "requires Docker (testcontainers UnrealIRCd)"]
async fn e2e_discord_dm_with_nick_colon_relays_to_irc() {
    init_tracing();
    let irc = helpers::start_unrealircd().await;
    let config = e2e_dm_config(&irc.host, irc.s2s_port);
    let tasks = spawn_bridge(config);

    let mut client =
        helpers::TestIrcClient::connect(&format!("{}:{}", irc.host, irc.client_port), "testbot")
            .await;
    client.join("#e2e-test").await;
    client.wait_for_bridge_in_links("bridge.test.net", 15).await;

    // Introduce Alice as a pseudoclient (she's the Discord user who will DM).
    tasks
        .discord_event_tx
        .send(DiscordEvent::MemberSnapshot {
            guild_id: 999,
            members: vec![MemberInfo {
                user_id: 8001,
                username: "alice".into(),
                display_name: "Alice".into(),
                presence: DiscordPresence::Online,
            }],
            channel_ids: vec![111],
            channel_names: std::collections::HashMap::new(),
            role_names: std::collections::HashMap::new(),
            bot_user_id: 0,
        })
        .await
        .unwrap();

    // Wait until Alice is registered on IRC before injecting her DM.
    client
        .wait_for_whois("alice", Duration::from_secs(15))
        .await;

    // Alice DMs the bridge bot with nick-colon addressing to testbot.
    tasks
        .discord_event_tx
        .send(DiscordEvent::DmReceived {
            author_id: 8001,
            author_name: "alice".into(),
            content: "testbot: hey from discord dm".into(),
            referenced_content: None,
            timestamp: jiff::Timestamp::from_second(1_700_000_000).ok(),
        })
        .await
        .unwrap();

    // The IRC test client should see a PRIVMSG from Alice's pseudoclient.
    client
        .expect_line_containing("hey from discord dm", Duration::from_secs(10))
        .await;

    drop(tasks);
}

/// Discord→IRC DM: when a Discord user DMs the bridge bot without addressing,
/// the bridge sends back a help message.
#[tokio::test]
#[ignore = "requires Docker (testcontainers UnrealIRCd)"]
async fn e2e_discord_dm_unresolvable_sends_help() {
    init_tracing();
    let irc = helpers::start_unrealircd().await;
    let config = e2e_dm_config(&irc.host, irc.s2s_port);
    let mut tasks = spawn_bridge(config);

    let mut client =
        helpers::TestIrcClient::connect(&format!("{}:{}", irc.host, irc.client_port), "testbot")
            .await;
    client.join("#e2e-test").await;
    client.wait_for_bridge_in_links("bridge.test.net", 15).await;

    // Introduce Alice.
    tasks
        .discord_event_tx
        .send(DiscordEvent::MemberSnapshot {
            guild_id: 999,
            members: vec![MemberInfo {
                user_id: 9001,
                username: "alice".into(),
                display_name: "Alice".into(),
                presence: DiscordPresence::Online,
            }],
            channel_ids: vec![111],
            channel_names: std::collections::HashMap::new(),
            role_names: std::collections::HashMap::new(),
            bot_user_id: 0,
        })
        .await
        .unwrap();

    // Wait until Alice is registered on IRC before injecting her DM.
    client
        .wait_for_whois("alice", Duration::from_secs(15))
        .await;

    // Alice DMs the bot with no addressing — should get a help message back.
    tasks
        .discord_event_tx
        .send(DiscordEvent::DmReceived {
            author_id: 9001,
            author_name: "alice".into(),
            content: "just a random message".into(),
            referenced_content: None,
            timestamp: jiff::Timestamp::from_second(1_700_000_000).ok(),
        })
        .await
        .unwrap();

    let (recipient, _text) = tasks.expect_bot_dm("nick:", Duration::from_secs(10)).await;
    assert_eq!(recipient, 9001);

    drop(tasks);
}
