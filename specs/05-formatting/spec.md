# Message Formatting

## Discord → IRC

Because the Discord user is represented as an IRC pseudoclient, no sender prefix is added. The message text is sent as-is after transformation.

### Transformations applied

| Input | Transformation |
|-------|---------------|
| Discord mention `<@123456>` | Replace with `@nick` if user is resolvable in local state, else `@<id>` |
| Discord mention `<@!123456>` (legacy member mention) | Same as `<@123456>` |
| Discord channel mention `<#123456>` | Replace with `#channel-name` if resolvable, else `#deleted-channel` |
| Discord role mention `<@&123456>` | Replace with `@role-name` if resolvable, else `@deleted-role` |
| Custom emoji `<:name:id>` | Reduce to `:name:` |
| Animated emoji `<a:name:id>` | Reduce to `:name:` |
| Backslash escape `\*`, `\_`, etc. | Remove the backslash; pass the escaped character through literally (do not treat it as a formatting marker) |
| Inline code `` `code` `` or `` ``code`` `` | Pass through unchanged with backticks; no markdown or mention conversion applies inside inline code |
| Code block ` ```lang\ncode\n``` ` | First line sent as-is; remaining lines sent as continuation `PRIVMSG` lines prefixed with `\x02>\x02 `. No markdown or mention conversion applies inside code blocks. Lines with a fence follow "Code block fences" below |
| Bold `**text**` | Convert to IRC bold: `\x02text\x02` |
| Italic `*text*` | Convert to IRC italic: `\x1dtext\x1d` |
| Italic `_text_` | Convert to IRC italic **only** when the underscores are at a word boundary (or adjacent to another formatting delimiter such as `**_text_**`). Intraword underscores (e.g. `some_variable_name`) are left unchanged |
| Underline `__text__` | Convert to IRC underline: `\x1ftext\x1f` |
| Strikethrough `~~text~~` | Pass through unchanged, including markers (no IRC equivalent; preserving markers conveys intent) |
| Newlines (`\n`, `\r\n`, `\r`) | Normalise to `\n`, then split; each non-empty line is a separate `PRIVMSG` (max 5 content lines; when more lines exist, append a 6th summary line `[+N more lines]`) |
| NUL (`\0`) and CTCP SOH (`\x01`) | Removed. IRC lines cannot carry NUL, and raw `\x01` would inject CTCP commands on IRC. |

### Processing order (Discord → IRC)

Transformations apply in this order so code spans and resolved names are never corrupted:

1. **Code blocks** (` ``` `) and **inline code** (`` ` `` / `` `` ``) — split first and protect verbatim; no escaping, mention resolution, or markdown runs inside code spans.
2. **Backslash escapes** (outside code) — strip `\` before ASCII punctuation and mark the escaped character literal so it cannot trigger markdown or mentions.
3. **Mentions and emoji** (outside code) — validate snowflakes and resolve `<@id>`, `<@!id>`, `<#id>`, `<@&id>`, `<:name:id>`, `<a:name:id>`. Mark resolved output literal so display names containing `*` or `_` are never re-parsed as markdown. Invalid spans such as `<#include>` stay unchanged.
4. **Underline** `__text__` — before single `_` to avoid consuming double underscores as two italic markers.
5. **Bold** `**text**` — before single `*` for the same reason.
6. **Italic** `*text*` and word-boundary `_text_`.
7. **Strikethrough** `~~text~~` — passed through unchanged.

This order is derived from Discord's own parser (a fork of [simple-markdown](https://github.com/discord/simple-markdown)) which uses rule priority: code > underline > bold > italic > strikethrough.

### Code block fences

A fence is three backticks (` ``` `). The splitter reads code spans with the same scan as the code-span protection in step 1 of the processing order, so both always agree on where a block starts and ends:

- A run of three or more backticks begins a block. The block ends at the next ` ``` `. A run of four backticks is a fence and one backtick.
- A run of one or two backticks begins inline code. It ends at the next run of exactly the same length, as in the `inlineCode` rule of [simple-markdown](https://github.com/discord/simple-markdown/blob/master/simple-markdown.js) (`` /^(`+)([\s\S]*?[^`])\1(?!`)/ ``). Because that regex backtracks, a run of two backticks with no partner of two ends at the next run of one backtick, and its code starts with the second backtick. If there is no partner at all, the backticks are plain text, and the scan continues after them. So an unpaired backtick (for example an apostrophe in ``don`t``) does not affect a later block.
- An escaped backtick (`` \` ``) in plain text does not open a code span or a fence. Inside a code span, backslashes are literal.

A block whose code contains a line break becomes code lines. It never loses text other than these parts: the fences, a language tag, whitespace between a fence and the text before or after it on the same line, and a line that is only whitespace next to a fence.

- The text before the opening fence, on the same line, is a normal line.
- If the text after the opening fence, on the same line, is empty or one language tag (ASCII letters, digits, and `_ + - . #`, for example `rust` or `c++`), drop it. Otherwise, it is the first code line. Trailing whitespace does not matter.
- The text before the closing fence, on the same line, is the last code line, unless it is only whitespace.
- The text after the closing fence continues as normal text.

Inline code, and a block on one line (` ```ls -la``` `), stay in their line unchanged, with their backticks.

If a block does not close, the code-span protection protects nothing after it, and the splitter reads no more spans. In that text, an unescaped fence at the start of a source line still opens a block to the end of the message. (Open question: [research/discord-markdown-parsing.md](../../research/discord-markdown-parsing.md) says that Discord shows an unclosed fence as code, but the code-span protection treats it as plain text. See TODO.md.)

### Length splitting

If a single formatted line exceeds 400 bytes, split at the last word boundary before the limit and send the remainder as a continuation `PRIVMSG`. No continuation prefix is added — the message reads naturally as multiple lines from the same pseudoclient.

### IRC nick ping-fix (Discord → IRC)

When a Discord user's display name or resolved mention text would appear in the message and matches an IRC user's nick in the channel, no modification is made to the text. The pseudoclient model means the Discord user *is* the IRC user, so highlights are expected and correct.

## IRC → Discord

Native IRC users connect to the IRC network independently and have no corresponding Discord account. Unlike Discord users (who appear on IRC as pseudoclients and are their own IRC sender), native IRC users cannot be represented as a real Discord sender. Their nick must therefore be shown explicitly.

**Webhook path:** nick is set as the webhook `username` field — the message body needs no prefix. This is the preferred path as it gives IRC users a distinct visual identity in Discord.

**Plain path:** Format as `**[nick]** message text`.

### IRC control character stripping

All raw IRC control characters must be stripped or converted before sending to Discord. Unhandled characters sent as-is would appear as garbage or invisible characters in Discord.

| Input | Transformation |
|-------|---------------|
| IRC bold `\x02text\x02` | Convert to `**text**` |
| IRC italic `\x1dtext\x1d` | Convert to `*text*` |
| IRC underline `\x1ftext\x1f` | Convert to `__text__` |
| IRC strikethrough `\x1etext\x1e` | Convert to `~~text~~` |
| IRC reverse `\x16` | Convert to italic (`*text*`), tracked separately from `\x1d` so overlapping `\x16` and `\x1d` do not cancel each other |
| IRC color codes `\x03[N[,M]]` | Strip color codes; only consume `,M` when at least one foreground digit preceded `,` and at least one background digit follows `,` |
| IRC reset `\x0f` | Close all open styles and reset state |
| Any remaining Unicode Cc (control) characters | Strip |

Processing order: resolve IRC mentions (`nick: ` and `@nick`) first, then parse IRC formatting with a style stack and emit balanced Discord markdown.

All IRC→Discord transformations assume the incoming text is valid UTF-8 (see [spec-02 §Character encoding](../02-irc-connection/spec.md#character-encoding) for how non-UTF-8 bytes are handled at the connection layer).

### Mention conversion (IRC → Discord)

`@nick` in IRC text is compared case-insensitively against Discord members in the bridged channel. If a match is found, replace with `<@discord_user_id>`. If no match, leave as plain `@nick`.

#### Nick-colon addressing (optional)

IRC users conventionally address messages with `nick: message` at the start of a line. When the config option `irc_nick_colon_mention` is `true` (default: `true`), a leading `nick: ` (nick followed by colon and space) at the very start of an IRC message is matched case-insensitively against Discord members. If a match is found, replace with `<@discord_user_id>: `, converting the IRC address into a Discord mention. If no match, leave unchanged.

Only the very start of the message is checked — no leading whitespace, no mid-sentence patterns. The colon must be followed by a space to avoid matching URLs or other colon-containing text.

### Ping-fix (IRC nick in Discord)

When the IRC nick appears as the webhook username or in the `**[nick]**` prefix (plain path), insert a zero-width space (`U+200B`) after the first character. This prevents Discord from notifying any Discord user whose display name matches the IRC nick.

Example: nick `alice` → `a\u200Blice` as the webhook username.

This applies to the **nick field only**, not to message body text.

### Length limit

Discord's message limit is 2000 Unicode scalar values (characters). If the formatted message (including any `**[nick]** ` prefix and `@everyone`/`@here` ZWSP insertion) exceeds 2000 characters, truncate at the last UAX #29 standalone-space grapheme boundary that fits within `2000 - suffix.chars().count()`, then append `… [truncated]` so the final string never exceeds 2000 characters.

## IRCv3: message timestamps (`PROTOCTL MTAGS`)

When the uplink negotiated `PROTOCTL MTAGS`, outgoing `PRIVMSG` messages on the IRC side (Discord → IRC) include the original Discord message timestamp as a message tag:

```
@time=2024-01-15T12:34:56.789Z :<uid> PRIVMSG #channel :<text>
```

Timestamps are formatted as ISO 8601 UTC (`YYYY-MM-DDTHH:MM:SS.mmmZ`). The bridge truncates the time to milliseconds.

If `jiff::Timestamp` cannot represent the Discord timestamp, the bridge omits the tag. serenity 0.12 holds timestamps from -9999-01-01 to 9999-12-31. The range of `jiff::Timestamp` is about one day shorter at each end: -9999-01-02T01:59:59Z to 9999-12-30T22:00:00.999999999Z.

## References

- [research/discord-irc-prior-art.md](../../research/discord-irc-prior-art.md) — ping-fix zero-width space, IRC control character handling, webhook username constraints
- [research/discord-markdown-parsing.md](../../research/discord-markdown-parsing.md) — Discord's simple-markdown fork, parsing priority, intraword underscore behaviour, backslash escapes
- [discord/simple-markdown](https://github.com/discord/simple-markdown) — Discord's markdown parser (fork of Khan Academy simple-markdown) — accessed 2026-03-24
- [IRCv3 Message Tags specification](https://ircv3.net/specs/extensions/message-tags) — accessed 2026-03-22
- [IRCv3 server-time specification](https://ircv3.net/specs/extensions/server-time) — accessed 2026-03-22
- [jiff::Timestamp (MIN, MAX)](https://docs.rs/jiff/1.0.2/jiff/struct.Timestamp.html) — accessed 2026-11-24
- [IRC formatting reference (modern.ircdocs.horse)](https://modern.ircdocs.horse/formatting) — accessed 2026-03-22
