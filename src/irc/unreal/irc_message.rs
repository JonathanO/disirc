//! Typed IRC message representation.
//!
//! All code that produces or consumes IRC messages uses these types rather than
//! raw protocol strings.  A single serializer turns an [`IrcMessage`] into a
//! wire-format line; a single parser turns a wire-format line into an
//! [`IrcMessage`].

use std::fmt::Write as _;

use thiserror::Error;

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

/// A single IRC message with optional `IRCv3` tags, an optional source prefix,
/// and a typed command.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct IrcMessage {
    /// `IRCv3` message tags (key, optional value).  Order is preserved.
    pub(crate) tags: Vec<(String, Option<String>)>,
    /// Source prefix (server name or UID), without the leading `:`.
    pub(crate) prefix: Option<String>,
    /// The typed command and its parameters.
    pub(crate) command: IrcCommand,
}

/// Parameters for the `UID` command (user introduction burst).
///
/// Corresponds to the 12-field `UID` command in the `UnrealIRCd` S2S protocol.
/// Field order matches the wire format exactly.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct UidParams {
    /// IRC nickname.
    pub(crate) nick: String,
    /// Hop count from the introducing server.  Always `1` for pseudoclients
    /// we introduce ourselves.
    pub(crate) hop_count: u32,
    /// UNIX timestamp at which the user was introduced (seconds).
    pub(crate) timestamp: u64,
    /// Ident / username (the `~user` part of a hostmask).
    pub(crate) ident: String,
    /// Real hostname of the user.
    pub(crate) host: String,
    /// Globally unique user ID (SID prefix + 6 alphanumeric chars).
    pub(crate) uid: String,
    /// Services account stamp.  `"0"` means the user is not logged in to
    /// any services account.
    pub(crate) services_stamp: String,
    /// User mode string (e.g. `"+i"`).
    pub(crate) umodes: String,
    /// Displayed virtual hostname.  `"*"` means no vhost is set and the
    /// real hostname is shown.
    pub(crate) vhost: String,
    /// Cloaked hostname used for host-hiding.  `"*"` if not set.
    pub(crate) cloaked_host: String,
    /// Real IP address, or `"*"` if hidden / not applicable.
    pub(crate) ip: String,
    /// GECOS / realname field (the trailing parameter on the wire).
    pub(crate) realname: String,
}

/// Parameters for the `SJOIN` command (channel burst).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SjoinParams {
    /// Channel creation / burst timestamp (seconds).
    pub(crate) timestamp: u64,
    /// Channel name, including the `#` sigil.
    pub(crate) channel: String,
    /// Channel mode string at burst time (e.g. `"+"` for no modes, `"+nt"`).
    /// Does not include mode parameters; those are not preserved by this type.
    pub(crate) modes: String,
    /// UIDs of members being introduced into the channel.  Each entry may be
    /// prefixed with one or more status-mode characters (`@` for op, `+` for
    /// voice, etc.).  Empty string means the channel is being created with no
    /// initial members (mode-only SJOIN).
    pub(crate) members: Vec<String>,
}

/// Typed IRC command variants used within `disirc`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum IrcCommand {
    // ---- Authentication / handshake ----
    /// `PASS` — link password, sent before `SERVER`/`SID` during handshake.
    Pass {
        /// The link password.
        password: String,
    },
    /// `SERVER` — server announcement (used by leaf servers without a SID).
    Server {
        /// Fully-qualified server name.
        name: String,
        /// Number of hops from the origin.
        hop_count: u32,
        /// Human-readable server description.
        description: String,
    },
    /// `SID` — server announcement with a numeric SID (`UnrealIRCd` TS6).
    Sid {
        /// Fully-qualified server name.
        name: String,
        /// Number of hops from the origin.
        hop_count: u32,
        /// Three-character numeric server ID.
        sid: String,
        /// Human-readable server description.
        description: String,
    },
    // ---- Capability negotiation ----
    /// `PROTOCTL` — capability tokens exchanged during the S2S handshake.
    Protoctl {
        /// Space-separated capability tokens (e.g. `NOQUIT`, `EAUTH=…`, `SID`).
        tokens: Vec<String>,
    },
    // ---- User introduction ----
    /// `UID` — introduce a user to the network.
    Uid(UidParams),
    // ---- Channel membership ----
    /// `SJOIN` — burst channel state (members + modes).
    Sjoin(SjoinParams),
    /// `PART` — leave a channel.
    Part {
        /// Channel name.
        channel: String,
        /// Optional part message.
        reason: Option<String>,
    },
    /// `KILL` — forcibly remove a user from the network (oper action).
    Kill {
        /// UID of the user being killed.
        target: String,
        /// Kill reason/path.
        reason: String,
    },
    /// `KICK` — forcibly remove a user from a channel.
    Kick {
        /// Channel the kick applies to.
        channel: String,
        /// Nick or UID of the user being kicked.
        target: String,
        /// Optional kick message.
        reason: Option<String>,
    },
    // ---- Nick / presence ----
    /// `NICK` — nick change for an existing user.
    Nick {
        /// The new nick.
        new_nick: String,
        /// Timestamp of the nick change (seconds).
        timestamp: u64,
    },
    /// `QUIT` — user disconnected.
    Quit {
        /// Quit message.
        reason: String,
    },
    /// `AWAY` — set or unset away status.
    Away {
        /// Away message, or `None` to unset away.
        reason: Option<String>,
    },
    /// `SVSNICK` — services-forced nick change.
    Svsnick {
        /// UID of the user whose nick is being changed.
        target_uid: String,
        /// The new nick being forced.
        new_nick: String,
        /// Optional nick-change timestamp (`UnrealIRCd` sends 3 parameters).
        timestamp: Option<u64>,
    },
    // ---- Messaging ----
    /// `PRIVMSG` — message to a channel or user.
    Privmsg {
        /// Channel name or target nick / UID.
        target: String,
        /// Message body (the trailing parameter).
        text: String,
    },
    /// `NOTICE` — notice to a channel or user.
    Notice {
        /// Channel name or target nick / UID.
        target: String,
        /// Notice body (the trailing parameter).
        text: String,
    },
    // ---- Keepalive ----
    /// `PING` — keepalive request.
    Ping {
        /// Token the peer should echo back in its `PONG`.
        token: String,
    },
    /// `PONG` — keepalive reply.
    Pong {
        /// Name of the server sending the pong.
        server: String,
        /// Token echoed from the corresponding `PING`.
        token: String,
    },
    // ---- End of burst ----
    /// `EOS` — signals the end of the server burst.
    Eos,
    // ---- Error ----
    /// `ERROR` — fatal error from the remote server; connection will be closed.
    Error {
        /// Human-readable error message.
        message: String,
    },
    // ---- Fallback ----
    /// Any command not listed above.  Preserved for logging and pass-through.
    Raw {
        /// The command name as it appeared on the wire.
        command: String,
        /// Parameters in order.  The last parameter is the trailing one (its
        /// leading `:` has been stripped by the parser).
        params: Vec<String>,
    },
}

// ---------------------------------------------------------------------------
// Error types
// ---------------------------------------------------------------------------

/// Error returned by [`IrcMessage::parse`].
#[derive(Debug, Clone, PartialEq, Error)]
pub(crate) enum ParseError {
    /// Line is empty or contains only spaces (0x20) and the CRLF.
    #[error("line is empty")]
    Empty,
    /// Prefix sigil `:` was present with an empty prefix value.
    #[error("message prefix is empty")]
    InvalidPrefix,
    /// A known command did not have enough parameters to be fully parsed.
    #[error("{command} requires at least {required} parameter(s), got {got}")]
    MissingParams {
        command: String,
        required: usize,
        got: usize,
    },
}

/// Error returned by [`IrcMessage::to_wire`].
#[derive(Debug, Clone, PartialEq, Error)]
pub(crate) enum SerializeError {
    /// A non-trailing parameter was empty, contained a space, or started
    /// with `:` (the receiver would read it as the trailing parameter).
    #[error(
        "non-trailing parameter {index} {value:?} is invalid \
         (empty, contains a space, or starts with ':')"
    )]
    InvalidParam { index: usize, value: String },
    /// A prefix, tag key, command name, or `SJOIN` member was empty or
    /// contained a character that would change how the line is read.
    #[error("{field} {value:?} is invalid")]
    InvalidField { field: &'static str, value: String },
    /// A field contained CR, LF, or NUL, which would end the line early or
    /// inject a second line.
    #[error("message contains a forbidden character {ch:?} (CR, LF, or NUL)")]
    ForbiddenCharacter { ch: char },
    /// The serialized line exceeded the negotiated byte limit (excluding `\r\n`).
    #[error("serialized line is {len} bytes, exceeds {limit}-byte limit")]
    LineTooLong { len: usize, limit: usize },
}

// ---------------------------------------------------------------------------
// IrcMessage impl
// ---------------------------------------------------------------------------

impl IrcMessage {
    /// Parse a single IRC wire-format line into an [`IrcMessage`].
    ///
    /// The trailing `\r\n` is stripped before parsing if present.
    ///
    /// Fields are separated by the ASCII space (0x20) only, as in RFC 1459
    /// and RFC 2812.  Other whitespace, such as U+00A0, is part of a field.
    ///
    /// # Errors
    ///
    /// - [`ParseError::Empty`] if the line is empty or contains only spaces.
    /// - [`ParseError::MissingParams`] if a known command has fewer parameters than required.
    pub(crate) fn parse(line: &str) -> Result<Self, ParseError> {
        let line = line
            .strip_suffix("\r\n")
            .or_else(|| line.strip_suffix('\n'))
            .unwrap_or(line);
        let mut rest = line.trim_start_matches(' ');
        if rest.is_empty() {
            return Err(ParseError::Empty);
        }

        // Tags: "@key=val;key2 ..."
        let tags = if rest.starts_with('@') {
            let (tag_str, remainder) = rest[1..].split_once(' ').unwrap_or((&rest[1..], ""));
            rest = remainder;
            parse_tags(tag_str)
        } else {
            Vec::new()
        };

        rest = rest.trim_start_matches(' ');

        // Prefix: ":server ..."
        let prefix = if rest.starts_with(':') {
            let (pfx, remainder) = rest[1..].split_once(' ').unwrap_or((&rest[1..], ""));
            if pfx.is_empty() {
                return Err(ParseError::InvalidPrefix);
            }
            rest = remainder;
            Some(pfx.to_string())
        } else {
            None
        };

        rest = rest.trim_start_matches(' ');
        if rest.is_empty() {
            return Err(ParseError::Empty);
        }

        // Command token and remaining params
        let (cmd_str, params_str) = rest.split_once(' ').unwrap_or((rest, ""));
        let (params, has_trailing) = parse_params(params_str.trim_start_matches(' '));
        let command = build_command(cmd_str, params, has_trailing)?;

        Ok(IrcMessage {
            tags,
            prefix,
            command,
        })
    }

    /// Maximum `IRCv3` tag section length on `UnrealIRCd` S2S (bytes, including `@`).
    pub(crate) const MAX_TAG_BYTES: usize = 8191;
    /// Maximum non-tag body length without `BIGLINES` (512 bytes minus `\r\n`).
    pub(crate) const MAX_BODY_BYTES_STD: usize = 510;
    /// Maximum non-tag body length with `BIGLINES` (16,384 bytes minus `\r\n`).
    pub(crate) const MAX_BODY_BYTES_BIGLINES: usize = 16_382;

    /// Serialize this message to a `\r\n`-terminated wire line using standard
    /// IRC body length limits (510 body bytes + up to 8,191 tag bytes).
    ///
    /// Returns:
    /// - [`SerializeError::InvalidField`] if a tag key, prefix, command name,
    ///   or non-trailing parameter would break wire framing.
    /// - [`SerializeError::ForbiddenCharacter`] if any field contains CR, LF, or
    ///   NUL. Tag values escape CR and LF, so only NUL is forbidden there.
    /// - [`SerializeError::LineTooLong`] if the tag section exceeds 8,191 bytes
    ///   or the non-tag body exceeds 510 bytes.
    pub(crate) fn to_wire(&self) -> Result<String, SerializeError> {
        self.to_wire_with_biglines(false)
    }

    /// Serialize this message using either standard (510-byte) or `BIGLINES`
    /// (16,382-byte) body limits.
    pub(crate) fn to_wire_with_biglines(&self, biglines: bool) -> Result<String, SerializeError> {
        let mut out = String::new();

        // Tags
        let body_start = if self.tags.is_empty() {
            0
        } else {
            out.push('@');
            for (i, (key, value)) in self.tags.iter().enumerate() {
                if i > 0 {
                    out.push(';');
                }
                // A tag key ends at '=', ';', or a space.
                if key.is_empty() || key.contains(['=', ';', ' ']) {
                    return Err(SerializeError::InvalidField {
                        field: "tag key",
                        value: key.clone(),
                    });
                }
                out.push_str(key);
                if let Some(v) = value {
                    out.push('=');
                    out.push_str(&escape_tag_value(v));
                }
            }
            let tag_len = out.len();
            if tag_len > Self::MAX_TAG_BYTES {
                return Err(SerializeError::LineTooLong {
                    len: tag_len,
                    limit: Self::MAX_TAG_BYTES,
                });
            }
            out.push(' ');
            out.len()
        };

        // Prefix
        if let Some(prefix) = &self.prefix {
            // The prefix ends at the first space.
            if prefix.is_empty() || prefix.contains(' ') {
                return Err(SerializeError::InvalidField {
                    field: "prefix",
                    value: prefix.clone(),
                });
            }
            out.push(':');
            out.push_str(prefix);
            out.push(' ');
        }

        // Command and parameters
        write_command(&self.command, &mut out)?;

        // A CR, LF, or NUL in any field would end the line early or inject a
        // second line. Checking the whole line covers every field at once:
        // tags, prefix, command, and parameters.
        if let Some(ch) = out.chars().find(|c| matches!(c, '\r' | '\n' | '\0')) {
            return Err(SerializeError::ForbiddenCharacter { ch });
        }

        // Body length check (excluding tags and \r\n)
        let body_len = out.len() - body_start;
        let body_limit = if biglines {
            Self::MAX_BODY_BYTES_BIGLINES
        } else {
            Self::MAX_BODY_BYTES_STD
        };
        if body_len > body_limit {
            return Err(SerializeError::LineTooLong {
                len: body_len,
                limit: body_limit,
            });
        }

        out.push_str("\r\n");
        Ok(out)
    }
}

/// Renders the message as a complete wire-format line (including `\r\n`).
///
/// If the message cannot be serialized (for example, a field contains NUL),
/// this writes `<unserializable IRC message: …>` with the error instead.
/// Logging uses this, so it must never panic.  Use [`IrcMessage::to_wire`] to
/// send a message.
impl std::fmt::Display for IrcMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.to_wire() {
            Ok(wire) => f.write_str(&wire),
            Err(e) => write!(f, "<unserializable IRC message: {e}>"),
        }
    }
}

// ---------------------------------------------------------------------------
// Private helpers — parsing
// ---------------------------------------------------------------------------

fn parse_tags(tag_str: &str) -> Vec<(String, Option<String>)> {
    tag_str
        .split(';')
        .filter(|s| !s.is_empty())
        .filter_map(|tag| {
            if let Some((key, val)) = tag.split_once('=') {
                if key.is_empty() {
                    None
                } else {
                    Some((key.to_string(), Some(unescape_tag_value(val))))
                }
            } else {
                Some((tag.to_string(), None))
            }
        })
        .collect()
}

fn unescape_tag_value(val: &str) -> String {
    let mut result = String::with_capacity(val.len());
    let mut chars = val.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some(':') => result.push(';'),
                Some('s') => result.push(' '),
                Some('\\') => result.push('\\'),
                Some('r') => result.push('\r'),
                Some('n') => result.push('\n'),
                Some(c) => result.push(c), // unrecognised escape: drop backslash
                None => {}                 // trailing backslash: drop
            }
        } else {
            result.push(ch);
        }
    }
    result
}

fn parse_params(s: &str) -> (Vec<String>, bool) {
    if s.is_empty() {
        return (Vec::new(), false);
    }
    let mut params = Vec::new();
    let mut has_trailing = false;
    let mut rest = s;
    while !rest.is_empty() {
        if let Some(trailing) = rest.strip_prefix(':') {
            params.push(trailing.to_string());
            has_trailing = true;
            break;
        }
        let (param, remainder) = rest.split_once(' ').unwrap_or((rest, ""));
        if !param.is_empty() {
            params.push(param.to_string());
        }
        rest = remainder.trim_start_matches(' ');
    }
    (params, has_trailing)
}

/// Validated parameter iterator for building typed commands.
///
/// Created by [`take_params`], which checks the minimum count upfront.
/// After validation, [`Params::next`] is guaranteed not to panic when called
/// up to `required` times.
struct Params(std::vec::IntoIter<String>);

impl Params {
    /// Take the next parameter.  Panics only if called more than `required` times
    /// (a bug in the caller, not in the input).
    fn next(&mut self) -> String {
        self.0
            .next()
            .expect("take_params validated enough elements")
    }

    /// Parse the next parameter, logging a warning and falling back to
    /// `T::default()` on parse failure.
    fn next_parse<T: std::str::FromStr + Default>(&mut self, field: &'static str) -> T {
        let raw = self.next();
        raw.parse().unwrap_or_else(|_| {
            tracing::warn!(field, value = %raw, "failed to parse integer parameter, using default");
            T::default()
        })
    }

    /// Consume all remaining parameters and return the last one (the trailing
    /// parameter).  Returns an empty string if nothing remains.
    fn trailing(self) -> String {
        self.0.last().unwrap_or_default()
    }

    /// Consume all remaining parameters and return the last one, if any.
    fn optional_trailing(self) -> Option<String> {
        self.0.last()
    }
}

/// Validate the parameter count and return a consuming [`Params`] iterator.
///
/// Returns `Err(ParseError::MissingParams)` when `params` has fewer than
/// `required` entries.  Warns if more than `warn_above` are present (pass
/// `usize::MAX` to suppress the warning).
fn take_params(
    command: &str,
    params: Vec<String>,
    required: usize,
    warn_above: usize,
) -> Result<Params, ParseError> {
    let got = params.len();
    if got < required {
        return Err(ParseError::MissingParams {
            command: command.to_string(),
            required,
            got,
        });
    }
    if got > warn_above {
        tracing::warn!(
            command,
            expected = warn_above,
            got,
            "ignoring {} unexpected extra parameter(s)",
            got - warn_above
        );
    }
    Ok(Params(params.into_iter()))
}

/// Build a typed `IrcCommand` from the raw command name and parameter list.
fn build_command(
    name: &str,
    params: Vec<String>,
    has_trailing: bool,
) -> Result<IrcCommand, ParseError> {
    let upper = name.to_ascii_uppercase();
    match upper.as_str() {
        "PASS" => {
            let p = take_params("PASS", params, 1, 1)?;
            Ok(IrcCommand::Pass {
                password: p.trailing(),
            })
        }
        "SERVER" => {
            let mut p = take_params("SERVER", params, 3, 3)?;
            let name = p.next();
            let hop_count = p.next_parse("SERVER.hop_count");
            Ok(IrcCommand::Server {
                name,
                hop_count,
                description: p.trailing(),
            })
        }
        "SID" => {
            let mut p = take_params("SID", params, 4, 4)?;
            let name = p.next();
            let hop_count = p.next_parse("SID.hop_count");
            let sid = p.next();
            Ok(IrcCommand::Sid {
                name,
                hop_count,
                sid,
                description: p.trailing(),
            })
        }
        "PROTOCTL" => Ok(IrcCommand::Protoctl { tokens: params }),
        "UID" => {
            let mut p = take_params("UID", params, 12, 12)?;
            Ok(IrcCommand::Uid(UidParams {
                nick: p.next(),
                hop_count: p.next_parse("UID.hop_count"),
                timestamp: p.next_parse("UID.timestamp"),
                ident: p.next(),
                host: p.next(),
                uid: p.next(),
                services_stamp: p.next(),
                umodes: p.next(),
                vhost: p.next(),
                cloaked_host: p.next(),
                ip: p.next(),
                realname: p.trailing(),
            }))
        }
        "SJOIN" => {
            // UnrealIRCd may omit the modes parameter when no channel modes are
            // set, or omit the trailing member list on mode-only SJOINs.
            let param_count = params.len();
            let mut p = take_params("SJOIN", params, 3, usize::MAX)?;
            let timestamp = p.next_parse("SJOIN.timestamp");
            let channel = p.next();
            let parse_members = |raw: &str| -> Vec<String> {
                raw.split(' ')
                    .filter(|m| !m.is_empty() && !m.starts_with(['&', '"', '\'']))
                    .map(str::to_string)
                    .collect()
            };
            let (modes, members) = if has_trailing {
                if param_count >= 4 {
                    let m = p.next();
                    let members = parse_members(&p.trailing());
                    (m, members)
                } else {
                    let members = parse_members(&p.trailing());
                    (String::new(), members)
                }
            } else {
                let third = p.next();
                if third.starts_with('+') || param_count >= 4 {
                    (third, Vec::new())
                } else {
                    (String::new(), parse_members(&third))
                }
            };
            Ok(IrcCommand::Sjoin(SjoinParams {
                timestamp,
                channel,
                modes,
                members,
            }))
        }
        "PART" => {
            let mut p = take_params("PART", params, 1, 2)?;
            let channel = p.next();
            Ok(IrcCommand::Part {
                channel,
                reason: p.optional_trailing(),
            })
        }
        "KILL" => {
            let mut p = take_params("KILL", params, 2, 2)?;
            let target = p.next();
            Ok(IrcCommand::Kill {
                target,
                reason: p.trailing(),
            })
        }
        "KICK" => {
            let mut p = take_params("KICK", params, 2, 3)?;
            let channel = p.next();
            let target = p.next();
            Ok(IrcCommand::Kick {
                channel,
                target,
                reason: p.optional_trailing(),
            })
        }
        "NICK" => {
            let mut p = take_params("NICK", params, 2, 2)?;
            let new_nick = p.next();
            let timestamp = p.next_parse("NICK.timestamp");
            Ok(IrcCommand::Nick {
                new_nick,
                timestamp,
            })
        }
        "QUIT" => {
            let p = take_params("QUIT", params, 0, 1)?;
            Ok(IrcCommand::Quit {
                reason: p.trailing(),
            })
        }
        "AWAY" => {
            let p = take_params("AWAY", params, 0, 1)?;
            Ok(IrcCommand::Away {
                reason: p.optional_trailing(),
            })
        }
        "SVSNICK" => {
            let mut p = take_params("SVSNICK", params, 2, 3)?;
            let target_uid = p.next();
            let new_nick = p.next();
            let timestamp = p.optional_trailing().map(|raw| {
                raw.parse().unwrap_or_else(|_| {
                    tracing::warn!(
                        field = "SVSNICK.timestamp",
                        value = %raw,
                        "failed to parse integer parameter, using default"
                    );
                    0
                })
            });
            Ok(IrcCommand::Svsnick {
                target_uid,
                new_nick,
                timestamp,
            })
        }
        "PRIVMSG" => {
            let mut p = take_params("PRIVMSG", params, 2, 2)?;
            let target = p.next();
            Ok(IrcCommand::Privmsg {
                target,
                text: p.trailing(),
            })
        }
        "NOTICE" => {
            let mut p = take_params("NOTICE", params, 2, 2)?;
            let target = p.next();
            Ok(IrcCommand::Notice {
                target,
                text: p.trailing(),
            })
        }
        "PING" => {
            // S2S PING can have 1 param (`PING :origin`) or 2 params
            // (`PING origin destination`). Always echo `origin` (`params[0]`).
            let mut p = take_params("PING", params, 1, 2)?;
            Ok(IrcCommand::Ping { token: p.next() })
        }
        "PONG" => {
            let mut p = take_params("PONG", params, 2, 2)?;
            let server = p.next();
            Ok(IrcCommand::Pong {
                server,
                token: p.trailing(),
            })
        }
        "EOS" => {
            let _p = take_params("EOS", params, 0, 0)?;
            Ok(IrcCommand::Eos)
        }
        "ERROR" => {
            let p = take_params("ERROR", params, 0, 1)?;
            Ok(IrcCommand::Error {
                message: p.trailing(),
            })
        }
        _ => Ok(IrcCommand::Raw {
            command: name.to_string(),
            params,
        }),
    }
}

// ---------------------------------------------------------------------------
// Private helpers — serialization
// ---------------------------------------------------------------------------

fn escape_tag_value(val: &str) -> String {
    let mut result = String::with_capacity(val.len());
    for ch in val.chars() {
        match ch {
            ';' => result.push_str("\\:"),
            ' ' => result.push_str("\\s"),
            '\\' => result.push_str("\\\\"),
            '\r' => result.push_str("\\r"),
            '\n' => result.push_str("\\n"),
            c => result.push(c),
        }
    }
    result
}

/// True if the parser reads `name` as a typed command rather than `Raw`.
///
/// Asks [`build_command`] itself, so this never disagrees with the parser.
/// With no parameters, a typed command gives either the typed variant or a
/// missing-parameter error; only an unknown name gives `Raw`.
fn is_typed_command(name: &str) -> bool {
    !matches!(
        build_command(name, Vec::new(), false),
        Ok(IrcCommand::Raw { .. })
    )
}

fn append_param(out: &mut String, param: &str, index: usize) -> Result<(), SerializeError> {
    if param.is_empty() || param.contains(' ') || param.starts_with(':') {
        return Err(SerializeError::InvalidParam {
            index,
            value: param.to_string(),
        });
    }
    out.push(' ');
    out.push_str(param);
    Ok(())
}

fn append_trailing(out: &mut String, trailing: &str) {
    out.push_str(" :");
    out.push_str(trailing);
}

fn write_command(cmd: &IrcCommand, out: &mut String) -> Result<(), SerializeError> {
    match cmd {
        IrcCommand::Pass { password } => {
            out.push_str("PASS");
            append_trailing(out, password);
        }
        IrcCommand::Server {
            name,
            hop_count,
            description,
        } => {
            out.push_str("SERVER");
            append_param(out, name, 0)?;
            let _ = write!(out, " {hop_count}");
            append_trailing(out, description);
        }
        IrcCommand::Sid {
            name,
            hop_count,
            sid,
            description,
        } => {
            out.push_str("SID");
            append_param(out, name, 0)?;
            let _ = write!(out, " {hop_count}");
            append_param(out, sid, 2)?;
            append_trailing(out, description);
        }
        IrcCommand::Protoctl { tokens } => {
            out.push_str("PROTOCTL");
            for (i, token) in tokens.iter().enumerate() {
                append_param(out, token, i)?;
            }
        }
        IrcCommand::Uid(p) => {
            out.push_str("UID");
            append_param(out, &p.nick, 0)?;
            let _ = write!(out, " {} {}", p.hop_count, p.timestamp);
            append_param(out, &p.ident, 3)?;
            append_param(out, &p.host, 4)?;
            append_param(out, &p.uid, 5)?;
            append_param(out, &p.services_stamp, 6)?;
            append_param(out, &p.umodes, 7)?;
            append_param(out, &p.vhost, 8)?;
            append_param(out, &p.cloaked_host, 9)?;
            append_param(out, &p.ip, 10)?;
            append_trailing(out, &p.realname);
        }
        IrcCommand::Sjoin(p) => {
            out.push_str("SJOIN");
            let _ = write!(out, " {}", p.timestamp);
            append_param(out, &p.channel, 1)?;
            if !p.modes.is_empty() {
                append_param(out, &p.modes, 2)?;
            }
            // Members are joined with spaces into one trailing parameter, so
            // a member must be non-empty, contain no space, and not start with
            // an UnrealIRCd list-mode prefix (`&`, `"`, `'`).
            if let Some(member) = p
                .members
                .iter()
                .find(|m| m.is_empty() || m.contains(' ') || m.starts_with(['&', '"', '\'']))
            {
                return Err(SerializeError::InvalidField {
                    field: "SJOIN member",
                    value: member.clone(),
                });
            }
            let members = p.members.join(" ");
            append_trailing(out, &members);
        }
        IrcCommand::Part { channel, reason } => {
            out.push_str("PART");
            append_param(out, channel, 0)?;
            if let Some(r) = reason {
                append_trailing(out, r);
            }
        }
        IrcCommand::Kick {
            channel,
            target,
            reason,
        } => {
            out.push_str("KICK");
            append_param(out, channel, 0)?;
            append_param(out, target, 1)?;
            if let Some(r) = reason {
                append_trailing(out, r);
            }
        }
        IrcCommand::Kill { target, reason } => {
            out.push_str("KILL");
            append_param(out, target, 0)?;
            append_trailing(out, reason);
        }
        IrcCommand::Nick {
            new_nick,
            timestamp,
        } => {
            out.push_str("NICK");
            append_param(out, new_nick, 0)?;
            let _ = write!(out, " {timestamp}");
        }
        IrcCommand::Quit { reason } => {
            out.push_str("QUIT");
            append_trailing(out, reason);
        }
        IrcCommand::Away { reason } => {
            out.push_str("AWAY");
            if let Some(r) = reason {
                append_trailing(out, r);
            }
        }
        IrcCommand::Svsnick {
            target_uid,
            new_nick,
            timestamp,
        } => {
            out.push_str("SVSNICK");
            append_param(out, target_uid, 0)?;
            append_param(out, new_nick, 1)?;
            if let Some(ts) = timestamp {
                let _ = write!(out, " :{ts}");
            }
        }
        IrcCommand::Privmsg { target, text } => {
            out.push_str("PRIVMSG");
            append_param(out, target, 0)?;
            append_trailing(out, text);
        }
        IrcCommand::Notice { target, text } => {
            out.push_str("NOTICE");
            append_param(out, target, 0)?;
            append_trailing(out, text);
        }
        IrcCommand::Ping { token } => {
            out.push_str("PING");
            append_trailing(out, token);
        }
        IrcCommand::Pong { server, token } => {
            out.push_str("PONG");
            append_param(out, server, 0)?;
            append_trailing(out, token);
        }
        IrcCommand::Eos => {
            out.push_str("EOS");
        }
        IrcCommand::Error { message } => {
            out.push_str("ERROR");
            append_trailing(out, message);
        }
        IrcCommand::Raw { command, params } => {
            if command.is_empty()
                || command.contains(' ')
                || command.starts_with(':')
                || command.starts_with('@')
                || is_typed_command(command)
            {
                return Err(SerializeError::InvalidField {
                    field: "command",
                    value: command.clone(),
                });
            }
            out.push_str(command);
            if let Some((last, rest)) = params.split_last() {
                for (i, param) in rest.iter().enumerate() {
                    append_param(out, param, i)?;
                }
                append_trailing(out, last);
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // ---- Helpers -----------------------------------------------------------

    fn uid() -> UidParams {
        UidParams {
            nick: "Alice".to_string(),
            hop_count: 1,
            timestamp: 1_700_000_000,
            ident: "alice".to_string(),
            host: "discord.invalid".to_string(),
            uid: "ABC000001".to_string(),
            services_stamp: "0".to_string(),
            umodes: "+i".to_string(),
            vhost: "*".to_string(),
            cloaked_host: "*".to_string(),
            ip: "*".to_string(),
            realname: "Alice Smith".to_string(),
        }
    }

    fn sjoin() -> SjoinParams {
        SjoinParams {
            timestamp: 1_700_000_000,
            channel: "#general".to_string(),
            modes: "+".to_string(),
            members: vec!["@ABC000001".to_string(), "ABC000002".to_string()],
        }
    }

    fn msg(command: IrcCommand) -> IrcMessage {
        IrcMessage {
            tags: vec![],
            prefix: None,
            command,
        }
    }

    // ---- Parsing: error cases ----------------------------------------------

    #[test]
    fn parse_empty_string_is_error() {
        assert_eq!(IrcMessage::parse(""), Err(ParseError::Empty));
    }

    #[test]
    fn parse_whitespace_only_is_error() {
        assert_eq!(IrcMessage::parse("   "), Err(ParseError::Empty));
    }

    #[test]
    fn parse_crlf_only_is_error() {
        assert_eq!(IrcMessage::parse("\r\n"), Err(ParseError::Empty));
    }

    #[test]
    fn parse_uid_extra_params_succeeds() {
        // 13 params: a hypothetical future field inserted between ip and realname.
        // Greedy parsing takes the first 11 positional fields and uses the trailing
        // (last) param as realname, so the extra non-trailing param is ignored.
        let line =
            "UID Alice 1 1700000000 alice discord.invalid ABC000001 0 +i * * * future :Alice Smith";
        let result = IrcMessage::parse(line).unwrap();
        let IrcCommand::Uid(ref p) = result.command else {
            panic!("expected Uid");
        };
        assert_eq!(p.nick, "Alice");
        assert_eq!(p.ip, "*");
        assert_eq!(p.realname, "Alice Smith"); // trailing is still the realname
    }

    #[test]
    fn parse_server_extra_params_succeeds() {
        // SERVER with 4 params (1 extra before the trailing description).
        let result =
            IrcMessage::parse("SERVER irc.example.net 1 future_field :IRC network").unwrap();
        let IrcCommand::Server {
            ref description, ..
        } = result.command
        else {
            panic!("expected Server");
        };
        assert_eq!(description, "IRC network"); // trailing is still description
    }

    #[test]
    fn parse_privmsg_extra_params_succeeds() {
        // PRIVMSG with 3 params (1 extra between target and text).
        let result = IrcMessage::parse("PRIVMSG #general future_field :hello").unwrap();
        let IrcCommand::Privmsg {
            ref target,
            ref text,
        } = result.command
        else {
            panic!("expected Privmsg");
        };
        assert_eq!(target, "#general");
        assert_eq!(text, "hello"); // trailing is still the message text
    }

    // ---- Parsing: CRLF stripping -------------------------------------------

    #[test]
    fn parse_strips_crlf() {
        let result = IrcMessage::parse("PING :token\r\n").unwrap();
        assert_eq!(
            result.command,
            IrcCommand::Ping {
                token: "token".to_string()
            }
        );
    }

    #[test]
    fn parse_strips_lf_only() {
        let result = IrcMessage::parse("PING :token\n").unwrap();
        assert_eq!(
            result.command,
            IrcCommand::Ping {
                token: "token".to_string()
            }
        );
    }

    // ---- Parsing: tags -----------------------------------------------------

    #[test]
    fn parse_tag_with_value() {
        let msg = IrcMessage::parse("@time=2024-01-01T00:00:00.000Z PING :x").unwrap();
        assert_eq!(
            msg.tags,
            vec![(
                "time".to_string(),
                Some("2024-01-01T00:00:00.000Z".to_string())
            )]
        );
    }

    #[test]
    fn parse_tag_without_value() {
        let msg = IrcMessage::parse("@draft/typing PING :x").unwrap();
        assert_eq!(msg.tags, vec![("draft/typing".to_string(), None)]);
    }

    #[test]
    fn parse_multiple_tags() {
        let msg = IrcMessage::parse("@time=123;msgid=abc PING :x").unwrap();
        assert_eq!(
            msg.tags,
            vec![
                ("time".to_string(), Some("123".to_string())),
                ("msgid".to_string(), Some("abc".to_string())),
            ]
        );
    }

    #[test]
    fn parse_tag_value_unescapes_space() {
        let msg = IrcMessage::parse("@key=hello\\sworld PING :x").unwrap();
        assert_eq!(msg.tags[0].1, Some("hello world".to_string()));
    }

    #[test]
    fn parse_tag_value_unescapes_semicolon() {
        let msg = IrcMessage::parse("@key=a\\:b PING :x").unwrap();
        assert_eq!(msg.tags[0].1, Some("a;b".to_string()));
    }

    #[test]
    fn parse_tag_value_unescapes_backslash() {
        let msg = IrcMessage::parse("@key=a\\\\b PING :x").unwrap();
        assert_eq!(msg.tags[0].1, Some("a\\b".to_string()));
    }

    // ---- Parsing: prefix ---------------------------------------------------

    #[test]
    fn parse_prefix() {
        let msg = IrcMessage::parse(":server.example PING :x").unwrap();
        assert_eq!(msg.prefix, Some("server.example".to_string()));
    }

    #[test]
    fn parse_tags_and_prefix() {
        let msg = IrcMessage::parse("@time=1 :server.example PRIVMSG #ch :hello").unwrap();
        assert_eq!(msg.tags.len(), 1);
        assert_eq!(msg.prefix, Some("server.example".to_string()));
        assert_eq!(
            msg.command,
            IrcCommand::Privmsg {
                target: "#ch".to_string(),
                text: "hello".to_string(),
            }
        );
    }

    // ---- Parsing: individual commands --------------------------------------

    #[test]
    fn parse_privmsg_text_with_spaces() {
        let msg = IrcMessage::parse("PRIVMSG #general :hello world and more").unwrap();
        assert_eq!(
            msg.command,
            IrcCommand::Privmsg {
                target: "#general".to_string(),
                text: "hello world and more".to_string(),
            }
        );
    }

    #[test]
    fn parse_ping() {
        let msg = IrcMessage::parse("PING :irc.example.net").unwrap();
        assert_eq!(
            msg.command,
            IrcCommand::Ping {
                token: "irc.example.net".to_string()
            }
        );
    }

    #[test]
    fn parse_pong() {
        let msg = IrcMessage::parse("PONG discord.invalid :irc.example.net").unwrap();
        assert_eq!(
            msg.command,
            IrcCommand::Pong {
                server: "discord.invalid".to_string(),
                token: "irc.example.net".to_string(),
            }
        );
    }

    #[test]
    fn parse_pass() {
        let msg = IrcMessage::parse("PASS :s3cr3t").unwrap();
        assert_eq!(
            msg.command,
            IrcCommand::Pass {
                password: "s3cr3t".to_string()
            }
        );
    }

    #[test]
    fn parse_server() {
        let msg = IrcMessage::parse("SERVER irc.example.net 1 :IRC network").unwrap();
        assert_eq!(
            msg.command,
            IrcCommand::Server {
                name: "irc.example.net".to_string(),
                hop_count: 1,
                description: "IRC network".to_string(),
            }
        );
    }

    #[test]
    fn parse_sid() {
        let msg = IrcMessage::parse("SID irc.example.net 1 001 :IRC network").unwrap();
        assert_eq!(
            msg.command,
            IrcCommand::Sid {
                name: "irc.example.net".to_string(),
                hop_count: 1,
                sid: "001".to_string(),
                description: "IRC network".to_string(),
            }
        );
    }

    #[test]
    fn parse_protoctl() {
        let msg = IrcMessage::parse("PROTOCTL NOQUIT EAUTH=server.net,1.0 SID").unwrap();
        assert_eq!(
            msg.command,
            IrcCommand::Protoctl {
                tokens: vec![
                    "NOQUIT".to_string(),
                    "EAUTH=server.net,1.0".to_string(),
                    "SID".to_string(),
                ]
            }
        );
    }

    #[test]
    fn parse_uid_full() {
        let line = "UID Alice 1 1700000000 alice discord.invalid ABC000001 0 +i * * * :Alice Smith";
        let msg = IrcMessage::parse(line).unwrap();
        assert_eq!(msg.command, IrcCommand::Uid(uid()));
    }

    #[test]
    fn parse_uid_realname_with_spaces() {
        let line = "UID Bob 1 1700000000 bob discord.invalid ABC000002 0 +i * * * :Bob the Builder";
        let msg = IrcMessage::parse(line).unwrap();
        if let IrcCommand::Uid(p) = msg.command {
            assert_eq!(p.realname, "Bob the Builder");
        } else {
            panic!("expected Uid");
        }
    }

    #[test]
    fn parse_sjoin_basic() {
        let line = "SJOIN 1700000000 #general + :@ABC000001 ABC000002";
        let msg = IrcMessage::parse(line).unwrap();
        assert_eq!(msg.command, IrcCommand::Sjoin(sjoin()));
    }

    #[test]
    fn parse_sjoin_single_member() {
        let line = "SJOIN 1700000000 #general + :ABC000001";
        let msg = IrcMessage::parse(line).unwrap();
        if let IrcCommand::Sjoin(p) = msg.command {
            assert_eq!(p.members, vec!["ABC000001"]);
        } else {
            panic!("expected Sjoin");
        }
    }

    /// `UnrealIRCd` omits the modes parameter when no channel modes are set.
    /// The parser must accept 3 parameters (timestamp, channel, trailing members).
    #[test]
    fn parse_sjoin_without_modes() {
        let line = ":001 SJOIN 1700000000 #general :@ABC000001";
        let msg = IrcMessage::parse(line).unwrap();
        if let IrcCommand::Sjoin(p) = msg.command {
            assert_eq!(p.timestamp, 1_700_000_000);
            assert_eq!(p.channel, "#general");
            assert_eq!(p.modes, "");
            assert_eq!(p.members, vec!["@ABC000001"]);
        } else {
            panic!("expected Sjoin");
        }
    }

    /// Same as above but with tags, matching the exact format seen from
    /// `UnrealIRCd` in e2e tests.
    #[test]
    fn parse_sjoin_without_modes_with_tags() {
        let line = "@msgid=abc123;time=2026-03-31T16:04:39.364Z :001 SJOIN 1774973079 #e2e-test :@0013XNP01";
        let msg = IrcMessage::parse(line).unwrap();
        if let IrcCommand::Sjoin(p) = msg.command {
            assert_eq!(p.timestamp, 1_774_973_079);
            assert_eq!(p.channel, "#e2e-test");
            assert_eq!(p.modes, "");
            assert_eq!(p.members, vec!["@0013XNP01"]);
        } else {
            panic!("expected Sjoin");
        }
    }

    #[test]
    fn parse_quit() {
        let msg = IrcMessage::parse("QUIT :Leaving").unwrap();
        assert_eq!(
            msg.command,
            IrcCommand::Quit {
                reason: "Leaving".to_string()
            }
        );
    }

    #[test]
    fn parse_part_without_reason() {
        let msg = IrcMessage::parse("PART #general").unwrap();
        assert_eq!(
            msg.command,
            IrcCommand::Part {
                channel: "#general".to_string(),
                reason: None
            }
        );
    }

    #[test]
    fn parse_part_with_reason() {
        let msg = IrcMessage::parse("PART #general :Goodbye").unwrap();
        assert_eq!(
            msg.command,
            IrcCommand::Part {
                channel: "#general".to_string(),
                reason: Some("Goodbye".to_string()),
            }
        );
    }

    #[test]
    fn parse_kick_without_reason() {
        let msg = IrcMessage::parse("KICK #general ABC000001").unwrap();
        assert_eq!(
            msg.command,
            IrcCommand::Kick {
                channel: "#general".to_string(),
                target: "ABC000001".to_string(),
                reason: None,
            }
        );
    }

    #[test]
    fn parse_kick_with_reason() {
        let msg = IrcMessage::parse("KICK #general ABC000001 :spamming").unwrap();
        assert_eq!(
            msg.command,
            IrcCommand::Kick {
                channel: "#general".to_string(),
                target: "ABC000001".to_string(),
                reason: Some("spamming".to_string()),
            }
        );
    }

    #[test]
    fn parse_kill() {
        let msg = IrcMessage::parse(":001OPER01 KILL 002AAAAAA :Killed (reason)").unwrap();
        assert_eq!(msg.prefix, Some("001OPER01".to_string()));
        assert_eq!(
            msg.command,
            IrcCommand::Kill {
                target: "002AAAAAA".to_string(),
                reason: "Killed (reason)".to_string(),
            }
        );
    }

    #[test]
    fn parse_nick() {
        let msg = IrcMessage::parse("NICK Alice2 1700000001").unwrap();
        assert_eq!(
            msg.command,
            IrcCommand::Nick {
                new_nick: "Alice2".to_string(),
                timestamp: 1_700_000_001
            }
        );
    }

    #[test]
    fn parse_away_set() {
        let msg = IrcMessage::parse("AWAY :Be right back").unwrap();
        assert_eq!(
            msg.command,
            IrcCommand::Away {
                reason: Some("Be right back".to_string())
            }
        );
    }

    #[test]
    fn parse_away_unset() {
        let msg = IrcMessage::parse("AWAY").unwrap();
        assert_eq!(msg.command, IrcCommand::Away { reason: None });
    }

    #[test]
    fn parse_svsnick() {
        let msg = IrcMessage::parse("SVSNICK ABC000001 Alice2").unwrap();
        assert_eq!(
            msg.command,
            IrcCommand::Svsnick {
                target_uid: "ABC000001".to_string(),
                new_nick: "Alice2".to_string(),
                timestamp: None,
            }
        );
    }

    #[test]
    fn parse_notice() {
        let msg = IrcMessage::parse("NOTICE Alice :welcome").unwrap();
        assert_eq!(
            msg.command,
            IrcCommand::Notice {
                target: "Alice".to_string(),
                text: "welcome".to_string()
            }
        );
    }

    #[test]
    fn parse_eos() {
        let msg = IrcMessage::parse("EOS").unwrap();
        assert_eq!(msg.command, IrcCommand::Eos);
    }

    #[test]
    fn parse_error() {
        let msg = IrcMessage::parse("ERROR :Closing link").unwrap();
        assert_eq!(
            msg.command,
            IrcCommand::Error {
                message: "Closing link".to_string()
            }
        );
    }

    #[test]
    fn parse_unknown_command_becomes_raw() {
        let msg = IrcMessage::parse("FOOBAR param1 :trailing value").unwrap();
        assert_eq!(
            msg.command,
            IrcCommand::Raw {
                command: "FOOBAR".to_string(),
                params: vec!["param1".to_string(), "trailing value".to_string()],
            }
        );
    }

    #[test]
    fn parse_command_case_insensitive() {
        // Commands on the wire are uppercase but the parser should be lenient.
        let msg = IrcMessage::parse("eos").unwrap();
        assert_eq!(msg.command, IrcCommand::Eos);
    }

    // ---- Serialization: basic ----------------------------------------------

    #[test]
    fn serialize_eos() {
        assert_eq!(msg(IrcCommand::Eos).to_wire().unwrap(), "EOS\r\n");
    }

    #[test]
    fn serialize_ping() {
        let m = msg(IrcCommand::Ping {
            token: "irc.example.net".to_string(),
        });
        assert_eq!(m.to_wire().unwrap(), "PING :irc.example.net\r\n");
    }

    #[test]
    fn serialize_privmsg_trailing_can_have_spaces() {
        let m = msg(IrcCommand::Privmsg {
            target: "#general".to_string(),
            text: "hello world".to_string(),
        });
        assert_eq!(m.to_wire().unwrap(), "PRIVMSG #general :hello world\r\n");
    }

    #[test]
    fn serialize_away_none() {
        let m = msg(IrcCommand::Away { reason: None });
        assert_eq!(m.to_wire().unwrap(), "AWAY\r\n");
    }

    #[test]
    fn serialize_away_some() {
        let m = msg(IrcCommand::Away {
            reason: Some("afk".to_string()),
        });
        assert_eq!(m.to_wire().unwrap(), "AWAY :afk\r\n");
    }

    #[test]
    fn serialize_part_no_reason() {
        let m = msg(IrcCommand::Part {
            channel: "#general".to_string(),
            reason: None,
        });
        assert_eq!(m.to_wire().unwrap(), "PART #general\r\n");
    }

    #[test]
    fn serialize_part_with_reason() {
        let m = msg(IrcCommand::Part {
            channel: "#general".to_string(),
            reason: Some("Goodbye".to_string()),
        });
        assert_eq!(m.to_wire().unwrap(), "PART #general :Goodbye\r\n");
    }

    #[test]
    fn serialize_error() {
        let m = msg(IrcCommand::Error {
            message: "Closing link".to_string(),
        });
        assert_eq!(m.to_wire().unwrap(), "ERROR :Closing link\r\n");
    }

    // ---- Serialization: prefix and tags ------------------------------------

    #[test]
    fn serialize_with_prefix() {
        let m = IrcMessage {
            tags: vec![],
            prefix: Some("discord.invalid".to_string()),
            command: IrcCommand::Eos,
        };
        assert_eq!(m.to_wire().unwrap(), ":discord.invalid EOS\r\n");
    }

    #[test]
    fn serialize_with_single_tag() {
        let m = IrcMessage {
            tags: vec![(
                "time".to_string(),
                Some("2024-01-01T00:00:00.000Z".to_string()),
            )],
            prefix: None,
            command: IrcCommand::Ping {
                token: "x".to_string(),
            },
        };
        assert_eq!(
            m.to_wire().unwrap(),
            "@time=2024-01-01T00:00:00.000Z PING :x\r\n"
        );
    }

    #[test]
    fn serialize_with_valueless_tag() {
        let m = IrcMessage {
            tags: vec![("draft/typing".to_string(), None)],
            prefix: None,
            command: IrcCommand::Eos,
        };
        assert_eq!(m.to_wire().unwrap(), "@draft/typing EOS\r\n");
    }

    #[test]
    fn serialize_tag_value_escapes_space() {
        let m = IrcMessage {
            tags: vec![("key".to_string(), Some("hello world".to_string()))],
            prefix: None,
            command: IrcCommand::Eos,
        };
        let wire = m.to_wire().unwrap();
        assert!(wire.starts_with("@key=hello\\sworld "), "got: {wire:?}");
    }

    #[test]
    fn serialize_tag_value_escapes_semicolon() {
        let m = IrcMessage {
            tags: vec![("key".to_string(), Some("a;b".to_string()))],
            prefix: None,
            command: IrcCommand::Eos,
        };
        let wire = m.to_wire().unwrap();
        assert!(wire.starts_with("@key=a\\:b "), "got: {wire:?}");
    }

    #[test]
    fn serialize_multiple_tags_separated_by_semicolons() {
        let m = IrcMessage {
            tags: vec![
                ("time".to_string(), Some("123".to_string())),
                ("msgid".to_string(), Some("abc".to_string())),
            ],
            prefix: None,
            command: IrcCommand::Eos,
        };
        let wire = m.to_wire().unwrap();
        assert!(wire.starts_with("@time=123;msgid=abc "), "got: {wire:?}");
    }

    // ---- Serialization: UID and SJOIN --------------------------------------

    #[test]
    fn serialize_uid() {
        let m = msg(IrcCommand::Uid(uid()));
        let wire = m.to_wire().unwrap();
        assert_eq!(
            wire,
            "UID Alice 1 1700000000 alice discord.invalid ABC000001 0 +i * * * :Alice Smith\r\n"
        );
    }

    #[test]
    fn serialize_sjoin() {
        let m = msg(IrcCommand::Sjoin(sjoin()));
        let wire = m.to_wire().unwrap();
        assert_eq!(
            wire,
            "SJOIN 1700000000 #general + :@ABC000001 ABC000002\r\n"
        );
    }

    // ---- Serialization: error cases ----------------------------------------

    #[test]
    fn serialize_invalid_param_with_space_is_error() {
        let m = msg(IrcCommand::Privmsg {
            target: "has space".to_string(),
            text: "ok".to_string(),
        });
        assert_eq!(
            m.to_wire(),
            Err(SerializeError::InvalidParam {
                index: 0,
                value: "has space".to_string(),
            })
        );
    }

    #[test]
    fn serialize_invalid_param_empty_is_error() {
        let m = msg(IrcCommand::Privmsg {
            target: String::new(),
            text: "ok".to_string(),
        });
        assert_eq!(
            m.to_wire(),
            Err(SerializeError::InvalidParam {
                index: 0,
                value: String::new()
            })
        );
    }

    #[test]
    fn serialize_line_too_long_is_error() {
        // Build a PRIVMSG whose body pushes the line past the standard 510-byte body limit.
        let text = "x".repeat(600);
        let m = msg(IrcCommand::Privmsg {
            target: "#ch".to_string(),
            text,
        });
        match m.to_wire() {
            Err(SerializeError::LineTooLong { len, limit }) => {
                assert!(len > limit);
                assert_eq!(limit, IrcMessage::MAX_BODY_BYTES_STD);
            }
            other => panic!("expected LineTooLong, got {other:?}"),
        }
    }

    // ---- Serialization: Raw ------------------------------------------------

    #[test]
    fn serialize_raw_no_params() {
        let m = msg(IrcCommand::Raw {
            command: "FOO".to_string(),
            params: vec![],
        });
        assert_eq!(m.to_wire().unwrap(), "FOO\r\n");
    }

    #[test]
    fn serialize_raw_single_param_becomes_trailing() {
        let m = msg(IrcCommand::Raw {
            command: "FOO".to_string(),
            params: vec!["bar".to_string()],
        });
        assert_eq!(m.to_wire().unwrap(), "FOO :bar\r\n");
    }

    #[test]
    fn serialize_raw_last_param_is_trailing() {
        let m = msg(IrcCommand::Raw {
            command: "FOO".to_string(),
            params: vec!["a".to_string(), "b c".to_string()],
        });
        assert_eq!(m.to_wire().unwrap(), "FOO a :b c\r\n");
    }

    // ---- Display -----------------------------------------------------------

    #[test]
    fn display_produces_wire_format() {
        let m = msg(IrcCommand::Eos);
        assert_eq!(m.to_string(), "EOS\r\n");
    }

    // ---- Round-trips -------------------------------------------------------

    #[test]
    fn roundtrip_privmsg() {
        let original = IrcMessage {
            tags: vec![],
            prefix: Some("ABC000001".to_string()),
            command: IrcCommand::Privmsg {
                target: "#general".to_string(),
                text: "hello world".to_string(),
            },
        };
        let wire = original.to_wire().unwrap();
        let parsed = IrcMessage::parse(&wire).unwrap();
        assert_eq!(parsed, original);
    }

    #[test]
    fn roundtrip_uid() {
        let original = msg(IrcCommand::Uid(uid()));
        let wire = original.to_wire().unwrap();
        let parsed = IrcMessage::parse(&wire).unwrap();
        assert_eq!(parsed, original);
    }

    #[test]
    fn roundtrip_sjoin() {
        let original = IrcMessage {
            tags: vec![],
            prefix: Some("001".to_string()),
            command: IrcCommand::Sjoin(sjoin()),
        };
        let wire = original.to_wire().unwrap();
        let parsed = IrcMessage::parse(&wire).unwrap();
        assert_eq!(parsed, original);
    }

    #[test]
    fn roundtrip_with_tags() {
        let original = IrcMessage {
            tags: vec![
                (
                    "time".to_string(),
                    Some("2024-01-01T00:00:00.000Z".to_string()),
                ),
                ("msgid".to_string(), Some("abc;def".to_string())),
            ],
            prefix: Some("ABC000001".to_string()),
            command: IrcCommand::Privmsg {
                target: "#test".to_string(),
                text: "message with spaces".to_string(),
            },
        };
        let wire = original.to_wire().unwrap();
        let parsed = IrcMessage::parse(&wire).unwrap();
        assert_eq!(parsed, original);
    }

    // ---- Property-based round-trips ----------------------------------------

    use hegel::prelude::*;

    // ---- Line injection (spec 07: no NUL/CR/LF) ----------------------------

    /// Text that often contains CR, LF, NUL, spaces, and colons, mixed with
    /// arbitrary Unicode.
    fn hostile_text() -> impl PrintableGenerator<String> {
        gs::vecs(hegel::one_of!(
            gs::sampled_from(vec!["\r", "\n", "\0", "\r\n", " ", ":"]).map(str::to_string),
            gs::text().max_size(10),
        ))
        .max_size(6)
        .map(|parts: Vec<String>| parts.concat())
    }

    /// A field value: often valid in any position (a middle-parameter token),
    /// often valid only as a trailing parameter (text with spaces and
    /// colons), and sometimes hostile.
    fn field_text() -> impl PrintableGenerator<String> {
        hegel::one_of!(
            gs::from_regex("[A-Za-z0-9#&+@._-]{1,10}"),
            crate::formatting::test_support::non_control_text(0, 10),
            hostile_text(),
        )
    }

    /// Any `IrcCommand` variant, with every string field from `field_text`.
    #[hegel::composite]
    fn hostile_command(tc: &hegel::TestCase) -> IrcCommand {
        let text = || tc.draw(field_text());
        let opt_text = || tc.draw(gs::optional(field_text()));
        let list = || tc.draw(gs::vecs(field_text()).max_size(3));
        match tc.draw(gs::integers::<u8>().max_value(19)) {
            0 => IrcCommand::Pass { password: text() },
            1 => IrcCommand::Server {
                name: text(),
                hop_count: tc.draw(gs::integers()),
                description: text(),
            },
            2 => IrcCommand::Sid {
                name: text(),
                hop_count: tc.draw(gs::integers()),
                sid: text(),
                description: text(),
            },
            3 => IrcCommand::Protoctl { tokens: list() },
            4 => IrcCommand::Uid(UidParams {
                nick: text(),
                hop_count: tc.draw(gs::integers()),
                timestamp: tc.draw(gs::integers()),
                ident: text(),
                host: text(),
                uid: text(),
                services_stamp: text(),
                umodes: text(),
                vhost: text(),
                cloaked_host: text(),
                ip: text(),
                realname: text(),
            }),
            5 => IrcCommand::Sjoin(SjoinParams {
                timestamp: tc.draw(gs::integers()),
                channel: text(),
                modes: text(),
                members: list(),
            }),
            6 => IrcCommand::Part {
                channel: text(),
                reason: opt_text(),
            },
            7 => IrcCommand::Kill {
                target: text(),
                reason: text(),
            },
            8 => IrcCommand::Kick {
                channel: text(),
                target: text(),
                reason: opt_text(),
            },
            9 => IrcCommand::Nick {
                new_nick: text(),
                timestamp: tc.draw(gs::integers()),
            },
            10 => IrcCommand::Quit { reason: text() },
            11 => IrcCommand::Away { reason: opt_text() },
            12 => IrcCommand::Svsnick {
                target_uid: text(),
                new_nick: text(),
                timestamp: tc.draw(gs::optional(gs::integers())),
            },
            13 => IrcCommand::Privmsg {
                target: text(),
                text: text(),
            },
            14 => IrcCommand::Notice {
                target: text(),
                text: text(),
            },
            15 => IrcCommand::Ping { token: text() },
            16 => IrcCommand::Pong {
                server: text(),
                token: text(),
            },
            17 => IrcCommand::Eos,
            18 => IrcCommand::Error { message: text() },
            _ => IrcCommand::Raw {
                command: text(),
                params: list(),
            },
        }
    }

    /// Any message: tags, prefix, and command fields all from `field_text`.
    #[hegel::composite]
    fn any_message(tc: &hegel::TestCase) -> IrcMessage {
        IrcMessage {
            tags: tc.draw(
                gs::vecs(hegel::tuples!(field_text(), gs::optional(field_text()))).max_size(2),
            ),
            prefix: tc.draw(gs::optional(field_text())),
            command: tc.draw(hostile_command()),
        }
    }

    /// Whatever the fields contain, `to_wire` emits exactly one line: no CR,
    /// LF, or NUL before the final CRLF.  Otherwise a field could inject a
    /// second protocol line.  (The round-trip property cannot see this,
    /// because `parse` reads only up to the first line end.)
    #[hegel::test]
    fn to_wire_output_is_a_single_line(tc: TestCase) {
        let msg = tc.draw(any_message());
        if let Ok(wire) = msg.to_wire() {
            let body = wire.strip_suffix("\r\n").expect("line ends with CRLF");
            assert!(!body.contains(['\r', '\n', '\0']), "{wire:?}");
        }
    }

    /// Tag values escape CR and LF instead of rejecting them.
    #[test]
    fn to_wire_escapes_cr_and_lf_in_tag_values() {
        let m = IrcMessage {
            tags: vec![("k".into(), Some("a\rb\nc".into()))],
            ..msg(IrcCommand::Eos)
        };
        assert_eq!(m.to_wire().unwrap(), "@k=a\\rb\\nc EOS\r\n");
    }

    /// Regression: the parser split on any Unicode whitespace, so a parameter
    /// that is only U+00A0 disappeared.  IRC separates fields with the ASCII
    /// space only.
    #[test]
    fn parse_keeps_a_no_break_space_parameter() {
        let parsed = IrcMessage::parse("KICK #chan \u{a0} :bye").unwrap();
        assert_eq!(
            parsed.command,
            IrcCommand::Kick {
                channel: "#chan".into(),
                target: "\u{a0}".into(),
                reason: Some("bye".into()),
            }
        );
    }

    /// Any message that `to_wire` accepts is read back as the same message.
    /// This checks every field of every command: a field that `to_wire`
    /// writes but the receiver reads differently (a split, a shifted
    /// parameter, a second line) is a serializer bug.
    #[hegel::test]
    fn to_wire_round_trips_every_command(tc: TestCase) {
        let msg = tc.draw(any_message());
        if let Ok(wire) = msg.to_wire() {
            // Statistics show how often the generator builds a message that
            // to_wire accepts, so the property is not passing on nothing.
            tc.event("to_wire accepted");
            let parsed = IrcMessage::parse(&wire)
                .unwrap_or_else(|e| panic!("to_wire output {wire:?} does not parse: {e}"));
            assert_eq!(parsed, msg, "wire: {wire:?}");
        }
    }

    /// One case for each serializer rule in spec 07.  The round-trip
    /// property covers these only when every other field is valid, so each
    /// rule also gets a direct case.
    #[test]
    fn to_wire_rejects_each_misreadable_field() {
        let raw = |command: &str| {
            msg(IrcCommand::Raw {
                command: command.into(),
                params: vec!["x".into()],
            })
        };
        let sjoin = |members: &[&str]| {
            msg(IrcCommand::Sjoin(SjoinParams {
                timestamp: 1,
                channel: "#a".into(),
                modes: "+".into(),
                members: members.iter().map(|m| (*m).to_string()).collect(),
            }))
        };
        let with_prefix = |prefix: &str| IrcMessage {
            prefix: Some(prefix.into()),
            ..msg(IrcCommand::Eos)
        };
        let with_tag_key = |key: &str| IrcMessage {
            tags: vec![(key.into(), None)],
            ..msg(IrcCommand::Eos)
        };
        let field = |field: &'static str, value: &str| SerializeError::InvalidField {
            field,
            value: value.into(),
        };
        let cases = [
            (
                msg(IrcCommand::Kill {
                    target: ":x".into(),
                    reason: "r".into(),
                }),
                SerializeError::InvalidParam {
                    index: 0,
                    value: ":x".into(),
                },
            ),
            (with_prefix(""), field("prefix", "")),
            (with_prefix("a b"), field("prefix", "a b")),
            (with_tag_key(""), field("tag key", "")),
            (with_tag_key("a=b"), field("tag key", "a=b")),
            (with_tag_key("a;b"), field("tag key", "a;b")),
            (with_tag_key("a b"), field("tag key", "a b")),
            (raw(""), field("command", "")),
            (raw("A B"), field("command", "A B")),
            (raw(":X"), field("command", ":X")),
            (raw("kick"), field("command", "kick")),
            (raw("PRIVMSG"), field("command", "PRIVMSG")),
            (raw("Eos"), field("command", "Eos")),
            (raw("@X"), field("command", "@X")),
            (sjoin(&["001AAAAAA", ""]), field("SJOIN member", "")),
            (sjoin(&["001AAAAAA", "a b"]), field("SJOIN member", "a b")),
        ];
        for (m, expected) in cases {
            assert_eq!(m.to_wire(), Err(expected), "{m:?}");
        }
    }

    /// Regression: CRLF in PRIVMSG text injected a second command.
    #[test]
    fn to_wire_rejects_crlf_in_trailing_text() {
        let m = msg(IrcCommand::Privmsg {
            target: "#general".into(),
            text: "hi\r\nKILL 001AAAAAA :bye".into(),
        });
        assert_eq!(
            m.to_wire(),
            Err(SerializeError::ForbiddenCharacter { ch: '\r' })
        );
        // Logging formats messages with Display, so it must not panic.
        assert_eq!(
            m.to_string(),
            "<unserializable IRC message: message contains a forbidden character '\\r' \
             (CR, LF, or NUL)>"
        );
    }

    #[hegel::test]
    fn privmsg_roundtrip(tc: TestCase) {
        let target = tc.draw(gs::from_regex("#[a-zA-Z0-9]{1,30}"));
        let text = tc.draw(gs::from_regex("[a-zA-Z0-9 ,.!?]{0,200}"));
        let original = msg(IrcCommand::Privmsg { target, text });
        let wire = original.to_wire().expect("valid privmsg should serialize");
        let parsed = IrcMessage::parse(&wire).expect("serialized wire should parse");
        assert_eq!(parsed, original);
    }

    #[hegel::test]
    fn uid_roundtrip(tc: TestCase) {
        let nick = tc.draw(gs::from_regex("[a-zA-Z][a-zA-Z0-9]{0,15}"));
        let realname = tc.draw(gs::from_regex("[a-zA-Z0-9 ,.!?]{1,50}"));
        let ts = tc.draw(gs::integers::<u64>());
        let mut p = uid();
        p.nick = nick;
        p.realname = realname;
        p.timestamp = ts;
        let original = msg(IrcCommand::Uid(p));
        let wire = original.to_wire().expect("valid uid should serialize");
        let parsed = IrcMessage::parse(&wire).expect("serialized wire should parse");
        assert_eq!(parsed, original);
    }

    #[hegel::test]
    fn tag_value_roundtrip(tc: TestCase) {
        // Characters that need escaping and printable ASCII
        let val = tc.draw(gs::from_regex("[a-zA-Z0-9 ;\\\\]{0,50}"));
        let original = IrcMessage {
            tags: vec![("key".to_string(), Some(val))],
            prefix: None,
            command: IrcCommand::Eos,
        };
        let wire = original.to_wire().expect("should serialize");
        let parsed = IrcMessage::parse(&wire).expect("should parse back");
        assert_eq!(parsed, original);
    }

    /// SJOIN must roundtrip regardless of whether modes are present.
    /// Empty modes means no modes parameter on the wire.
    #[hegel::test]
    fn sjoin_roundtrip(tc: TestCase) {
        let ts = tc.draw(gs::integers::<u64>().max_value(4_000_000_000u64));
        let channel = tc.draw(gs::from_regex("#[a-zA-Z0-9]{1,20}"));
        let modes = tc.draw(gs::optional(gs::from_regex("\\+[ntsipmklr]{0,5}")));
        let member_count = tc.draw(gs::integers::<usize>().min_value(1usize).max_value(5));
        let members: Vec<String> = (0..member_count).map(|i| format!("ABC{i:06}")).collect();
        let original = IrcMessage {
            tags: vec![],
            prefix: Some("001".to_string()),
            command: IrcCommand::Sjoin(SjoinParams {
                timestamp: ts,
                channel,
                modes: modes.unwrap_or_default(),
                members,
            }),
        };
        let wire = original.to_wire().expect("valid sjoin should serialize");
        let parsed = IrcMessage::parse(&wire).expect("serialized wire should parse");
        assert_eq!(parsed, original);
    }

    /// The parser consumes remote input: any string must parse or
    /// error, never panic. Control characters are included, because a
    /// remote server can send any of them.
    #[hegel::test]
    fn parse_never_panics_on_arbitrary_input(tc: TestCase) {
        let line = tc.draw(gs::text().max_size(300));
        let _ = IrcMessage::parse(&line);
    }

    /// Adversarial lines composed from protocol fragments — tag/prefix
    /// sigils, escapes, multibyte text, stray CR/LF, and raw control
    /// bytes — must never panic the parser.
    #[hegel::test]
    fn parse_never_panics_on_composed_fragments(tc: TestCase) {
        let parts = tc.draw(
            gs::vecs(gs::sampled_from(vec![
                "@",
                "@time=",
                "@a=b;c",
                ";",
                "=",
                ":",
                " ",
                "  ",
                ":prefix",
                ":a\u{20AC}b",
                "\u{FFFD}",
                "\\s",
                "\\\\",
                "\\:",
                "UID",
                "SJOIN",
                "PRIVMSG",
                "PING",
                "EOS",
                "SERVER",
                "#chan",
                "1700000000",
                "+i",
                "*",
                "trailing text",
                "\r",
                "\n",
                "\r\n",
                "\t",
                "\x01",
                "\x00",
            ]))
            .max_size(11),
        );
        let line = parts.concat();
        let _ = IrcMessage::parse(&line);
    }

    // ---- Boundary: standard and BIGLINES body limits -----------------------

    /// Exactly 510 body bytes (excluding \r\n) succeeds without BIGLINES.
    #[test]
    fn serialize_exactly_510_bytes_succeeds() {
        // "PRIVMSG #ch :" = 13 bytes; pad text to reach exactly 510.
        let text = "x".repeat(IrcMessage::MAX_BODY_BYTES_STD - 13);
        let m = msg(IrcCommand::Privmsg {
            target: "#ch".to_string(),
            text,
        });
        assert!(m.to_wire().is_ok(), "510-byte body should succeed");
    }

    /// 511 body bytes fails without BIGLINES and succeeds with BIGLINES.
    #[test]
    fn serialize_511_bytes_fails_standard_succeeds_biglines() {
        let text = "x".repeat(IrcMessage::MAX_BODY_BYTES_STD - 13 + 1);
        let m = msg(IrcCommand::Privmsg {
            target: "#ch".to_string(),
            text,
        });
        assert!(
            matches!(
                m.to_wire(),
                Err(SerializeError::LineTooLong {
                    len: 511,
                    limit: 510
                })
            ),
            "511-byte body should fail without BIGLINES"
        );
        assert!(
            m.to_wire_with_biglines(true).is_ok(),
            "511-byte body should succeed with BIGLINES"
        );
    }

    /// BIGLINES enforces the 16,382-byte body limit and 8,191-byte tag limit.
    #[test]
    fn serialize_biglines_and_tag_limits() {
        let exact_body = msg(IrcCommand::Privmsg {
            target: "#ch".to_string(),
            text: "x".repeat(IrcMessage::MAX_BODY_BYTES_BIGLINES - 13),
        });
        assert!(exact_body.to_wire_with_biglines(true).is_ok());

        let over_body = msg(IrcCommand::Privmsg {
            target: "#ch".to_string(),
            text: "x".repeat(IrcMessage::MAX_BODY_BYTES_BIGLINES - 13 + 1),
        });
        assert!(matches!(
            over_body.to_wire_with_biglines(true),
            Err(SerializeError::LineTooLong { limit: 16_382, .. })
        ));

        let over_tags = IrcMessage {
            tags: vec![("k".into(), Some("a".repeat(IrcMessage::MAX_TAG_BYTES)))],
            prefix: None,
            command: IrcCommand::Eos,
        };
        assert!(matches!(
            over_tags.to_wire_with_biglines(true),
            Err(SerializeError::LineTooLong { limit: 8191, .. })
        ));

        // Exact MAX_TAG_BYTES tag section ("@k=" is 3 bytes + 8,188 'a's = 8,191 bytes) succeeds.
        let exact_tags = IrcMessage {
            tags: vec![("k".into(), Some("a".repeat(IrcMessage::MAX_TAG_BYTES - 3)))],
            prefix: None,
            command: IrcCommand::Eos,
        };
        assert!(
            exact_tags.to_wire_with_biglines(false).is_ok(),
            "exact MAX_TAG_BYTES tag section must succeed"
        );

        // Tags + body must be checked independently: 300-byte tag section + 400-byte body
        // exceeds 510 total bytes, yet succeeds under standard 510-byte body limit.
        let tagged_body = IrcMessage {
            tags: vec![("k".into(), Some("a".repeat(300)))],
            prefix: None,
            command: IrcCommand::Privmsg {
                target: "#ch".to_string(),
                text: "x".repeat(400),
            },
        };
        assert!(
            tagged_body.to_wire_with_biglines(false).is_ok(),
            "body_len must exclude tag bytes"
        );
    }

    #[test]
    fn parse_sjoin_three_params_without_trailing_colon_parses_single_member() {
        let msg = IrcMessage::parse(":001 SJOIN 1700000000 #chan 001AAAA").unwrap();
        let IrcCommand::Sjoin(p) = msg.command else {
            panic!("expected Sjoin");
        };
        assert_eq!(p.modes, "");
        assert_eq!(p.members, vec!["001AAAA"]);
    }

    // ---- MissingParams errors when known commands have too few params ------

    /// Every known command with fewer than its required parameters must
    /// produce a `MissingParams` error carrying the exact command name,
    /// requirement, and actual count.
    #[test]
    fn known_commands_with_too_few_params_error() {
        let cases: &[(&str, &str, usize, usize)] = &[
            ("UID Alice 1 :only three params", "UID", 12, 3),
            ("UID", "UID", 12, 0),
            ("SJOIN 12345 #test", "SJOIN", 3, 2),
            ("SERVER irc.example.net", "SERVER", 3, 1),
            ("SID irc.example.net 1 001", "SID", 4, 3),
            ("PART", "PART", 1, 0),
            ("KICK #general", "KICK", 2, 1),
            ("KILL", "KILL", 2, 0),
            ("NICK Alice2", "NICK", 2, 1),
            ("SVSNICK ABC000001", "SVSNICK", 2, 1),
            ("PRIVMSG #general", "PRIVMSG", 2, 1),
            ("NOTICE Alice", "NOTICE", 2, 1),
            ("PONG discord.invalid", "PONG", 2, 1),
        ];
        for &(line, command, required, got) in cases {
            assert_eq!(
                IrcMessage::parse(line),
                Err(ParseError::MissingParams {
                    command: command.to_string(),
                    required,
                    got
                }),
                "line: {line:?}"
            );
        }
    }

    // ---- warn_extra_params behaviour ---------------------------------------

    /// Parsing with *more* params than expected must emit a tracing WARN.
    ///
    /// This test (and the companion below) are the only tests that need
    /// `tracing-test`; they kill the four `warn_extra_params` mutations that
    /// otherwise survive (the function only produces a log side-effect).
    #[test]
    #[tracing_test::traced_test]
    fn parse_extra_params_logs_warn() {
        // SERVER normally takes 3 params; supply 4 (one extra before trailing).
        IrcMessage::parse("SERVER irc.example.net 1 future_field :IRC network").unwrap();
        assert!(
            logs_contain("ignoring"),
            "expected a WARN about extra params"
        );
    }

    /// Parsing with *exactly* the expected param count must NOT emit a WARN.
    #[test]
    #[tracing_test::traced_test]
    fn parse_exact_params_no_warn() {
        IrcMessage::parse("SERVER irc.example.net 1 :IRC network").unwrap();
        assert!(
            !logs_contain("ignoring"),
            "unexpected WARN for exact param count"
        );
    }

    #[test]
    fn parse_leading_space_before_tags() {
        let msg = IrcMessage::parse("  @time=1 :001 PING :x").unwrap();
        assert_eq!(msg.tags, vec![("time".to_string(), Some("1".to_string()))]);
        assert_eq!(msg.prefix, Some("001".to_string()));
        assert_eq!(
            msg.command,
            IrcCommand::Ping {
                token: "x".to_string()
            }
        );
    }

    #[test]
    fn parse_empty_prefix_is_error() {
        assert!(IrcMessage::parse(": EOS").is_err());
    }

    #[test]
    fn parse_ignores_empty_tag_key() {
        let msg = IrcMessage::parse("@=val;time=1 EOS").unwrap();
        assert_eq!(msg.tags, vec![("time".to_string(), Some("1".to_string()))]);
    }

    #[test]
    #[tracing_test::traced_test]
    fn parse_two_param_ping_uses_origin_without_warn() {
        let msg = IrcMessage::parse(":001 PING irc.uplink.net discord.invalid").unwrap();
        assert_eq!(
            msg.command,
            IrcCommand::Ping {
                token: "irc.uplink.net".to_string()
            }
        );
        assert!(
            !logs_contain("ignoring"),
            "2-param PING must not warn about extra params"
        );
    }

    #[test]
    #[tracing_test::traced_test]
    fn parse_three_param_svsnick_without_warn() {
        let msg = IrcMessage::parse(":001 SVSNICK ABC000001 Alice2 :1700000000").unwrap();
        assert_eq!(
            msg.command,
            IrcCommand::Svsnick {
                target_uid: "ABC000001".to_string(),
                new_nick: "Alice2".to_string(),
                timestamp: Some(1_700_000_000),
            }
        );
        assert!(
            !logs_contain("ignoring"),
            "3-param SVSNICK must not warn about extra params"
        );
        assert_eq!(
            msg.to_wire().unwrap(),
            ":001 SVSNICK ABC000001 Alice2 :1700000000\r\n"
        );
    }

    #[test]
    fn parse_sjoin_mode_only_without_trailing_has_no_members() {
        let msg1 = IrcMessage::parse(":001 SJOIN 1700000000 #chan +nt").unwrap();
        let IrcCommand::Sjoin(p1) = msg1.command else {
            panic!("expected Sjoin");
        };
        assert_eq!(p1.modes, "+nt");
        assert!(p1.members.is_empty(), "got members: {:?}", p1.members);

        let msg2 = IrcMessage::parse(":001 SJOIN 1700000000 #chan +l 10").unwrap();
        let IrcCommand::Sjoin(p2) = msg2.command else {
            panic!("expected Sjoin");
        };
        assert_eq!(p2.modes, "+l");
        assert!(p2.members.is_empty(), "got members: {:?}", p2.members);
    }

    #[test]
    fn parse_sjoin_filters_ban_exempt_invex_list_entries() {
        let msg = IrcMessage::parse(
            ":001 SJOIN 1700000000 #chan + :@001AAAA &*!*@bad.host \"*!*@exempt '*!*@invex +001BBBB",
        )
        .unwrap();
        let IrcCommand::Sjoin(p) = msg.command else {
            panic!("expected Sjoin");
        };
        assert_eq!(p.members, vec!["@001AAAA", "+001BBBB"]);
    }
}
