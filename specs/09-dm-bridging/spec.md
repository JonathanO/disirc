# DM Bridging

Bridge private messages between IRC `/msg` and Discord DMs.

## Overview

When an IRC user sends a private message to a Discord user's pseudoclient, the bridge forwards it as a Discord DM from the bridge bot. When a Discord user DMs the bridge bot, the bridge forwards it as an IRC PRIVMSG from the Discord user's pseudoclient to the addressed IRC user.

This feature is **enabled by default** via `pseudoclients.dm_bridging = true`. When disabled (`dm_bridging = false`), private messages to pseudoclients and Discord DMs to the bot are silently dropped.

## Configuration

```toml
[pseudoclients]
dm_bridging = true   # default: true
```

When `dm_bridging = true`, the bridge:
- Relays IRC private messages to Discord DMs
- Relays Discord DMs to IRC private messages

The `DIRECT_MESSAGES` gateway intent (bit 12, not privileged) is always included in the Discord client intents; `dm_bridging` controls whether the bridge routes DM events.

## IRC → Discord

When an IRC user sends `PRIVMSG <pseudoclient_uid> :text`:

1. The bridge receives `S2SEvent::MessageReceived` with the pseudoclient UID as `target`.
2. Filter: skip if `from_uid` starts with our own `SID` (loop prevention).
3. Look up the pseudoclient by UID → get the Discord user ID.
4. Open (or reuse from the per-user DM channel cache) a DM channel with that Discord user via `POST /users/@me/channels`.
5. Send the message to the DM channel via `POST /channels/{dm_channel_id}/messages` with `allowed_mentions: { "parse": ["users"] }`.
6. Format: `**[ping_fixed_nick]** text` — same as the plain channel path. Webhooks are not available in DMs.
7. Apply the same formatting pipeline as channel messages: mention resolution, IRC control codes → Discord markdown, `@everyone`/`@here` suppression, and 2,000-character truncation.

### Sender identity

Discord DMs cannot use webhooks, so all messages appear as sent by the bridge bot. The IRC user's nick is embedded in the message text as `**[nick]** message`, identical to the plain (non-webhook) channel path.

### DM channel caching

The bridge should cache the DM channel ID per Discord user to avoid repeated `POST /users/@me/channels` calls. The Discord API returns the existing channel if one already exists, so redundant calls are safe but wasteful.

### Error handling

- If the Discord user has blocked the bot or disabled DMs, the API returns 403 Forbidden. Log a warning and drop the message.
- Rate limit responses (429) should be handled by the existing HTTP retry logic.

## Discord → IRC

When a Discord user sends a DM to the bridge bot:

1. The bridge receives `MESSAGE_CREATE` with no `guild_id` (DM indicator).
2. Determine the target IRC user using **reply context** or **nick-colon addressing**.
3. Send a `PRIVMSG` from the Discord user's pseudoclient to the target IRC user.

### Determining the target IRC user

Discord DMs have no inherent concept of "who on IRC am I talking to." The bridge uses two mechanisms, checked in order:

#### 1. Reply context

If the DM is a reply to a previous message, check `msg.referenced_message` inline first (avoiding an extra REST call when Discord includes it), and fall back to fetching the referenced message via REST only when absent (after `self_filter` has passed). If the referenced message was a relayed IRC→Discord DM (formatted as `**[nick]** text`), extract the IRC nick from the `**[nick]**` prefix and strip any ping-fix zero-width space (`\u{200B}`). If that IRC user is no longer online, reply with an explicit offline error message instead of syntax help.

This enables natural conversational flow:
- IRC user Bob sends `/msg AlicePseudoclient hello`
- Bridge DMs Alice: `**[bob]** hello`
- Alice replies to that message: `hey, what's up?`
- Bridge extracts "bob" from the referenced message → sends PRIVMSG from Alice's pseudoclient to Bob

#### 2. Nick-colon addressing

If the DM is not a reply (or the referenced message can't be resolved), check for a leading `nick: ` pattern at the start of the message (same syntax as `irc_nick_colon_mention`). Look up the nick as an IRC user (external nick in `IrcState`, or pseudoclient nick in `PseudoclientManager`). If found, that's the target; strip the `nick: ` prefix from the relayed text.

This enables initiating new DM conversations:
- Alice DMs the bridge bot: `bob: hey, are you around?`
- Bridge sends PRIVMSG from Alice's pseudoclient to Bob: `hey, are you around?`

#### 3. No target found

If neither mechanism identifies a target, the bridge bot replies to the DM with a short help message:

> To message an IRC user, reply to one of their messages or start your message with `nick: text`.

### Sender identity

The PRIVMSG is sent from the Discord user's **pseudoclient** on IRC (all formatted lines of a multi-line DM are relayed, up to 5 content lines plus `[+N more lines]`). From the IRC user's perspective, it looks like the Discord user is directly `/msg`ing them — which is the correct mental model.

### Pseudoclient availability

If the Discord user does not have an active pseudoclient (or their pseudoclient is pending reintroduction after a `KILL`), the bridge cannot send the PRIVMSG. In this case, reply with an error:

> Unable to relay message — you don't have an active IRC presence. Send a message in a bridged channel first.

### Message reference tracking

`disirc` parses the `**[nick]**` prefix (stripping `\u{200B}`) from `msg.referenced_message` when Discord includes it inline, falling back to a single REST `GET` when needed. This requires no unbounded message-ID cache.

## Formatting

### IRC → Discord DMs

Same pipeline as IRC → Discord channel (plain path):
1. IRC control codes → Discord markdown
2. Mention resolution (`@nick` → `<@id>`)
3. Nick-colon mention conversion (if enabled)
4. `@everyone`/`@here` suppression
5. Prefix with `**[nick]** `
6. Truncate to Discord's 2000 character limit

### Discord → IRC DMs

Same pipeline as Discord → IRC channel messages:
1. Mention resolution (`<@id>` → `@nick`, `<#id>` → `#channel`, `<@&id>` → `@role`)
2. Custom emoji reduction (`<:name:id>` → `:name:`)
3. Discord markdown → IRC control codes
4. Line splitting (max 5 lines)

No `**[nick]**` prefix — the PRIVMSG source is the pseudoclient itself.

## Gateway intent

The `DIRECT_MESSAGES` intent (bit 12 = 4096) is always enabled in the gateway identify payload. This intent is **not privileged** and does not require Discord developer portal approval.

## Self-message filtering

The bridge bot's own DMs must not be relayed back. The existing `self_filter` (plus `ctx.cache.current_user().id`) handles this — DM `MESSAGE_CREATE` events from the bot itself are filtered before any REST lookup.

## Privacy and opt-out

- DM bridging is **enabled by default** (`pseudoclients.dm_bridging = true`). Operators can disable it by setting `dm_bridging = false` under `[pseudoclients]`.
- When enabled, Discord users receive DMs from the bridge bot when an IRC user `/msg`s their pseudoclient. The bridge operator should inform users that DM bridging is active.
- Discord users can block the bridge bot to stop receiving DMs. The bridge handles 403 responses gracefully.

## Scope limitations

- **No group DMs**: Only 1:1 DMs between the bridge bot and a Discord user. Group DMs are not supported.
- **No DM history**: The bridge does not replay past IRC messages when a DM channel is opened. Only live messages are relayed.
- **No offline delivery**: If the target IRC user is not connected when a Discord DM reply arrives, the bridge replies to the Discord user with an offline notice.
- **Single bridge bot**: All DMs go through one bot account. The IRC user's identity is embedded in the message text, not the sender.

## References

- [research/discord-dm-api.md](../../research/discord-dm-api.md)
- [Discord Create DM endpoint](https://discord.com/developers/docs/resources/user#create-dm) — accessed 2026-04-02
- [Discord Gateway Intents](https://discord.com/developers/docs/events/gateway#gateway-intents) — accessed 2026-04-02
