# Source layout

This file describes every module in `src/` and what belongs in each one.
Update it whenever a module is added, removed, or significantly refactored.

**Visibility convention:** everything in the crate is `pub(crate)` except the
handful of items `main.rs` and `tests/` actually consume — `config::*`,
`bridge::run_bridge`, `discord::connection::run_discord`,
`discord::{DiscordCommand, DiscordEvent, DiscordPresence, MemberInfo}`,
`irc::unreal::run_connection`, `irc::{S2SCommand, S2SEvent}`, and
`signal::{ControlEvent, spawn_signal_handler}`. This is load-bearing: `pub`
items are exempt from rustc's `dead_code` analysis, so widening a visibility
beyond what is needed silently switches off dead-code detection for that item.
Keep new items `pub(crate)`.

---

## Top-level modules (`src/`)

| File / dir | What it contains |
|------------|-----------------|
| `src/lib.rs` | Crate root — declares all modules; `#![deny(unsafe_code)]`. `formatting`, `persist`, and `pseudoclients` are crate-private. |
| `src/main.rs` | Binary entry point — loads config, spawns the IRC connection task and Discord connection task via `tokio::spawn`, then runs the bridge loop on the main thread. The three components communicate via `tokio::sync::mpsc` channels. Uses `tracing-subscriber` with `RUST_LOG` env-filter. |
| `src/config.rs` | Configuration file format (`Config`, `IrcConfig`, `BridgeEntry`, etc.) and validation. Read from `config.toml` at startup. Hot-reload support via `reload()` → `BridgeDiff`. |
| `src/formatting/` | Bidirectional text transforms: Discord markdown ↔ IRC formatting codes, mention/emoji expansion, message splitting, truncation. No I/O. See below. |
| `src/persist.rs` | State persistence: save and restore pseudoclient channel memberships, activity timestamps, and offline tracking across restarts. JSON file with atomic writes. |
| `src/pseudoclients.rs` | Pseudoclient lifecycle and identity. Tracks Discord users as IRC pseudoclients, allocates UIDs, sanitises nicks, and builds protocol-agnostic `S2SCommand` values (`IntroduceUser`, `JoinChannel`, `QuitUser`, `PartChannel`, `ChangeNick`). |
| `src/bridge/` | **Bridge processing layer.** Channel routing, state management, message relay, and the main event loop. No direct I/O; takes and returns protocol-agnostic types (`S2SCommand`, `DiscordCommand`). See below. |
| `src/signal.rs` | Unix signal handling (`SIGHUP` for reload, `SIGTERM` / `SIGINT` for shutdown). `spawn_signal_handler()` installs handlers synchronously and returns an `mpsc::Receiver<ControlEvent>`. |
| `src/irc/` | IRC abstraction layer — see below. |
| `src/discord/` | Discord abstraction layer — see below. |

---

## `src/formatting/` — Bidirectional text transforms

Discord markdown ↔ IRC formatting codes, mention/emoji expansion, message
splitting, and truncation. No I/O. Split by direction with shared constants
in `mod.rs`.

| File | What it contains |
|------|-----------------|
| `src/formatting/mod.rs` | Shared IRC control character constants (`BOLD`, `ITALIC`, etc.), re-exports of the crate-visible API of both submodules (including the `DiscordResolver` / `IrcMentionResolver` traits, which are defined in the submodules), and cross-direction roundtrip property tests. |
| `src/formatting/discord_to_irc.rs` | Discord→IRC transforms: `discord_to_irc` (top-level entry point), `resolve_mentions`, `markdown_to_irc`, `split_for_irc`. Uses one shared code-span scan (`next_code_span`: blocks, and inline code ending at a matching backtick run) for both markdown protection and code-block splitting, with `Token { ch, literal }` tracking (no PUA sentinels) for escape handling, mention protection, word-boundary underscores, and paired marker conversion. All Discord→IRC tests and property tests. |
| `src/formatting/irc_to_discord.rs` | IRC→Discord transforms: `irc_to_discord_formatting`, `convert_irc_mentions`, `convert_nick_colon_mention`, `ping_fix_nick`, `truncate_for_discord`, and the `IrcMentionResolver` trait. All IRC→Discord tests and property tests. |

---

## `src/bridge/` — Bridge processing layer

Channel routing, state management, message relay, burst generation, and the
main event loop. No direct I/O; operates on protocol-agnostic types
(`S2SCommand`, `DiscordCommand`, `S2SEvent`, `DiscordEvent`).

| File | What it contains |
|------|-----------------|
| `src/bridge/mod.rs` | Re-exports `BridgeState`. Contains `unix_now` and the `run_bridge` async event loop — a thin dispatcher that receives events from IRC/Discord channels, delegates to `BridgeState`, forwards the resulting commands, runs the once-a-minute idle-timeout tick, and loads/saves persisted pseudoclient state. |
| `src/bridge/orchestrator.rs` | `BridgeState` — all mutable bridge state with synchronous handler methods (`handle_irc_event`, `handle_discord_event`, `check_idle_timeouts`). Owns `PseudoclientManager`, `IrcState`, `DiscordState`, and `LinkPhase`. Manages pseudoclient burst/reburst, KILL reintroduction with cooldown, idle-timeout PART/QUIT, persisted-state seeding, and config reload. Contains `BridgeIrcResolver` / `BridgeDiscordResolver` for mention resolution. |
| `src/bridge/map.rs` | `BridgeInfo` (immutable snapshot of one bridge entry) and `BridgeMap` (bidirectional O(1) channel routing table built from config). |
| `src/bridge/relay.rs` | Message format conversion: `discord_to_irc_commands` (Discord message → Vec of `S2SCommand::SendMessage`), `irc_to_discord_command` (IRC PRIVMSG/NOTICE/ACTION → `DiscordCommand::SendMessage`). Private `extract_action` helper for CTCP ACTION parsing. |
| `src/bridge/state.rs` | `IrcState` (uid→nick map + channel→timestamp cache), `DiscordState` (display_name cache + guild→irc-channel map), `apply_irc_event` (updates IrcState + PseudoclientManager from S2S events), `apply_discord_event` (updates DiscordState + PseudoclientManager from Discord events, returns S2S commands to emit). Private `introduce_pseudoclient` helper. |
| `src/bridge/routing.rs` | `produce_burst_commands` (generates IntroduceUser+JoinChannel+BurstComplete for all pseudoclients), `route_irc_to_discord` (IRC→Discord message routing with loop prevention), `route_discord_to_irc` (Discord→IRC routing with on-demand pseudoclient introduction), `route_irc_to_dm` / `route_dm_to_irc` (DM bridging in both directions), `update_guild_irc_channels` (populates guild→irc-channel map from bridge config). |

---

## `src/irc/` — IRC abstraction layer

Holds protocol-agnostic types shared by the rest of the application, plus a
submodule for each concrete IRC server dialect.

| File | What it contains |
|------|-----------------|
| `src/irc/mod.rs` | Re-exports `S2SEvent`, `S2SCommand` from `types.rs`. Declares the `unreal` submodule. |
| `src/irc/types.rs` | **Protocol-agnostic boundary types.** `S2SEvent` — events emitted from the connection layer to the processing task (link up/down, users, channels, messages). `S2SCommand` — commands sent from the processing task to the connection layer. Nothing in these types is UnrealIRCd-specific; they could be adapted for any S2S IRC dialect. |

---

## `src/irc/unreal/` — UnrealIRCd S2S implementation

All code in this submodule is specific to the UnrealIRCd server-to-server
protocol. The rest of the application communicates with it only through the
`S2SEvent` / `S2SCommand` boundary defined in `src/irc/types.rs`.

| File | What it contains |
|------|-----------------|
| `src/irc/unreal/mod.rs` | Re-exports `run_connection` (the public entry point). Declares all private submodules (`IrcMessage` / `IrcCommand` are re-exported under `#[cfg(test)]` only). |
| `src/irc/unreal/irc_message.rs` | **Wire type definitions.** `IrcMessage` (tags + prefix + command), `IrcCommand` enum covering all commands used in the handshake and session (PASS, SERVER, SID, UID, SJOIN, PRIVMSG, PING, PONG, SVSNICK, …), `UidParams`, `SjoinParams`. Parsing (`IrcMessage::parse`) and serialisation (`to_wire` / `to_wire_with_biglines`). |
| `src/irc/unreal/framing.rs` | `LineReader<R>` / `LineWriter<W>` — cancel-safe, memory-bounded async line framing over any `AsyncRead`/`AsyncWrite`. Strips `\r\n`, enforces the 24,576-byte `MTAGS` + `BIGLINES` incoming limit, replaces invalid UTF-8, and returns typed `WriteError`. |
| `src/irc/unreal/connect.rs` | TCP/TLS connection factory: `connect(host, port, tls, timeout)` returns a `(IrcReader, IrcWriter)` pair. Uses `tokio-rustls` with explicit `aws-lc-rs` provider and `AcceptAnyCert` (verifies TLS 1.2/1.3 signatures while accepting self-signed uplink certs). |
| `src/irc/unreal/connection.rs` | **Main connection loop.** `run_connection` handles connect → handshake → session → reconnect with full-jitter exponential backoff and exits cleanly when channels close. `do_handshake` is bounded by `connect_timeout` and records `MTAGS`, `BIGLINES`, and `uplink_sid`. `run_session` runs the `tokio::select!` loop with keepalive PING/PONG and per-message vs. control `SerializeError` handling. |
| `src/irc/unreal/translation.rs` | `translate_inbound(&IrcMessage) → Option<S2SEvent>` and `translate_outbound(&S2SCommand, …) → IrcMessage`. The only place where UnrealIRCd wire types are converted to/from the protocol-agnostic boundary. |

---

## `src/discord/` — Discord abstraction layer

Gateway event handling, webhook-based message sending, and the Discord-side
event/command type definitions. The rest of the application communicates with
this layer through `DiscordEvent` / `DiscordCommand` boundary types.

### Architecture

Serenity types are confined to this module — they never leak into the bridge
layer. All inbound Discord events are converted to `DiscordEvent` at the
boundary; all outbound commands flow through `DiscordCommand`.

```
┌───────────────────────────────────────────────────────────┐
│                  SERENITY BOUNDARY                        │
│  Gateway Events                HTTP Client + Webhook APIs │
│  (Ready, Message, Presence)    (execute, send_message)    │
└──────────┬─────────────────────────────┬─────────────────┘
           │                             │
      ┌────▼────────────┐      ┌─────────▼──────────┐
      │  EventHandler    │      │ process_commands   │
      │  (thin shim)     │      │  (async loop)      │
      │  [mutants::skip] │      │  [mutants::skip]   │
      └────┬────────────┘      └─────────┬──────────┘
           │                             │
      ┌────▼─────────────────────────┐   │
      │  Pure helper functions       │   │
      │  - map_online_status()       │   │
      │  - resolve_display_name()    │   │
      │  - should_relay_message()    │   │
      │  - build_member_snapshot()   │   │
      │  [unit tested]               │   │
      │                              │   │
      │  send_discord_message()      │◄──┘
      │  - sanitize_webhook_username │
      │  - suppress_mentions()       │
      │  [unit tested]               │
      └────┬─────────────────────────┘
           │
      ┌────▼─────────────────────────────┐
      │  mpsc channels                   │
      │  DiscordEvent / DiscordCommand   │
      │  (no serenity types cross here)  │
      └────┬─────────────────────────────┘
           │
      ┌────▼─────────────────────────────┐
      │  Bridge loop                     │
      │  (independent of serenity)       │
      └─────────────────────────────────┘
```

### Outbound message paths

Two send paths with automatic fallback:

- **Webhook path** (preferred): parses `(webhook_id, token)` directly via
  `parse_webhook_url()` and executes `http.execute_webhook(...)` (no extra
  `GET`). Username sanitised to at most 32 chars with forbidden substrings
  broken. Uses `CreateAllowedMentions::new().all_users(true)` and falls back to
  plain send on error.
- **Plain path** (fallback when no webhook configured or webhook fails): uses
  `ChannelId::send_message()` with `CreateAllowedMentions::new().all_users(true)`.
  Nick prepended as `**[nick]**`. Text passes through `suppress_mentions()`
  before 2,000-char truncation.

### Testing seams

The architecture is designed for testability without a live Discord connection:

- **Pure functions** (`map_online_status`, `resolve_display_name`,
  `should_relay_message`, `build_member_snapshot_event`, `sanitize_webhook_username`,
  `suppress_mentions`, `apply_reload`) — tested directly, no serenity dependency.
- **Handler methods** — `DiscordHandler` can be constructed with a mock
  `mpsc::Sender<DiscordEvent>` in tests (see `make_handler()` test helper in
  `handler.rs`). Handler async methods take primitive parameters.
- **Webhook/REST layer** — serenity's `HttpBuilder::proxy()` can redirect REST
  calls to a `wiremock` mock server for integration tests.
- **Gateway** — not practically mockable; the `EventHandler` shim is thin enough
  that this is acceptable. The handler trait impl is `#[mutants::skip]`.

### Files

| File | What it contains |
|------|-----------------|
| `src/discord/mod.rs` | Re-exports `DiscordCommand`, `DiscordEvent`, `DiscordPresence`, `MemberInfo` (public) and `webhook_id_from_url` (crate-internal). Declares `connection`, `handler`, `send`, and `types` submodules. |
| `src/discord/types.rs` | **Boundary types.** `DiscordEvent` — events emitted from the Discord handler to the bridge loop (messages, member snapshots, presence updates, member add/remove). `DiscordCommand` — commands sent from the bridge loop to the Discord send task (send message, reload bridges). `DiscordPresence` — online/idle/dnd/offline enum. `MemberInfo` — per-member snapshot data. `webhook_id_from_url` — extracts the webhook ID from a Discord webhook URL. |
| `src/discord/connection.rs` | `run_discord` — the public entry point. Creates the serenity `Client` with the gateway handler, runs `client.start()` and `process_discord_commands` together in `tokio::select!`, and returns `anyhow::Result<()>`. Manages `self_filter` and `channel_ids`. |
| `src/discord/handler.rs` | `DiscordHandler` — implements serenity's `EventHandler` trait. Converts gateway events (`message`, `guild_create`, `guild_member_addition`, `guild_member_removal`, `presence_update`) into `DiscordEvent` values sent to the bridge loop via `mpsc`. Builds `MemberSnapshot` events from guild data. Pure helper functions are extracted and unit tested separately. |
| `src/discord/send.rs` | `send_discord_message` — executes a single `DiscordCommand::SendMessage` via webhook or plain channel send. `process_discord_commands` — async loop receiving `DiscordCommand` values from the bridge loop. `apply_reload` — updates channel ID and webhook ID filter sets on bridge config reload. `snapshot_from_cache` — emits `MemberSnapshot` events for newly added bridges using serenity's cache. |
