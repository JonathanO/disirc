//! IRC → Discord formatting: control code conversion, mention conversion,
//! ping-fix, and truncation.

use std::borrow::Cow;
use std::fmt::Write as _;

use super::{
    IRC_BOLD, IRC_COLOR, IRC_ITALIC, IRC_RESET, IRC_REVERSE, IRC_STRIKETHROUGH, IRC_UNDERLINE,
};

// ---------------------------------------------------------------------------
// Control character handling
// ---------------------------------------------------------------------------

/// Active IRC style toggles.
#[derive(Debug, Clone, Default)]
struct IrcStyle {
    bold: bool,
    italic: bool,
    reverse: bool,
    underline: bool,
    strikethrough: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StyleKind {
    Bold,
    Italic,
    Underline,
    Strikethrough,
}

impl StyleKind {
    const ALL: [Self; 4] = [
        Self::Bold,
        Self::Italic,
        Self::Underline,
        Self::Strikethrough,
    ];

    fn marker(self) -> &'static str {
        match self {
            Self::Bold => "**",
            Self::Italic => "*",
            Self::Underline => "__",
            Self::Strikethrough => "~~",
        }
    }

    fn is_star(self) -> bool {
        matches!(self, Self::Bold | Self::Italic)
    }

    fn is_active(self, style: &IrcStyle) -> bool {
        match self {
            Self::Bold => style.bold,
            Self::Italic => style.italic || style.reverse,
            Self::Underline => style.underline,
            Self::Strikethrough => style.strikethrough,
        }
    }
}

/// Synchronize the currently open Discord markdown stack to match `desired`
/// before emitting text.
fn sync_styles(result: &mut String, open_stack: &mut Vec<StyleKind>, desired: &IrcStyle) {
    // Close from the top of the stack down to the deepest style that turned off.
    let mut just_closed_star = false;
    if let Some(first_off) = open_stack.iter().position(|s| !s.is_active(desired)) {
        for kind in open_stack.drain(first_off..).rev() {
            result.push_str(kind.marker());
            if kind.is_star() {
                just_closed_star = true;
            }
        }
    }

    // Open any styles active in `desired` that are not yet on the stack.
    for kind in StyleKind::ALL {
        if kind.is_active(desired) && !open_stack.contains(&kind) {
            if just_closed_star && kind.is_star() {
                // Separate immediately-closed `*`/`**` from newly-opened `*`/`**`
                // so Discord does not misparse the merged asterisk run.
                result.push('\u{200B}');
                just_closed_star = false;
            }
            result.push_str(kind.marker());
            open_stack.push(kind);
        }
    }
}

/// Parse IRC formatted text into styled spans, then emit Discord markdown.
#[must_use]
pub(crate) fn irc_to_discord_formatting(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut style = IrcStyle::default();
    let mut open_stack: Vec<StyleKind> = Vec::new();
    let mut chars = text.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            IRC_BOLD => style.bold = !style.bold,
            IRC_ITALIC => style.italic = !style.italic,
            IRC_REVERSE => style.reverse = !style.reverse,
            IRC_UNDERLINE => style.underline = !style.underline,
            IRC_STRIKETHROUGH => style.strikethrough = !style.strikethrough,
            IRC_COLOR => {
                // Strip color codes: \x03[FG[,BG]] where BG is only consumed
                // when FG digits were present and ',' is followed by a digit.
                let fg_digits = consume_color_digits(&mut chars);
                if fg_digits > 0 {
                    let mut lookahead = chars.clone();
                    if lookahead.next() == Some(',')
                        && lookahead.peek().is_some_and(char::is_ascii_digit)
                    {
                        chars.next(); // consume ','
                        consume_color_digits(&mut chars);
                    }
                }
            }
            IRC_RESET => style = IrcStyle::default(),
            c if c.is_control() => {
                // Strip remaining Unicode Cc (control) characters
            }
            _ => {
                sync_styles(&mut result, &mut open_stack, &style);
                result.push(ch);
            }
        }
    }

    // Close all open styles in reverse (LIFO) order.
    while let Some(kind) = open_stack.pop() {
        result.push_str(kind.marker());
    }

    result
}

/// Consume up to 2 ASCII color digits from the iterator and return the count.
fn consume_color_digits(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> usize {
    let mut count = 0;
    for _ in 0..2 {
        if chars.peek().is_some_and(char::is_ascii_digit) {
            chars.next();
            count += 1;
        } else {
            break;
        }
    }
    count
}

// ---------------------------------------------------------------------------
// Mention conversion
// ---------------------------------------------------------------------------

/// Resolver trait for looking up IRC nicks → Discord user IDs.
pub(crate) trait IrcMentionResolver {
    /// Look up a Discord user ID from an IRC nick (case-insensitive).
    fn resolve_nick(&self, nick: &str) -> Option<String>;
}

/// Returns `true` for characters that can legally start an IRC nick in an
/// `@nick` mention (letters, digits, or IRC special characters other than `-`,
/// `]`, `}`).
fn is_mention_nick_start(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '[' | '{' | '^' | '`' | '\\' | '|')
}

/// Convert `@nick` in IRC text to Discord `<@user_id>` mentions.
#[must_use]
pub(crate) fn convert_irc_mentions(text: &str, resolver: &dyn IrcMentionResolver) -> String {
    let mut result = String::with_capacity(text.len());
    let mut chars = text.char_indices().peekable();
    let mut prev_char: Option<char> = None;

    while let Some((i, ch)) = chars.next() {
        if ch == '@'
            && is_mention_boundary(prev_char)
            && let Some(&(nick_start, next_ch)) = chars.peek()
            && is_mention_nick_start(next_ch)
        {
            let nick_end = text[nick_start..]
                .find(|c: char| !crate::pseudoclients::is_valid_nick_char(c))
                .map_or(text.len(), |pos| nick_start + pos);
            let full_nick = &text[nick_start..nick_end];

            // Try the full nick first; if unmatched, peel trailing closing
            // delimiters (`]`, `}`, `_`, `` ` ``) so `[@alice]`, `{@alice}`,
            // and `__@alice__` still resolve.
            let mut matched: Option<(String, usize)> =
                resolver.resolve_nick(full_nick).map(|id| (id, nick_end));
            if matched.is_none() {
                let mut candidate = full_nick;
                while let Some(stripped) = candidate.strip_suffix([']', '}', '_', '`']) {
                    candidate = stripped;
                    if candidate.is_empty() {
                        break;
                    }
                    if let Some(id) = resolver.resolve_nick(candidate) {
                        matched = Some((id, nick_start + candidate.len()));
                        break;
                    }
                }
            }

            let consume_to = if let Some((user_id, match_end)) = matched {
                write!(result, "<@{user_id}>").unwrap();
                match_end
            } else {
                result.push_str(&text[i..nick_end]);
                nick_end
            };

            prev_char = text[..consume_to].chars().next_back();
            while let Some(&(j, _)) = chars.peek() {
                if j >= consume_to {
                    break;
                }
                chars.next();
            }
            continue;
        }
        result.push(ch);
        prev_char = Some(ch);
    }

    result
}

/// Check if the character before `@` is a valid mention boundary.
///
/// Mentions are recognized at start of text, after whitespace, after opening
/// punctuation (excluding `<`, which would double-wrap `<@nick>`), or after
/// IRC/Discord formatting markers.
fn is_mention_boundary(prev: Option<char>) -> bool {
    match prev {
        None => true,
        Some(c) => {
            c.is_whitespace()
                || matches!(
                    c,
                    '(' | '['
                        | '"'
                        | '\''
                        | '{'
                        | '*'
                        | '~'
                        | IRC_BOLD
                        | IRC_ITALIC
                        | IRC_UNDERLINE
                        | IRC_STRIKETHROUGH
                        | IRC_REVERSE
                        | IRC_RESET
                )
        }
    }
}

/// Convert a leading `nick: ` at the start of an IRC message into a Discord
/// `<@user_id>` mention.
///
/// If no match is found, the text is returned unchanged.
#[must_use]
pub(crate) fn convert_nick_colon_mention(text: &str, resolver: &dyn IrcMentionResolver) -> String {
    let Some(pos) = text.find(": ") else {
        return text.to_string();
    };

    let nick = &text[..pos];

    if nick.is_empty() || !nick.chars().all(crate::pseudoclients::is_valid_nick_char) {
        return text.to_string();
    }

    if let Some(user_id) = resolver.resolve_nick(nick) {
        let rest = &text[pos + 2..];
        format!("<@{user_id}>: {rest}")
    } else {
        text.to_string()
    }
}

// ---------------------------------------------------------------------------
// Ping-fix
// ---------------------------------------------------------------------------

/// Insert a zero-width space after the first character of a nick.
///
/// This prevents Discord from pinging users whose display name matches.
/// Applied only to the nick field (webhook username or `[nick]` prefix).
#[must_use]
pub(crate) fn ping_fix_nick(nick: &str) -> String {
    let mut chars = nick.chars();
    match chars.next() {
        Some(first) => {
            let mut result = String::with_capacity(nick.len() + 3);
            result.push(first);
            result.push('\u{200B}');
            result.push_str(chars.as_str());
            result
        }
        None => String::new(),
    }
}

// ---------------------------------------------------------------------------
// Length truncation
// ---------------------------------------------------------------------------

/// Discord's maximum message length.
const DISCORD_MAX_CHARS: usize = 2000;

/// Truncation suffix.
const TRUNCATION_SUFFIX: &str = "\u{2026} [truncated]";

/// Truncate a message to Discord's 2000 character limit at a word boundary,
/// never splitting an extended grapheme cluster.
///
/// Discord counts codepoints for the 2000-char limit, so a family emoji
/// (7 codepoints, 1 grapheme) spends 7 of the budget — but our cut point
/// must still land on a grapheme boundary to avoid rendering a half-emoji.
#[must_use]
pub(crate) fn truncate_for_discord(text: &str) -> Cow<'_, str> {
    use unicode_segmentation::UnicodeSegmentation;

    if text.len() <= DISCORD_MAX_CHARS || text.chars().count() <= DISCORD_MAX_CHARS {
        return Cow::Borrowed(text);
    }

    let suffix_len = TRUNCATION_SUFFIX.chars().count();
    let target = DISCORD_MAX_CHARS - suffix_len;

    // Walk graphemes accumulating codepoint cost; stop at the last grapheme
    // boundary that keeps the total codepoint count ≤ `target`.
    let mut cp_count = 0usize;
    let mut byte_pos = 0usize;
    for (offset, g) in text.grapheme_indices(true) {
        let g_cp = g.chars().count();
        if cp_count + g_cp > target {
            break;
        }
        cp_count += g_cp;
        byte_pos = offset + g.len();
    }

    // If `byte_pos` already sits right before a standalone ASCII space, keep
    // the full prefix; otherwise split at the last standalone space after byte 0.
    let split_at = if text[byte_pos..].graphemes(true).next() == Some(" ") {
        byte_pos
    } else {
        text[..byte_pos]
            .grapheme_indices(true)
            .filter(|&(idx, g)| idx > 0 && g == " ")
            .map(|(idx, _)| idx)
            .next_back()
            .unwrap_or(byte_pos)
    };

    let mut result = String::with_capacity(split_at + TRUNCATION_SUFFIX.len());
    result.push_str(&text[..split_at]);
    result.push_str(TRUNCATION_SUFFIX);
    Cow::Owned(result)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::borrow::Cow;

    // -- Test helpers / stubs ------------------------------------------------

    struct StubIrcResolver;

    impl IrcMentionResolver for StubIrcResolver {
        fn resolve_nick(&self, nick: &str) -> Option<String> {
            match nick.to_lowercase().as_str() {
                "alice" => Some("111".to_string()),
                _ => None,
            }
        }
    }

    /// A resolver that matches any nick it's given (returns "42" as user ID).
    struct MatchAllIrcResolver;

    impl IrcMentionResolver for MatchAllIrcResolver {
        fn resolve_nick(&self, _nick: &str) -> Option<String> {
            Some("42".to_string())
        }
    }

    // -- Formatting conversion -----------------------------------------------

    #[test]
    fn irc_bold_to_discord() {
        assert_eq!(irc_to_discord_formatting("\x02hello\x02"), "**hello**");
    }

    #[test]
    fn irc_italic_to_discord() {
        assert_eq!(irc_to_discord_formatting("\x1dhello\x1d"), "*hello*");
    }

    #[test]
    fn irc_underline_to_discord() {
        assert_eq!(irc_to_discord_formatting("\x1fhello\x1f"), "__hello__");
    }

    #[test]
    fn irc_strikethrough_to_discord() {
        assert_eq!(irc_to_discord_formatting("\x1ehello\x1e"), "~~hello~~");
    }

    #[test]
    fn irc_reverse_treated_as_italic() {
        assert_eq!(irc_to_discord_formatting("\x16hello\x16"), "*hello*");
    }

    #[test]
    fn irc_color_stripped() {
        assert_eq!(irc_to_discord_formatting("\x034,5colored\x03"), "colored");
    }

    #[test]
    fn irc_color_single_digit() {
        assert_eq!(irc_to_discord_formatting("\x034text\x03"), "text");
    }

    #[test]
    fn irc_reset_clears_styles() {
        let input = "\x02bold\x0f normal";
        assert_eq!(irc_to_discord_formatting(input), "**bold** normal");
    }

    #[test]
    fn irc_control_chars_stripped() {
        assert_eq!(irc_to_discord_formatting("\x01hello"), "hello");
    }

    #[test]
    fn irc_plain_text_unchanged() {
        assert_eq!(irc_to_discord_formatting("hello world"), "hello world");
    }

    #[test]
    fn irc_nested_bold_italic() {
        let input = "\x02bold \x1dand italic\x1d only bold\x02";
        let result = irc_to_discord_formatting(input);
        assert_eq!(result, "**bold *and italic* only bold**");
    }

    #[test]
    fn irc_adjacent_italic_and_bold_avoid_colliding_stars() {
        let input = "\x1ditalic\x1d\x02bold\x02";
        assert_eq!(irc_to_discord_formatting(input), "*italic*\u{200B}**bold**");
    }

    #[test]
    fn irc_control_char_below_0x20_stripped() {
        assert_eq!(irc_to_discord_formatting("\x05hello\x07"), "hello");
    }

    #[test]
    fn irc_control_char_0x1f_boundary() {
        assert_eq!(irc_to_discord_formatting(" hello"), " hello");
        assert_eq!(irc_to_discord_formatting("\x1fhi\x1f"), "__hi__");
    }

    #[test]
    fn irc_del_stripped() {
        let result = irc_to_discord_formatting("a\x7fb");
        assert_eq!(result, "ab");
    }

    // -- Mention conversion --------------------------------------------------

    #[test]
    fn irc_mention_converts_known_nick() {
        let r = convert_irc_mentions("hello @alice world", &StubIrcResolver);
        assert_eq!(r, "hello <@111> world");
    }

    #[test]
    fn irc_mention_with_trailing_punctuation() {
        let r = convert_irc_mentions("hello @alice!", &StubIrcResolver);
        assert_eq!(r, "hello <@111>!");
    }

    #[test]
    fn irc_mention_leaves_unknown_nick() {
        let r = convert_irc_mentions("@unknown test", &StubIrcResolver);
        assert_eq!(r, "@unknown test");
    }

    #[test]
    fn irc_mention_at_end_of_string() {
        let r = convert_irc_mentions("hey @alice", &StubIrcResolver);
        assert_eq!(r, "hey <@111>");
    }

    #[test]
    fn irc_no_mention_bare_at() {
        let r = convert_irc_mentions("email@ test", &StubIrcResolver);
        assert_eq!(r, "email@ test");
    }

    #[test]
    fn irc_mention_at_end() {
        let r = convert_irc_mentions("test @", &MatchAllIrcResolver);
        assert_eq!(r, "test @");
    }

    #[test]
    fn irc_mention_at_followed_by_space() {
        let r = convert_irc_mentions("@ space", &MatchAllIrcResolver);
        assert_eq!(r, "@ space");
    }

    #[test]
    fn irc_mention_preserves_multibyte_utf8() {
        let r = convert_irc_mentions("café @alice résumé", &StubIrcResolver);
        assert_eq!(r, "café <@111> résumé");
    }

    #[test]
    fn irc_mention_preserves_emoji() {
        let r = convert_irc_mentions("hello @alice 🎉🌍", &StubIrcResolver);
        assert_eq!(r, "hello <@111> 🎉🌍");
    }

    #[test]
    fn irc_mention_preserves_cjk() {
        let r = convert_irc_mentions("こんにちは @alice 世界", &StubIrcResolver);
        assert_eq!(r, "こんにちは <@111> 世界");
    }

    #[test]
    fn irc_mention_multiple_in_one_message() {
        let r = convert_irc_mentions("@alice and @alice again", &StubIrcResolver);
        assert_eq!(r, "<@111> and <@111> again");
    }

    #[test]
    fn irc_mention_adjacent_at_not_resolved() {
        // Second @ is mid-word (preceded by 'e'), not a mention boundary.
        let r = convert_irc_mentions("@alice@alice", &StubIrcResolver);
        assert_eq!(r, "<@111>@alice");
    }

    #[test]
    fn irc_mention_at_start_known() {
        let r = convert_irc_mentions("@alice says hi", &StubIrcResolver);
        assert_eq!(r, "<@111> says hi");
    }

    #[test]
    fn irc_mention_double_at_not_resolved() {
        // Second @ is preceded by @, not a word boundary.
        let r = convert_irc_mentions("@@alice", &StubIrcResolver);
        assert_eq!(r, "@@alice");
    }

    #[test]
    fn irc_mention_empty_text() {
        let r = convert_irc_mentions("", &MatchAllIrcResolver);
        assert_eq!(r, "");
    }

    #[test]
    fn irc_mention_just_at() {
        let r = convert_irc_mentions("@", &MatchAllIrcResolver);
        assert_eq!(r, "@");
    }

    #[test]
    fn irc_mention_emoticon_not_resolved() {
        // @_@alice — the second @ is mid-word (preceded by _), not a boundary.
        let r = convert_irc_mentions("@_@alice says hi", &StubIrcResolver);
        assert_eq!(r, "@_@alice says hi");
    }

    #[test]
    fn irc_mention_after_open_paren() {
        // ( is a valid mention boundary.
        let r = convert_irc_mentions("(@alice)", &StubIrcResolver);
        assert_eq!(r, "(<@111>)");
    }

    #[test]
    fn irc_mention_space_separated_multiple() {
        // Space is a word boundary — both should resolve.
        let r = convert_irc_mentions("@alice @alice", &StubIrcResolver);
        assert_eq!(r, "<@111> <@111>");
    }

    #[test]
    fn irc_mention_at_followed_by_multibyte() {
        // é is not ASCII alphanumeric, so @ is treated as bare
        let r = convert_irc_mentions("@é test", &MatchAllIrcResolver);
        assert_eq!(r, "@é test");
    }

    #[test]
    fn irc_mention_nick_only_special_chars() {
        // Leading `-` is not a legal IRC nick start, so @-test stays literal.
        let r = convert_irc_mentions("@-test end", &MatchAllIrcResolver);
        assert_eq!(r, "@-test end");
    }

    // -- Ping-fix ------------------------------------------------------------

    #[test]
    fn ping_fix_inserts_zwsp() {
        assert_eq!(ping_fix_nick("alice"), "a\u{200B}lice");
    }

    #[test]
    fn ping_fix_single_char() {
        assert_eq!(ping_fix_nick("a"), "a\u{200B}");
    }

    #[test]
    fn ping_fix_empty() {
        assert_eq!(ping_fix_nick(""), "");
    }

    // -- Truncation ----------------------------------------------------------

    #[test]
    fn truncate_short_message() {
        let msg = "short";
        assert_eq!(truncate_for_discord(msg).as_ref(), "short");
    }

    #[test]
    fn truncate_long_message() {
        let msg: String = "a ".repeat(1100);
        let result = truncate_for_discord(&msg);
        assert!(result.chars().count() <= DISCORD_MAX_CHARS);
        assert!(result.ends_with(TRUNCATION_SUFFIX));
    }

    #[test]
    fn truncate_returns_borrowed_when_short() {
        let msg = "hello";
        assert!(matches!(truncate_for_discord(msg), Cow::Borrowed(_)));
    }

    #[test]
    fn truncate_exactly_2000_chars() {
        let msg: String = "a".repeat(2000);
        let result = truncate_for_discord(&msg);
        assert!(matches!(result, Cow::Borrowed(_)));
    }

    #[test]
    fn truncate_2001_chars() {
        let msg: String = "a".repeat(2001);
        let result = truncate_for_discord(&msg);
        assert!(result.ends_with(TRUNCATION_SUFFIX));
        assert!(result.chars().count() <= DISCORD_MAX_CHARS);
    }

    // -- Property tests ------------------------------------------------------

    use hegel::prelude::*;

    /// Generator for strings rich in IRC control codes.
    fn irc_control_strategy() -> impl PrintableGenerator<String> {
        let atoms = gs::sampled_from(vec![
            "\x02",
            "\x1d",
            "\x1f",
            "\x1e",
            "\x16",
            "\x03",
            "\x0f",
            "\x034",
            "\x034,5",
            "\x0312,13",
            "hello",
            "world",
            "@nick",
            " ",
            "\x7f",
            "\x01",
        ]);
        gs::vecs(atoms)
            .max_size(19)
            .map(|parts: Vec<&str>| parts.join(""))
    }

    /// Arbitrary Unicode text without `@` must pass through `convert_irc_mentions`
    /// completely unchanged.
    #[hegel::test]
    fn irc_mentions_no_at_sign_is_identity(tc: TestCase) {
        let text = tc.draw(gs::from_regex("[^@]{0,200}"));
        let result = convert_irc_mentions(&text, &MatchAllIrcResolver);
        assert_eq!(&result, &text, "text without @ must survive unchanged");
    }

    /// Text with frequent `@` signs must never corrupt surrounding Unicode.
    #[hegel::test]
    #[hegel::explicit_test_case(parts = vec!["<".to_string(), "@".to_string()])]
    fn irc_mentions_at_heavy_unicode_never_corrupts(tc: TestCase) {
        let parts = tc.draw(
            gs::vecs(hegel::one_of!(
                gs::just("@".to_string()),
                gs::from_regex("[a-zA-Z_]{1,8}").map(|s| format!("@{s}")),
                // arbitrary non-control Unicode
                crate::formatting::test_support::non_control_text(1, 20),
            ))
            .min_size(1)
            .max_size(10),
        );
        let text = parts.join("");
        let result = convert_irc_mentions(&text, &StubIrcResolver);
        for ch in text.chars() {
            if !ch.is_ascii_alphanumeric() && ch != '@' {
                assert!(
                    result.contains(ch),
                    "character {ch:?} (U+{:04X}) was lost from output.\n  input:  {text:?}\n  output: {result:?}",
                    ch as u32
                );
            }
        }
    }

    /// With a resolve-all resolver, `@nick` at word boundaries must be
    /// converted to `<@42>`.  Mid-word `@` must pass through unchanged.
    #[hegel::test]
    fn irc_mentions_boundary_resolved_when_resolver_matches(tc: TestCase) {
        let parts = tc.draw(
            gs::vecs(hegel::one_of!(
                // Space-separated @mention (word boundary)
                gs::from_regex("[a-zA-Z0-9]{1,10}").map(|s| format!(" @{s}")),
                // Plain text without @ or angle brackets
                gs::from_regex("[^@<>]{1,15}"),
                // Bare @ that won't start a mention
                gs::just(" @ ".to_string()),
            ))
            .min_size(1)
            .max_size(8),
        );
        let text = parts.join("").trim().to_string();
        if text.is_empty() {
            return;
        }
        let result = convert_irc_mentions(&text, &MatchAllIrcResolver);
        // The output must be valid — no unclosed <@ tokens.
        let open_count = result.matches("<@").count();
        let close_after_mention = result.matches("<@42>").count();
        assert!(
            open_count == close_after_mention,
            "mismatched <@...> tokens in output: {result:?}\n  input: {text:?}"
        );
    }

    #[hegel::test]
    fn irc_control_roundtrip_never_panics(tc: TestCase) {
        let text = tc.draw(irc_control_strategy());
        let result = irc_to_discord_formatting(&text);
        assert!(!result.chars().any(|c| matches!(
            c,
            '\x02' | '\x1d' | '\x1f' | '\x1e' | '\x16' | '\x03' | '\x0f'
        )));
        assert!(!result.chars().any(char::is_control));
    }

    /// `irc_to_discord_formatting` on full Unicode input: control chars
    /// must be stripped, all other text must survive intact.
    #[hegel::test]
    fn irc_to_discord_preserves_unicode_text(tc: TestCase) {
        let text = tc.draw(crate::formatting::test_support::non_control_text(0, 200));
        let result = irc_to_discord_formatting(&text);
        assert_eq!(
            &result, &text,
            "text without control characters must pass through unchanged"
        );
    }

    /// `irc_to_discord_formatting` must strip all control characters and
    /// preserve all non-control, non-digit-after-color characters.
    #[hegel::test]
    fn irc_to_discord_strips_controls_keeps_text(tc: TestCase) {
        let parts = tc.draw(
            gs::vecs(hegel::one_of!(
                gs::from_regex("[a-zA-Z\u{00C0}-\u{024F}\u{4E00}-\u{4E10} ,.!?]{1,20}"),
                gs::just("\x02".to_string()),
                gs::just("\x1d".to_string()),
                gs::just("\x1f".to_string()),
                gs::just("\x03 ".to_string()),
                gs::just("\x0f".to_string()),
            ))
            .min_size(1)
            .max_size(10),
        );
        let text = parts.join("");
        let result = irc_to_discord_formatting(&text);
        assert!(
            !result.chars().any(char::is_control),
            "control characters must be stripped.\n  input:  {text:?}\n  output: {result:?}"
        );
        for ch in text.chars() {
            if !ch.is_control() {
                assert!(
                    result.contains(ch),
                    "non-control char {ch:?} was lost.\n  input:  {text:?}\n  output: {result:?}"
                );
            }
        }
    }

    #[hegel::test]
    fn truncate_respects_limit(tc: TestCase) {
        let text = tc.draw(gs::from_regex(".{0,5000}"));
        let result = truncate_for_discord(&text);
        assert!(result.chars().count() <= DISCORD_MAX_CHARS);
    }

    /// An input of N ASCII chars with no spaces and no emoji must always
    /// be truncated to exactly `DISCORD_MAX_CHARS` chars (body +
    /// truncation suffix) when N > `DISCORD_MAX_CHARS`.  Catches
    /// off-by-one mutations of the grapheme loop's break condition.
    #[hegel::test]
    fn truncate_ascii_no_spaces_fills_the_limit(tc: TestCase) {
        let n = tc.draw(
            gs::integers::<usize>()
                .min_value(DISCORD_MAX_CHARS + 1)
                .max_value(4999),
        );
        let text = "a".repeat(n);
        let result = truncate_for_discord(&text);
        assert!(
            result.chars().count() == DISCORD_MAX_CHARS,
            "input of {} ASCII chars with no spaces must truncate to \
             exactly {} chars, got {}",
            n,
            DISCORD_MAX_CHARS,
            result.chars().count()
        );
    }

    /// Truncation must not split an extended grapheme cluster.  Use
    /// a no-spaces adversarial strategy so truncation can't fall back
    /// to a word boundary — the cut must actually land in the
    /// grapheme-heavy region.
    #[hegel::test]
    fn truncate_preserves_grapheme_clusters(tc: TestCase) {
        let text = tc.draw(crate::formatting::test_support::adversarial_unicode_no_spaces(600));
        use unicode_segmentation::UnicodeSegmentation;
        let result = truncate_for_discord(&text);
        // Every grapheme cluster in the output must be a complete
        // grapheme cluster in the original input.  In practice we
        // check that the set of graphemes in the output is a prefix-
        // subset of the input's graphemes (ignoring the trailing
        // truncation suffix, which we strip if present).
        let input_graphemes: Vec<&str> = text.graphemes(true).collect();
        let output = result.as_ref();
        // Strip the truncation suffix before comparison, if present.
        let body = output
            .strip_suffix("\u{2026} [truncated]")
            .unwrap_or(output);
        let output_graphemes: Vec<&str> = body.graphemes(true).collect();
        for (i, g) in output_graphemes.iter().enumerate() {
            assert_eq!(
                *g, input_graphemes[i],
                "grapheme cluster at output position {i} was split; \
                 input: {text:?}, output: {body:?}"
            );
        }
    }

    #[hegel::test]
    fn ping_fix_preserves_content(tc: TestCase) {
        let nick = tc.draw(gs::from_regex("[a-zA-Z0-9_]{1,30}"));
        let fixed = ping_fix_nick(&nick);
        let without_zwsp: String = fixed.replace('\u{200B}', "");
        assert_eq!(without_zwsp, nick);
    }

    /// `@` followed by ANY nick built from valid IRC nick characters
    /// (leading char alphanumeric, as the boundary check requires)
    /// resolves as a mention consuming the entire nick — every special
    /// character (`_ - [ ] \ ^ { } |` and the backtick) included.
    #[hegel::test]
    fn irc_mention_any_valid_nick_resolves(tc: TestCase) {
        let first = tc.draw(gs::from_regex("[a-zA-Z0-9]"));
        let rest = tc.draw(gs::from_regex("[a-zA-Z0-9_\\-\\[\\]\\\\^{}|`]{0,15}"));
        let input = format!("@{first}{rest} end");
        let result = convert_irc_mentions(&input, &MatchAllIrcResolver);
        assert_eq!(result, "<@42> end");
    }

    // --- convert_nick_colon_mention ---

    #[test]
    fn nick_colon_converts_known_nick() {
        let r = StubIrcResolver;
        assert_eq!(
            convert_nick_colon_mention("alice: hello", &r),
            "<@111>: hello"
        );
    }

    #[test]
    fn nick_colon_case_insensitive() {
        let r = StubIrcResolver;
        assert_eq!(
            convert_nick_colon_mention("Alice: hello", &r),
            "<@111>: hello"
        );
    }

    #[test]
    fn nick_colon_unknown_nick_unchanged() {
        let r = StubIrcResolver;
        assert_eq!(
            convert_nick_colon_mention("unknown: hello", &r),
            "unknown: hello"
        );
    }

    #[test]
    fn nick_colon_no_colon_unchanged() {
        let r = StubIrcResolver;
        assert_eq!(
            convert_nick_colon_mention("just a message", &r),
            "just a message"
        );
    }

    #[test]
    fn nick_colon_mid_sentence_not_matched() {
        let r = StubIrcResolver;
        assert_eq!(
            convert_nick_colon_mention("hey alice: check this", &r),
            "hey alice: check this"
        );
    }

    #[test]
    fn nick_colon_leading_whitespace_not_matched() {
        // Leading whitespace means it's not at the very start — skip.
        let r = StubIrcResolver;
        assert_eq!(
            convert_nick_colon_mention("  alice: hello", &r),
            "  alice: hello"
        );
    }

    #[test]
    fn nick_colon_without_space_after_not_matched() {
        // "alice:hello" (no space) should not match.
        let r = StubIrcResolver;
        assert_eq!(convert_nick_colon_mention("alice:hello", &r), "alice:hello");
    }

    #[test]
    fn nick_colon_empty_nick_not_matched() {
        // ": hello" has an empty nick — should not match.
        let r = StubIrcResolver;
        assert_eq!(convert_nick_colon_mention(": hello", &r), ": hello");
    }

    #[test]
    fn nick_colon_url_not_matched() {
        let r = StubIrcResolver;
        assert_eq!(
            convert_nick_colon_mention("https://example.com", &r),
            "https://example.com"
        );
    }

    #[test]
    fn nick_colon_empty_nick_never_queries_resolver() {
        assert_eq!(
            convert_nick_colon_mention(": hello", &MatchAllIrcResolver),
            ": hello"
        );
    }

    #[test]
    fn color_stripper_preserves_commas_after_reset_or_no_bg_digits() {
        assert_eq!(
            irc_to_discord_formatting("\x034red\x03, normal"),
            "red, normal"
        );
        assert_eq!(irc_to_discord_formatting("\x034red\x03,123"), "red,123");
        assert_eq!(irc_to_discord_formatting("\x034, hello"), ", hello");
        assert_eq!(irc_to_discord_formatting("\x034,12hello"), "hello");
    }

    #[test]
    fn reverse_overlapping_italic_does_not_cancel_italic() {
        assert_eq!(
            irc_to_discord_formatting("\x1ditalic \x16reverse\x16 italic\x1d"),
            "*italic reverse italic*"
        );
    }

    #[test]
    fn irc_mentions_leading_underscore_brackets_and_angle_brackets() {
        struct SpecialResolver;
        impl IrcMentionResolver for SpecialResolver {
            fn resolve_nick(&self, nick: &str) -> Option<String> {
                match nick.to_lowercase().as_str() {
                    "alice" => Some("111".to_string()),
                    "_alice" => Some("222".to_string()),
                    "[bot]" => Some("333".to_string()),
                    _ => None,
                }
            }
        }

        assert_eq!(
            convert_irc_mentions("hi @_alice and @[bot]", &SpecialResolver),
            "hi <@222> and <@333>"
        );
        assert_eq!(
            convert_irc_mentions("[@alice] {@alice}", &SpecialResolver),
            "[<@111>] {<@111>}"
        );
        assert_eq!(
            convert_irc_mentions("<@alice>", &SpecialResolver),
            "<@alice>"
        );
    }

    #[test]
    fn truncate_for_discord_leading_space_and_exact_word_boundary() {
        let leading = format!(" {}", "a".repeat(2000));
        let out = truncate_for_discord(&leading);
        assert!(out.chars().count() <= DISCORD_MAX_CHARS);
        assert!(
            out.len() > TRUNCATION_SUFFIX.len() + 100,
            "leading space must not drop all content: {out:?}"
        );

        let exact = format!("hi {} {}", "a".repeat(1984), "b".repeat(50));
        let out2 = truncate_for_discord(&exact);
        assert!(out2.chars().count() <= DISCORD_MAX_CHARS);
        assert!(
            out2.contains(&"a".repeat(100)),
            "exact word boundary at limit must keep the word: {out2:?}"
        );
    }

    #[test]
    fn irc_underline_followed_by_strikethrough_inserts_no_zwsp() {
        assert_eq!(
            irc_to_discord_formatting("\x1fa\x1f\x1eb\x1e"),
            "__a__~~b~~"
        );
    }

    #[test]
    fn truncate_multibyte_under_char_limit_over_byte_limit_is_borrowed() {
        // 1500 '€' chars = 4500 bytes (> 2000 bytes) but only 1500 chars (<= 2000 chars).
        let text = "€".repeat(1500);
        let out = truncate_for_discord(&text);
        assert_eq!(out.as_ref(), text);
    }

    #[test]
    fn truncate_splits_at_interior_word_boundary_when_word_crosses_limit() {
        let text = format!("hello {}", "x".repeat(2000));
        let out = truncate_for_discord(&text);
        assert_eq!(out.as_ref(), format!("hello{TRUNCATION_SUFFIX}"));
    }
}
