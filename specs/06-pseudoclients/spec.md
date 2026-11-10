# Pseudoclients

## What is a pseudoclient?

A pseudoclient is a virtual IRC user introduced by `disirc` under its own SID. To the IRC network, it is indistinguishable from a real connected user. Each Discord user active in at least one bridged channel has a corresponding pseudoclient.

## Identity mapping

| IRC field | Value |
|-----------|-------|
| Nick | Discord username, sanitized (see below) |
| Ident | `pseudoclients.ident` from config (default: `discord`) |
| Host | `<discord_user_id>.discord.com` |
| Realname (GECOS) | Discord display name (may differ from username). Control characters (including CR, LF, and NUL) become spaces, and the result is trimmed; if nothing is left, the nick is used. IRC lines cannot carry CR, LF, or NUL. |
| UID | `<our_sid>` + 6 alphanumeric chars, unique and stable per Discord user ID for the session |
| Modes | `+i` (invisible) by default |

## Nick sanitization

Discord usernames may contain characters not valid in IRC nicks. Sanitization rules:

1. Replace any character not in `[A-Za-z0-9_\-\[\]\\^{}|`]` with `_`.
2. If the result starts with a digit or `-`, prefix with `d`. UnrealIRCd rejects a nick that starts with either one, and it kills the UID ([research/unrealircd-nick-rules.md](../../research/unrealircd-nick-rules.md)).
3. Truncate to 30 characters.
4. If the result is `irc` or `ircd` in any case, append `_`. UnrealIRCd keeps these nicks for itself and kills a UID that uses one (same reference).
5. If the sanitized nick collides with an existing IRC nick (pseudoclient or external IRC user), apply the following fallback chain in order, stopping at the first non-colliding result:
   - Append `_` and retry, up to 3 times (e.g. `alice_`, `alice__`, `alice___`).
   - Truncate the sanitized nick as needed and append the last 8 hex digits of the Discord user ID (e.g. `alicea1b2c3d4`).
   - **Final fallback**: try `d` + the 6-character unique portion of the pseudoclient's UID (e.g. UID `0D0ABCXYZ` → nick `dABCXYZ`). Because an external IRC user could choose that nick, check against known nicks and append an incrementing numeric suffix if it collides.

The sanitized nick is stable for the session. If the Discord user changes their username, `disirc` resolves a new nick and emits an in-place `NICK` command (`S2SCommand::ChangeNick`).

## Lifecycle

### State vs IRC commands

Discord events **always** update `PseudoclientManager` state, regardless of
whether the IRC link is connected.  IRC commands (UID, SJOIN, AWAY, QUIT) are
only emitted when the link is `Ready`.

This means pseudoclients exist in memory before they appear on IRC. When the
IRC link becomes ready (`LinkUp`), all existing pseudoclients are burst to
IRC in a single batch.

### Introduction

A pseudoclient is created in `PseudoclientManager` when:
- A `MemberSnapshot` (from `GUILD_CREATE`) includes the bridge bot, a **non-offline** member, or an offline member matching a persisted state seed (see `specs/10-state-persistence/spec.md`), **or**
- A `PRESENCE_UPDATE` arrives for a user with no pseudoclient and non-offline status, **or**
- A Discord user sends a non-empty message in a bridged channel and has no pseudoclient (introduced with `Offline` presence and `AWAY :Offline`).

If the IRC link is `Ready`, the introduction is immediately sent to IRC:
```
:<our_sid> UID <nick> 1 <timestamp> <ident> <host> <uid> 0 +i * * * :<realname>
:<our_sid> SJOIN <timestamp> <#channel> + :<uid>
```

Multiple bridged channels: one `SJOIN` per channel.

If the IRC link is **not** ready, the pseudoclient is created in memory only.
It will be sent to IRC when the link becomes ready (see Burst below).

### Burst on LinkUp

When the IRC S2S handshake completes (LinkUp), the bridge sends its burst
and goes live immediately:

1. Walk all pseudoclients in `PseudoclientManager`.
2. For each pseudoclient, emit `UID` + `SJOIN` commands.
3. Emit `AWAY` for pseudoclients with Idle, DnD, or Offline presence.
4. Send our `EOS`.

Both sides burst concurrently — we don't wait for the remote burst.  Nick
collisions with external nicks are handled by the KILL handler — if
UnrealIRCd kills a colliding pseudoclient, it is reintroduced with a
suffixed nick.

### Messages before IRC ready

Discord messages arriving before the IRC link is ready are **dropped**.  The
pseudoclient is created (or already exists) in memory, but the message text is
not relayed.  This is analogous to IRC netsplit behaviour where messages during
a split are not delivered to the other side.

### Unknown user events (large-guild chunking)

For large Discord guilds, `GUILD_CREATE` delivers only online and role-bearing members;
the remaining (offline) members arrive via `GUILD_MEMBERS_CHUNK` events that serenity
merges into its cache. `disirc` does not process `GUILD_MEMBERS_CHUNK` directly, so
these offline members have no pseudoclient at startup.

Events received for a user with no existing pseudoclient are handled as follows:

| Event | Behaviour |
|---|---|
| `DiscordEvent::MessageReceived` | Introduce pseudoclient on demand, then relay the message (if IRC link is Ready; otherwise message is dropped). |
| `DiscordEvent::PresenceUpdated` with non-offline status | Create pseudoclient and store presence. Emit IRC commands if link is Ready. |
| `DiscordEvent::PresenceUpdated` with offline status | Silently drop. The user was never introduced; there is nothing to update or quit. |
| `DiscordEvent::MemberRemoved` | Silently drop. No pseudoclient exists to quit. |

This lazy introduction strategy avoids introducing pseudoclients for offline members who
may never become active in a bridged channel.

### Quit

A pseudoclient is quit when:
- The Discord user leaves the guild (`:<uid> QUIT :Left Discord`), **or**
- The offline idle timeout expires (`:<uid> QUIT :Offline timeout`).

### Presence policy

By default, pseudoclients persist while the user is a guild member, regardless of online status. Away status (see `03-discord-connection.md`) reflects presence without quitting.

### Idle timeouts

Two configurable timeouts clean up inactive pseudoclients:

**Channel idle timeout** (`pseudoclients.channel_idle_timeout_secs`, default: 1209600 = 2 weeks):
A pseudoclient is PARTed from a channel if it hasn't sent a message
there within this period.  The pseudoclient remains on IRC (in other
channels or with no channels).  If the user speaks in that channel
again, lazy join re-adds them.  Set to 0 to disable.

**Offline timeout** (`pseudoclients.offline_timeout_secs`, default: 2592000 = 30 days):
A pseudoclient whose Discord presence is Offline is QUITed if it
hasn't sent a message in **any** channel within this period.  Both
conditions must be true: the user must be offline AND globally idle.
This handles users who are "invisible" (offline presence but still
active).  Set to 0 to disable.

The bridge bot's pseudoclient is exempt from both timeouts — it must
remain in all bridged channels for S2S message routing.

Timeouts are checked periodically (every 60 seconds).  State is always
updated (PARTs/QUITs applied to PM), but IRC commands are only emitted
when the link is Ready.

## Channel membership

Pseudoclients use **lazy channel membership**: they are introduced to
the IRC network without joining any channels.  A pseudoclient joins a
bridged IRC channel only when the Discord user first sends a message in
the corresponding Discord channel.

This avoids populating IRC channel user lists with Discord users who
never participate in that channel.

The **first** pseudoclient introduced from a `MemberSnapshot` (typically
the bridge bot) joins all bridged channels eagerly.  This ensures the
bridge server has at least one user in each channel, which is required
for IRC S2S message routing — UnrealIRCd only forwards PRIVMSGs to
servers that have users in the channel.

### On-demand JOIN

When a Discord message arrives in a bridged channel and the
pseudoclient exists but is not in the corresponding IRC channel:

1. Emit `SJOIN` to join the pseudoclient to the channel.
2. Update `PseudoclientState.channels` to include the new channel.
3. Relay the message as normal.

### Burst on reconnect

On IRC reconnect, pseudoclients are re-burst with their current
`channels` list — only channels they previously joined. When `pseudoclients.state_file`
is configured, channel membership and activity timestamps also persist across
bridge restarts (see `specs/10-state-persistence/spec.md`).

### Runtime channel addition

When a new `[[bridge]]` entry is added via config reload:

1. Snapshot online members and the bridge bot from the serenity cache for the new guild.
2. Introduce any new online pseudoclients and eagerly `SJOIN` the bridge bot to the new IRC channel.
3. Begin relaying messages for the new channel pair; other pseudoclients join lazily when they speak in it.

### Runtime channel removal

When a `[[bridge]]` entry is removed via config reload:

1. For each pseudoclient currently in the removed channel, emit `PART <#irc_channel> :Bridge channel removed` (when the link is `Ready`) and remove the channel from its membership list. The pseudoclient stays registered on IRC until offline timeout or member removal.
2. Stop relaying messages for the removed channel pair.

## State tracking

`disirc` maintains in-memory maps inside `PseudoclientManager`:
- `discord_user_id → PseudoclientState { uid, nick, username, display_name, channels, presence, last_active, channel_last_active, went_offline_at, needs_reintroduce }`
- `irc_nick → discord_user_id` (case-insensitive reverse lookup)
- `irc_uid → discord_user_id`
- `external_nicks`: separate set of external IRC nicks (kept separate from pseudoclient nicks so an external `QUIT` can never erase a pseudoclient's nick)

Pseudoclient state persists across IRC reconnects. On `LinkDown`, any `needs_reintroduce`
pseudoclients have fresh UIDs and nicks reallocated so lookup maps remain intact,
and all pseudoclients are re-burst on the next `LinkUp`. State is only cleared
when a pseudoclient is explicitly quit (member removal or offline idle timeout).

## SVSNICK handling

If the IRC network sends `SVSNICK` targeting one of our pseudoclients (e.g., a services bot forcing a nick change), `disirc` applies the new nick and updates its internal state. It does not attempt to restore the original nick.

## Concurrency and ownership

`PseudoclientManager` is **not thread-safe by design**. It uses plain
`HashMap` fields and takes `&mut self` on every mutating operation. No
`Arc`, `Mutex`, or `RwLock` is used or intended.

Thread safety is provided at the architecture level rather than inside the
type: all IRC and Discord events must be funnelled through
`tokio::sync::mpsc` channels to a **single processing task** that owns the
manager exclusively. No spawned subtask may hold a reference to the manager.

```
IRC connection task     Discord gateway task
      │                        │
      │ S2SEvent               │ DiscordEvent
      ▼                        ▼
 mpsc::Sender ────────► mpsc::Receiver
                                │
                      single processing task
                      (sole owner of PseudoclientManager)
```

This is the actor model: `PseudoclientManager` is private state inside an
actor; the channel is its mailbox. Events queue in the channel and are
processed one at a time, so the manager never needs locking.

**Constraint for spec-02 (IRC connection) and spec-03 (Discord connection)**:
the reader/gateway tasks must communicate exclusively via the mpsc channel.
They must not accept a shared reference to `PseudoclientManager`.

## References

- [research/unrealircd-nick-rules.md](../../research/unrealircd-nick-rules.md) — the nicks that UnrealIRCd accepts in a `UID`
