# TODO

Open work only. Delete an item when a pull request finishes it. Spec implementation status lives in [SPECS.md](SPECS.md). Completed history lives in `git log` and pull requests.

## Open bugs

Each bug fix needs a failing Hegel property test first, then a unit test, then the fix:

- [ ] `disirc` ignores a `KILL` whose target is a nick. UnrealIRCd sends `KILL <nick> :Bad nick` when it rejects a nick in `UID`, and `translate_inbound` reads the target as a UID, so the bridge keeps a pseudoclient that the server does not know.
- [ ] (spec) `truncate_for_discord` cuts at the last space with no lower limit. If a long body has no space (for example CJK text or one long URL), the plain path and webhook fallback send only `**[nick]** … [truncated]`. Spec 05 must state how much text a word-boundary cut may drop.
- [ ] The webhook-failure fallback ping-fixes the nick a second time after `relay.rs` already ping-fixed it.
- [ ] (spec) An unclosed code fence: `next_code_span` stops scanning when ```` ``` ```` does not close (so formatting applies to the tail), while the splitter still treats lines after a line-start fence as code. Check Discord's behaviour with the e2e bots, then make both agree.
- [ ] A code block containing only a tag-like word (```` ```code\n``` ````) sends nothing because the word is read as a language tag, while Discord shows `code`.

## Open improvements and tests

- [ ] Return serialize errors to the caller that can act on them: use validated types for UIDs, nicks, and channel names in `S2SCommand` so invalid commands cannot be built and errors surface before state changes. (Chat `SendMessage` serialize errors currently drop and log `ERROR`, while control-command serialize errors reconnect.)
- [ ] Add property tests for `parse`/`to_wire` across all 20 `IrcCommand` variants, `translate_outbound`/`translate_inbound` mirror, `LineReader` model, `diff_bridges` algebra, `webhook_id_from_url` hosts, idle timeouts, `persist` round trip, and `PseudoclientManager` stateful model.
- [ ] Strengthen weak property tests (narrow generators, length-only or substring oracles), for example `code_content_is_never_markdown_converted` and `split_for_irc_preserves_words`.
- [ ] Optional: check with the e2e Discord bots which control characters Discord delivers in message content and names.
- [ ] Deferred: Layer 4 e2e tests for DM bridging (real Discord and real IRC; requires manual setup).

## Pending dependency upgrades

- [ ] Move to `serenity` 0.13 when it releases. `serenity` 0.12.5 uses `tokio-tungstenite` 0.21 (`rustls` 0.22 and `rustls-webpki` 0.102), which have seven unpatched advisories ignored in `deny.toml`. Remove those ignores and `message_time` in `src/discord/handler.rs` (the `next` branch uses `jiff` for `Timestamp`) in the same change.
- [ ] Remove the `RUSTSEC-2026-0440` ignore in `deny.toml` when `testcontainers` no longer uses `astral-tokio-tar` (addressed when PR #146 merges).

## Future features

- **Log to a channel** (needs a spec first) — Relay important bridge events (link up/down, config reload results, dropped messages) to a configured Discord or IRC channel. Open questions: which channels, which events and levels, and how to avoid log loops.
- **Topic bridging** — Sync channel topics bidirectionally between Discord and IRC.
- **Metrics and observability** — Expose structured metrics for operators (message counts per direction, pseudoclient count, link uptime, reconnect count, and a dropped-message counter for Discord messages dropped while `link_phase != Ready`).
- **Dynamic configuration** — Change bridge settings at runtime from IRC or Discord without editing `config.toml` and sending `SIGHUP`.
- **Configurable quit-on-offline** — Optional `pseudoclients.quit_on_offline` setting to send `QUIT` instead of `AWAY`, optionally after an idle delay. See spec 06 "Presence policy".
- **Configurable KILL reintroduce delay** — Delay pseudoclient reintroduction after a `KILL` with a timer in the bridge loop.
