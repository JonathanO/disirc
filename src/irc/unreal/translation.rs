use jiff::Timestamp;

use super::irc_message::{IrcCommand, IrcMessage, SjoinParams, UidParams};
use crate::irc::types::{S2SCommand, S2SEvent};

/// Parse the `@time=` message tag value into a `Timestamp`.
///
/// Returns `None` if the tag is absent, malformed, or out of range.
fn parse_time_tag(tags: &[(String, Option<String>)]) -> Option<Timestamp> {
    tags.iter()
        .rfind(|(k, _)| k == "time")
        .and_then(|(_, v)| v.as_deref())
        .and_then(|s| s.parse::<Timestamp>().ok())
}

/// Return the message source prefix when present and non-empty.
///
/// Logs a warning and returns `None` when a command that requires a source
/// arrives without one.
fn require_prefix<'a>(msg: &'a IrcMessage, command: &'static str) -> Option<&'a str> {
    match msg.prefix.as_deref() {
        Some(p) if !p.is_empty() => Some(p),
        _ => {
            tracing::warn!(
                command,
                "ignoring inbound IRC command with missing source prefix"
            );
            None
        }
    }
}

/// Translate an inbound `IrcMessage` into an `S2SEvent`.
///
/// Returns `None` for messages that are handled internally by the connection
/// loop (PING/PONG, handshake commands) or are unknown / safely ignorable.
///
/// PING must be handled by the caller (which sends PONG) before this is called;
/// this function returns `None` for PING.
///
/// `ERROR` messages must be handled specially by the caller (they trigger a
/// link-down transition); this function returns `None` for them.
pub(crate) fn translate_inbound(msg: &IrcMessage) -> Option<S2SEvent> {
    let prefix = msg.prefix.as_deref().unwrap_or("");

    match &msg.command {
        IrcCommand::Uid(p) => {
            let src = require_prefix(msg, "UID")?;
            // The prefix is normally the introducing server's 3-char SID, but
            // remote servers may send a server name containing '.'. In that
            // case, extract the 3-char SID from the UID itself. Guard byte
            // slicing with `.get(..3)` so multibyte prefixes never panic.
            let server_sid = if src.contains('.') {
                p.uid.get(..3).unwrap_or(src)
            } else {
                src.get(..3).unwrap_or(src)
            }
            .to_owned();
            let host = if p.vhost != "*" {
                p.vhost.clone()
            } else if p.cloaked_host != "*" {
                p.cloaked_host.clone()
            } else {
                p.host.clone()
            };
            Some(S2SEvent::UserIntroduced {
                uid: p.uid.clone(),
                nick: p.nick.clone(),
                ident: p.ident.clone(),
                host,
                server_sid,
                realname: p.realname.clone(),
            })
        }

        IrcCommand::Nick { new_nick, .. } => {
            let src = require_prefix(msg, "NICK")?;
            Some(S2SEvent::UserNickChanged {
                uid: src.to_owned(),
                new_nick: new_nick.clone(),
            })
        }

        IrcCommand::Quit { reason } => {
            let src = require_prefix(msg, "QUIT")?;
            Some(S2SEvent::UserQuit {
                uid: src.to_owned(),
                reason: reason.clone(),
            })
        }

        IrcCommand::Sid { name, sid, .. } => Some(S2SEvent::ServerIntroduced {
            sid: sid.clone(),
            name: name.clone(),
        }),

        IrcCommand::Sjoin(p) => Some(S2SEvent::ChannelBurst {
            channel: p.channel.clone(),
            ts: p.timestamp,
        }),

        IrcCommand::Part { channel, reason } => {
            let src = require_prefix(msg, "PART")?;
            Some(S2SEvent::UserParted {
                uid: src.to_owned(),
                channel: channel.clone(),
                reason: reason.clone(),
            })
        }

        IrcCommand::Kill { target, reason } => Some(S2SEvent::UserKilled {
            uid: target.clone(),
            reason: reason.clone(),
        }),

        IrcCommand::Kick {
            channel,
            target,
            reason,
        } => Some(S2SEvent::UserKicked {
            uid: target.clone(),
            channel: channel.clone(),
            by_uid: prefix.to_owned(),
            reason: reason.clone().unwrap_or_default(),
        }),

        IrcCommand::Privmsg { target, text } => {
            let src = require_prefix(msg, "PRIVMSG")?;
            Some(S2SEvent::MessageReceived {
                from_uid: src.to_owned(),
                target: target.clone(),
                text: text.clone(),
                timestamp: parse_time_tag(&msg.tags),
            })
        }

        IrcCommand::Notice { target, text } => {
            let src = require_prefix(msg, "NOTICE")?;
            Some(S2SEvent::NoticeReceived {
                from_uid: src.to_owned(),
                target: target.clone(),
                text: text.clone(),
            })
        }

        IrcCommand::Away { reason } => {
            let src = require_prefix(msg, "AWAY")?;
            if let Some(r) = reason {
                Some(S2SEvent::AwaySet {
                    uid: src.to_owned(),
                    reason: r.clone(),
                })
            } else {
                Some(S2SEvent::AwayCleared {
                    uid: src.to_owned(),
                })
            }
        }

        IrcCommand::Svsnick {
            target_uid,
            new_nick,
            ..
        } => Some(S2SEvent::NickForced {
            uid: target_uid.clone(),
            new_nick: new_nick.clone(),
        }),

        IrcCommand::Eos => Some(S2SEvent::BurstComplete),

        // SQUIT is not a typed variant; handle it from the Raw fallthrough.
        IrcCommand::Raw { command, params } if command.eq_ignore_ascii_case("SQUIT") => {
            let target = params.first()?;
            let reason = if params.len() >= 2 {
                params.last().cloned().unwrap_or_default()
            } else {
                String::new()
            };
            Some(S2SEvent::ServerQuit {
                sid: target.clone(),
                reason,
            })
        }

        // Handled internally by the connection loop before reaching here;
        // silently return None without logging.
        IrcCommand::Ping { .. }
        | IrcCommand::Pong { .. }
        | IrcCommand::Pass { .. }
        | IrcCommand::Server { .. }
        | IrcCommand::Protoctl { .. }
        // ERROR is handled by the connection loop and triggers LinkDown.
        | IrcCommand::Error { .. } => None,

        // Any command not covered above is unknown. Emit a trace log so it
        // can be inspected when diagnosing unexpected uplink behaviour, but
        // do not treat it as an error — live networks send many S2S commands
        // (MODE, TOPIC, TKL, NETINFO, …) that don't map to an S2SEvent.
        IrcCommand::Raw { command, .. } => {
            tracing::debug!(command, "Unrecognised inbound command — ignored");
            None
        }
    }
}

/// Fixed wire values applied to all pseudoclient UID introductions.
const HOP_COUNT: u32 = 1;
const SERVICESTAMP: &str = "0";
const UMODES: &str = "+i";
const VIRTHOST: &str = "*";
const CLOAKEDHOST: &str = "*";
const IP: &str = "*";

/// Translate an outbound `S2SCommand` into an `IrcMessage`.
///
/// - `our_sid`: the SID configured for this bridge server.
/// - `mtags_active`: whether `@time=` tags should be emitted on `SendMessage`.
/// - `now_ts`: the current Unix timestamp (seconds), used for user introductions.
pub(crate) fn translate_outbound(
    cmd: &S2SCommand,
    our_sid: &str,
    mtags_active: bool,
    now_ts: u64,
) -> IrcMessage {
    match cmd {
        S2SCommand::IntroduceUser {
            uid,
            nick,
            ident,
            host,
            realname,
        } => IrcMessage {
            tags: vec![],
            prefix: Some(our_sid.to_owned()),
            command: IrcCommand::Uid(UidParams {
                nick: nick.clone(),
                hop_count: HOP_COUNT,
                timestamp: now_ts,
                ident: ident.clone(),
                host: host.clone(),
                uid: uid.clone(),
                services_stamp: SERVICESTAMP.to_owned(),
                umodes: UMODES.to_owned(),
                vhost: VIRTHOST.to_owned(),
                cloaked_host: CLOAKEDHOST.to_owned(),
                ip: IP.to_owned(),
                realname: realname.clone(),
            }),
        },

        S2SCommand::JoinChannel { uid, channel, ts } => IrcMessage {
            tags: vec![],
            prefix: Some(our_sid.to_owned()),
            command: IrcCommand::Sjoin(SjoinParams {
                timestamp: *ts,
                channel: channel.clone(),
                modes: "+".to_owned(),
                members: vec![uid.clone()],
            }),
        },

        S2SCommand::QuitUser { uid, reason } => IrcMessage {
            tags: vec![],
            prefix: Some(uid.clone()),
            command: IrcCommand::Quit {
                reason: reason.clone(),
            },
        },

        S2SCommand::PartChannel {
            uid,
            channel,
            reason,
        } => IrcMessage {
            tags: vec![],
            prefix: Some(uid.clone()),
            command: IrcCommand::Part {
                channel: channel.clone(),
                reason: reason.clone(),
            },
        },

        S2SCommand::SendMessage {
            from_uid,
            target,
            text,
            timestamp,
        } => {
            let tags = if mtags_active {
                timestamp
                    .map(|t| {
                        vec![(
                            "time".to_owned(),
                            // Spec 05: `YYYY-MM-DDTHH:MM:SS.mmmZ`. The `.3`
                            // precision truncates to milliseconds.
                            Some(format!("{t:.3}")),
                        )]
                    })
                    .unwrap_or_default()
            } else {
                vec![]
            };
            IrcMessage {
                tags,
                prefix: Some(from_uid.clone()),
                command: IrcCommand::Privmsg {
                    target: target.clone(),
                    text: text.clone(),
                },
            }
        }

        S2SCommand::ChangeNick { uid, new_nick } => IrcMessage {
            tags: vec![],
            prefix: Some(uid.clone()),
            command: IrcCommand::Nick {
                new_nick: new_nick.clone(),
                timestamp: now_ts,
            },
        },

        S2SCommand::SetAway { uid, reason } => IrcMessage {
            tags: vec![],
            prefix: Some(uid.clone()),
            command: IrcCommand::Away {
                reason: Some(reason.clone()),
            },
        },

        S2SCommand::ClearAway { uid } => IrcMessage {
            tags: vec![],
            prefix: Some(uid.clone()),
            command: IrcCommand::Away { reason: None },
        },

        S2SCommand::BurstComplete => IrcMessage {
            tags: vec![],
            prefix: Some(our_sid.to_owned()),
            command: IrcCommand::Eos,
        },
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::irc::unreal::irc_message::{IrcCommand, IrcMessage, SjoinParams, UidParams};

    const SID: &str = "ABC";
    const UID: &str = "ABC000001";

    fn uid_params() -> UidParams {
        UidParams {
            nick: "Alice".into(),
            hop_count: 1,
            timestamp: 1_700_000_000,
            ident: "alice".into(),
            host: "discord.invalid".into(),
            uid: UID.into(),
            services_stamp: "0".into(),
            umodes: "+i".into(),
            vhost: "*".into(),
            cloaked_host: "*".into(),
            ip: "*".into(),
            realname: "Alice Smith".into(),
        }
    }

    fn uid_msg(p: UidParams) -> IrcMessage {
        IrcMessage {
            tags: vec![],
            prefix: Some(SID.into()),
            command: IrcCommand::Uid(p),
        }
    }

    // -----------------------------------------------------------------------
    // translate_inbound — UID
    // -----------------------------------------------------------------------

    #[test]
    fn inbound_uid_produces_user_introduced() {
        let event = translate_inbound(&uid_msg(uid_params())).unwrap();
        assert_eq!(
            event,
            S2SEvent::UserIntroduced {
                uid: UID.into(),
                nick: "Alice".into(),
                ident: "alice".into(),
                host: "discord.invalid".into(),
                server_sid: SID.into(),
                realname: "Alice Smith".into(),
            }
        );
    }

    #[test]
    fn inbound_uid_extracts_server_sid_from_prefix() {
        let msg = IrcMessage {
            tags: vec![],
            prefix: Some("XYZ".into()),
            command: IrcCommand::Uid(uid_params()),
        };
        let S2SEvent::UserIntroduced { server_sid, .. } = translate_inbound(&msg).unwrap() else {
            panic!()
        };
        assert_eq!(server_sid, "XYZ");
    }

    #[test]
    fn inbound_uid_server_sid_is_first_three_chars_of_long_prefix() {
        // A real UID prefix is 9 chars (e.g. "XYZ123ABC"). server_sid must be
        // the 3-char SID portion only, not the full prefix.
        let msg = IrcMessage {
            tags: vec![],
            prefix: Some("XYZ123ABC".into()),
            command: IrcCommand::Uid(uid_params()),
        };
        let S2SEvent::UserIntroduced { server_sid, .. } = translate_inbound(&msg).unwrap() else {
            panic!()
        };
        assert_eq!(server_sid, "XYZ");
    }

    // -----------------------------------------------------------------------
    // translate_inbound — NICK
    // -----------------------------------------------------------------------

    #[test]
    fn inbound_nick_produces_user_nick_changed() {
        let msg = IrcMessage {
            tags: vec![],
            prefix: Some(UID.into()),
            command: IrcCommand::Nick {
                new_nick: "Bob".into(),
                timestamp: 1_700_000_001,
            },
        };
        assert_eq!(
            translate_inbound(&msg).unwrap(),
            S2SEvent::UserNickChanged {
                uid: UID.into(),
                new_nick: "Bob".into()
            }
        );
    }

    // -----------------------------------------------------------------------
    // translate_inbound — QUIT
    // -----------------------------------------------------------------------

    #[test]
    fn inbound_quit_produces_user_quit() {
        let msg = IrcMessage {
            tags: vec![],
            prefix: Some(UID.into()),
            command: IrcCommand::Quit {
                reason: "Leaving".into(),
            },
        };
        assert_eq!(
            translate_inbound(&msg).unwrap(),
            S2SEvent::UserQuit {
                uid: UID.into(),
                reason: "Leaving".into()
            }
        );
    }

    // -----------------------------------------------------------------------
    // translate_inbound — SID
    // -----------------------------------------------------------------------

    #[test]
    fn inbound_sid_produces_server_introduced() {
        let msg = IrcMessage {
            tags: vec![],
            prefix: Some(SID.into()),
            command: IrcCommand::Sid {
                name: "irc.example.net".into(),
                hop_count: 2,
                sid: "DEF".into(),
                description: "Example network".into(),
            },
        };
        assert_eq!(
            translate_inbound(&msg).unwrap(),
            S2SEvent::ServerIntroduced {
                sid: "DEF".into(),
                name: "irc.example.net".into()
            }
        );
    }

    // -----------------------------------------------------------------------
    // translate_inbound — SQUIT (via Raw)
    // -----------------------------------------------------------------------

    #[test]
    fn inbound_squit_produces_server_quit() {
        let msg = IrcMessage {
            tags: vec![],
            prefix: Some(SID.into()),
            command: IrcCommand::Raw {
                command: "SQUIT".into(),
                params: vec!["DEF".into(), "netsplit".into()],
            },
        };
        assert_eq!(
            translate_inbound(&msg).unwrap(),
            S2SEvent::ServerQuit {
                sid: "DEF".into(),
                reason: "netsplit".into()
            }
        );
    }

    #[test]
    fn inbound_squit_too_few_params_returns_none() {
        let msg = IrcMessage {
            tags: vec![],
            prefix: Some(SID.into()),
            command: IrcCommand::Raw {
                command: "SQUIT".into(),
                params: vec![],
            },
        };
        assert!(translate_inbound(&msg).is_none());
    }

    // -----------------------------------------------------------------------
    // translate_inbound — SJOIN
    // -----------------------------------------------------------------------

    #[test]
    fn inbound_sjoin_produces_channel_burst_with_members() {
        let msg = IrcMessage {
            tags: vec![],
            prefix: Some(SID.into()),
            command: IrcCommand::Sjoin(SjoinParams {
                timestamp: 1_700_000_000,
                channel: "#general".into(),
                modes: "+n".into(),
                members: vec!["@ABC000001".into(), "+ABC000002".into(), "ABC000003".into()],
            }),
        };
        let S2SEvent::ChannelBurst { channel, ts } = translate_inbound(&msg).unwrap() else {
            panic!()
        };
        assert_eq!(channel, "#general");
        assert_eq!(ts, 1_700_000_000);
    }

    // -----------------------------------------------------------------------
    // translate_inbound — PART / KICK
    // -----------------------------------------------------------------------

    #[test]
    fn inbound_part_with_reason() {
        let msg = IrcMessage {
            tags: vec![],
            prefix: Some(UID.into()),
            command: IrcCommand::Part {
                channel: "#general".into(),
                reason: Some("bye".into()),
            },
        };
        assert_eq!(
            translate_inbound(&msg).unwrap(),
            S2SEvent::UserParted {
                uid: UID.into(),
                channel: "#general".into(),
                reason: Some("bye".into())
            }
        );
    }

    #[test]
    fn inbound_part_no_reason() {
        let msg = IrcMessage {
            tags: vec![],
            prefix: Some(UID.into()),
            command: IrcCommand::Part {
                channel: "#general".into(),
                reason: None,
            },
        };
        let S2SEvent::UserParted { reason, .. } = translate_inbound(&msg).unwrap() else {
            panic!()
        };
        assert!(reason.is_none());
    }

    #[test]
    fn inbound_kick() {
        let msg = IrcMessage {
            tags: vec![],
            prefix: Some(UID.into()),
            command: IrcCommand::Kick {
                channel: "#general".into(),
                target: "ABC000002".into(),
                reason: Some("spam".into()),
            },
        };
        let event = translate_inbound(&msg).unwrap();
        // uid = the kicked user (target), by_uid = the kicker (prefix)
        assert_eq!(
            event,
            S2SEvent::UserKicked {
                uid: "ABC000002".into(),
                channel: "#general".into(),
                by_uid: UID.into(),
                reason: "spam".into(),
            }
        );
    }

    #[test]
    fn inbound_kick_distinguishes_kicker_from_target() {
        // Use distinct values for prefix and target to ensure they are not conflated.
        let msg = IrcMessage {
            tags: vec![],
            prefix: Some("001KICKER".into()),
            command: IrcCommand::Kick {
                channel: "#test".into(),
                target: "001KICKED".into(),
                reason: Some("bye".into()),
            },
        };
        let event = translate_inbound(&msg).unwrap();
        let S2SEvent::UserKicked {
            uid,
            by_uid,
            channel,
            reason,
        } = event
        else {
            panic!("expected UserKicked");
        };
        assert_eq!(uid, "001KICKED", "uid must be the kicked user (target)");
        assert_eq!(by_uid, "001KICKER", "by_uid must be the kicker (prefix)");
        assert_eq!(channel, "#test");
        assert_eq!(reason, "bye");
    }

    #[test]
    fn inbound_kick_no_reason_defaults_empty() {
        let msg = IrcMessage {
            tags: vec![],
            prefix: Some(UID.into()),
            command: IrcCommand::Kick {
                channel: "#general".into(),
                target: "ABC000002".into(),
                reason: None,
            },
        };
        let S2SEvent::UserKicked { reason, .. } = translate_inbound(&msg).unwrap() else {
            panic!()
        };
        assert_eq!(reason, "");
    }

    #[test]
    fn inbound_kill_translates_to_user_killed() {
        let msg = IrcMessage {
            tags: vec![],
            prefix: Some("001OPER01".into()),
            command: IrcCommand::Kill {
                target: "002AAAAAA".into(),
                reason: "Killed (abuse)".into(),
            },
        };
        let event = translate_inbound(&msg).unwrap();
        assert_eq!(
            event,
            S2SEvent::UserKilled {
                uid: "002AAAAAA".to_string(),
                reason: "Killed (abuse)".to_string(),
            }
        );
    }

    // -----------------------------------------------------------------------
    // translate_inbound — PRIVMSG / NOTICE
    // -----------------------------------------------------------------------

    #[test]
    fn inbound_privmsg_no_tags() {
        let msg = IrcMessage {
            tags: vec![],
            prefix: Some(UID.into()),
            command: IrcCommand::Privmsg {
                target: "#general".into(),
                text: "hello".into(),
            },
        };
        assert_eq!(
            translate_inbound(&msg).unwrap(),
            S2SEvent::MessageReceived {
                from_uid: UID.into(),
                target: "#general".into(),
                text: "hello".into(),
                timestamp: None,
            }
        );
    }

    #[test]
    fn inbound_privmsg_with_time_tag() {
        let msg = IrcMessage {
            tags: vec![("time".into(), Some("2023-11-14T22:13:20.000Z".into()))],
            prefix: Some(UID.into()),
            command: IrcCommand::Privmsg {
                target: "#general".into(),
                text: "timed".into(),
            },
        };
        let S2SEvent::MessageReceived { timestamp, .. } = translate_inbound(&msg).unwrap() else {
            panic!()
        };
        assert_eq!(
            timestamp,
            Some(Timestamp::from_second(1_700_000_000).unwrap())
        );
    }

    #[test]
    fn inbound_notice() {
        let msg = IrcMessage {
            tags: vec![],
            prefix: Some(UID.into()),
            command: IrcCommand::Notice {
                target: "#general".into(),
                text: "notice".into(),
            },
        };
        assert_eq!(
            translate_inbound(&msg).unwrap(),
            S2SEvent::NoticeReceived {
                from_uid: UID.into(),
                target: "#general".into(),
                text: "notice".into(),
            }
        );
    }

    // -----------------------------------------------------------------------
    // translate_inbound — AWAY
    // -----------------------------------------------------------------------

    #[test]
    fn inbound_away_set() {
        let msg = IrcMessage {
            tags: vec![],
            prefix: Some(UID.into()),
            command: IrcCommand::Away {
                reason: Some("brb".into()),
            },
        };
        assert_eq!(
            translate_inbound(&msg).unwrap(),
            S2SEvent::AwaySet {
                uid: UID.into(),
                reason: "brb".into()
            }
        );
    }

    #[test]
    fn inbound_away_cleared() {
        let msg = IrcMessage {
            tags: vec![],
            prefix: Some(UID.into()),
            command: IrcCommand::Away { reason: None },
        };
        assert_eq!(
            translate_inbound(&msg).unwrap(),
            S2SEvent::AwayCleared { uid: UID.into() }
        );
    }

    // -----------------------------------------------------------------------
    // translate_inbound — SVSNICK / EOS
    // -----------------------------------------------------------------------

    #[test]
    fn inbound_svsnick_produces_nick_forced() {
        let msg = IrcMessage {
            tags: vec![],
            prefix: Some(SID.into()),
            command: IrcCommand::Svsnick {
                target_uid: UID.into(),
                new_nick: "Alice_".into(),
                timestamp: Some(1_700_000_000),
            },
        };
        assert_eq!(
            translate_inbound(&msg).unwrap(),
            S2SEvent::NickForced {
                uid: UID.into(),
                new_nick: "Alice_".into()
            }
        );
    }

    #[test]
    fn inbound_eos_produces_burst_complete() {
        let msg = IrcMessage {
            tags: vec![],
            prefix: Some(SID.into()),
            command: IrcCommand::Eos,
        };
        assert_eq!(translate_inbound(&msg).unwrap(), S2SEvent::BurstComplete);
    }

    // -----------------------------------------------------------------------
    // translate_inbound — commands that return None
    // -----------------------------------------------------------------------

    #[test]
    fn inbound_ping_returns_none() {
        let msg = IrcMessage {
            tags: vec![],
            prefix: None,
            command: IrcCommand::Ping {
                token: "ABC".into(),
            },
        };
        assert!(translate_inbound(&msg).is_none());
    }

    #[test]
    fn inbound_protoctl_returns_none() {
        let msg = IrcMessage {
            tags: vec![],
            prefix: None,
            command: IrcCommand::Protoctl {
                tokens: vec!["NOQUIT".into()],
            },
        };
        assert!(translate_inbound(&msg).is_none());
    }

    #[test]
    fn inbound_unknown_raw_returns_none() {
        let msg = IrcMessage::parse("UNKNOWNCMD something :else").unwrap();
        assert!(translate_inbound(&msg).is_none());
    }

    // -----------------------------------------------------------------------
    // translate_outbound — IntroduceUser → UID
    // -----------------------------------------------------------------------

    #[test]
    fn outbound_introduce_user_produces_uid_with_fixed_fields() {
        let cmd = S2SCommand::IntroduceUser {
            uid: UID.into(),
            nick: "Alice".into(),
            ident: "discord".into(),
            host: "Alice.discord.invalid".into(),
            realname: "Alice Smith".into(),
        };
        let msg = translate_outbound(&cmd, SID, false, 1_700_000_000);
        let IrcCommand::Uid(ref p) = msg.command else {
            panic!()
        };
        assert_eq!(p.uid, UID);
        assert_eq!(p.nick, "Alice");
        assert_eq!(p.ident, "discord");
        assert_eq!(p.host, "Alice.discord.invalid");
        assert_eq!(p.realname, "Alice Smith");
        // Fixed wire values
        assert_eq!(p.hop_count, 1);
        assert_eq!(p.services_stamp, "0");
        assert_eq!(p.umodes, "+i");
        assert_eq!(p.vhost, "*");
        assert_eq!(p.cloaked_host, "*");
        assert_eq!(p.ip, "*");
        assert_eq!(p.timestamp, 1_700_000_000);
        assert_eq!(msg.prefix, Some(SID.into()));
    }

    // -----------------------------------------------------------------------
    // translate_outbound — JoinChannel → SJOIN
    // -----------------------------------------------------------------------

    #[test]
    fn outbound_join_channel_produces_sjoin() {
        let cmd = S2SCommand::JoinChannel {
            uid: UID.into(),
            channel: "#general".into(),
            ts: 1_700_000_000,
        };
        let msg = translate_outbound(&cmd, SID, false, 0);
        let IrcCommand::Sjoin(ref p) = msg.command else {
            panic!()
        };
        assert_eq!(p.channel, "#general");
        assert_eq!(p.timestamp, 1_700_000_000);
        assert_eq!(p.members, vec![UID]);
        assert_eq!(msg.prefix, Some(SID.into()));
    }

    // -----------------------------------------------------------------------
    // translate_outbound — QuitUser → QUIT
    // -----------------------------------------------------------------------

    #[test]
    fn outbound_quit_user_produces_quit_with_uid_prefix() {
        let cmd = S2SCommand::QuitUser {
            uid: UID.into(),
            reason: "Gone".into(),
        };
        let msg = translate_outbound(&cmd, SID, false, 0);
        let IrcCommand::Quit { ref reason } = msg.command else {
            panic!()
        };
        assert_eq!(reason, "Gone");
        assert_eq!(msg.prefix, Some(UID.into()));
    }

    // -----------------------------------------------------------------------
    // translate_outbound — PartChannel → PART
    // -----------------------------------------------------------------------

    #[test]
    fn outbound_part_with_reason() {
        let cmd = S2SCommand::PartChannel {
            uid: UID.into(),
            channel: "#x".into(),
            reason: Some("bye".into()),
        };
        let msg = translate_outbound(&cmd, SID, false, 0);
        let IrcCommand::Part {
            ref channel,
            ref reason,
        } = msg.command
        else {
            panic!()
        };
        assert_eq!(channel, "#x");
        assert_eq!(reason.as_deref(), Some("bye"));
    }

    #[test]
    fn outbound_part_no_reason() {
        let cmd = S2SCommand::PartChannel {
            uid: UID.into(),
            channel: "#x".into(),
            reason: None,
        };
        let msg = translate_outbound(&cmd, SID, false, 0);
        let IrcCommand::Part { ref reason, .. } = msg.command else {
            panic!()
        };
        assert!(reason.is_none());
    }

    // -----------------------------------------------------------------------
    // translate_outbound — SendMessage → PRIVMSG (with / without @time=)
    // -----------------------------------------------------------------------

    #[test]
    fn outbound_message_no_timestamp_has_no_tags() {
        let cmd = S2SCommand::SendMessage {
            from_uid: UID.into(),
            target: "#general".into(),
            text: "hello".into(),
            timestamp: None,
        };
        let msg = translate_outbound(&cmd, SID, true, 0);
        assert_eq!(msg.tags, []);
    }

    /// Builds a UTC instant from Unix seconds and nanoseconds.
    fn instant(secs: i64, nanos: i32) -> Timestamp {
        Timestamp::new(secs, nanos).unwrap()
    }

    /// Returns the value of the `@time=` tag on an outbound `SendMessage`.
    fn outbound_time_tag(t: Timestamp) -> Option<String> {
        let cmd = S2SCommand::SendMessage {
            from_uid: UID.into(),
            target: "#general".into(),
            text: "hi".into(),
            timestamp: Some(t),
        };
        let msg = translate_outbound(&cmd, SID, true, 0);
        msg.tags
            .iter()
            .find(|(k, _)| k == "time")
            .and_then(|(_, v)| v.clone())
    }

    #[test]
    fn outbound_time_tag_has_milliseconds_and_zulu() {
        assert_eq!(
            outbound_time_tag(instant(1_700_000_000, 0)).as_deref(),
            Some("2023-11-14T22:13:20.000Z")
        );
    }

    #[test]
    fn outbound_time_tag_truncates_below_milliseconds() {
        assert_eq!(
            outbound_time_tag(instant(1_700_000_000, 123_999_999)).as_deref(),
            Some("2023-11-14T22:13:20.123Z")
        );
    }

    #[test]
    fn outbound_time_tag_pads_years_below_1000() {
        // 0099-01-01T00:00:00Z
        assert_eq!(
            outbound_time_tag(instant(-59_042_995_200, 0)).as_deref(),
            Some("0099-01-01T00:00:00.000Z")
        );
    }

    /// Unix seconds of 0000-01-01T00:00:00Z.  Before it, years are negative
    /// and the text has a sign and six year digits.
    const YEAR_0_SECS: i64 = -62_167_219_200;

    /// Draws an instant in `min_secs..=Timestamp::MAX`, with any nanoseconds.
    fn draw_instant(tc: &TestCase, min_secs: i64) -> Timestamp {
        let secs = tc.draw(
            gs::integers::<i64>()
                .min_value(min_secs)
                .max_value(Timestamp::MAX.as_second()),
        );
        let nanos = tc.draw(gs::integers::<i32>().min_value(0).max_value(999_999_999));
        instant(secs, nanos)
    }

    /// For years 0 to 9999, the `@time=` tag is `YYYY-MM-DDTHH:MM:SS.mmmZ`
    /// (spec 05).
    #[hegel::test]
    fn outbound_time_tag_has_the_spec_05_shape(tc: TestCase) {
        let tag = outbound_time_tag(draw_instant(&tc, YEAR_0_SECS)).expect("tag is present");

        let b = tag.as_bytes();
        let digits = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_digit);
        assert_eq!(b.len(), 24, "{tag}");
        assert!(
            digits(0..4)
                && b[4] == b'-'
                && digits(5..7)
                && b[7] == b'-'
                && digits(8..10)
                && b[10] == b'T'
                && digits(11..13)
                && b[13] == b':'
                && digits(14..16)
                && b[16] == b':'
                && digits(17..19)
                && b[19] == b'.'
                && digits(20..23)
                && b[23] == b'Z',
            "{tag}"
        );
    }

    /// Parsing the `@time=` tag gives the instant truncated to milliseconds.
    #[hegel::test]
    fn outbound_time_tag_round_trips_at_millisecond_precision(tc: TestCase) {
        let t = draw_instant(&tc, Timestamp::MIN.as_second());
        let tag = outbound_time_tag(t).expect("tag is present");
        let tags = vec![("time".to_owned(), Some(tag))];
        // The tag truncates the clock time, so round down, also before 1970.
        let millis = t.as_nanosecond().div_euclid(1_000_000) * 1_000_000;
        assert_eq!(
            parse_time_tag(&tags),
            Some(Timestamp::from_nanosecond(millis).unwrap())
        );
    }

    #[test]
    fn outbound_message_timestamp_suppressed_without_mtags() {
        let t = Timestamp::from_second(1_700_000_000).unwrap();
        let cmd = S2SCommand::SendMessage {
            from_uid: UID.into(),
            target: "#general".into(),
            text: "hi".into(),
            timestamp: Some(t),
        };
        let msg = translate_outbound(&cmd, SID, false, 0);
        assert!(
            msg.tags.is_empty(),
            "expected no tags when mtags not active"
        );
    }

    // -----------------------------------------------------------------------
    // translate_outbound — SetAway / ClearAway → AWAY
    // -----------------------------------------------------------------------

    #[test]
    fn outbound_set_away_has_reason() {
        let cmd = S2SCommand::SetAway {
            uid: UID.into(),
            reason: "brb".into(),
        };
        let msg = translate_outbound(&cmd, SID, false, 0);
        let IrcCommand::Away { ref reason } = msg.command else {
            panic!()
        };
        assert_eq!(reason.as_deref(), Some("brb"));
    }

    #[test]
    fn outbound_clear_away_has_no_reason() {
        let cmd = S2SCommand::ClearAway { uid: UID.into() };
        let msg = translate_outbound(&cmd, SID, false, 0);
        let IrcCommand::Away { ref reason } = msg.command else {
            panic!()
        };
        assert!(reason.is_none());
    }

    // -----------------------------------------------------------------------
    // translate_outbound — BurstComplete → EOS
    // -----------------------------------------------------------------------

    #[test]
    fn outbound_burst_complete_produces_eos_with_sid_prefix() {
        let msg = translate_outbound(&S2SCommand::BurstComplete, SID, false, 0);
        assert!(matches!(msg.command, IrcCommand::Eos));
        assert_eq!(msg.prefix, Some(SID.into()));
    }

    // -----------------------------------------------------------------------
    // translate_outbound — ChangeNick → NICK
    // -----------------------------------------------------------------------

    #[test]
    fn outbound_change_nick_produces_nick_with_uid_prefix() {
        let cmd = S2SCommand::ChangeNick {
            uid: UID.into(),
            new_nick: "newnick".into(),
        };
        let msg = translate_outbound(&cmd, SID, false, 1_700_000_000);
        let IrcCommand::Nick {
            new_nick,
            timestamp,
        } = &msg.command
        else {
            panic!("expected Nick command");
        };
        assert_eq!(new_nick, "newnick");
        assert_eq!(*timestamp, 1_700_000_000);
        assert_eq!(msg.prefix, Some(UID.into()));
    }

    // -----------------------------------------------------------------------
    // parse_time_tag
    // -----------------------------------------------------------------------

    #[test]
    fn parse_time_tag_absent_returns_none() {
        assert!(parse_time_tag(&[]).is_none());
    }

    #[test]
    fn parse_time_tag_malformed_returns_none() {
        let tags = vec![("time".into(), Some("not-a-date".into()))];
        assert!(parse_time_tag(&tags).is_none());
    }

    #[test]
    fn parse_time_tag_valueless_returns_none() {
        let tags = vec![("time".into(), None)];
        assert!(parse_time_tag(&tags).is_none());
    }

    #[test]
    fn parse_time_tag_valid_rfc3339() {
        let tags = vec![("time".into(), Some("2023-11-14T22:13:20.000Z".into()))];
        assert_eq!(
            parse_time_tag(&tags),
            Some(Timestamp::from_second(1_700_000_000).unwrap())
        );
    }

    /// jiff accepts the wider grammar of `jiff::fmt::temporal`, not only
    /// RFC 3339 (spec 02).
    #[test]
    fn parse_time_tag_accepts_the_jiff_temporal_grammar() {
        for value in [
            "20231114T221320Z",
            "2023-11-14T22:13:20,000Z",
            "2023-11-14T22:13:20Z[Europe/London]",
            "2023-11-14T23:13:20+01",
        ] {
            let tags = vec![("time".into(), Some(value.into()))];
            assert_eq!(
                parse_time_tag(&tags),
                Some(instant(1_700_000_000, 0)),
                "{value}"
            );
        }
    }

    #[test]
    fn parse_time_tag_turns_a_leap_second_into_59() {
        let tags = vec![("time".into(), Some("2016-12-31T23:59:60Z".into()))];
        assert_eq!(parse_time_tag(&tags), Some(instant(1_483_228_799, 0)));
    }

    #[test]
    fn parse_time_tag_applies_a_non_zero_offset() {
        let tags = vec![("time".into(), Some("2023-11-14T23:13:20.000+01:00".into()))];
        assert_eq!(parse_time_tag(&tags), Some(instant(1_700_000_000, 0)));
    }

    // -----------------------------------------------------------------------
    // Robustness: translate_inbound must never panic on remote input
    // -----------------------------------------------------------------------

    use hegel::prelude::*;

    /// A pseudoclient's `UID` line must serialize whatever its Discord
    /// display name holds.  If it did not, the pseudoclient would never be
    /// introduced, and none of its messages would reach IRC.
    #[hegel::test]
    fn introduce_user_serializes_for_any_display_name(tc: TestCase) {
        let username = tc.draw(gs::text().max_size(40));
        let display_name = tc.draw(
            gs::vecs(hegel::one_of!(
                gs::sampled_from(vec!["\0", "\r", "\n", "\x07", "\x02"]).map(str::to_string),
                gs::text().max_size(16),
            ))
            .max_size(4)
            .map(|parts: Vec<String>| parts.concat()),
        );
        let mut pm = crate::pseudoclients::PseudoclientManager::new("002", "discord");
        let state = pm
            .introduce(
                123,
                &username,
                &display_name,
                &[],
                0,
                crate::discord::DiscordPresence::Online,
            )
            .expect("a new Discord user is introduced");
        let msg = translate_outbound(&state.introduce_command("discord"), "002", false, 0);
        assert!(msg.to_wire().is_ok(), "{msg:?}: {:?}", msg.to_wire());
    }

    /// Prefixes an uplink could send: well-formed SIDs/UIDs, arbitrary
    /// non-control Unicode (multibyte chars can straddle any byte offset),
    /// and a fixed worst case whose third byte falls inside a multibyte
    /// character.
    fn arb_prefix() -> impl PrintableGenerator<String> {
        hegel::one_of!(
            gs::from_regex("[A-Za-z0-9]{1,9}"),
            crate::formatting::test_support::non_control_text(1, 6),
            gs::just("a\u{20AC}b".to_string()),
        )
    }

    /// Any prefix combined with any prefix-consuming command must pass
    /// through parse → `translate_inbound` without panicking.
    #[hegel::test]
    #[hegel::explicit_test_case(
        prefix = "a\u{20AC}b".to_string(),
        tail = "UID Alice 1 1700000000 alice discord.invalid 001AAAAAA 0 +i * * * :Alice Smith",
    )]
    fn translate_inbound_never_panics_on_any_prefix(tc: TestCase) {
        let prefix = tc.draw(arb_prefix());
        let tail = tc.draw(gs::sampled_from(vec![
            "UID Alice 1 1700000000 alice discord.invalid 001AAAAAA 0 +i * * * :Alice Smith",
            "NICK Bob 1700000001",
            "QUIT :bye",
            "PART #general :out",
            "KILL 002AAAAAA :reason",
            "KICK #general 002AAAAAA :spam",
            "PRIVMSG #general :hello",
            "NOTICE #general :notice",
            "AWAY :brb",
            "SVSNICK 001AAAAAA newnick",
            "EOS",
            "SQUIT DEF :netsplit",
            "SID irc.example.net 1 DEF :desc",
            "SJOIN 1700000000 #general + :@001AAAAAA",
        ]));
        let line = format!(":{prefix} {tail}");
        if let Ok(msg) = IrcMessage::parse(&line) {
            let _ = translate_inbound(&msg);
        }
    }

    #[test]
    fn inbound_uid_multibyte_prefix_uses_whole_prefix_as_sid() {
        // "a€b" is 5 bytes with byte 3 inside the euro sign, so a byte
        // slice `prefix[..3]` is not valid; the server_sid falls back to
        // the whole prefix.
        let line = ":a\u{20AC}b UID Alice 1 1700000000 alice discord.invalid 001AAAAAA 0 +i * * * :Alice Smith";
        let msg = IrcMessage::parse(line).unwrap();
        let S2SEvent::UserIntroduced { server_sid, .. } = translate_inbound(&msg).unwrap() else {
            panic!("expected UserIntroduced");
        };
        assert_eq!(server_sid, "a\u{20AC}b");
    }

    #[test]
    fn parse_time_tag_duplicate_uses_last_value() {
        let tags = vec![
            ("time".into(), Some("2020-01-01T00:00:00.000Z".into())),
            ("time".into(), Some("2023-11-14T22:13:20.000Z".into())),
        ];
        assert_eq!(
            parse_time_tag(&tags),
            Some(Timestamp::from_second(1_700_000_000).unwrap())
        );
    }

    #[test]
    fn inbound_uid_prefers_vhost_then_cloaked_host_over_real_host() {
        let mut p1 = uid_params();
        p1.host = "real.isp.net".into();
        p1.cloaked_host = "clk-12345.isp.net".into();
        p1.vhost = "user.vhost.net".into();
        let S2SEvent::UserIntroduced { host: h1, .. } = translate_inbound(&uid_msg(p1)).unwrap()
        else {
            panic!("expected UserIntroduced");
        };
        assert_eq!(h1, "user.vhost.net");

        let mut p2 = uid_params();
        p2.host = "real.isp.net".into();
        p2.cloaked_host = "clk-12345.isp.net".into();
        p2.vhost = "*".into();
        let S2SEvent::UserIntroduced { host: h2, .. } = translate_inbound(&uid_msg(p2)).unwrap()
        else {
            panic!("expected UserIntroduced");
        };
        assert_eq!(h2, "clk-12345.isp.net");
    }

    #[test]
    fn inbound_uid_servername_prefix_extracts_sid_from_uid() {
        let mut p = uid_params();
        p.uid = "007AAAAAA".into();
        let msg = IrcMessage {
            tags: vec![],
            prefix: Some("irc.example.net".into()),
            command: IrcCommand::Uid(p),
        };
        let S2SEvent::UserIntroduced { server_sid, .. } = translate_inbound(&msg).unwrap() else {
            panic!("expected UserIntroduced");
        };
        assert_eq!(server_sid, "007");
    }

    #[test]
    fn inbound_squit_case_insensitive_and_single_param() {
        let msg = IrcMessage {
            tags: vec![],
            prefix: Some(SID.into()),
            command: IrcCommand::Raw {
                command: "squit".into(),
                params: vec!["leaf.example.net".into()],
            },
        };
        assert_eq!(
            translate_inbound(&msg),
            Some(S2SEvent::ServerQuit {
                sid: "leaf.example.net".into(),
                reason: String::new(),
            })
        );
    }

    #[test]
    fn inbound_missing_prefix_returns_none_for_source_commands() {
        let cases = [
            IrcCommand::Uid(uid_params()),
            IrcCommand::Nick {
                new_nick: "Bob".into(),
                timestamp: 1,
            },
            IrcCommand::Quit {
                reason: "bye".into(),
            },
            IrcCommand::Part {
                channel: "#general".into(),
                reason: None,
            },
            IrcCommand::Privmsg {
                target: "#general".into(),
                text: "hi".into(),
            },
            IrcCommand::Notice {
                target: "#general".into(),
                text: "hi".into(),
            },
            IrcCommand::Away {
                reason: Some("afk".into()),
            },
        ];
        for command in cases {
            for prefix in [None, Some(String::new())] {
                let msg = IrcMessage {
                    tags: vec![],
                    prefix,
                    command: command.clone(),
                };
                assert!(
                    translate_inbound(&msg).is_none(),
                    "expected None when prefix is missing or empty: {msg:?}"
                );
            }
        }
    }
}
