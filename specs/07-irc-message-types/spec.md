# IRC Message Types

## Purpose

This module defines the Rust types used to represent IRC messages throughout
`disirc`. Rather than passing raw protocol strings between modules, all code
that produces or consumes IRC messages uses these types. A single serializer
turns an `IrcMessage` into a wire-format line; a single parser turns a
wire-format line into an `IrcMessage`.

This design:
- Gives named fields to multi-parameter commands such as `UID` (12 fields)
- Keeps the wire format in one place — only the serializer/parser touches `\r\n`, `:`, and tag escaping
- Allows other modules (pseudoclients, connection) to be tested without string matching

## Wire format

Lines follow the IRCv3 message grammar:

```
line       = [tags SP] [":" prefix SP] command *(SP param) [SP ":" trailing] CR LF
tags       = "@" tag *(";" tag)
tag        = key ["=" escaped-value]
prefix     = servername / uid
command    = 1*ALPHA / 3DIGIT
param      = *( %x01-09 / %x0B-0C / %x0E-1F / %x21-FF )  ; no NUL, CR, LF, SPACE
trailing   = *( %x01-09 / %x0B-0C / %x0E-FF )             ; no NUL, CR, LF
```

Maximum wire lengths (UnrealIRCd S2S):
- Tag section (including `@`): at most `8,191` bytes.
- Non-tag body (excluding `\r\n`): at most `510` bytes by default, or `16,382` bytes when `PROTOCTL BIGLINES` is negotiated.
- Outbound serialization enforces these limits and returns `SerializeError::LineTooLong { len, limit }` instead of truncating.

## `IrcMessage`

```rust
pub struct IrcMessage {
    /// IRCv3 message tags (key, optional value). Order is preserved.
    pub tags:    Vec<(String, Option<String>)>,
    /// Source prefix (server name or UID), without the leading `:`.
    pub prefix:  Option<String>,
    /// The typed command and its parameters.
    pub command: IrcCommand,
}
```

## `IrcCommand`

Commands are split into two groups: **known** commands (typed variants with
named fields) and **unknown** commands (raw fallback).

```rust
pub enum IrcCommand {
    // ---- Authentication / handshake ----
    Pass  { password: String },
    Server { name: String, hop_count: u32, description: String },
    Sid   { name: String, hop_count: u32, sid: String, description: String },

    // ---- Capability negotiation ----
    Protoctl { tokens: Vec<String> },

    // ---- User introduction ----
    Uid(UidParams),

    // ---- Channel membership ----
    Sjoin(SjoinParams),
    Part  { channel: String, reason: Option<String> },
    Kill  { target: String, reason: String },
    Kick  { channel: String, target: String, reason: Option<String> },

    // ---- Nick / presence ----
    Nick  { new_nick: String, timestamp: u64 },
    Quit  { reason: String },
    Away  { reason: Option<String> },    // None = unset away
    Svsnick { target_uid: String, new_nick: String, timestamp: Option<u64> },

    // ---- Messaging ----
    Privmsg { target: String, text: String },
    Notice  { target: String, text: String },

    // ---- Keepalive ----
    Ping { token: String },
    Pong { server: String, token: String },

    // ---- End of burst ----
    Eos,

    // ---- Error ----
    Error { message: String },

    // ---- Fallback ----
    /// Any command not listed above. Preserved for logging and pass-through.
    Raw { command: String, params: Vec<String> },
}
```

## `UidParams`

Corresponds to the 12-field `UID` command used in the UnrealIRCd S2S burst.

| Field | Position | Notes |
|-------|----------|-------|
| `nick` | 1 | IRC nick |
| `hop_count` | 2 | Always `1` for direct pseudoclients |
| `timestamp` | 3 | Unix timestamp of user introduction |
| `ident` | 4 | Ident / username |
| `host` | 5 | Real hostname |
| `uid` | 6 | 9-char UID (`<SID>` + 6 alphanumeric) |
| `services_stamp` | 7 | `0` for non-services users |
| `umodes` | 8 | User mode string e.g. `+i` |
| `vhost` | 9 | Virtual host; `*` if none |
| `cloaked_host` | 10 | Cloaked host; `*` if not cloaked |
| `ip` | 11 | IP address; `*` for services/pseudoclients |
| `realname` | 12 | GECOS / display name |

## `SjoinParams`

Corresponds to the `SJOIN` command used to introduce users to channels.

| Field | Notes |
|-------|-------|
| `timestamp` | Channel creation timestamp |
| `channel` | Channel name including `#` |
| `modes` | Channel mode string (may be empty `+`) |
| `members` | List of UID strings, optionally prefixed with mode chars (`@`, `+`, etc.) |

## Validation strategy

All struct fields are `pub`. Rust can enforce construction-time invariants
through private fields and fallible constructors (or builders), but that
pattern is most valuable for public library types. `IrcMessage` and its
sub-types are internal — the serializer is the natural single validation
checkpoint, and adding private fields with getters throughout would be
significant machinery for limited benefit at this stage.

The line-length constraints (tag section <= 8,191 bytes; body <= 510 or 16,382
bytes with `BIGLINES`) cannot be checked at construction time regardless: they
depend on the fully assembled line, not any individual field.
Field-level constraints could in principle be pushed earlier, but the
serializer already catches them. Its rule is: if `to_wire` succeeds, `parse`
reads back exactly the same message. A field that would be read differently
(a split, a shifted parameter, a second line) is an error:

| Field | Rejected when | Error |
|-------|---------------|-------|
| Any field | contains CR, LF, or NUL (tag values escape CR and LF, so only NUL there) | `ForbiddenCharacter` |
| Non-trailing parameter | empty, contains a space, or starts with `:` | `InvalidParam` |
| Prefix | empty or contains a space | `InvalidField` |
| Tag key | empty or contains `=`, `;`, or a space | `InvalidField` |
| `Raw` command | empty, contains a space, starts with `:` or `@`, or is the name of a typed command (in any case) | `InvalidField` |
| `SJOIN` member | empty, contains a space, or starts with an UnrealIRCd list-mode prefix (`&`, `"`, `'`) | `InvalidField` |

A CR or LF in a field would otherwise end the line early and inject a second
protocol line. A property test checks the rule for every `IrcCommand`
variant with hostile values in every field.

Every field of an outbound message is generated by `disirc`, or cleaned or
validated at its source: nicks by `sanitize_nick`, Discord text by
`discord_to_irc`, display names by `realname_for`, and config fields by the
validation rules in spec 01. On an outbound `SerializeError`:
- For chat messages (`S2SCommand::SendMessage`, i.e., `PRIVMSG`), log at
  `ERROR` and drop the single message so a bad user message cannot disconnect
  the IRC link.
- For state-changing control commands (`UID`, `SJOIN`, `PART`, `QUIT`, `NICK`,
  `AWAY`, `EOS`), end the session with an error so the reconnect burst rebuilds
  IRC state cleanly.

If construction-time validation becomes valuable (e.g., if these types are
ever exposed as a public API), add private fields and `try_new()` constructors
at that point.

## Serialization

`IrcMessage` provides `to_wire()` (standard 510-byte body limit) and
`to_wire_with_biglines(bool)` (16,382-byte body limit when `BIGLINES` is
active), plus a non-panicking `Display` impl for logging. Rules:

- Tags are serialized first: `@key=value;key2 ` — values are escaped per IRCv3
  tag escaping (`;` → `\:`, space → `\s`, `\` → `\\`, CR → `\r`, LF → `\n`).
  The tag section (including `@`) must not exceed `8,191` bytes.
- The prefix is serialized as `:<prefix> ` if present.
- The final parameter is serialized with a `:` prefix (the trailing form) so
  that it may contain spaces. All other parameters must not contain spaces,
  start with `:`, or be empty — if they do, serialization returns an error.
- The `UidParams` realname and `SjoinParams` members list are always the
  trailing parameter.
- The non-tag body (excluding `\r\n`) must not exceed `510` bytes (`16,382`
  with `BIGLINES`). If the tag section or body exceeds its limit, serialization
  returns `SerializeError::LineTooLong { len, limit }`. Callers are responsible
  for keeping values within the limit before constructing an `IrcMessage` —
  the formatting layer handles PRIVMSG splitting; UID realnames and SJOIN
  members lists must be validated at their construction sites.

## Parsing

`IrcMessage::parse(line: &str) -> Result<IrcMessage, ParseError>` parses a
single wire-format line (stripping one trailing `\r\n` or `\n` if present).
Rules:

- Leading ASCII spaces are skipped before checking for `@tags`.
- Tags are parsed first if the line begins with `@`; empty tag keys are ignored.
- The prefix is parsed if the next token begins with `:`; an empty prefix (`:`)
  returns `ParseError::InvalidPrefix`.
- The command is the next space-delimited token (case-insensitive).
- Parameters are split on ASCII space (0x20) only; the final parameter may begin
  with `:` (trailing form), consuming the rest of the line including spaces.
  Other whitespace, such as U+00A0, is part of a field.
- Mode-only `SJOIN` lines without a colon-prefixed trailing parameter produce an
  empty `members` list. Trailing `SJOIN` entries starting with `&`, `"`, or `'`
  (UnrealIRCd ban/exempt/invex masks) are filtered out of `members`.
- Unknown commands produce `IrcCommand::Raw`.
- Empty or space-only lines return `ParseError::Empty`; known commands with too
  few parameters return `ParseError::MissingParams`.

## Tag handling

Tags are preserved on `IrcMessage` as received. The translation layer in
`src/irc/unreal/translation.rs` reads only `@time=` (last wins on duplicate
keys) and ignores all other tags, including sensitive `s2s-md/*` and
`@unrealircd.org/userhost`.

## Error types

```rust
pub(crate) enum ParseError {
    /// Line is empty or contains only spaces (0x20) and the CRLF.
    Empty,
    /// Prefix sigil `:` was present with an empty prefix value.
    InvalidPrefix,
    /// A known command did not have enough parameters to be fully parsed.
    MissingParams {
        command: String,
        required: usize,
        got: usize,
    },
}

pub(crate) enum SerializeError {
    /// A non-trailing parameter was empty, contained a space, or started with ':'.
    InvalidParam { index: usize, value: String },
    /// A prefix, tag key, command name, or SJOIN member was invalid.
    InvalidField { field: &'static str, value: String },
    /// A field contained CR, LF, or NUL.
    ForbiddenCharacter { ch: char },
    /// The serialized tag section or body exceeded its byte limit.
    LineTooLong { len: usize, limit: usize },
}
```

## Relationship to other specs

- **`specs/02-irc-connection/spec.md`**: `IrcMessage` lives in
  `src/irc/unreal/irc_message.rs` and stays private to the UnrealIRCd dialect
  module. The connection layer parses incoming lines into `IrcMessage`,
  translates them to `S2SEvent`, and translates outbound `S2SCommand` values
  into `IrcMessage` before serializing.
- **`specs/06-pseudoclients/spec.md`**: `PseudoclientManager` never references
  `IrcMessage`; it produces protocol-agnostic `S2SCommand` values.

## References

- [research/unreal-ircd-s2s-protocol.md](../../research/unreal-ircd-s2s-protocol.md) — UID/SJOIN field layout, PROTOCTL tokens
- [research/unrealircd-ircv3-s2s.md](../../research/unrealircd-ircv3-s2s.md) — tag propagation rules, MTAGS gate
- [IRCv3 message tags specification](https://ircv3.net/specs/extensions/message-tags) — tag grammar and escaping — accessed 2026-03-24
- [UnrealIRCd Server Protocol — UID command](https://www.unrealircd.org/docs/Server_protocol:UID_command) — accessed 2026-03-22
- [UnrealIRCd Server Protocol — SJOIN command](https://www.unrealircd.org/docs/Server_protocol:SJOIN_command) — accessed 2026-03-22
