/// Presence status of a Discord user, translated from serenity's `OnlineStatus`.
///
/// `OnlineStatus` is `#[non_exhaustive]`; any unrecognised variant maps to
/// [`DiscordPresence::Offline`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscordPresence {
    Online,
    Idle,
    DoNotDisturb,
    /// Covers `Offline`, `Invisible`, and any future unknown variants.
    Offline,
}

impl DiscordPresence {
    /// Returns `true` for any presence that should be represented on IRC
    /// (online, idle, do-not-disturb).  Returns `false` only for `Offline`,
    /// which is used to exclude members from the initial burst and from cache
    /// snapshots on config reload.
    #[must_use]
    pub(crate) fn is_non_offline(self) -> bool {
        self != Self::Offline
    }
}

/// A snapshot of a single guild member, used to populate the IRC burst.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberInfo {
    pub user_id: u64,
    /// Discord username (the unique `@handle`).
    pub username: String,
    /// Display name resolved as: guild nickname → global display name → username.
    pub display_name: String,
    pub presence: DiscordPresence,
}

/// Protocol-agnostic events emitted by the Discord connection module to the
/// processing task over an `mpsc` channel.
#[derive(Debug, Clone, PartialEq)]
pub enum DiscordEvent {
    /// A message was received in a bridged channel and passed self-message
    /// filtering.
    MessageReceived {
        channel_id: u64,
        author_id: u64,
        author_name: String,
        /// Display name (guild nick → global name → username).
        author_display_name: String,
        content: String,
        /// CDN URLs of any attachments, in order.
        attachments: Vec<String>,
        /// Discord-side creation timestamp (from `msg.timestamp`).  Used to
        /// emit the `IRCv3` `@time=` server-time tag on the relayed `PRIVMSG`.
        /// `None` if `jiff` cannot represent it; the tag is then omitted.
        timestamp: Option<jiff::Timestamp>,
    },
    /// A user's presence changed.
    PresenceUpdated {
        user_id: u64,
        guild_id: u64,
        presence: DiscordPresence,
        /// Discord username from the presence payload.  `None` if the
        /// payload carried no user fields beyond the ID.
        username: Option<String>,
        /// Display name resolved from the presence payload (guild nick →
        /// global name → username).  `None` if the presence payload carried
        /// no user fields beyond the ID.
        display_name: Option<String>,
    },
    /// A new member joined a guild that has at least one bridged channel.
    MemberAdded {
        user_id: u64,
        guild_id: u64,
        display_name: String,
    },
    /// A member left or was removed from a guild.
    MemberRemoved { user_id: u64, guild_id: u64 },
    /// A DM was received by the bridge bot (no guild context).
    DmReceived {
        author_id: u64,
        author_name: String,
        content: String,
        /// If this DM is a reply, the content of the referenced message.
        /// The Discord handler fetches the referenced message and includes
        /// its content so the bridge can parse the `**[nick]**` prefix to
        /// determine the target IRC user.
        referenced_content: Option<String>,
        /// Discord-side creation timestamp.  Emitted as the `IRCv3` `@time=`
        /// tag when the DM is relayed as an IRC `PRIVMSG`.  `None` if `jiff`
        /// cannot represent it; the tag is then omitted.
        timestamp: Option<jiff::Timestamp>,
    },
    /// Initial member snapshot delivered once per guild after `guild_create`.
    /// Used to populate the IRC burst and mention resolution lookup tables.
    MemberSnapshot {
        guild_id: u64,
        members: Vec<MemberInfo>,
        /// Discord channel IDs in this guild that have a `[[bridge]]` entry.
        /// Supplied so the bridge loop can derive the IRC channel list for this
        /// guild without needing direct access to the Discord cache.
        channel_ids: Vec<u64>,
        /// Discord channel ID → channel name, for mention resolution.
        channel_names: std::collections::HashMap<u64, String>,
        /// Discord role ID → role name, for mention resolution.
        role_names: std::collections::HashMap<u64, String>,
        /// The bridge bot's Discord user ID.  Its pseudoclient joins all
        /// bridged channels eagerly to ensure the bridge server has S2S
        /// presence for IRC→Discord message routing.
        bot_user_id: u64,
    },
}

/// Commands sent to the Discord connection module by the bridging layer.
#[derive(Clone, PartialEq, Eq)]
pub enum DiscordCommand {
    /// Send a message to a Discord channel on behalf of an IRC user.
    SendMessage {
        channel_id: u64,
        /// If present, deliver via this webhook URL; otherwise fall back to
        /// plain `channel.send()`.
        webhook_url: Option<String>,
        /// IRC nick of the sender. The send layer enforces the 2–32 char
        /// Discord webhook username constraint.
        sender_nick: String,
        text: String,
    },
    /// Send a DM to a Discord user on behalf of an IRC user.
    SendDm {
        /// Discord user ID of the recipient.
        recipient_user_id: u64,
        /// Formatted message text (includes `**[nick]**` prefix).
        text: String,
    },
    /// Send a DM to a Discord user as the bridge bot itself (help/error messages).
    SendBotDm {
        /// Discord user ID of the recipient.
        recipient_user_id: u64,
        /// Plain text message from the bot.
        text: String,
    },
    /// Notify the Discord module that the bridge configuration has changed.
    ///
    /// The Discord module will update its routing tables and self-message
    /// filter, and will fetch a member snapshot for any newly added channels.
    ReloadBridges {
        /// Channel IDs to begin routing `MESSAGE_CREATE` events for.
        added_channel_ids: Vec<u64>,
        /// Channel IDs to stop routing `MESSAGE_CREATE` events for.
        removed_channel_ids: Vec<u64>,
        /// Webhook user IDs to add to the self-message filter.
        added_webhook_ids: Vec<u64>,
        /// Webhook user IDs to remove from the self-message filter.
        /// Only removed if no remaining bridge still uses the same webhook ID.
        removed_webhook_ids: Vec<u64>,
    },
}

impl std::fmt::Debug for DiscordCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SendMessage {
                channel_id,
                webhook_url,
                sender_nick,
                text,
            } => {
                let redacted = webhook_url.as_deref().map(|url| {
                    webhook_id_from_url(url).map_or_else(
                        || "<redacted>".to_string(),
                        |id| format!("<redacted webhook id={id}>"),
                    )
                });
                f.debug_struct("SendMessage")
                    .field("channel_id", channel_id)
                    .field("webhook_url", &redacted)
                    .field("sender_nick", sender_nick)
                    .field("text", text)
                    .finish()
            }
            Self::SendDm {
                recipient_user_id,
                text,
            } => f
                .debug_struct("SendDm")
                .field("recipient_user_id", recipient_user_id)
                .field("text", text)
                .finish(),
            Self::SendBotDm {
                recipient_user_id,
                text,
            } => f
                .debug_struct("SendBotDm")
                .field("recipient_user_id", recipient_user_id)
                .field("text", text)
                .finish(),
            Self::ReloadBridges {
                added_channel_ids,
                removed_channel_ids,
                added_webhook_ids,
                removed_webhook_ids,
            } => f
                .debug_struct("ReloadBridges")
                .field("added_channel_ids", added_channel_ids)
                .field("removed_channel_ids", removed_channel_ids)
                .field("added_webhook_ids", added_webhook_ids)
                .field("removed_webhook_ids", removed_webhook_ids)
                .finish(),
        }
    }
}

/// Parse a Discord webhook URL into its numeric ID and bearer token.
///
/// Supports `discord.com`, `canary.discord.com`, `ptb.discord.com`,
/// `discordapp.com`, `canary.discordapp.com`, and `ptb.discordapp.com`.
/// The URL must have the exact form `https://<host>/api/webhooks/<id>/<token>`
/// where `<id>` is a canonical non-zero decimal `u64` and `<token>` is a
/// non-empty URL-safe token (`[A-Za-z0-9._-]`) with no extra path segments,
/// query string, or whitespace.
#[must_use]
pub(crate) fn parse_webhook_url(url: &str) -> Option<(u64, &str)> {
    const PREFIXES: &[&str] = &[
        "https://discord.com/api/webhooks/",
        "https://canary.discord.com/api/webhooks/",
        "https://ptb.discord.com/api/webhooks/",
        "https://discordapp.com/api/webhooks/",
        "https://canary.discordapp.com/api/webhooks/",
        "https://ptb.discordapp.com/api/webhooks/",
    ];
    let path = PREFIXES.iter().find_map(|p| url.strip_prefix(p))?;
    let (id_str, token) = path.split_once('/')?;
    if id_str.is_empty() || id_str.starts_with('0') || !id_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if token.is_empty()
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return None;
    }
    let id = id_str.parse::<u64>().ok()?;
    Some((id, token))
}

/// Extract the numeric webhook ID from a Discord webhook URL.
///
/// The extracted ID equals `author.id` on `MESSAGE_CREATE` events originating
/// from that webhook, making it safe to store in the self-message filter set.
#[must_use]
pub(crate) fn webhook_id_from_url(url: &str) -> Option<u64> {
    parse_webhook_url(url).map(|(id, _)| id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::prelude::*;

    #[test]
    fn is_non_offline_covers_all_variants() {
        assert!(!DiscordPresence::Offline.is_non_offline());
        assert!(DiscordPresence::Online.is_non_offline());
        assert!(DiscordPresence::Idle.is_non_offline());
        assert!(DiscordPresence::DoNotDisturb.is_non_offline());
    }

    // --- webhook_id_from_url ---

    #[test]
    fn webhook_id_standard_url() {
        assert_eq!(
            webhook_id_from_url("https://discord.com/api/webhooks/123456789012345678/sometoken"),
            Some(123_456_789_012_345_678_u64)
        );
    }

    #[test]
    fn webhook_id_canary_url() {
        assert_eq!(
            webhook_id_from_url("https://canary.discord.com/api/webhooks/987654321098765432/tok"),
            Some(987_654_321_098_765_432_u64)
        );
    }

    #[test]
    fn webhook_id_ptb_url() {
        assert_eq!(
            webhook_id_from_url("https://ptb.discord.com/api/webhooks/111222333444555666/tok"),
            Some(111_222_333_444_555_666_u64)
        );
    }

    #[test]
    fn webhook_id_wrong_host_returns_none() {
        assert_eq!(
            webhook_id_from_url("https://example.com/api/webhooks/123/token"),
            None
        );
    }

    #[test]
    fn webhook_id_non_numeric_id_returns_none() {
        assert_eq!(
            webhook_id_from_url("https://discord.com/api/webhooks/notanumber/token"),
            None
        );
    }

    #[test]
    fn webhook_id_url_without_token_segment_rejected() {
        // A Discord webhook URL is only complete with <id>/<token>; a URL
        // with just the id is unusable for sending.
        assert_eq!(
            webhook_id_from_url("https://discord.com/api/webhooks/123456789012345678"),
            None
        );
    }

    #[test]
    fn webhook_id_url_with_empty_token_rejected() {
        assert_eq!(
            webhook_id_from_url("https://discord.com/api/webhooks/123456789012345678/"),
            None
        );
    }

    #[test]
    fn webhook_id_legacy_discordapp_url() {
        assert_eq!(
            webhook_id_from_url("https://discordapp.com/api/webhooks/555/token"),
            Some(555_u64)
        );
    }

    #[test]
    fn webhook_id_http_scheme_rejected() {
        assert_eq!(
            webhook_id_from_url("http://discord.com/api/webhooks/123/token"),
            None
        );
    }

    #[hegel::test]
    fn webhook_id_roundtrips(tc: TestCase) {
        let id = tc.draw(gs::integers::<u64>().min_value(1));
        let url = format!("https://discord.com/api/webhooks/{id}/sometoken");
        assert_eq!(webhook_id_from_url(&url), Some(id));
    }

    #[test]
    fn webhook_url_rejects_zero_plus_extra_segments_and_whitespace() {
        for bad in [
            "https://discord.com/api/webhooks/0/token",
            "https://discord.com/api/webhooks/+123/token",
            "https://discord.com/api/webhooks/0123/token",
            "https://discord.com/api/webhooks/123/token/extra",
            "https://discord.com/api/webhooks/123/token?wait=true",
            "https://discord.com/api/webhooks/123/ ",
            "https://discord.com/api/webhooks/123/tok\r\n",
        ] {
            assert_eq!(
                webhook_id_from_url(bad),
                None,
                "malformed webhook URL must be rejected: {bad:?}"
            );
        }
    }

    #[test]
    fn discord_command_debug_redacts_webhook_url() {
        let cmd = DiscordCommand::SendMessage {
            channel_id: 1,
            webhook_url: Some("https://discord.com/api/webhooks/123/TOP_SECRET_TOK".into()),
            sender_nick: "alice".into(),
            text: "hi".into(),
        };
        let dbg = format!("{cmd:?}");
        assert!(
            !dbg.contains("TOP_SECRET_TOK"),
            "Debug must redact webhook token: {dbg}"
        );
        assert!(
            dbg.contains("<redacted webhook id=123>") && dbg.contains("SendMessage"),
            "Debug must format command with redacted placeholder: {dbg}"
        );
    }
}
