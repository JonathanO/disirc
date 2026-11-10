# TODO

High-level status tracker. Each spec has its own `TODO.md` in its directory.

Updated by Claude at the start and end of each session, and whenever task status changes.

## In progress

Next feature (needs a spec first, per CLAUDE.md):

- [ ] Log to a channel: relay important bridge events (for example link
      up/down, config reload results, dropped messages) to a configured
      Discord and/or IRC channel. Open questions for the spec: which
      channel(s), which events and levels, and how to avoid a log line
      that itself fails and loops.

Bugs found by a read-only review of property-test coverage (2026-10-08). Each
fix needs a failing Hegel property first, then a unit test, then the fix:

- [x] `reload_config` / `apply_reload`: a changed webhook ID is added and then
      removed from the self-message filter (echo loop); a changed
      `irc_channel` drops the channel; a shared webhook ID is removed
      (branch `fix/reload-self-filter`)
- [x] Config reload does not PART or QUIT pseudoclients from a removed
      bridge's IRC channel, or from the old channel when `irc_channel`
      changes (fixed: `reload_config` emits `PartChannel` for removed channels,
      warns on and preserves non-reloadable fields, and logs an `INFO` summary).
- [x] `IrcMessage::to_wire` does not reject CR, LF, or NUL in parameters
      (spec 07 says that it does). Also fixed here: `IrcMessage`'s
      `Display` panicked on an unserializable message (branch
      `fix/serializer-rejects-crlf-nul`)
- [x] Remove NUL from Discord text in `discord_to_irc`, and clean control
      characters out of display names before they become the `UID` realname
      (branch `fix/serializer-rejects-crlf-nul`)
- [ ] Optional: check with the e2e Discord bots which control characters
      Discord really delivers in message content and names. The bridge is
      safe either way; this only tells us how often the cleaning applies.
- [ ] Return serialize errors to the caller that can act on them: validated
      types for UIDs, nicks, and channel names in `S2SCommand`, so that an
      invalid command cannot be built, and the error surfaces in the bridge
      before any state changes. (Note: chat `SendMessage` serialize errors now
      drop and log `ERROR`, while control command serialize errors reconnect.)
- [x] A multi-line DM sends only its first line to IRC:
      `format_dm_to_irc` (`bridge/routing.rs`) now returns all formatted lines
      (`DmRouteResult::Relay { lines }`) and relays each line.
- [x] `validate_no_duplicates` misses `#Foo`/`#foo` and `0123`/`123`, which
      `BridgeMap` treats as the same. Also done: `irc_channel` must be a
      legal channel name, and `irc.description`/`irc.link_password` must
      not contain CR, LF, or NUL (branch `fix/config-validation`)
- [x] Confirmed and fixed all suspected bugs from the review (plus full code
      audit fixes):
  - `apply_irc_event` handles `ServerIntroduced` and `ServerQuit` (`SQUIT` by
    server name or SID) to remove netsplit users from nick tables
  - `split_for_irc` handles single-line and multi-line triple-backtick code
    blocks without dropping fence content
  - `resolve_mentions` validates snowflakes/emoji names (`<#include>` stays
    literal) and runs after code-span protection
  - removed PUA sentinels in `discord_to_irc.rs` (literal PUA characters in
    user text are preserved)
  - `sanitize_nick` prefixes leading `-` with `d` and appends `_` to the
    reserved nicks `irc` and `ircd` in any case
  - `resolve_nick` checks the UID fallback against known nicks
  - webhook-failure fallback truncates after `**[nick]** ` prefix and ZWSP
    suppression so Discord never receives >2000 characters
  - webhook, plain, and DM send paths set `allowed_mentions` to
    `parse: ["users"]` (blocking role pings while allowing `<@user_id>` pings)
- [ ] `disirc` ignores a `KILL` whose target is a nick. UnrealIRCd sends
      `KILL <nick> :Bad nick` when it rejects the nick in our `UID`, and
      `translate_inbound` reads the target as a UID, so the bridge keeps a
      pseudoclient that the server does not know.
- [ ] New property tests: `parse`/`to_wire` for all 20 `IrcCommand` variants,
      `translate_outbound`/`translate_inbound` mirror, `LineReader` model,
      `diff_bridges` algebra, `webhook_id_from_url` hosts, idle timeouts,
      `persist` round trip, `PseudoclientManager` stateful model
- [ ] Strengthen weak property tests (narrow generators, length-only or
      substring oracles), for example `code_content_is_never_markdown_converted`
      and `split_for_irc_preserves_words`

## Completed work

Move property tests from proptest to Hegel (2026-10-08 to 2026-10-11):

- [x] `hegeltest` with `static-engine` replaces `proptest` (#103)
- [x] `hegel.toml` profiles: `development` and `ci` (1000 cases), `mutants`
      (no shrinking), `explore` (weekly scheduled run, 20000 random cases)
- [x] Mutation-testing fixes: loops whose mutants never end (#105, #108),
      equivalent `INTENTS` mutants (#106), time limits for duplex-pipe tests
      (#107), eight round-robin shards (#104, #109), local memory limit
      (#110)
- [x] Full mutation run on 1d7b1a8: 627 mutants, 541 caught, 86 unviable,
      0 missed, 0 timeouts; slowest shard 16 minutes

Cleanup review follow-ups (2026-07-17) — six stand-alone PRs, all merged as of 2026-07-26:

- [x] PR 1 — `fix(irc)`: `translate_inbound` panic on multibyte UID prefix
- [x] PR 2 — `test`: prune redundant and vacuous tests
- [x] PR 3 — `test`: widen property-based coverage
- [x] PR 4 — `refactor`: dead code removal + simplifications
- [x] PR 5 — `chore`: clippy `--all-targets` cleanup + tighten the gate in CLAUDE.md (#61)
- [x] PR 6 — `chore(docs)`: LAYOUT.md refresh (stale rate-limiter rows)

Mutation-exclusion audit (2026-07-26) — reviewed every `#[mutants::skip]` and
`exclude_re` entry for whether the exclusion was justified:

- [x] `send_dm` — skip removed; 4 wiremock tests added (the sibling
      `send_discord_message` was already wiremock-tested, contradicting the
      "requires live HTTP" justification)
- [x] `process_discord_commands` — skip removed; 7 dispatch tests added
- [x] `load_seed_state` / `maybe_save_state` — skips removed; 8 tempdir tests,
      log-level assertions pin the `NotFound` branch
- [x] `unix_signal_loop` — skip removed; existing signal test already covered it
- [x] `snapshot_from_cache` — skip removed entirely: pure logic extracted into
      `non_offline_member_infos` + `filter_bridged_channels` (10 tests), and the
      cache path itself covered by populating a serenity `Cache` from a
      `GUILD_CREATE` fixture (4 tests)
- [x] `run_bridge` — skip removed; "requires live IRC + Discord connections" was
      false, the loop is pure mpsc + `&Config` / `&Path` (6 tests)
- [x] `protect_code_spans` — stale `exclude_re` entry deleted (the `t <= s` match
      guard it named no longer exists after 6e0aa40); replaced with 6 unit tests
      and 3 properties incl. protect→restore round-trip identity
- [x] `split_long_line` `> with <` exclusion — verified still live and justified

Mutation-exclusion re-audit (2026-07-27) — re-derived the inventory empirically by
stripping every `#[mutants::skip]` and set-comparing `cargo mutants --list` before and
after (702 vs 713 mutants; normalise away line/col first, since deleting the attribute
lines shifts all later line numbers and makes a raw diff useless):

- [x] `unix_now` — skip removed; the "non-deterministic" justification conflated
      determinism with distinguishability. A bounds assertion kills both mutants.
- [x] `run_discord` — skip suppressed *zero* mutants: the function returns `!`, so
      cargo-mutants cannot synthesise a return value. Retained as a guard against a
      future signature change, with the comment corrected to say so.
- [x] `EventHandler` shims — confirmed justified. `Context`'s fields are all `pub`, but
      `ShardMessenger`'s are `pub(crate)` to serenity and its only public constructor
      takes `&ShardRunner`; `ShardRunner` needs a `Shard`, and `Shard::new` calls
      `connect(&url).await` — a live WebSocket.
- [x] `non_unix_signal_loop`, `main`, `config_path_from_args` — justified, unchanged.

Dead-code sweep (2026-07-28) — every item in the crate was `pub`, and rustc exempts
`pub` items from `dead_code` analysis, so the lint was effectively off crate-wide.
Narrowing to `pub(crate)` (see the visibility convention in LAYOUT.md) turned it back
on; these were removed as a result. Net -541 lines, 704 tests green:

- [x] `MemberPrefix` enum + `parse_sjoin_member` prefix parsing + `ChannelBurst.members`
      — parsed, carried through the event, then destructured away by every consumer
- [x] `S2SCommand::SendNotice` — serialised but never constructed
- [x] `IrcState.link_up` + `is_link_up()` — write-only; `LinkPhase` is the real tracker
- [x] `non_reloadable_changes` — 37-line field differ `reload_config` never called
- [x] `irc_to_discord_webhook` / `irc_to_discord_plain` — superseded by `relay.rs`;
      `format_server_time` — duplicate of `translate_outbound`'s inline `@time=` format
- [x] `PseudoclientManager::{join_channel, reset, count, is_empty}` + `.sid`,
      `UidGenerator::{lookup, reset}` — `ensure_in_channel` superseded `join_channel`
- [x] `#[cfg(not(unix))]` signal path + its `#[mutants::skip]` — never built or run.
      **This drops Windows support**; revert that commit alone to restore it.

Separately, `LineReader`'s hand-rolled `\r\n` strip became `slice::strip_suffix`,
cutting framing.rs from 23 mutation targets to 8 and eliminating the two `> vs >=`
mutants spec 02 had documented as equivalent.

## Spec status

| Spec | Status | Detail |
|------|--------|--------|
| [specs/00-overview](specs/00-overview/TODO.md) | n/a — architecture doc | — |
| [specs/01-configuration](specs/01-configuration/TODO.md) | ✅ Implemented | — |
| [specs/02-irc-connection](specs/02-irc-connection/TODO.md) | ✅ Implemented | — |
| [specs/03-discord-connection](specs/03-discord-connection/TODO.md) | ✅ Implemented | — |
| [specs/04-message-bridging](specs/04-message-bridging/TODO.md) | ✅ Implemented | 16 Task-6 tests; 11 equivalent/shim mutants documented |
| [specs/05-formatting](specs/05-formatting/TODO.md) | ✅ Implemented | — |
| [specs/06-pseudoclients](specs/06-pseudoclients/TODO.md) | ✅ Implemented | — |
| [specs/07-irc-message-types](specs/07-irc-message-types/TODO.md) | ✅ Implemented | — |
| [specs/08-e2e-testing](specs/08-e2e-testing/TODO.md) | ✅ Implemented | L3 + L4 tests, CI workflows, DEVELOPING.md docs |
| [specs/09-dm-bridging](specs/09-dm-bridging/TODO.md) | ✅ Implemented | PR #19 merged |
| [specs/10-state-persistence](specs/10-state-persistence/TODO.md) | ✅ Implemented | PR #39 merged |

## Pending

- [ ] Move to serenity 0.13 when it is released. serenity 0.12.5 uses
      tokio-tungstenite 0.21, so the gateway uses rustls 0.22 and
      rustls-webpki 0.102, which have unpatched advisories. `deny.toml`
      ignores seven of them; remove those ignores in the same change.
      serenity will not bump tungstenite on 0.12, because its errors are
      public API (serenity PR #3599). The `next` branch already uses
      tokio-tungstenite 0.28. Expect API changes. The `next` branch also
      uses `jiff` for `Timestamp`; remove `message_time` in
      `src/discord/handler.rs` in the same change.
- [ ] Remove the `deny.toml` ignore for RUSTSEC-2026-0440 when
      testcontainers no longer uses `astral-tokio-tar`. That crate is
      unmaintained. testcontainers 0.28.0 (the newest on 2026-11-10)
      still uses it, only in the e2e tests.

## Future features

- **Topic bridging** — Sync channel topics bidirectionally between Discord and IRC. Discord channel topic changes should update the IRC channel topic and vice versa.
- **Metrics / observability** — Structured metrics for operators: message counts (per direction), pseudoclient count, link uptime, reconnect count. Could expose via a simple HTTP endpoint or structured log events.
  - **Dropped-message counter.** Discord messages arriving while `link_phase != Ready` are silently discarded (`orchestrator.rs:383`), and nothing records it — no log line, no counter. This is *expected* behaviour (netsplit semantics), so a per-message `warn!` would be far too noisy when the IRC server is down for a sustained period. A counter is the right shape: it makes the loss visible without generating volume proportional to the outage. Note the asymmetry that makes this worth measuring — dropped *introductions* self-heal, because the burst re-emits them from `PseudoclientManager` state on `LinkUp` (`orchestrator.rs:163`), whereas dropped *messages* are lost permanently, since nothing persists or replays them. The window is reachable in normal operation: every startup and every IRC reconnect has a period where the Discord gateway is up and accepting messages while the S2S link is not yet `Ready`.
- **Dynamic configuration** — Allow operators to change bridge settings at runtime from within IRC (e.g. via PRIVMSG to the bridge server) or Discord (e.g. bot commands). Currently config changes require editing `config.toml` and sending SIGHUP.
- **Configurable quit-on-offline** — Currently pseudoclients persist when a Discord user goes offline (set AWAY instead of QUIT). A config option `pseudoclients.quit_on_offline` could quit them instead, optionally with an idle delay before quitting. See spec 06 "Presence policy" section.
- **Configurable KILL reintroduce delay** — Currently reintroduction after BurstComplete is immediate. A configurable timer would allow IRC operators time to address the issue before the pseudoclient reappears. Requires async plumbing (timer in the bridge loop).

## Completed features (post-v1)

- ~~**Mention resolution**~~ — Implemented in PR #14. Real resolvers use bridge state (display_names, channel_names, role_names from guild_create, plus PseudoclientManager nick lookup).
- ~~**Nick-colon mention**~~ — Implemented in PR #18. Leading `nick: ` in IRC messages converted to Discord mentions.
- ~~**KILL handling**~~ — Implemented in PR #21. Pseudoclient cleanup on KILL + optional reintroduction with fresh UID and cooldown.
- ~~**Orchestrator refactor**~~ — PR #23 merged. Extracted `BridgeState` from `run_bridge` for deterministic testing. Fixed nick collision race via deferred introduction.
- ~~**LinkPhase state machine**~~ — PR #24 merged. Replaced boolean flags with `LinkPhase` enum. Simplified kill cooldown.
- ~~**Pseudoclient hostnames**~~ — PR #23. Changed from `sanitize_nick.host_suffix` to `{user_id}.discord.com`.
- ~~**Presence fixes**~~ — PR #25. Cache display names for offline members, extract display name from presence_update payload, AWAY :Offline for offline users, proper burst on BurstComplete (not LinkUp), re-burst on reconnect, buffer Discord events when link is Down.
- ~~**Username as nick**~~ — PR #26. Use Discord username for IRC nick (stable, unique, IRC-safe), display name for GECOS.
- ~~**Event-carried names**~~ — PR #28. Pseudoclient introduction uses names from events directly, not DiscordState caches. Remove usernames cache.
- ~~**Immediate Discord processing**~~ — PR #29. Discord events always update PM state immediately. No event buffer. LinkUp sends burst + sets Ready. BurstComplete is a no-op for phase. Presence stored in PseudoclientState. Messages before IRC ready dropped (netsplit behaviour).
- ~~**Deferred KILL reintroduce**~~ — PR #30. KILLs during burst window defer reintroduction to BurstComplete for nick re-resolution. PM entry kept with `needs_reintroduce` flag. Entries suppressed from burst, message routing, and presence updates until reintroduced.
- ~~**State persistence**~~ — PR #39. JSON state file persists pseudoclient channel memberships, activity timestamps, and offline tracking across restarts. Graceful shutdown via SIGTERM/SIGINT. Seed map restores channels for online, offline, and on-demand introduced users.

## Bugs fixed during integration

- Flaky L3 tests in `tests/e2e_irc.rs` — replaced fixed `sleep(2s)` waits with observable `WHOIS` (`311`) and `NAMES` readiness checks, and verified burst, snapshot, and KILL reintroduction via `WHOIS` before injecting `MessageReceived` probes.
- Panic on multibyte UID prefix — `translate_inbound` byte-sliced `prefix[..3]`; a prefix whose third byte fell inside a multibyte UTF-8 character (or a U+FFFD from lossy decoding) panicked and killed the IRC connection task. Fixed with `prefix.get(..3)` fallback + never-panics property test
- Missing `GUILDS` gateway intent — Discord never sent `GUILD_CREATE`, so pseudoclients were never created via the normal burst path
- Double nick prefix on plain IRC→Discord path — `relay.rs` and `send.rs` both prepended `**[nick]**`
- Pre-link duplicate UID race — Discord events arriving before IRC handshake completed produced commands that raced with the burst (fixed properly via deferred introduction in PR #23)
- Nick collision during burst — Pseudoclients introduced before EOS collided with real IRC users; fixed by buffering Discord events until burst completes
- PONG token mismatch — UnrealIRCd echoes link_name not SID in PONG; fixed to accept either
- Bots excluded from pseudoclients — Discord bots lack presence data and were treated as offline
- SJOIN optional modes — UnrealIRCd omits channel modes parameter when none are set
- Windows shutdown race — control_rx closing immediately on Windows caused bridge to exit
- Offline members not introduced when coming online — display names not cached for offline members in MemberSnapshot; fixed by including all members
- Discord events before LinkUp silently dropped — MemberSnapshot arriving before IRC handshake updated PM state but IRC commands were dropped; fixed by buffering in Down phase
- EOS sent on LinkUp instead of BurstComplete — our burst was empty; pseudoclients sent post-burst. Fixed to send UIDs+SJOINs+EOS on BurstComplete
- Pseudoclients lost on IRC reconnect — pm retained state but UIDs never re-sent to new link; fixed by re-bursting on BurstComplete
- Spurious ClearAway on first introduction — new pseudoclients sent AWAY clear despite never being away
- Offline presence silently dropped — users going offline produced no IRC command; now sends AWAY :Offline

## Completed milestones

- Rewrote all specs for UnrealIRCd S2S architecture (pseudoclient model, S2S handshake, webhooks)
- Implemented `specs/01-configuration`: all 6 tasks, 0 surviving mutants
- Implemented `specs/05-formatting`: 111 tests, 0 surviving mutants, chrono for server-time
- Implemented `specs/06-pseudoclients`: 103 tests, 0 surviving mutants, nick sanitization + collision chain + UID gen + state management
- Implemented `specs/07-irc-message-types`: 82 tests, 0 surviving mutants, `IrcMessage`/`IrcCommand`/`UidParams`/`SjoinParams`
- Implemented `specs/02-irc-connection`: 400 tests, 3 equivalent mutants (documented), S2S handshake + rate limiter + reconnect + full session loop
- Implemented `specs/03-discord-connection`: 25 handler + 16 send + 11 types + 8 connection tests, 1 equivalent mutant + 6 shim integration-only + 5 HTTP integration-only (all documented), Gateway event handling + webhook send + config reload
