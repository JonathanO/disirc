# Spec 08: End-to-End Testing

## Goal

Verify that the full bridge works against real (or close-to-real) services, catching protocol bugs that unit tests and HTTP-level mocks cannot reach.

## Testing layers

The project uses four testing layers, each catching a different class of bug:

| Layer | What it tests | Infra needed | Credentials |
|-------|--------------|--------------|-------------|
| **Unit** | Pure logic: formatting, routing, state management | None | None |
| **HTTP integration** | Wire protocol (duplex), HTTP mechanics (wiremock) | None | None |
| **Real-IRC e2e** | Full S2S handshake + message relay against real UnrealIRCd; Discord side mocked via `mpsc` channels | Docker | None |
| **Full e2e** | Both sides live: real IRC + real Discord | Docker + Discord test guild | Two bot tokens + guild/channel vars |

## Layer 3: Real-IRC e2e

### Architecture

```
                    Docker
                 ┌───────────┐
                 │ UnrealIRCd │
                 │  SID=001   │
                 │ :6667 :6900│
                 └──┬─────┬──┘
       S2S (6900)   │     │  IRC client (6667)
                 ┌──┴─────┴──┐
                 │   Bridge   │
                 │  SID=002   │
                 └──────┬─────┘
                        │ mpsc (DiscordEvent / DiscordCommand)
                 ┌──────┴─────┐
                 │  Test code  │
                 │  (mpsc +    │
                 │  IRC client)│
                 └────────────┘
```

### Components

**UnrealIRCd in Docker:**
- Image: pre-built `ghcr.io/jonathano/disirc-unrealircd-test:latest`, started via `testcontainers`.
- Config: `tests/fixtures/unrealircd.conf` embedded at compile time and copied into the container with `with_copy_to` (SID `001`, S2S link block for `bridge.test.net` with SID `002`, password `testpassword`, plain TCP port `6900`, client listener on port `6667`).
- Startup detection: `WaitFor::message_on_stderr("UnrealIRCd started.")`.

**Test IRC client (`tests/helpers/irc_client.rs`):**
- Raw tokio TCP client using a cancel-safe `fill_buf()` / `consume()` line reader. Connects to port `6667`, sends `NICK`/`USER`, `JOIN`, `LINKS`, `WHOIS`, `NAMES`, and `PRIVMSG`.

**Discord mock (`mpsc` channels):**
- Injects `DiscordEvent` values directly into `run_bridge` and asserts on emitted `DiscordCommand` values.

### Test cases (`tests/e2e_irc.rs`)

1. **S2S link handshake** — bridge connects and appears in `LINKS` (numeric `364`).
2. **Discord→IRC message relay** — inject `DiscordEvent::MessageReceived`, verify IRC client sees `PRIVMSG`.
3. **IRC→Discord message relay** — IRC client sends `PRIVMSG`, verify `DiscordCommand::SendMessage`.
4. **Pre-link `MemberSnapshot` burst** — inject `MemberSnapshot` before `LinkUp`, verify pseudoclient appears via `WHOIS` (`311`) before any message is sent.
5. **Post-link `MemberSnapshot` introduction** — verify pseudoclient appears via `WHOIS` (`311`).
6. **Mention resolution** — Discord→IRC (`<@id>`, `<#id>`, `<@&id>`) and IRC→Discord (`@nick`).
7. **`KILL` and automatic reintroduction** — oper `KILL`s pseudoclient with `reintroduce_on_kill = true`, verify reintroduction via `WHOIS` (`311`) before sending a message.
8. **DM bridging** — IRC `/msg` → `SendDm`, Discord DM with `nick:` → IRC `PRIVMSG`, and unresolvable DM → help `SendBotDm`.

### CI

- Tests marked `#[ignore]` by default.
- Separate GitHub Actions workflow (`e2e-irc.yml`) on a Docker-capable runner.
- No secrets required.

## Layer 4: Full e2e

### Architecture

```
                    Docker                     Discord API
                 ┌───────────┐              ┌─────────────┐
                 │ UnrealIRCd │              │  Test Guild  │
                 │  SID=001   │              │  #bridged    │
                 └──┬─────┬──┘              └──┬────────┬─┘
       S2S (6900)   │     │  IRC client         │webhook │ REST
                 ┌──┴─────┴──┐              ┌──┴────────┴─┐
                 │   Bridge   │──── Gateway ─│   Discord    │
                 │  SID=002   │              │   (real)     │
                 └────────────┘              └──────────────┘
                        ▲                           ▲
                        │ TCP (6667)                │ REST
                 ┌──────┴───────────────────┬───────┴──┐
                 │        Test code                    │
                 │  TestIrcClient + DiscordTestClient  │
                 └─────────────────────────────────────┘
```

### Setup (one-time manual)

1. Create two Discord Applications + Bots (bridge bot and test harness bot) in the Developer Portal.
2. Enable all three privileged intents on the bridge bot: `GUILD_MEMBERS`, `GUILD_PRESENCES`, and `MESSAGE_CONTENT`.
3. Create a test guild, invite both bots, and create two bridged channels (one webhook-enabled, one plain).
4. Store as GitHub Environment secrets/variables (8 variables total):
   - `DISCORD_BRIDGE_BOT_TOKEN`
   - `DISCORD_TEST_BOT_TOKEN`
   - `DISCORD_TEST_GUILD_ID`
   - `DISCORD_TEST_CHANNEL_ID`
   - `DISCORD_TEST_IRC_CHANNEL`
   - `DISCORD_TEST_WEBHOOK_URL`
   - `DISCORD_TEST_PLAIN_CHANNEL_ID`
   - `DISCORD_TEST_PLAIN_IRC_CHANNEL`

### Test harness — Discord side (`tests/helpers/discord_client.rs`)

Raw `reqwest` REST API calls (no serenity, no Gateway), with a 15-second HTTP timeout and default `Authorization: Bot <token>` header:

```rust
pub struct DiscordTestClient {
    http: reqwest::Client,
    channel_id: u64,
}
```

- **Send:** `POST /api/v10/channels/{id}/messages`
- **Verify:** `GET /api/v10/channels/{id}/messages?limit=10&after={snowflake}`, poll every 500ms, 10-second timeout.
- Non-2xx responses fail immediately instead of being ignored.

### Test cases (`tests/e2e_discord.rs`)

A single `e2e_discord_suite` shares one UnrealIRCd container and one Discord Gateway session across all blocks:

1. **Discord→IRC and IRC→Discord (webhook channel)** — verifies webhook delivery (`bot = true`), ping-fixed webhook username (`t\u{200B}estbot`), and unprefixed content.
2. **Discord→IRC and IRC→Discord (plain channel)** — verifies `**[nick]** ` prefix with ZWSP ping-fix and no duplicate prefix.
3. **Formatting preserved** — verifies Discord bold, italic, and inline code arrive as `\x02`, `\x1d`, and `\x11` on IRC.
4. **Bidirectional mention resolution** — verifies Discord `<@id>` → IRC `@name` and IRC `@nick` → Discord `<@id>`.

### CI

- Tests marked `#[ignore]` by default.
- Separate GitHub Actions workflow (`e2e-discord.yml`), triggered manually via `workflow_dispatch` behind a protected GitHub Environment.
- Sequential execution in a single test function to avoid Gateway throttling.

## Decisions

| Decision | Choice | Rationale |
|----------|--------|-----------|
| IRC server for tests | Docker UnrealIRCd (`testcontainers`) | Real protocol, fast startup, no mock maintenance |
| Discord mock for Layer 3 | `mpsc` channels | Direct control over `DiscordEvent` / `DiscordCommand` without HTTP boilerplate |
| Discord harness for Layer 4 | Raw `reqwest` REST API | Lighter than serenity; no Gateway needed for send+poll |
| Test IRC client | Raw tokio TCP (cancel-safe) | No new deps; full control over timing and numerics |
| Message verification (Discord) | REST polling (`GET` messages with `after=`) | Simpler than Gateway listener; sufficient for tests |
| CI strategy | `#[ignore]` + separate workflows | Layer 3 runs automatically (Docker only); Layer 4 runs via `workflow_dispatch` |

## References

- [research/unrealircd-docker-integration-testing.md](../../research/unrealircd-docker-integration-testing.md)
- [research/discord-e2e-testing.md](../../research/discord-e2e-testing.md)
