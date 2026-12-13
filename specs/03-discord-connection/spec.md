# Discord Connection

## Bot setup

`disirc` connects to Discord using the bot token from `discord.token`. It uses the Gateway (WebSocket) API to receive real-time events. The bot must be a member of every guild containing a bridged channel.

## Required Gateway intents

| Intent | Privileged | Reason |
|--------|------------|--------|
| `GUILDS` | No | Receive `GUILD_CREATE` with guild channels and roles |
| `GUILD_MEMBERS` | Yes | Receive member list and join/leave events for pseudoclient lifecycle |
| `GUILD_MESSAGES` | No | Receive messages in guild channels |
| `GUILD_PRESENCES` | Yes | Receive online/idle/dnd/offline status for away-notify support |
| `DIRECT_MESSAGES` | No | Receive direct messages sent to the bot for DM bridging |
| `MESSAGE_CONTENT` | Yes | Read message text body (must be enabled in Discord Developer Portal) |

## Required bot permissions

| Permission | Reason |
|------------|--------|
| `VIEW_CHANNEL` | See bridged channels and receive their events |
| `SEND_MESSAGES` | Post IRC messages into bridged channels on the plain/fallback path |

## Webhook delivery (IRC → Discord)

Each bridged Discord channel has an optional webhook URL in its `[[bridge]]` config entry. When present, IRC messages are executed directly against the webhook URL (`/webhooks/{id}/{token}`, no extra `GET` lookup) with the IRC user's nick set as the `username`, making IRC users appear as distinct senders in Discord.

```toml
[[bridge]]
discord_channel_id = "123456789012345678"
irc_channel        = "#general"
webhook_url        = "https://discord.com/api/webhooks/..."
```

If no `webhook_url` is configured for a bridge entry, or if webhook execution fails, messages fall back to plain `channel.send()` with the nick formatted as `**[nick]** message` (without double-applying ping-fix or exceeding Discord's 2,000-character limit).

### Webhook username constraints

Discord accepts webhook usernames of 1–80 characters and forbids substrings such as `clyde`, `discord`, and `` ``` ``. `disirc` sanitizes webhook usernames as follows:
- Cap length at 32 characters (after ping-fix).
- Pad 1-character nicks with `_` (e.g. `x` → `x_`).
- Break forbidden substrings (`clyde`, `discord`, `` ``` ``) by inserting a zero-width space so Discord does not reject the request with HTTP 400.

### Webhook self-message filtering

Webhooks have their own Discord user ID distinct from the bot's user ID. `disirc` records the user ID of every webhook it uses and filters incoming `MESSAGE_CREATE` events whose `author.id` matches either the bot's user ID (checked via both `self_filter` and `ctx.cache.current_user().id` to avoid startup races) **or** any webhook user ID. Without this, messages sent via webhook would loop back to IRC.

The webhook user ID equals the numeric `{id}` segment embedded in the webhook URL path (`https://discord.com/api/webhooks/{id}/{token}`). No REST call is required to discover it — parse the URL at startup and store the `id` in the self-message filter set.

### Mention safety (webhook, plain, and DM paths)

On all Discord send paths (webhook, plain `channel.send()`, and DM), set `allowed_mentions` to `{ "parse": ["users"] }` (`CreateAllowedMentions::new().all_users(true)`). This allows explicit `<@user_id>` mentions converted from IRC `@nick` to ping the target Discord user while blocking `@everyone`, `@here`, and `<@&role_id>` role pings.

As defense-in-depth, also insert a zero-width space (`@\u200Beveryone`, `@\u200Bhere`) case-insensitively before truncating to 2,000 characters.

## Lifecycle

1. On startup, establish a Gateway connection using the bot token. Parse all configured webhook URLs and record the numeric webhook ID from each URL in the self-message filter set.
2. Wait for the `READY` event. Record the bot's own user ID in the self-message filter set.
3. The Gateway delivers a `GUILD_CREATE` event for each guild the bot is in. Each `GUILD_CREATE` includes `members` and `presences` maps, plus channel and role names. `disirc` emits a `MemberSnapshot` containing the guild's members (with presence defaulted to `Offline` if absent from `presences`) so the bridge can introduce online members, always introduce the bridge bot, and apply persisted state seeds (see `specs/10-state-persistence/spec.md`) to offline members that were active before restart. Members that are offline and have no seed are introduced lazily when they come online via `PRESENCE_UPDATE` or on first message (see `specs/06-pseudoclients/spec.md`).
4. This membership snapshot populates the IRC burst (see `specs/02-irc-connection/spec.md`).
5. Enter the event loop dispatching events.

## Config reload (new channels)

When a config reload adds a new `[[bridge]]` entry (see `specs/01-configuration/spec.md`):

1. Read the current online members, the bridge bot, and channel/role names for the new Discord channel's guild from the serenity cache (deduplicated per guild). No REST call is needed.
2. Update the webhook user IDs in the self-message filter.
3. Hand the member and presence snapshot to the bridge processing task to introduce new pseudoclients and join the bot to the new IRC channel.
4. Begin routing `MESSAGE_CREATE` events for the new channel.

When a config reload removes a `[[bridge]]` entry:

1. Stop routing `MESSAGE_CREATE` events for that channel immediately.
2. The bridge processing task parts pseudoclients from the removed IRC channel (see `specs/06-pseudoclients/spec.md`).

## Reconnection

Serenity handles Gateway reconnection and session resumption automatically. `disirc` does not need custom reconnect logic for Discord. If the Discord client returns a fatal error, `run_discord` stops `process_discord_commands` and returns an error so `main` exits with a non-zero exit code.

## Events handled

| Event | Action |
|-------|--------|
| `MESSAGE_CREATE` | Process only `Regular` and `InlineReply` messages; ignore bot/webhook self-messages; relay bridged channel messages and DMs |
| `PRESENCE_UPDATE` | Update the corresponding pseudoclient's away status on IRC (preserving guild nick / global display name from cache) |
| `GUILD_MEMBER_ADD` | Filtered to bridged guilds; update member identity (pseudoclient joins channels lazily when they speak) |
| `GUILD_MEMBER_REMOVE` | Filtered to bridged guilds; quit the corresponding pseudoclient from IRC |
| `MESSAGE_UPDATE` | Future: relay edits (out of scope for initial version) |
| `MESSAGE_DELETE` | Future: relay deletes (out of scope for initial version) |

All other events are ignored.

## Self-message filtering

`disirc` must not relay messages it sent itself. On `MESSAGE_CREATE`, skip the event if `author.id` matches:
- The bot's own user ID (from `READY` or `ctx.cache.current_user().id`), **or**
- The user ID of any webhook owned by the bot in a bridged channel.

## Outgoing messages

- IRC → Discord messages are sent via webhook (preferred) or plain `channel.send()` (fallback).
- If webhook execution fails, log at `WARN` and fall back to plain `channel.send()`.
- If plain `channel.send()` or DM send fails, log at `WARN` and continue. Do not retry.
- Outbound DM channel IDs are cached per Discord user ID so `create_dm_channel` is called at most once per user.

## Presence mapping

Discord presence is mapped to IRC away status for pseudoclients:

| Discord status | IRC away |
|---------------|----------|
| `online` | Not away (unset) |
| `idle` | `AWAY :Idle` |
| `dnd` | `AWAY :Do Not Disturb` |
| `offline` / `invisible` | `AWAY :Offline` |
| _(unknown future variant)_ | `AWAY :Offline` |

`OnlineStatus` is `#[non_exhaustive]` in serenity — any variant not listed above must be treated as offline.

## References

- [research/discord-irc-prior-art.md](../../research/discord-irc-prior-art.md) — webhook lifecycle, loop prevention, username constraints, @everyone suppression bug
- [research/discord-gateway-presences.md](../../research/discord-gateway-presences.md) — member list and presence snapshot timing; large-guild chunking behaviour
- [research/serenity-0.12-api.md](../../research/serenity-0.12-api.md) — serenity EventHandler API, OnlineStatus non_exhaustive, CreateAllowedMentions, webhook execution
- [Discord Webhooks documentation](https://discord.com/developers/docs/resources/webhook) — accessed 2026-03-22
- [Discord Gateway Intents](https://discord.com/developers/docs/topics/gateway#gateway-intents) — accessed 2026-03-22
