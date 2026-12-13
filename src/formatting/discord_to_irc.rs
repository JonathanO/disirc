//! Discord → IRC formatting: mention resolution, markdown conversion, and line splitting.

use super::{IRC_BOLD, IRC_ITALIC, IRC_UNDERLINE};

// ---------------------------------------------------------------------------
// Mention / emoji resolution
// ---------------------------------------------------------------------------

/// Resolver trait for looking up Discord entities by ID.
///
/// Implementations are provided by the bridge runtime; tests use stubs.
pub(crate) trait DiscordResolver {
    /// Resolve a user ID to a display name / nick.
    fn resolve_user(&self, id: &str) -> Option<String>;
    /// Resolve a channel ID to a channel name (without `#`).
    fn resolve_channel(&self, id: &str) -> Option<String>;
    /// Resolve a role ID to a role name.
    fn resolve_role(&self, id: &str) -> Option<String>;
}

/// Replace Discord mention / emoji markup with plain-text equivalents.
///
/// Handles: `<@id>`, `<@!id>`, `<#id>`, `<@&id>`, `<:name:id>`, `<a:name:id>`.
#[cfg(test)]
#[must_use]
pub(crate) fn resolve_mentions(text: &str, resolver: &dyn DiscordResolver) -> String {
    let mut result = String::with_capacity(text.len());
    let mut rest = text;

    while let Some(lt) = rest.find('<') {
        result.push_str(&rest[..lt]);
        rest = &rest[lt..];
        if let Some(gt) = rest.find('>') {
            let inner = &rest[1..gt];
            if let Some(replacement) = resolve_one(inner, resolver) {
                result.push_str(&replacement);
                rest = &rest[gt + 1..];
                continue;
            }
        }
        result.push('<');
        rest = &rest[1..];
    }

    result.push_str(rest);
    result
}

/// Returns `true` if `s` is a non-empty ASCII digit string (Discord snowflake).
fn is_snowflake(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn resolve_one(inner: &str, resolver: &dyn DiscordResolver) -> Option<String> {
    // Custom/animated emoji: :name:id or a:name:id
    if let Some(rest) = inner.strip_prefix("a:").or_else(|| inner.strip_prefix(':'))
        && let Some((name, id)) = rest.split_once(':')
        && !name.is_empty()
        && !name.contains(':')
        && !name.chars().any(char::is_whitespace)
        && is_snowflake(id)
    {
        return Some(format!(":{name}:"));
    }

    // Role mention: @&id
    if let Some(id) = inner.strip_prefix("@&")
        && is_snowflake(id)
    {
        let display = resolver
            .resolve_role(id)
            .unwrap_or_else(|| "deleted-role".to_string());
        return Some(format!("@{display}"));
    }

    // User mention: @!id (legacy) or @id
    if let Some(id) = inner.strip_prefix("@!").or_else(|| inner.strip_prefix('@'))
        && is_snowflake(id)
    {
        let display = resolver.resolve_user(id).unwrap_or_else(|| id.to_string());
        return Some(format!("@{display}"));
    }

    // Channel mention: #id
    if let Some(id) = inner.strip_prefix('#')
        && is_snowflake(id)
    {
        let display = resolver
            .resolve_channel(id)
            .unwrap_or_else(|| "deleted-channel".to_string());
        return Some(format!("#{display}"));
    }

    None
}

// ---------------------------------------------------------------------------
// Markdown to IRC control codes
// ---------------------------------------------------------------------------

/// Characters that can be backslash-escaped in Discord markdown.
const ESCAPABLE: &[char] = &['*', '_', '~', '`', '>', '#', '-', '\\', '|'];

/// A segment of Discord text: either protected code or plain text to format.
#[derive(Debug, PartialEq, Eq)]
enum Segment<'a> {
    Plain(&'a str),
    Code(&'a str),
}

/// Split `text` into plain-text and protected-code segments without using
/// sentinel characters.
///
/// Backslash-escaped backticks in plain text do not open code spans. Inside a
/// code span, backslashes are literal.
fn split_code_segments(text: &str) -> Vec<Segment<'_>> {
    let mut segments = Vec::new();
    let bytes = text.as_bytes();
    let mut plain_start = 0usize;
    let mut skip_until = 0usize;

    for (i, ch) in text.char_indices() {
        if i < skip_until {
            continue;
        }
        // Backslash followed by an escapable ASCII character in plain text:
        // skip both bytes so `\` suppresses a following `` ` `` or `\`.
        if let Some(after_bs) = text[i..].strip_prefix('\\')
            && let Some(next_ch) = after_bs.chars().next()
            && ESCAPABLE.contains(&next_ch)
        {
            skip_until = i + 2;
            continue;
        }

        if ch == '`' {
            let run_len = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            let close_end = if run_len >= 3 {
                // Fenced code block delimiter ` ``` `: match next ` ``` `.
                text[i + 3..].find("```").map(|rel| i + 3 + rel + 3)
            } else {
                // Inline code span of exact length 1 or 2: match exact run.
                find_exact_backtick_run(&text[i + run_len..], run_len)
                    .map(|rel| i + run_len + rel + run_len)
            };

            if let Some(end) = close_end {
                if plain_start < i {
                    segments.push(Segment::Plain(&text[plain_start..i]));
                }
                segments.push(Segment::Code(&text[i..end]));
                skip_until = end;
                plain_start = end;
            } else {
                // Unclosed backtick run: leave it as plain text and keep scanning
                // so later code spans are still protected.
                skip_until = i + run_len.min(3);
            }
        }
    }

    if plain_start < text.len() {
        segments.push(Segment::Plain(&text[plain_start..]));
    }

    segments
}

/// Find the byte offset of a run of exactly `expected` backticks in `haystack`.
fn find_exact_backtick_run(haystack: &str, expected: usize) -> Option<usize> {
    let bytes = haystack.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'`' && (i == 0 || bytes[i - 1] != b'`') {
            let run = bytes[i..].iter().take_while(|&&x| x == b'`').count();
            if run == expected {
                return Some(i);
            }
        }
    }
    None
}

/// Convert Discord markdown formatting to IRC control codes.
///
/// Code blocks and inline code are protected first. Outside code spans,
/// backslash escapes suppress markdown markers, then `__`, `**`, `*`, and
/// word-boundary `_` are converted. Strikethrough `~~` passes through unchanged.
#[cfg(test)]
#[must_use]
pub(crate) fn markdown_to_irc(text: &str) -> String {
    format_discord_text(text, None)
}

/// Convert Discord text (optionally resolving mentions/emojis) to IRC text.
///
/// Code spans are extracted first so mentions, emojis, backslashes, and
/// markdown inside code are never altered. Resolved mention/emoji text is
/// marked literal so special characters inside usernames or emoji names are
/// never re-parsed as markdown.
fn format_discord_text(text: &str, resolver: Option<&dyn DiscordResolver>) -> String {
    let mut out = String::with_capacity(text.len());
    for seg in split_code_segments(text) {
        match seg {
            Segment::Code(raw) => out.push_str(raw),
            Segment::Plain(raw) => format_plain_segment(raw, resolver, &mut out),
        }
    }
    out
}

/// A character together with whether it is literal (escaped or resolved from
/// a mention/emoji) and therefore ineligible to act as a markdown delimiter.
#[derive(Clone, Copy)]
struct Token {
    ch: char,
    literal: bool,
}

fn format_plain_segment(raw: &str, resolver: Option<&dyn DiscordResolver>, out: &mut String) {
    let mut tokens = tokenize_plain(raw, resolver);
    tokens = replace_paired_tokens(&tokens, "__", IRC_UNDERLINE);
    tokens = replace_paired_tokens(&tokens, "**", IRC_BOLD);
    tokens = replace_paired_tokens(&tokens, "*", IRC_ITALIC);
    tokens = replace_word_boundary_underscores(&tokens);
    out.extend(tokens.into_iter().map(|t| t.ch));
}

fn tokenize_plain(raw: &str, resolver: Option<&dyn DiscordResolver>) -> Vec<Token> {
    let mut tokens = Vec::with_capacity(raw.len());
    let mut skip_until = 0usize;

    for (i, ch) in raw.char_indices() {
        if i < skip_until {
            continue;
        }
        let rest = &raw[i..];
        if let Some(after_bs) = rest.strip_prefix('\\')
            && let Some(next_ch) = after_bs.chars().next()
            && ESCAPABLE.contains(&next_ch)
        {
            tokens.push(Token {
                ch: next_ch,
                literal: true,
            });
            skip_until = i + 1 + next_ch.len_utf8();
            continue;
        }

        if let Some(res) = resolver
            && ch == '<'
            && let Some(gt) = rest.find('>')
            && let Some(replacement) = resolve_one(&rest[1..gt], res)
        {
            for rch in replacement.chars() {
                tokens.push(Token {
                    ch: rch,
                    literal: true,
                });
            }
            skip_until = i + gt + 1;
            continue;
        }

        tokens.push(Token { ch, literal: false });
    }

    tokens
}

fn matches_marker(tokens: &[Token], pos: usize, marker: &[char]) -> bool {
    tokens.get(pos..pos + marker.len()).is_some_and(|window| {
        window
            .iter()
            .zip(marker)
            .all(|(t, &mc)| !t.literal && t.ch == mc)
    })
}

/// Replace paired unescaped markers (e.g. `**text**`) with `code + text + code`.
fn replace_paired_tokens(tokens: &[Token], marker: &str, code: char) -> Vec<Token> {
    let m: Vec<char> = marker.chars().collect();
    let mlen = m.len();
    let mut out = Vec::with_capacity(tokens.len());
    let mut skip_until = 0usize;

    for (i, &tok) in tokens.iter().enumerate() {
        if i < skip_until {
            continue;
        }
        if matches_marker(tokens, i, &m) {
            let close = (i + mlen..=tokens.len().saturating_sub(mlen))
                .find(|&j| matches_marker(tokens, j, &m));
            if let Some(close_pos) = close {
                let inner = &tokens[i + mlen..close_pos];
                if inner.is_empty() {
                    // Empty content between markers — leave opening marker as-is.
                    out.extend_from_slice(&tokens[i..i + mlen]);
                    skip_until = i + mlen;
                    continue;
                }
                out.push(Token {
                    ch: code,
                    literal: false,
                });
                out.extend_from_slice(inner);
                out.push(Token {
                    ch: code,
                    literal: false,
                });
                skip_until = close_pos + mlen;
                continue;
            }
        }
        out.push(tok);
    }

    out
}

fn is_underscore_boundary(tok: Option<Token>) -> bool {
    match tok {
        None => true,
        Some(t) => {
            t.ch.is_whitespace()
                || (!t.literal && matches!(t.ch, IRC_BOLD | IRC_UNDERLINE | IRC_ITALIC))
        }
    }
}

/// Replace `_text_` with italic only when underscores are at word boundaries.
///
/// Discord does not treat intraword underscores (`some_variable_name`) or bare
/// underscore runs (`___`) as italic markers.
fn replace_word_boundary_underscores(tokens: &[Token]) -> Vec<Token> {
    let mut result = Vec::with_capacity(tokens.len());
    let mut skip_to = 0;

    for (i, &tok) in tokens.iter().enumerate() {
        if i < skip_to {
            continue;
        }
        if !tok.literal && tok.ch == '_' {
            let prev = i.checked_sub(1).map(|idx| tokens[idx]);
            if is_underscore_boundary(prev)
                && let Some(close) = find_word_boundary_close(tokens, i + 1)
            {
                let inner = &tokens[i + 1..close];
                if !inner.is_empty() && !inner.iter().all(|t| t.ch == '_') {
                    result.push(Token {
                        ch: IRC_ITALIC,
                        literal: false,
                    });
                    result.extend_from_slice(inner);
                    result.push(Token {
                        ch: IRC_ITALIC,
                        literal: false,
                    });
                    skip_to = close + 1;
                    continue;
                }
            }
        }
        result.push(tok);
    }

    result
}

/// Find the position of a closing unescaped `_` at a word boundary.
fn find_word_boundary_close(tokens: &[Token], start: usize) -> Option<usize> {
    for j in start..tokens.len() {
        if !tokens[j].literal && tokens[j].ch == '_' {
            let next = tokens.get(j + 1).copied();
            if is_underscore_boundary(next) {
                return Some(j);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Newline splitting, code blocks, length splitting
// ---------------------------------------------------------------------------

/// Maximum number of content lines to send for a single Discord message.
const MAX_LINES: usize = 5;

/// Maximum byte length for a single IRC line (message body only).
const MAX_LINE_BYTES: usize = 400;

/// Code block continuation prefix.
const CODE_CONTINUATION: &str = "\x02>\x02 ";

/// Split a formatted message into IRC `PRIVMSG` lines.
///
/// Handles:
/// - Newline normalization and stripping NUL / `\x01` (CTCP)
/// - Code block continuation prefixing (single-line and multi-line)
/// - Max-line truncation (`MAX_LINES` content lines + optional summary line)
/// - Length splitting at grapheme-safe word boundaries
#[must_use]
pub(crate) fn split_for_irc(text: &str) -> Vec<String> {
    // Normalize newlines and remove NUL and CTCP (\x01) delimiters.
    let text = text
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace(['\0', '\x01'], "");

    // Process code blocks: first line as-is, rest with continuation prefix
    let lines = split_code_blocks(&text);

    // Apply max-line limit
    let truncated = if lines.len() > MAX_LINES {
        let extra = lines.len() - MAX_LINES;
        let mut kept: Vec<String> = lines.into_iter().take(MAX_LINES).collect();
        kept.push(format!("[+{extra} more lines]"));
        kept
    } else {
        lines
    };

    // Split long lines at word boundaries
    let mut result = Vec::new();
    for line in truncated {
        if line.len() <= MAX_LINE_BYTES {
            result.push(line);
        } else {
            result.extend(split_long_line(&line, MAX_LINE_BYTES));
        }
    }

    result
}

/// Process code blocks: first non-empty line as-is, subsequent lines get
/// continuation prefix.
fn split_code_blocks(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut in_code_block = false;
    let mut first_line_of_block = true;

    for line in text.split('\n') {
        if in_code_block {
            if let Some(after_close) = line.strip_prefix("```") {
                in_code_block = false;
                first_line_of_block = true;
                if !after_close.is_empty() {
                    lines.push(after_close.to_string());
                }
                continue;
            }
            if let Some(before_close) = line.strip_suffix("```") {
                if first_line_of_block {
                    lines.push(before_close.to_string());
                } else {
                    lines.push(format!("{CODE_CONTINUATION}{before_close}"));
                }
                in_code_block = false;
                first_line_of_block = true;
                continue;
            }
            if line.is_empty() {
                continue;
            }
            if first_line_of_block {
                lines.push(line.to_string());
                first_line_of_block = false;
            } else {
                lines.push(format!("{CODE_CONTINUATION}{line}"));
            }
        } else {
            if let Some(after_open) = line.strip_prefix("```") {
                if let Some(inner) = after_open.strip_suffix("```") {
                    // Single-line code block: ```content```
                    if !inner.is_empty() {
                        lines.push(inner.to_string());
                    }
                } else {
                    in_code_block = true;
                    first_line_of_block = true;
                }
                continue;
            }
            if !line.is_empty() {
                lines.push(line.to_string());
            }
        }
    }

    lines
}

/// Find the byte offset of the last standalone ASCII space grapheme cluster
/// strictly inside `text[1..boundary]`.
///
/// Under UAX #29, `' '` followed by a combining mark (e.g. `U+0301`) or
/// preceded by a `Prepend` character forms a multi-character grapheme cluster,
/// so `rfind(' ')` alone can split a grapheme cluster. Checking the grapheme
/// slice `" "` guarantees both sides of the space are grapheme boundaries.
fn find_standalone_space_before(text: &str, boundary: usize) -> Option<usize> {
    use unicode_segmentation::UnicodeSegmentation;

    text[..boundary]
        .grapheme_indices(true)
        .filter(|&(idx, g)| idx > 0 && g == " ")
        .map(|(idx, _)| idx)
        .next_back()
}

/// Split a line that exceeds `max_bytes` at word boundaries.
///
/// Splits are always at valid UTF-8 char boundaries and never break standalone
/// grapheme clusters (except when a single cluster exceeds `max_bytes`).
fn split_long_line(line: &str, max_bytes: usize) -> Vec<String> {
    use unicode_segmentation::UnicodeSegmentation;

    let mut parts = Vec::new();
    let mut remaining = line;

    while remaining.len() > max_bytes {
        let boundary = remaining
            .grapheme_indices(true)
            .take_while(|(i, _)| *i <= max_bytes)
            .last()
            .map_or(0, |(i, _)| i);
        let boundary = if boundary == 0 {
            let last_char_start = remaining
                .char_indices()
                .take_while(|(i, _)| *i <= max_bytes)
                .last()
                .map_or(0, |(i, _)| i);
            if last_char_start == 0 {
                remaining
                    .chars()
                    .next()
                    .map_or(remaining.len(), char::len_utf8)
            } else {
                last_char_start
            }
        } else {
            boundary
        };

        debug_assert!(boundary > 0, "split_long_line must make progress");

        // If `boundary` already sits immediately before a standalone space
        // grapheme, emit the full prefix and consume that space.
        if remaining[boundary..].graphemes(true).next() == Some(" ")
            && let Some(after_space) = remaining[boundary..].strip_prefix(' ')
        {
            parts.push(remaining[..boundary].to_string());
            remaining = after_space;
            continue;
        }

        match find_standalone_space_before(remaining, boundary) {
            None => {
                parts.push(remaining[..boundary].to_string());
                remaining = &remaining[boundary..];
            }
            Some(space_pos) => {
                let (head, rest) = remaining.split_at(space_pos);
                parts.push(head.to_string());
                remaining = &rest[1..];
            }
        }
    }

    if !remaining.is_empty() {
        parts.push(remaining.to_string());
    }

    parts
}

// ---------------------------------------------------------------------------
// Full pipeline
// ---------------------------------------------------------------------------

/// Full Discord → IRC formatting pipeline.
///
/// Returns a list of lines to send as separate `PRIVMSG` messages.
#[must_use]
pub(crate) fn discord_to_irc(text: &str, resolver: &dyn DiscordResolver) -> Vec<String> {
    let formatted = format_discord_text(text, Some(resolver));
    split_for_irc(&formatted)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // -- Test helpers / stubs ------------------------------------------------

    struct StubResolver;

    impl DiscordResolver for StubResolver {
        fn resolve_user(&self, id: &str) -> Option<String> {
            match id {
                "111" => Some("Alice".to_string()),
                "222" => Some("Bob".to_string()),
                _ => None,
            }
        }

        fn resolve_channel(&self, id: &str) -> Option<String> {
            match id {
                "100" => Some("general".to_string()),
                _ => None,
            }
        }

        fn resolve_role(&self, id: &str) -> Option<String> {
            match id {
                "500" => Some("Moderator".to_string()),
                _ => None,
            }
        }
    }

    // -- Mentions & emoji ----------------------------------------------------

    #[test]
    fn resolve_user_mention() {
        let r = resolve_mentions("Hello <@111>!", &StubResolver);
        assert_eq!(r, "Hello @Alice!");
    }

    #[test]
    fn resolve_legacy_user_mention() {
        let r = resolve_mentions("Hey <@!222>", &StubResolver);
        assert_eq!(r, "Hey @Bob");
    }

    #[test]
    fn resolve_unknown_user_mention() {
        let r = resolve_mentions("<@999>", &StubResolver);
        assert_eq!(r, "@999");
    }

    #[test]
    fn resolve_channel_mention() {
        let r = resolve_mentions("See <#100>", &StubResolver);
        assert_eq!(r, "See #general");
    }

    #[test]
    fn resolve_unknown_channel() {
        let r = resolve_mentions("<#999>", &StubResolver);
        assert_eq!(r, "#deleted-channel");
    }

    #[test]
    fn resolve_role_mention() {
        let r = resolve_mentions("Ping <@&500>", &StubResolver);
        assert_eq!(r, "Ping @Moderator");
    }

    #[test]
    fn resolve_unknown_role() {
        let r = resolve_mentions("<@&999>", &StubResolver);
        assert_eq!(r, "@deleted-role");
    }

    #[test]
    fn resolve_custom_emoji() {
        let r = resolve_mentions("Nice <:thumbsup:12345>!", &StubResolver);
        assert_eq!(r, "Nice :thumbsup:!");
    }

    #[test]
    fn resolve_animated_emoji() {
        let r = resolve_mentions("Wow <a:party:67890>", &StubResolver);
        assert_eq!(r, "Wow :party:");
    }

    #[test]
    fn resolve_multiple_mentions() {
        let r = resolve_mentions("<@111> told <@222> in <#100>", &StubResolver);
        assert_eq!(r, "@Alice told @Bob in #general");
    }

    #[test]
    fn resolve_no_mentions() {
        let r = resolve_mentions("plain text", &StubResolver);
        assert_eq!(r, "plain text");
    }

    #[test]
    fn resolve_unclosed_angle_bracket() {
        let r = resolve_mentions("a < b and c > d", &StubResolver);
        assert_eq!(r, "a < b and c > d");
    }

    // -- Markdown conversion -------------------------------------------------

    #[test]
    fn bold_to_irc() {
        assert_eq!(markdown_to_irc("**hello**"), "\x02hello\x02");
    }

    #[test]
    fn italic_star_to_irc() {
        assert_eq!(markdown_to_irc("*hello*"), "\x1dhello\x1d");
    }

    #[test]
    fn italic_underscore_to_irc() {
        assert_eq!(markdown_to_irc("_hello_"), "\x1dhello\x1d");
    }

    #[test]
    fn underline_to_irc() {
        assert_eq!(markdown_to_irc("__hello__"), "\x1fhello\x1f");
    }

    #[test]
    fn strikethrough_preserved() {
        assert_eq!(markdown_to_irc("~~gone~~"), "~~gone~~");
    }

    #[test]
    fn inline_code_unchanged() {
        assert_eq!(markdown_to_irc("`code`"), "`code`");
    }

    #[test]
    fn bold_italic_combined() {
        assert_eq!(markdown_to_irc("***text***"), "\x02\x1dtext\x02\x1d");
    }

    #[test]
    fn no_formatting() {
        assert_eq!(markdown_to_irc("plain text"), "plain text");
    }

    #[test]
    fn unmatched_bold_marker() {
        assert_eq!(markdown_to_irc("**oops"), "**oops");
    }

    #[test]
    fn unclosed_italic_star() {
        assert_eq!(markdown_to_irc("*oops"), "*oops");
    }

    #[test]
    fn unclosed_italic_underscore() {
        assert_eq!(markdown_to_irc("_oops"), "_oops");
    }

    #[test]
    fn unclosed_underline() {
        assert_eq!(markdown_to_irc("__oops"), "__oops");
    }

    #[test]
    fn unclosed_strikethrough() {
        assert_eq!(markdown_to_irc("~~oops"), "~~oops");
    }

    #[test]
    fn nested_bold_inside_italic() {
        assert_eq!(
            markdown_to_irc("_**bold inside italic**_"),
            "\x1d\x02bold inside italic\x02\x1d"
        );
    }

    /// Overlapping markers convert best-effort: the bold pair closes first,
    /// then the leftover single stars pair across the bold close.
    #[test]
    fn overlapping_markers_convert_best_effort() {
        assert_eq!(
            markdown_to_irc("**bold *and italic** end*"),
            "\x02bold \x1dand italic\x02 end\x1d"
        );
    }

    #[test]
    fn deeply_nested_markers() {
        assert_eq!(
            markdown_to_irc("**__~~text~~__**"),
            "\x02\x1f~~text~~\x1f\x02"
        );
    }

    /// With no closing markers, the two adjacent stars of `**` pair as an
    /// empty single-star match (passed through), the next single-star pair
    /// converts, and everything else passes through literally.
    #[test]
    fn multiple_unclosed_markers() {
        assert_eq!(
            markdown_to_irc("**bold *italic __underline ~~strike"),
            "*\x1dbold \x1ditalic __underline ~~strike"
        );
    }

    #[test]
    fn empty_markers() {
        assert_eq!(markdown_to_irc("****"), "****");
        assert_eq!(markdown_to_irc("~~  ~~"), "~~  ~~");
    }

    // -- Backslash escapes ---------------------------------------------------

    #[test]
    fn backslash_escape_both_bold_markers() {
        assert_eq!(markdown_to_irc("\\*\\*not bold\\*\\*"), "**not bold**");
    }

    #[test]
    fn backslash_escape_italic_star() {
        assert_eq!(markdown_to_irc("\\*not italic\\*"), "*not italic*");
    }

    #[test]
    fn backslash_escape_underscore() {
        assert_eq!(markdown_to_irc("\\_not italic\\_"), "_not italic_");
    }

    #[test]
    fn backslash_escape_tilde_both() {
        assert_eq!(markdown_to_irc("\\~\\~not strike\\~\\~"), "~~not strike~~");
    }

    #[test]
    fn backslash_escape_backslash() {
        assert_eq!(markdown_to_irc("\\\\literal"), "\\literal");
    }

    #[test]
    fn backslash_before_non_escapable() {
        assert_eq!(markdown_to_irc("\\hello"), "\\hello");
    }

    // -- Intraword underscores -----------------------------------------------

    #[test]
    fn intraword_underscores_preserved() {
        assert_eq!(markdown_to_irc("some_variable_name"), "some_variable_name");
    }

    #[test]
    fn intraword_double_underscores_converted() {
        assert_eq!(markdown_to_irc("foo__init__bar"), "foo\x1finit\x1fbar");
    }

    #[test]
    fn word_boundary_underscore_italic() {
        assert_eq!(markdown_to_irc("_hello_"), "\x1dhello\x1d");
    }

    #[test]
    fn word_boundary_underscore_after_space() {
        assert_eq!(markdown_to_irc("hello _world_"), "hello \x1dworld\x1d");
    }

    #[test]
    fn word_boundary_underscore_mid_sentence() {
        assert_eq!(markdown_to_irc("_hello_ world"), "\x1dhello\x1d world");
    }

    #[test]
    fn underscore_not_at_word_boundary_end() {
        assert_eq!(markdown_to_irc("_foo_bar"), "_foo_bar");
    }

    // -- Code span protection ------------------------------------------------

    #[test]
    fn inline_code_suppresses_formatting() {
        assert_eq!(markdown_to_irc("`**bold**`"), "`**bold**`");
    }

    #[test]
    fn code_block_suppresses_formatting() {
        assert_eq!(markdown_to_irc("```\n**bold**\n```"), "```\n**bold**\n```");
    }

    #[test]
    fn formatting_outside_code_still_works() {
        assert_eq!(
            markdown_to_irc("**bold** `code` **also bold**"),
            "\x02bold\x02 `code` \x02also bold\x02"
        );
    }

    #[test]
    fn inline_code_before_code_block() {
        assert_eq!(
            markdown_to_irc("`inline` then ```\nblock\n```"),
            "`inline` then ```\nblock\n```"
        );
    }

    #[test]
    fn code_block_before_inline_code() {
        assert_eq!(
            markdown_to_irc("```\nblock\n``` then `inline`"),
            "```\nblock\n``` then `inline`"
        );
    }

    #[test]
    fn inline_code_with_formatting_before_code_block() {
        // The inline code `*not_italic*` must be picked up first (position 0)
        // so its content is protected from markdown conversion.  If delimiter
        // selection picked the later ``` first, the `*` would be converted to
        // IRC italic control codes.
        assert_eq!(
            markdown_to_irc("`*protected*` then ```block```"),
            "`*protected*` then ```block```"
        );
    }

    #[test]
    fn code_block_with_formatting_before_inline() {
        // The ``` block appears first (position 0) — its content must be
        // protected.  If delimiter selection wrongly chose single backtick
        // first, the `**bold**` would be converted.
        assert_eq!(
            markdown_to_irc("```**protected**``` then `inline`"),
            "```**protected**``` then `inline`"
        );
    }

    // ---- split_code_segments: delimiter selection and round-trip ----------

    fn extract_code_spans(text: &str) -> Vec<&str> {
        split_code_segments(text)
            .into_iter()
            .filter_map(|seg| match seg {
                Segment::Code(s) => Some(s),
                Segment::Plain(_) => None,
            })
            .collect()
    }

    fn reconstruct_segments(segments: &[Segment<'_>]) -> String {
        let mut out = String::new();
        for seg in segments {
            match seg {
                Segment::Plain(s) | Segment::Code(s) => out.push_str(s),
            }
        }
        out
    }

    #[test]
    fn triple_backtick_is_protected_as_a_single_block_span() {
        let segs = split_code_segments("```code```");
        assert_eq!(segs, vec![Segment::Code("```code```")]);
    }

    #[test]
    fn single_backtick_is_protected_as_an_inline_span() {
        assert_eq!(extract_code_spans("`code`"), vec!["`code`"]);
    }

    #[test]
    fn block_and_inline_spans_extracted_in_order() {
        assert_eq!(
            extract_code_spans("```blk``` mid `inl`"),
            vec!["```blk```", "`inl`"],
            "spans must be captured in source order"
        );
    }

    #[test]
    fn adjacent_backtick_runs_lose_no_content() {
        for input in [
            "````x````",
            "```a``` `b`",
            "`a` ```b```",
            "``````",
            "```` ````",
        ] {
            let segs = split_code_segments(input);
            assert_eq!(
                reconstruct_segments(&segs),
                input,
                "round-trip must be lossless for {input:?}"
            );
        }
    }

    #[test]
    fn unclosed_delimiter_is_passed_through() {
        let segs = split_code_segments("`unclosed");
        assert_eq!(segs, vec![Segment::Plain("`unclosed")]);
    }

    #[test]
    fn text_without_backticks_is_unchanged_and_extracts_nothing() {
        let segs = split_code_segments("plain **text** here");
        assert_eq!(segs, vec![Segment::Plain("plain **text** here")]);
    }

    #[hegel::test]
    fn split_segments_round_trip_is_identity(tc: TestCase) {
        let s = tc.draw(gs::from_regex(r"[a-z *_~`\\\n]{0,60}"));
        let segs = split_code_segments(&s);
        assert_eq!(reconstruct_segments(&segs), s);
    }

    #[hegel::test]
    fn extracted_spans_are_well_formed(tc: TestCase) {
        let s = tc.draw(gs::from_regex(
            r"[a-z ]{0,10}(`{1,3}[a-z ]{0,10}`{1,3}[a-z ]{0,10}){0,3}",
        ));
        for span in extract_code_spans(&s) {
            assert!(s.contains(span), "span not a substring: {span:?}");
            assert!(span.starts_with('`'), "span must open with `: {span:?}");
            assert!(span.ends_with('`'), "span must close with `: {span:?}");
        }
    }

    #[hegel::test]
    fn split_for_irc_lines_never_exceed_limit(tc: TestCase) {
        let text = tc.draw(hegel::one_of!(
            crate::formatting::test_support::adversarial_unicode_no_spaces(600),
            crate::formatting::test_support::oversized_grapheme_cluster(MAX_LINE_BYTES),
        ));
        for line in split_for_irc(&text) {
            assert!(
                line.len() <= MAX_LINE_BYTES,
                "emitted a {}-byte line, over the {MAX_LINE_BYTES}-byte budget: {line:?}",
                line.len()
            );
        }
    }

    #[hegel::test]
    fn code_content_is_never_markdown_converted(tc: TestCase) {
        let marker = tc.draw(gs::sampled_from(vec!["**", "__", "*", "_"]));
        let word = tc.draw(gs::from_regex(r"[a-z]{1,8}"));
        let fence = tc.draw(gs::from_regex(r"`{1,3}"));
        let input = format!("{fence}{marker}{word}{marker}{fence}");
        let out = markdown_to_irc(&input);
        assert!(
            !out.contains(IRC_BOLD) && !out.contains(IRC_ITALIC) && !out.contains(IRC_UNDERLINE),
            "markdown inside code was converted: {input:?} -> {out:?}"
        );
    }

    #[test]
    fn unclosed_code_block_in_split() {
        assert_eq!(split_for_irc("```rust\nfn main() {"), vec!["fn main() {"]);
    }

    #[test]
    fn unclosed_mention_angle_brackets() {
        let r = resolve_mentions("<@111", &StubResolver);
        assert_eq!(r, "<@111");
    }

    #[test]
    fn nested_angle_brackets() {
        // The outer "<" finds "<@111" as its span (unresolvable), passes it
        // through, then the inner "<@111>" resolves normally.
        assert_eq!(resolve_mentions("<<@111>>", &StubResolver), "<@Alice>");
    }

    #[test]
    fn empty_mention() {
        let r = resolve_mentions("<>", &StubResolver);
        assert_eq!(r, "<>");
    }

    // -- Splitting -----------------------------------------------------------

    #[test]
    fn split_single_line() {
        let lines = split_for_irc("hello");
        assert_eq!(lines, vec!["hello"]);
    }

    #[test]
    fn split_multiple_lines() {
        let lines = split_for_irc("a\nb\nc");
        assert_eq!(lines, vec!["a", "b", "c"]);
    }

    #[test]
    fn split_normalizes_crlf() {
        let lines = split_for_irc("a\r\nb\rc");
        assert_eq!(lines, vec!["a", "b", "c"]);
    }

    #[test]
    fn split_skips_empty_lines() {
        let lines = split_for_irc("a\n\nb");
        assert_eq!(lines, vec!["a", "b"]);
    }

    #[test]
    fn split_truncates_beyond_max_lines() {
        let text = "1\n2\n3\n4\n5\n6\n7";
        let lines = split_for_irc(text);
        assert_eq!(lines.len(), 6);
        assert_eq!(lines[5], "[+2 more lines]");
    }

    #[test]
    fn split_code_block_continuation() {
        let text = "```rust\nfn main() {\n    println!(\"hi\");\n}\n```";
        let lines = split_for_irc(text);
        assert_eq!(lines[0], "fn main() {");
        assert_eq!(lines[1], "\x02>\x02     println!(\"hi\");");
        assert_eq!(lines[2], "\x02>\x02 }");
    }

    #[test]
    fn split_long_line_at_word_boundary() {
        let word = "word ";
        let text: String = word.repeat(100);
        let lines = split_for_irc(&text);
        assert!(lines.len() > 1);
        assert!(lines[0].len() <= MAX_LINE_BYTES);
    }

    #[test]
    fn split_exactly_max_lines() {
        let text = "1\n2\n3\n4\n5";
        let lines = split_for_irc(text);
        assert_eq!(lines.len(), 5);
        assert!(!lines.last().unwrap().starts_with("[+"));
    }

    #[test]
    fn split_six_lines_truncates() {
        let text = "1\n2\n3\n4\n5\n6";
        let lines = split_for_irc(text);
        assert_eq!(lines.len(), 6);
        assert_eq!(lines[5], "[+1 more lines]");
    }

    #[test]
    fn split_long_line_boundary_minus_one() {
        let line = "a".repeat(MAX_LINE_BYTES);
        let lines = split_for_irc(&line);
        assert_eq!(lines.len(), 1);
    }

    /// A single grapheme cluster larger than the budget must still be split.
    ///
    /// The splitter looks for a grapheme boundary at or before the budget. One
    /// oversized cluster has no such boundary. The old code then emitted the
    /// whole cluster on one line, which was over the budget.
    #[test]
    fn split_breaks_a_grapheme_cluster_larger_than_the_budget() {
        // One ZWJ sequence of 58 joined emoji is one grapheme cluster.
        let cluster: String = "\u{1F468}\u{200D}".repeat(57) + "\u{1F468}";
        assert!(
            cluster.len() > MAX_LINE_BYTES,
            "test input must exceed the budget"
        );

        let lines = split_for_irc(&cluster);

        for line in &lines {
            assert!(
                line.len() <= MAX_LINE_BYTES,
                "emitted a {}-byte line, over the {MAX_LINE_BYTES}-byte budget",
                line.len()
            );
        }

        // The split must land on the last char boundary that fits, not on an
        // arbitrary earlier one. Each emoji plus ZWJ pair is 7 bytes, so the
        // last char that starts at or before byte 400 starts at byte 399
        // (7 x 57). That leaves one 4-byte emoji on the second line.
        assert_eq!(lines.len(), 2, "expected one split");
        assert_eq!(lines[0].len(), 399, "split did not use the full budget");
        assert_eq!(lines[1].len(), 4);

        // A hard split must not lose or duplicate content.
        assert_eq!(lines.concat(), cluster, "content changed across the split");
    }

    #[test]
    fn split_long_line_boundary_plus_one() {
        let line = "a".repeat(MAX_LINE_BYTES + 1);
        let lines = split_for_irc(&line);
        assert!(lines.len() > 1);
    }

    #[test]
    fn code_block_not_in_block_skips_closing() {
        let text = "```\nhello\n```";
        let lines = split_for_irc(text);
        assert_eq!(lines, vec!["hello"]);
    }

    #[test]
    fn replace_paired_marker_empty_inner() {
        let r = markdown_to_irc("****");
        assert_eq!(r, "****");
    }

    #[test]
    fn code_block_closing_not_emitted() {
        let text = "before\n```\nline1\nline2\n```\nafter";
        let lines = split_for_irc(text);
        assert_eq!(lines[0], "before");
        assert_eq!(lines[1], "line1");
        assert_eq!(lines[2], "\x02>\x02 line2");
        assert_eq!(lines[3], "after");
        assert_eq!(lines.len(), 4);
    }

    #[test]
    fn split_long_line_with_spaces_splits_correctly() {
        let word = "a".repeat(50);
        let line = [word.as_str(); 9].join(" ");
        let parts = split_long_line(&line, MAX_LINE_BYTES);
        assert!(parts.len() >= 2);
        assert!(parts[0].len() <= MAX_LINE_BYTES);
        let rejoined: String = parts.join(" ");
        assert_eq!(rejoined, line);
    }

    #[test]
    fn split_long_line_no_spaces_hard_splits() {
        let line = "x".repeat(MAX_LINE_BYTES * 2 + 50);
        let parts = split_long_line(&line, MAX_LINE_BYTES);
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0].len(), MAX_LINE_BYTES);
        assert_eq!(parts[1].len(), MAX_LINE_BYTES);
        assert_eq!(parts[2].len(), 50);
        let rejoined: String = parts.join("");
        assert_eq!(rejoined, line);
    }

    #[test]
    fn split_long_line_exactly_max_bytes() {
        let line = "x".repeat(MAX_LINE_BYTES);
        let parts = split_long_line(&line, MAX_LINE_BYTES);
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0], line);
    }

    #[test]
    fn split_long_line_exactly_max_bytes_with_space_stays_whole() {
        // A string of exactly max_bytes with an internal space must NOT be
        // split — it fits in one line.  Catches > vs >= in the outer loop.
        let mut line = "a".repeat(MAX_LINE_BYTES - 5);
        line.push_str(" bbbb");
        assert_eq!(line.len(), MAX_LINE_BYTES);
        let parts = split_long_line(&line, MAX_LINE_BYTES);
        assert_eq!(parts.len(), 1, "should not split at exactly max_bytes");
        assert_eq!(parts[0], line);
    }

    #[test]
    fn split_long_line_multibyte_boundary_search() {
        let mut line = "a".repeat(MAX_LINE_BYTES - 1);
        line.push('€');
        line.push('b');
        let parts = split_long_line(&line, MAX_LINE_BYTES);
        assert!(parts.len() >= 2);
        assert!(parts[0].len() <= MAX_LINE_BYTES);
        assert!(parts[0].is_char_boundary(parts[0].len()));
    }

    #[test]
    fn split_long_line_boundary_search_decrements() {
        let mut line = "a".repeat(MAX_LINE_BYTES - 2);
        line.push('é');
        line.push_str(&"b".repeat(10));
        let parts = split_long_line(&line, MAX_LINE_BYTES);
        assert!(parts.len() >= 2);
        for part in &parts {
            assert!(part.is_char_boundary(part.len()));
        }
    }

    #[test]
    fn split_long_line_remainder_exactly_max_bytes() {
        let first = "a".repeat(350);
        let second = "b".repeat(MAX_LINE_BYTES);
        let line = format!("{first} {second}");
        let parts = split_long_line(&line, MAX_LINE_BYTES);
        assert_eq!(parts.len(), 2, "should split into exactly 2 parts");
        assert_eq!(parts[0], first);
        assert_eq!(parts[1], second);
    }

    // -- Full pipeline -------------------------------------------------------

    #[test]
    fn discord_to_irc_full_pipeline() {
        let lines = discord_to_irc("**Hello** <@111>!", &StubResolver);
        assert_eq!(lines, vec!["\x02Hello\x02 @Alice!"]);
    }

    // -- Property tests ------------------------------------------------------

    use hegel::prelude::*;

    /// Regression: a NUL in Discord text reached the serializer, which
    /// rejects it, so the whole message was dropped.
    #[test]
    fn discord_to_irc_removes_nul() {
        assert_eq!(discord_to_irc("a\0b", &StubResolver), ["ab"]);
    }

    /// IRC lines cannot carry CR, LF, or NUL, so no emitted line may contain
    /// them, whatever the Discord text holds.  The serializer rejects such a
    /// line, and the whole message would be lost.
    #[hegel::test]
    fn discord_to_irc_lines_have_no_line_breaks_or_nul(tc: TestCase) {
        let text = tc.draw(
            gs::vecs(hegel::one_of!(
                gs::sampled_from(vec!["\0", "\r", "\n", "\r\n"]).map(str::to_string),
                gs::text().max_size(20),
            ))
            .max_size(8)
            .map(|parts: Vec<String>| parts.concat()),
        );
        for line in discord_to_irc(&text, &StubResolver) {
            assert!(!line.contains(['\r', '\n', '\0']), "line {line:?}");
        }
    }

    /// Generator for strings rich in Discord markdown syntax.
    fn discord_markdown_strategy() -> impl PrintableGenerator<String> {
        let atoms = gs::sampled_from(vec![
            "**", "*", "__", "_", "~~", "`", "```", "\n", "\r\n", "<@", "<@!", "<@&", "<#", "<:",
            "<a:", ">", "<", ":", "hello", "world", "nick", "12345", ":emoji:", " ", "  ", "",
        ]);
        gs::vecs(atoms)
            .max_size(19)
            .map(|parts: Vec<&str>| parts.join(""))
    }

    #[hegel::test]
    fn resolve_mentions_never_panics(tc: TestCase) {
        let text = tc.draw(gs::from_regex(".*"));
        let _ = resolve_mentions(&text, &StubResolver);
    }

    #[hegel::test]
    fn markdown_to_irc_never_panics(tc: TestCase) {
        let text = tc.draw(gs::from_regex(".*"));
        let _ = markdown_to_irc(&text);
    }

    /// Plain text (no markdown markers or backslashes) must pass through
    /// `markdown_to_irc` completely unchanged.
    #[hegel::test]
    fn markdown_to_irc_plain_text_is_identity(tc: TestCase) {
        let text = tc.draw(gs::from_regex("[a-zA-Z0-9 ,.!?;:]{0,200}"));
        let result = markdown_to_irc(&text);
        assert_eq!(
            &result, &text,
            "plain text must survive markdown_to_irc unchanged"
        );
    }

    #[hegel::test]
    fn discord_markdown_roundtrip_never_panics(tc: TestCase) {
        let text = tc.draw(discord_markdown_strategy());
        let lines = discord_to_irc(&text, &StubResolver);
        for line in &lines {
            assert!(line.len() <= MAX_LINE_BYTES || !line.contains(' '));
        }
    }

    #[hegel::test]
    fn split_for_irc_never_panics(tc: TestCase) {
        let text = tc.draw(gs::from_regex(".{0,2000}"));
        let lines = split_for_irc(&text);
        // split_for_irc removes NUL, CTCP (\x01), and code fence markers, so
        // text containing only those and whitespace gives no lines.
        let cleaned = text.replace(['\0', '\x01'], "");
        let only_fences = cleaned
            .split(['\r', '\n'])
            .all(|l| l.trim().is_empty() || l.starts_with("```"));
        assert!(!lines.is_empty() || only_fences);
    }

    /// Every line from `split_for_irc` must respect `MAX_LINE_BYTES`,
    /// unless the line has no spaces (unsplittable word).
    #[hegel::test]
    fn split_for_irc_respects_line_length(tc: TestCase) {
        let text = tc.draw(gs::from_regex(".{0,2000}"));
        let lines = split_for_irc(&text);
        for line in &lines {
            assert!(
                line.len() <= MAX_LINE_BYTES || !line.contains(' '),
                "line exceeds {MAX_LINE_BYTES} bytes and has spaces (should have been split): {:?} ({} bytes)",
                line,
                line.len()
            );
        }
    }

    /// `split_for_irc` must preserve all non-whitespace content from the
    /// input (up to the line truncation limit).
    #[hegel::test]
    fn split_for_irc_preserves_words(tc: TestCase) {
        let text = tc.draw(gs::from_regex("[a-zA-Z0-9 ]{0,500}"));
        let lines = split_for_irc(&text);
        let joined = lines.join(" ");
        for word in text.split_whitespace().take(50) {
            assert!(
                joined.contains(word),
                "word {word:?} lost in split.\n  input: {text:?}\n  output: {joined:?}"
            );
        }
    }

    /// `split_long_line` must never split an extended grapheme cluster.
    /// Use a no-spaces adversarial strategy so the word-boundary fallback
    /// can't avoid the grapheme-rich region.
    #[hegel::test]
    fn split_long_line_preserves_grapheme_clusters(tc: TestCase) {
        let text = tc.draw(crate::formatting::test_support::adversarial_unicode_no_spaces(200));
        use unicode_segmentation::UnicodeSegmentation;
        let parts = split_long_line(&text, MAX_LINE_BYTES);
        // Rejoining the parts must yield the original text (catches
        // byte-level loss, but not grapheme splitting on its own).
        let rejoined: String = parts.join("");
        assert_eq!(&rejoined, &text);
        // If splits landed inside a grapheme cluster, the total
        // grapheme count of the parts would be greater than the
        // grapheme count of the input — one cluster "became" two.
        let input_graphemes = text.graphemes(true).count();
        let part_graphemes: usize = parts.iter().map(|p| p.graphemes(true).count()).sum();
        assert_eq!(
            input_graphemes, part_graphemes,
            "split increased grapheme count (split inside a cluster); \
             input: {text:?}, parts: {parts:?}"
        );
    }

    /// `_word_` followed by space must always produce italic markers.
    #[hegel::test]
    fn underscore_word_boundary_mid_sentence_converts(tc: TestCase) {
        let word = tc.draw(gs::from_regex("[a-zA-Z0-9]{1,20}"));
        let suffix = tc.draw(gs::from_regex("[a-zA-Z0-9 ,.!?]{1,20}"));
        let input = format!("_{word}_ {suffix}");
        let result = markdown_to_irc(&input);
        let expected = format!("\x1d{word}\x1d {suffix}");
        assert_eq!(
            &result, &expected,
            "_word_ followed by space must become italic"
        );
    }

    /// `resolve_mentions` must pass through text that contains no `<...>`
    /// patterns completely unchanged.
    #[hegel::test]
    fn resolve_mentions_no_angle_brackets_is_identity(tc: TestCase) {
        let text = tc.draw(gs::from_regex("[^<>]{0,200}"));
        let result = resolve_mentions(&text, &StubResolver);
        assert_eq!(
            &result, &text,
            "text without angle brackets must survive unchanged"
        );
    }

    #[hegel::test]
    fn resolve_mentions_preserves_trailing_text_after_multibyte_emoji(tc: TestCase) {
        let name = tc.draw(gs::from_regex("[a-z\u{00E9}\u{3042}]{1,10}"));
        let id = tc.draw(gs::from_regex("[1-9][0-9]{0,17}"));
        let tail = tc.draw(gs::from_regex("[a-z0-9 !?]{1,20}"));
        let input = format!("<:{name}:{id}>{tail}");
        let result = resolve_mentions(&input, &StubResolver);
        assert_eq!(result, format!(":{name}:{tail}"));
    }

    #[test]
    fn resolve_mentions_does_not_rewrite_non_snowflake_angle_tags() {
        assert_eq!(resolve_mentions("<#include>", &StubResolver), "<#include>");
        assert_eq!(resolve_mentions("<@&foo>", &StubResolver), "<@&foo>");
        assert_eq!(
            resolve_mentions("<@email@host>", &StubResolver),
            "<@email@host>"
        );
        assert_eq!(resolve_mentions("<::>", &StubResolver), "<::>");
        assert_eq!(resolve_mentions("<a:b:c>", &StubResolver), "<a:b:c>");
    }

    #[test]
    fn discord_to_irc_protects_code_from_mentions_and_backslashes() {
        assert_eq!(
            discord_to_irc("`<@111>` `<:thumbsup:12345>`", &StubResolver),
            vec!["`<@111>` `<:thumbsup:12345>`"]
        );
        assert_eq!(
            discord_to_irc("<:foo__bar__:12345>", &StubResolver),
            vec![":foo__bar__:"]
        );
        assert_eq!(markdown_to_irc("`\\\\`"), "`\\\\`");
        assert_eq!(markdown_to_irc("`\\*`"), "`\\*`");
        assert_eq!(markdown_to_irc("`foo\\` **bar**"), "`foo\\` \x02bar\x02");
        assert_eq!(markdown_to_irc("``**bold**``"), "``**bold**``");
        assert_eq!(
            markdown_to_irc("```unclosed `**bold**`"),
            "```unclosed `**bold**`"
        );
    }

    #[test]
    fn pua_characters_in_input_are_never_corrupted() {
        let input = "\u{F0000}\u{F0001}\u{F0100}0\u{F0100} `code`";
        assert_eq!(markdown_to_irc(input), input);
    }

    #[test]
    fn single_line_code_block_and_ctcp_strip() {
        assert_eq!(split_for_irc("```hello world```"), vec!["hello world"]);
        assert_eq!(split_for_irc("```\n\ncode\n```"), vec!["code"]);
        assert_eq!(
            discord_to_irc("\x01VERSION\x01", &StubResolver),
            vec!["VERSION"]
        );
    }

    #[test]
    fn nested_underscores_and_bare_underscore_runs() {
        assert_eq!(markdown_to_irc("**_hello_**"), "\x02\x1dhello\x1d\x02");
        assert_eq!(markdown_to_irc("___"), "___");
        assert_eq!(markdown_to_irc("____"), "____");
    }

    #[test]
    fn split_long_line_does_not_split_space_combining_grapheme() {
        let input = format!("hello \u{0301}{}", "a".repeat(400));
        let parts = split_long_line(&input, MAX_LINE_BYTES);
        assert!(
            !parts.iter().any(|p| p.starts_with('\u{0301}')),
            "must not leave dangling combining mark: {parts:?}"
        );
    }

    #[test]
    fn escaped_backslash_at_nonzero_offset_before_inline_code() {
        // At byte offset 3, `\\` escapes `\` (skip_until = 5, distinct from
        // 3 * 2 = 6), so the following `` `**x**` `` is still recognized as a
        // real code span.
        assert_eq!(markdown_to_irc("abc\\\\`**x**`"), "abc\\`**x**`");
        assert_eq!(markdown_to_irc("abc\\`**x**`"), "abc`\x02x\x02`");
    }

    #[test]
    fn inline_code_with_embedded_triple_backticks_matches_single_close() {
        assert_eq!(markdown_to_irc("`a ``` **b**`"), "`a ``` **b**`");
    }

    #[test]
    fn split_long_line_leading_space_and_exact_boundary_space() {
        // Leading space at byte 0 must not produce an empty first chunk.
        let leading = format!(" {}", "a".repeat(401));
        let parts = split_long_line(&leading, MAX_LINE_BYTES);
        assert!(
            !parts[0].is_empty(),
            "leading space must not yield empty chunk: {parts:?}"
        );
        assert_eq!(parts[0].len(), MAX_LINE_BYTES);

        // Exact boundary followed by space consumes the space cleanly.
        let exact = format!("{} tail", "a".repeat(MAX_LINE_BYTES));
        let parts2 = split_long_line(&exact, MAX_LINE_BYTES);
        assert_eq!(parts2, vec!["a".repeat(MAX_LINE_BYTES), "tail".to_string()]);
    }
}
