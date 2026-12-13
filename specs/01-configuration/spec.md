# Configuration

## Format

Configuration is a single TOML file, passed to `disirc` via `--config <path>` or `--config=<path>` (default: `config.toml` in the working directory).

## Example

```toml
[discord]
token = "Bot <your-discord-bot-token>"

[irc]
# The UnrealIRCd server to link to
uplink         = "irc.example.net"
port           = 6900
tls            = true
# Link credentials — must match a link{} block in unrealircd.conf
link_name      = "discord.example.net"   # our server name as seen by the network
link_password  = "secret"
# Our server identity on the IRC network
sid            = "0D0"                   # unique 3-char alphanumeric SID
description    = "Discord bridge"

[pseudoclients]
# Ident field for all pseudoclients
# Hostnames are derived from the Discord user ID: <user_id>.discord.com
ident          = "discord"

[formatting]
# Convert leading "nick: " in IRC messages to Discord mentions.
# IRC users conventionally address messages this way; enabling this makes
# those addresses ping the Discord user.  Default: true.
irc_nick_colon_mention = true

[[bridge]]
discord_channel_id = "123456789012345678"
irc_channel        = "#general"
webhook_url        = "https://discord.com/api/webhooks/111/aaabbb"   # optional but preferred

[[bridge]]
discord_channel_id = "987654321098765432"
irc_channel        = "#dev"
# no webhook_url — falls back to plain channel.send()
```

## Required fields

| Field | Description |
|-------|-------------|
| `discord.token` | Discord bot token |
| `irc.uplink` | Hostname or IP of the UnrealIRCd server to link to |
| `irc.link_name` | Our server name as configured in UnrealIRCd's `link{}` block |
| `irc.link_password` | Link password matching UnrealIRCd's `link{}` block |
| `irc.sid` | Our Server ID — 3 characters matching `[0-9][A-Z0-9]{2}`, unique on the network |
| `bridge[].discord_channel_id` | Discord channel snowflake ID (see "Validation rules") |
| `bridge[].irc_channel` | IRC channel name (see "Validation rules") |

## Optional fields

| Field | Default | Description |
|-------|---------|-------------|
| `irc.port` | `6900` | Port to connect to on the uplink (`1..=65535`) |
| `irc.tls` | `true` | Use TLS for the server link |
| `irc.description` | `"Discord bridge"` | Server description shown in `/links` and `/map` |
| `irc.connect_timeout` | `15` | Timeout in seconds for TCP connect, TLS handshake, and S2S handshake (`>= 1`) |
| `pseudoclients.ident` | `"discord"` | Ident (username) field for all pseudoclients |
| `pseudoclients.reintroduce_on_kill` | `false` | Automatically re-introduce a pseudoclient after an IRC `/kill` (with a 60 s cooldown) |
| `pseudoclients.dm_bridging` | `true` | Bridge IRC `/msg` to Discord DMs and Discord DMs to IRC `PRIVMSG` |
| `pseudoclients.channel_idle_timeout_secs` | `1209600` | Idle seconds before a pseudoclient parts a channel (`14` days; `0` disables idle PART) |
| `pseudoclients.offline_timeout_secs` | `2592000` | Idle seconds after going offline before a pseudoclient quits IRC (`30` days; `0` disables offline QUIT) |
| `pseudoclients.state_file` | _(none)_ | Path to the JSON state file for persisting pseudoclient activity across restarts |
| `formatting.irc_nick_colon_mention` | `true` | Convert leading `nick: ` in IRC messages to Discord `<@id>` mentions |
| `bridge[].webhook_url` | _(none)_ | Discord webhook URL for this channel. When set, IRC messages use the webhook so each IRC user appears with their own nick. Falls back to plain `channel.send()` if absent or on failure. |

## Validation rules

- `discord.token` must be non-empty and must not contain CR, LF, or NUL.
- `irc.port` must be non-zero (`1..=65535`).
- `irc.connect_timeout` must be non-zero (`>= 1`).
- `irc.sid` must match `[0-9][A-Z0-9]{2}`.
- `irc.link_name` must be a valid IRC server name (hostname format, at most 253 bytes total, each dot-separated label at most 63 bytes).
- `bridge[].discord_channel_id` must be the canonical decimal form of a non-zero 64-bit unsigned integer (a Discord snowflake), with no leading zeros (`"0"` is rejected).
- `bridge[].irc_channel` must be a legal IRC channel name (RFC 2812 §1.3 and §2.3.1). It starts with `#`, has at least one byte after the `#`, and is at most 50 bytes. It contains no space, comma, colon, NUL, BEL, CR, or LF; RFC 2812 excludes these from `chanstring`. Of these, space, comma, CR, LF, and NUL would also split an IRC line or a channel list.
- `bridge[].webhook_url`, if present, must be a valid HTTPS URL with host `discord.com`, `discordapp.com`, `canary.discord.com`, `ptb.discord.com`, `canary.discordapp.com`, or `ptb.discordapp.com`, and path `/api/webhooks/<id>/<token>` where `<id>` is a canonical non-zero `u64` and `<token>` is non-empty, with no extra path segments, query string, fragment, whitespace, or control characters. Validation errors redact the webhook token.
- `pseudoclients.state_file`, if present, must be a non-empty file path with a valid filename (not `"/"`, `"."`, or containing NUL).
- At least one `[[bridge]]` entry must be present.
- Duplicate `discord_channel_id` or `irc_channel` values across bridge entries are an error. IRC channel names are compared case-insensitively, in the same way as the bridge's routing table matches them (Unicode lowercase).
- `irc.description` and `irc.link_password` must not contain CR, LF, or NUL. They are sent as IRC parameters in the handshake.
- `Debug` implementations for config types redact `discord.token`, `irc.link_password`, and `bridge[].webhook_url`.

## Error behaviour

On startup, `disirc` validates the config fully and exits with a descriptive error message if any required field is missing or any validation rule is violated. No partial startup.

## Runtime config reload

`disirc` supports Unix signals (`SIGHUP` for reload, `SIGTERM` and `SIGINT` for shutdown). Reloading changes a subset of the config without restarting.

### Reloadable fields

Only `[[bridge]]` entries and their `webhook_url` values may change at runtime:

| Change | Action |
|--------|--------|
| New `[[bridge]]` entry added | Snapshot Discord members from cache for the new channel, introduce any new online pseudoclients, SJOIN the bridge bot to the new IRC channel, begin relaying |
| `[[bridge]]` entry removed | Pseudoclients in that channel `PART` the removed IRC channel (they stay registered on IRC until offline timeout); stop relaying |
| `bridge[].webhook_url` changed | Update in memory; no IRC action required |
| `bridge[].irc_channel` changed for the same `discord_channel_id` | Keep relaying the Discord channel. Treat the new IRC channel as added and the old IRC channel as removed. |

### Non-reloadable fields

All other fields require a full restart. Changing them at runtime is ignored (the running values are kept) with a `WARN` log:

- `discord.token`
- All `[irc]` fields (`uplink`, `port`, `tls`, `link_name`, `link_password`, `sid`, `description`, `connect_timeout`)
- All `[pseudoclients]` fields (`ident`, `reintroduce_on_kill`, `dm_bridging`, `channel_idle_timeout_secs`, `offline_timeout_secs`, `state_file`)
- All `[formatting]` fields (`irc_nick_colon_mention`)

### Reload procedure

1. Re-read and fully validate the new config file. If validation fails, log at `ERROR`, discard the new config, and continue with the existing config unchanged.
2. Compute the diff between the old and new `[[bridge]]` entries.
3. Apply additions and removals as described above.
4. Log at `INFO` summarising what changed (channels added, channels removed, webhooks updated).

### Reload error handling

- If the config file cannot be read (e.g. permissions error), log at `ERROR` and continue with existing config.
- If the new config is invalid, log at `ERROR` with the validation error and continue with existing config.
- A failed reload never affects the running bridge.

## Secrets

`config.toml` contains credentials and must never be committed. Provide `config.example.toml` with placeholder values for documentation.

## References

- [RFC 2812 §1.3, §2.3.1](https://datatracker.ietf.org/doc/html/rfc2812) — channel name grammar; accessed 2026-10-11
- [Discord Developer Docs: Reference, Snowflakes](https://docs.discord.com/developers/reference) — "Snowflake IDs are up to 64 bits in size (e.g. a uint64)"; accessed 2026-10-11
