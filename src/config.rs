use std::path::{Path, PathBuf};

use serde::Deserialize;

// ---------------------------------------------------------------------------
// Error type
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("could not read config file: {0}")]
    Io(#[from] std::io::Error),
    #[error("config file is not valid TOML: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("invalid config: {0}")]
    Validation(String),
}

// ---------------------------------------------------------------------------
// Loading
// ---------------------------------------------------------------------------

/// Load and deserialize the config file at `path`.
pub fn load(path: impl AsRef<Path>) -> Result<Config, ConfigError> {
    let contents = std::fs::read_to_string(path.as_ref())?;
    Ok(toml::from_str(&contents)?)
}

/// Load, deserialize, and validate the config file at `path`.
///
/// This is the correct entry point for initial startup — it ensures semantic
/// validation (SID format, channel names, duplicates, etc.) runs before the
/// application proceeds.
pub fn load_and_validate(path: impl AsRef<Path>) -> Result<Config, ConfigError> {
    let config = load(path)?;
    config.validate()?;
    Ok(config)
}

/// Return the config file path from a CLI argument iterator.
///
/// Looks for `--config <path>` or `--config=<path>`; defaults to `config.toml`
/// if not found. Accepts an iterator so it can be tested without touching
/// `std::env::args()`.
pub fn config_path_from_iter(mut args: impl Iterator<Item = String>) -> PathBuf {
    args.next(); // skip argv[0] (program name)
    while let Some(arg) = args.next() {
        if arg == "--config"
            && let Some(path) = args.next()
        {
            return PathBuf::from(path);
        }
        if let Some(path) = arg.strip_prefix("--config=")
            && !path.is_empty()
        {
            return PathBuf::from(path);
        }
    }
    PathBuf::from("config.toml")
}

/// Return the config file path from the process's command-line arguments.
// mutants::skip — thin wrapper around config_path_from_iter with std::env::args()
#[mutants::skip]
pub fn config_path_from_args() -> PathBuf {
    config_path_from_iter(std::env::args())
}

// ---------------------------------------------------------------------------
// Structs
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, PartialEq, Eq, Clone)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub discord: DiscordConfig,
    pub irc: IrcConfig,
    #[serde(default)]
    pub pseudoclients: PseudoclientConfig,
    #[serde(default)]
    pub formatting: FormattingConfig,
    #[serde(rename = "bridge")]
    pub bridges: Vec<BridgeEntry>,
}

#[derive(Deserialize, PartialEq, Eq, Clone)]
#[serde(deny_unknown_fields)]
pub struct DiscordConfig {
    pub token: String,
}

impl std::fmt::Debug for DiscordConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiscordConfig")
            .field("token", &"<redacted>")
            .finish()
    }
}

#[derive(Deserialize, PartialEq, Eq, Clone)]
#[serde(deny_unknown_fields)]
pub struct IrcConfig {
    pub uplink: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default = "default_tls")]
    pub tls: bool,
    pub link_name: String,
    pub link_password: String,
    pub sid: String,
    #[serde(default = "default_description")]
    pub description: String,
    /// TCP connect timeout in seconds. Default: 15.
    #[serde(default = "default_connect_timeout")]
    pub connect_timeout: u64,
}

impl std::fmt::Debug for IrcConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IrcConfig")
            .field("uplink", &self.uplink)
            .field("port", &self.port)
            .field("tls", &self.tls)
            .field("link_name", &self.link_name)
            .field("link_password", &"<redacted>")
            .field("sid", &self.sid)
            .field("description", &self.description)
            .field("connect_timeout", &self.connect_timeout)
            .finish()
    }
}

fn default_connect_timeout() -> u64 {
    15
}

#[derive(Debug, Deserialize, PartialEq, Eq, Clone)]
#[serde(deny_unknown_fields)]
pub struct PseudoclientConfig {
    #[serde(default = "default_ident")]
    pub ident: String,
    /// Re-introduce pseudoclients immediately after they are killed by an
    /// IRC operator.  Default: false (re-introduced on next message only).
    #[serde(default)]
    pub reintroduce_on_kill: bool,
    /// Bridge private messages between IRC `/msg` and Discord DMs.
    /// Default: true.
    #[serde(default = "default_true")]
    pub dm_bridging: bool,
    /// PART a pseudoclient from a channel after this many seconds of
    /// inactivity in that channel.  0 = disabled.  Default: 1209600 (2 weeks).
    #[serde(default = "default_channel_idle_timeout")]
    pub channel_idle_timeout_secs: u64,
    /// QUIT an offline pseudoclient after this many seconds of inactivity
    /// across all channels.  Both offline presence AND global inactivity are
    /// required.  0 = disabled.  Default: 2592000 (30 days).
    #[serde(default = "default_offline_timeout")]
    pub offline_timeout_secs: u64,
    /// Path to the JSON state file for persisting pseudoclient state across
    /// restarts.  If absent, persistence is disabled.
    pub state_file: Option<String>,
}

#[derive(Debug, Deserialize, PartialEq, Eq, Clone)]
#[serde(deny_unknown_fields)]
pub struct FormattingConfig {
    /// Convert leading `nick:` or `nick,` in IRC messages to Discord mentions.
    #[serde(default = "default_true")]
    pub irc_nick_colon_mention: bool,
}

impl Default for FormattingConfig {
    fn default() -> Self {
        Self {
            irc_nick_colon_mention: true,
        }
    }
}

fn default_channel_idle_timeout() -> u64 {
    1_209_600 // 2 weeks
}

fn default_offline_timeout() -> u64 {
    2_592_000 // 30 days
}

#[derive(Deserialize, PartialEq, Eq, Clone)]
#[serde(deny_unknown_fields)]
pub struct BridgeEntry {
    pub discord_channel_id: String,
    pub irc_channel: String,
    pub webhook_url: Option<String>,
}

impl std::fmt::Debug for BridgeEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let redacted = self.webhook_url.as_deref().map(|url| {
            crate::discord::webhook_id_from_url(url).map_or_else(
                || "<redacted>".to_string(),
                |id| format!("<redacted webhook id={id}>"),
            )
        });
        f.debug_struct("BridgeEntry")
            .field("discord_channel_id", &self.discord_channel_id)
            .field("irc_channel", &self.irc_channel)
            .field("webhook_url", &redacted)
            .finish()
    }
}

fn default_true() -> bool {
    true
}

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

impl Config {
    /// Validate all fields according to `specs/01-configuration/spec.md`.
    /// Returns `Err(ConfigError::Validation(...))` on the first violation found.
    pub fn validate(&self) -> Result<(), ConfigError> {
        require_non_empty("discord.token", &self.discord.token)?;
        require_single_line("discord.token", &self.discord.token)?;
        require_non_empty("irc.uplink", &self.irc.uplink)?;
        if self.irc.port == 0 {
            return Err(ConfigError::Validation("irc.port must be non-zero".into()));
        }
        if self.irc.connect_timeout == 0 {
            return Err(ConfigError::Validation(
                "irc.connect_timeout must be non-zero".into(),
            ));
        }
        require_non_empty("irc.link_password", &self.irc.link_password)?;
        require_single_line("irc.link_password", &self.irc.link_password)?;
        require_single_line("irc.description", &self.irc.description)?;
        validate_sid(&self.irc.sid)?;
        validate_link_name(&self.irc.link_name)?;
        validate_ident(&self.pseudoclients.ident)?;
        if let Some(ref state_file) = self.pseudoclients.state_file {
            validate_state_file(state_file)?;
        }

        if self.bridges.is_empty() {
            return Err(ConfigError::Validation(
                "at least one [[bridge]] entry is required".into(),
            ));
        }

        for entry in &self.bridges {
            validate_discord_channel_id(&entry.discord_channel_id)?;
            validate_irc_channel(&entry.irc_channel)?;
            if let Some(url) = &entry.webhook_url {
                validate_webhook_url(url)?;
            }
        }

        validate_no_duplicates(&self.bridges)
    }

    /// Return the names of non-reloadable sections that differ from `other`.
    #[must_use]
    pub(crate) fn non_reloadable_changes(&self, other: &Self) -> Vec<&'static str> {
        let mut changed = Vec::new();
        if self.discord != other.discord {
            changed.push("discord");
        }
        if self.irc != other.irc {
            changed.push("irc");
        }
        if self.pseudoclients != other.pseudoclients {
            changed.push("pseudoclients");
        }
        if self.formatting != other.formatting {
            changed.push("formatting");
        }
        changed
    }
}

/// Reject state file paths that cannot produce a temp file name or contain NUL.
fn validate_state_file(path: &str) -> Result<(), ConfigError> {
    if path.contains('\0') || Path::new(path).file_name().is_none() {
        return Err(ConfigError::Validation(format!(
            "pseudoclients.state_file {path:?} is invalid: must include a file name and no NUL"
        )));
    }
    Ok(())
}

/// Reject empty / whitespace-only strings for required credential fields.
fn require_non_empty(field: &str, value: &str) -> Result<(), ConfigError> {
    if value.trim().is_empty() {
        return Err(ConfigError::Validation(format!("{field} cannot be empty")));
    }
    Ok(())
}

/// Fields that are sent as IRC parameters must not contain CR, LF, or NUL:
/// they would end the line early or inject a second line.
fn require_single_line(field: &str, value: &str) -> Result<(), ConfigError> {
    if value.contains(['\r', '\n', '\0']) {
        return Err(ConfigError::Validation(format!(
            "{field} must not contain CR, LF, or NUL"
        )));
    }
    Ok(())
}

/// IRC ident must be 1–10 chars of `[A-Za-z0-9._-]`.  A leading `~` is
/// reserved by `UnrealIRCd` for idents that failed identd lookup; we send
/// a real ident so we must not start with `~`.
fn validate_ident(ident: &str) -> Result<(), ConfigError> {
    const MAX_LEN: usize = 10; // UnrealIRCd USERLEN

    if ident.is_empty() {
        return Err(ConfigError::Validation(
            "pseudoclients.ident cannot be empty".into(),
        ));
    }
    if ident.len() > MAX_LEN {
        return Err(ConfigError::Validation(format!(
            "pseudoclients.ident {ident:?} is too long (max {MAX_LEN} chars)"
        )));
    }
    if ident.starts_with('~') {
        return Err(ConfigError::Validation(format!(
            "pseudoclients.ident {ident:?} must not start with '~' (reserved for unverified idents)"
        )));
    }
    if !ident
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err(ConfigError::Validation(format!(
            "pseudoclients.ident {ident:?} contains invalid characters: only [A-Za-z0-9._-] allowed"
        )));
    }
    Ok(())
}

/// SID must match `[0-9][A-Z0-9]{2}`.
fn validate_sid(sid: &str) -> Result<(), ConfigError> {
    let mut chars = sid.chars();
    let valid = sid.len() == 3
        && chars.next().is_some_and(|c| c.is_ascii_digit())
        && chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
    if valid {
        Ok(())
    } else {
        Err(ConfigError::Validation(format!(
            "irc.sid {sid:?} is invalid: must match [0-9][A-Z0-9]{{2}}"
        )))
    }
}

/// Server name must be hostname-like: 1–253 bytes, two or more dot-separated
/// labels of 1–63 bytes each, containing only `[A-Za-z0-9-]`, not starting or
/// ending with `-`.
fn validate_link_name(name: &str) -> Result<(), ConfigError> {
    const MAX_HOST_LEN: usize = 253;
    const MAX_LABEL_LEN: usize = 63;

    let err = || {
        ConfigError::Validation(format!(
            "irc.link_name {name:?} is invalid: must be a valid server hostname (e.g. discord.example.net)"
        ))
    };

    if name.is_empty() || name.len() > MAX_HOST_LEN {
        return Err(err());
    }

    let mut label_count = 0usize;
    for label in name.split('.') {
        label_count += 1;
        if label.is_empty()
            || label.len() > MAX_LABEL_LEN
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(err());
        }
    }

    if label_count < 2 {
        return Err(err());
    }

    Ok(())
}

/// A Discord channel ID is a non-zero snowflake (`1..=u64::MAX`). Only its
/// canonical decimal form is accepted (no leading zeros), so two spellings
/// cannot pass duplicate checking and share a slot in the routing table.
fn validate_discord_channel_id(id: &str) -> Result<(), ConfigError> {
    let valid = !id.is_empty()
        && !id.starts_with('0')
        && id.bytes().all(|b| b.is_ascii_digit())
        && id.parse::<u64>().is_ok();
    if !valid {
        return Err(ConfigError::Validation(format!(
            "bridge discord_channel_id {id:?} is invalid: must be a non-zero 64-bit \
             unsigned integer in decimal with no leading zeros"
        )));
    }
    Ok(())
}

/// Longest IRC channel name (RFC 2812 §1.3).
const MAX_IRC_CHANNEL_BYTES: usize = 50;

/// IRC channel must be a legal channel name (RFC 2812 §1.3 and §2.3.1): it
/// starts with `#`, has a name, is at most 50 bytes, and contains none of the
/// characters that RFC 2812 excludes from `chanstring`.  Of those, space,
/// comma, CR, LF, and NUL would also split an IRC line or a channel list.
fn validate_irc_channel(channel: &str) -> Result<(), ConfigError> {
    let err = |why: &str| {
        ConfigError::Validation(format!("bridge irc_channel {channel:?} is invalid: {why}"))
    };
    let Some(name) = channel.strip_prefix('#') else {
        return Err(err("must start with '#'"));
    };
    if name.is_empty() {
        return Err(err("must have a name after '#'"));
    }
    if channel.len() > MAX_IRC_CHANNEL_BYTES {
        return Err(err(&format!(
            "must be at most {MAX_IRC_CHANNEL_BYTES} bytes"
        )));
    }
    if name.contains([' ', ',', ':', '\x07', '\r', '\n', '\0']) {
        return Err(err(
            "must not contain a space, comma, colon, BEL, CR, LF, or NUL",
        ));
    }
    Ok(())
}

/// Webhook URL must be HTTPS with a Discord host and path
/// `/api/webhooks/<id>/<token>`. The raw URL is omitted from error messages
/// so bearer tokens are never logged.
fn validate_webhook_url(url: &str) -> Result<(), ConfigError> {
    // Delegate to the runtime parser so the validator and the send path
    // stay in sync on accepted domains and URL shape.
    if crate::discord::webhook_id_from_url(url).is_some() {
        Ok(())
    } else {
        Err(ConfigError::Validation(
            "bridge webhook_url is invalid: must be \
             https://<discord-host>/api/webhooks/<id>/<token>"
                .into(),
        ))
    }
}

/// No two bridge entries may share a `discord_channel_id` or `irc_channel`.
///
/// IRC channel names are case-insensitive.  `BridgeMap` keys them by their
/// lowercase form (Rust `to_lowercase`), so the check compares the same form.  Discord IDs are already canonical (see
/// [`validate_discord_channel_id`]), so the string is the number.
fn validate_no_duplicates(bridges: &[BridgeEntry]) -> Result<(), ConfigError> {
    let mut discord_ids = std::collections::HashSet::new();
    let mut irc_channels = std::collections::HashSet::new();

    for entry in bridges {
        if !discord_ids.insert(entry.discord_channel_id.as_str()) {
            return Err(ConfigError::Validation(format!(
                "duplicate discord_channel_id {:?} in [[bridge]] entries",
                entry.discord_channel_id
            )));
        }
        if !irc_channels.insert(entry.irc_channel.to_lowercase()) {
            return Err(ConfigError::Validation(format!(
                "duplicate irc_channel {:?} in [[bridge]] entries",
                entry.irc_channel
            )));
        }
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Reload diff
// ---------------------------------------------------------------------------

/// Describes the changes between two sets of bridge entries.
#[derive(Debug, PartialEq, Eq)]
pub struct BridgeDiff {
    pub added: Vec<BridgeEntry>,
    pub removed: Vec<BridgeEntry>,
    pub webhook_changed: Vec<BridgeEntry>,
}

impl BridgeDiff {
    /// Returns `true` when nothing changed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.webhook_changed.is_empty()
    }
}

/// Compute the diff between `old` and `new` bridge entry slices.
///
/// Entries are keyed on `(discord_channel_id, irc_channel.to_lowercase())`.
/// Output vectors preserve input slice order deterministically.
#[must_use]
pub fn diff_bridges(old: &[BridgeEntry], new: &[BridgeEntry]) -> BridgeDiff {
    use std::collections::HashMap;

    type Key<'a> = (&'a str, String);

    let old_map: HashMap<Key<'_>, &BridgeEntry> = old
        .iter()
        .map(|e| {
            (
                (e.discord_channel_id.as_str(), e.irc_channel.to_lowercase()),
                e,
            )
        })
        .collect();

    let new_map: HashMap<Key<'_>, &BridgeEntry> = new
        .iter()
        .map(|e| {
            (
                (e.discord_channel_id.as_str(), e.irc_channel.to_lowercase()),
                e,
            )
        })
        .collect();

    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut webhook_changed = Vec::new();

    for new_entry in new {
        let key = (
            new_entry.discord_channel_id.as_str(),
            new_entry.irc_channel.to_lowercase(),
        );
        match old_map.get(&key) {
            None => added.push(new_entry.clone()),
            Some(old_entry) if old_entry.webhook_url != new_entry.webhook_url => {
                webhook_changed.push(new_entry.clone());
            }
            Some(_) => {}
        }
    }

    for old_entry in old {
        let key = (
            old_entry.discord_channel_id.as_str(),
            old_entry.irc_channel.to_lowercase(),
        );
        if !new_map.contains_key(&key) {
            removed.push(old_entry.clone());
        }
    }

    BridgeDiff {
        added,
        removed,
        webhook_changed,
    }
}

/// Attempt to reload config from `path`, validating before returning the diff.
///
/// On success returns `Ok((new_config, diff))`.  On failure returns an error;
/// the caller should log it and keep the old config.
pub fn reload(
    path: impl AsRef<Path>,
    current: &Config,
) -> Result<(Config, BridgeDiff), ConfigError> {
    let new = load(path)?;
    new.validate()?;

    let diff = diff_bridges(&current.bridges, &new.bridges);
    Ok((new, diff))
}

// ---------------------------------------------------------------------------
// Serde defaults
// ---------------------------------------------------------------------------

fn default_port() -> u16 {
    6900
}

fn default_tls() -> bool {
    true
}

fn default_description() -> String {
    "Discord bridge".to_string()
}

fn default_ident() -> String {
    "discord".to_string()
}

impl Default for PseudoclientConfig {
    fn default() -> Self {
        Self {
            ident: default_ident(),
            reintroduce_on_kill: false,
            dm_bridging: true,
            channel_idle_timeout_secs: default_channel_idle_timeout(),
            offline_timeout_secs: default_offline_timeout(),
            state_file: None,
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(toml: &str) -> Config {
        toml::from_str(toml).expect("valid config should parse")
    }

    const MINIMAL_TOML: &str = r##"
        [discord]
        token = "Bot abc123"

        [irc]
        uplink = "irc.example.net"
        link_name = "discord.example.net"
        link_password = "secret"
        sid = "0D0"

        [[bridge]]
        discord_channel_id = "123456789012345678"
        irc_channel = "#general"
    "##;

    const FULL_TOML: &str = r##"
        [discord]
        token = "Bot abc123"

        [irc]
        uplink = "irc.example.net"
        port = 7000
        tls = false
        link_name = "discord.example.net"
        link_password = "secret"
        sid = "0D0"
        description = "My bridge"

        [pseudoclients]
        ident = "bridge"

        [[bridge]]
        discord_channel_id = "123456789012345678"
        irc_channel = "#general"
        webhook_url = "https://discord.com/api/webhooks/111/aaa"

        [[bridge]]
        discord_channel_id = "987654321098765432"
        irc_channel = "#dev"
    "##;

    #[test]
    fn minimal_config_parses() {
        let cfg = parse(MINIMAL_TOML);
        assert_eq!(cfg.discord.token, "Bot abc123");
        assert_eq!(cfg.irc.uplink, "irc.example.net");
        assert_eq!(cfg.irc.link_name, "discord.example.net");
        assert_eq!(cfg.irc.link_password, "secret");
        assert_eq!(cfg.irc.sid, "0D0");
        assert_eq!(cfg.bridges.len(), 1);
        assert_eq!(cfg.bridges[0].discord_channel_id, "123456789012345678");
        assert_eq!(cfg.bridges[0].irc_channel, "#general");
        assert_eq!(cfg.bridges[0].webhook_url, None);
    }

    #[test]
    fn optional_fields_have_correct_defaults() {
        let cfg = parse(MINIMAL_TOML);
        assert_eq!(cfg.irc.port, 6900);
        assert!(cfg.irc.tls);
        assert_eq!(cfg.irc.description, "Discord bridge");
        assert_eq!(cfg.pseudoclients.ident, "discord");
        assert_eq!(cfg.irc.connect_timeout, 15);
        assert!(cfg.formatting.irc_nick_colon_mention);
        assert_eq!(cfg.pseudoclients.channel_idle_timeout_secs, 1_209_600);
        assert_eq!(cfg.pseudoclients.offline_timeout_secs, 2_592_000);
    }

    #[test]
    fn full_config_parses() {
        let cfg = parse(FULL_TOML);
        assert_eq!(cfg.irc.port, 7000);
        assert!(!cfg.irc.tls);
        assert_eq!(cfg.irc.description, "My bridge");
        assert_eq!(cfg.pseudoclients.ident, "bridge");
        assert_eq!(cfg.bridges.len(), 2);
        assert_eq!(
            cfg.bridges[0].webhook_url.as_deref(),
            Some("https://discord.com/api/webhooks/111/aaa")
        );
        assert_eq!(cfg.bridges[1].webhook_url, None);
    }

    #[test]
    fn missing_required_discord_token_fails() {
        let toml = r##"
            [irc]
            uplink = "irc.example.net"
            link_name = "discord.example.net"
            link_password = "secret"
            sid = "0D0"

            [[bridge]]
            discord_channel_id = "123456789012345678"
            irc_channel = "#general"
        "##;
        assert!(toml::from_str::<Config>(toml).is_err());
    }

    #[test]
    fn missing_required_irc_fields_fails() {
        // Missing sid
        let toml = r##"
            [discord]
            token = "Bot abc123"

            [irc]
            uplink = "irc.example.net"
            link_name = "discord.example.net"
            link_password = "secret"

            [[bridge]]
            discord_channel_id = "123456789012345678"
            irc_channel = "#general"
        "##;
        assert!(toml::from_str::<Config>(toml).is_err());
    }

    #[test]
    fn missing_bridge_section_fails() {
        let toml = r#"
            [discord]
            token = "Bot abc123"

            [irc]
            uplink = "irc.example.net"
            link_name = "discord.example.net"
            link_password = "secret"
            sid = "0D0"
        "#;
        assert!(toml::from_str::<Config>(toml).is_err());
    }

    #[test]
    fn pseudoclients_section_optional() {
        // Omitting [pseudoclients] entirely should give defaults
        let cfg = parse(MINIMAL_TOML);
        assert_eq!(cfg.pseudoclients, PseudoclientConfig::default());
    }

    // -----------------------------------------------------------------------
    // Validation tests
    // -----------------------------------------------------------------------

    fn valid_config() -> Config {
        parse(MINIMAL_TOML)
    }

    #[test]
    fn valid_config_passes_validation() {
        assert!(valid_config().validate().is_ok());
    }

    // SID

    #[test]
    fn sid_valid_examples() {
        for sid in &["0D0", "0AA", "9ZZ", "1A2", "0A0"] {
            let mut cfg = valid_config();
            cfg.irc.sid = (*sid).to_string();
            assert!(cfg.validate().is_ok(), "expected {sid} to be valid");
        }
    }

    #[test]
    fn sid_invalid_examples() {
        for sid in &[
            "",     // empty
            "0",    // too short
            "0A",   // too short
            "0A0B", // too long
            "AA0",  // starts with letter
            "0a0",  // lowercase
            "0-0",  // invalid char
            "   ",  // spaces
        ] {
            let mut cfg = valid_config();
            cfg.irc.sid = (*sid).to_string();
            assert!(cfg.validate().is_err(), "expected {sid} to be invalid");
        }
    }

    // Credential non-emptiness

    #[test]
    fn empty_discord_token_rejected() {
        let mut cfg = valid_config();
        cfg.discord.token = String::new();
        let err = cfg.validate().unwrap_err();
        assert!(
            matches!(err, ConfigError::Validation(ref m) if m.contains("discord.token")),
            "got: {err}"
        );
    }

    #[test]
    fn whitespace_only_discord_token_rejected() {
        let mut cfg = valid_config();
        cfg.discord.token = "   ".into();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn empty_irc_uplink_rejected() {
        let mut cfg = valid_config();
        cfg.irc.uplink = String::new();
        let err = cfg.validate().unwrap_err();
        assert!(
            matches!(err, ConfigError::Validation(ref m) if m.contains("irc.uplink")),
            "got: {err}"
        );
    }

    #[test]
    fn empty_link_password_rejected() {
        let mut cfg = valid_config();
        cfg.irc.link_password = String::new();
        let err = cfg.validate().unwrap_err();
        assert!(
            matches!(err, ConfigError::Validation(ref m) if m.contains("link_password")),
            "got: {err}"
        );
    }

    // pseudoclients.ident

    #[test]
    fn ident_valid_examples() {
        for ident in &["discord", "bot", "d", "a1b2c3d4e5", "a.b-c_d"] {
            let mut cfg = valid_config();
            cfg.pseudoclients.ident = (*ident).to_string();
            assert!(
                cfg.validate().is_ok(),
                "expected {ident:?} to be valid: {:?}",
                cfg.validate()
            );
        }
    }

    #[test]
    fn ident_invalid_examples() {
        for ident in &[
            "",            // empty
            "a1b2c3d4e5f", // 11 chars, too long
            "~anon",       // leading tilde
            "has space",   // space
            "has@at",      // @ sign
            "newline\n",   // control
        ] {
            let mut cfg = valid_config();
            cfg.pseudoclients.ident = (*ident).to_string();
            assert!(cfg.validate().is_err(), "expected {ident:?} to be invalid");
        }
    }

    // link_name

    #[test]
    fn link_name_valid_examples() {
        for name in &["discord.example.net", "irc.example.com", "a.b"] {
            let mut cfg = valid_config();
            cfg.irc.link_name = (*name).to_string();
            assert!(cfg.validate().is_ok(), "expected {name} to be valid");
        }
    }

    #[test]
    fn link_name_invalid_examples() {
        for name in &[
            "",           // empty
            "nodot",      // no dot — not a server name
            ".leading",   // leading dot
            "trailing.",  // trailing dot
            "-start.com", // label starts with hyphen
            "end-.com",   // label ends with hyphen
            "a..b",       // empty label
        ] {
            let mut cfg = valid_config();
            cfg.irc.link_name = (*name).to_string();
            assert!(cfg.validate().is_err(), "expected {name} to be invalid");
        }
    }

    // discord_channel_id

    #[test]
    fn discord_channel_id_valid() {
        let mut cfg = valid_config();
        cfg.bridges[0].discord_channel_id = "123456789012345678".to_string();
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn discord_channel_id_invalid_examples() {
        for id in &["", "abc", "123abc", "12 34", "-1"] {
            let mut cfg = valid_config();
            cfg.bridges[0].discord_channel_id = (*id).to_string();
            assert!(cfg.validate().is_err(), "expected {id} to be invalid");
        }
    }

    // irc_channel

    #[test]
    fn irc_channel_valid() {
        for ch in &["#general", "#a", "##meta"] {
            let mut cfg = valid_config();
            cfg.bridges[0].irc_channel = (*ch).to_string();
            assert!(cfg.validate().is_ok(), "expected {ch} to be valid");
        }
    }

    #[test]
    fn irc_channel_invalid_examples() {
        for ch in &["", "general", "&general", " #general"] {
            let mut cfg = valid_config();
            cfg.bridges[0].irc_channel = (*ch).to_string();
            assert!(cfg.validate().is_err(), "expected {ch} to be invalid");
        }
    }

    // webhook_url

    #[test]
    fn webhook_url_valid_examples() {
        for url in &[
            "https://discord.com/api/webhooks/111/aaa",
            "https://discordapp.com/api/webhooks/222/bbb",
            "https://canary.discord.com/api/webhooks/333/ccc",
            "https://ptb.discord.com/api/webhooks/444/ddd",
        ] {
            let mut cfg = valid_config();
            cfg.bridges[0].webhook_url = Some((*url).to_string());
            assert!(cfg.validate().is_ok(), "expected {url} to be valid");
        }
    }

    #[test]
    fn webhook_url_invalid_examples() {
        for url in &[
            "http://discord.com/api/webhooks/111/aaa", // http not https
            "https://evil.com/api/webhooks/111/aaa",   // wrong host
            "https://notdiscord.com/api/webhooks/1/a", // wrong host
            "discord.com/api/webhooks/111/aaa",        // no scheme
            "",                                        // empty
            "https://discord.com/",                    // no api/webhooks path
            "https://discord.com",                     // no path at all
            "https://discord.com/other/path",          // wrong path
            "https://discordapp.com/channels/111/222", // valid host, wrong path
            "https://discord.com/api/webhooks/",       // no id or token
            "https://discord.com/api/webhooks/111",    // id but no token
            "https://discord.com/api/webhooks/111/",   // id but empty token
            "https://discord.com/api/webhooks/abc/tok", // non-numeric id
        ] {
            let mut cfg = valid_config();
            cfg.bridges[0].webhook_url = Some((*url).to_string());
            assert!(cfg.validate().is_err(), "expected {url} to be invalid");
        }
    }

    // duplicate detection

    #[test]
    fn duplicate_discord_channel_id_fails() {
        let mut cfg = parse(FULL_TOML);
        cfg.bridges[1].discord_channel_id = cfg.bridges[0].discord_channel_id.clone();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn duplicate_irc_channel_fails() {
        let mut cfg = parse(FULL_TOML);
        cfg.bridges[1].irc_channel = cfg.bridges[0].irc_channel.clone();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn at_least_one_bridge_required() {
        let mut cfg = valid_config();
        cfg.bridges.clear();
        assert!(cfg.validate().is_err());
    }

    // -----------------------------------------------------------------------
    // Reload diff tests
    // -----------------------------------------------------------------------

    fn bridge(discord_id: &str, irc: &str, webhook: Option<&str>) -> BridgeEntry {
        BridgeEntry {
            discord_channel_id: discord_id.to_string(),
            irc_channel: irc.to_string(),
            webhook_url: webhook.map(ToString::to_string),
        }
    }

    #[test]
    fn diff_identical_bridges_is_empty() {
        let bridges = vec![bridge("111", "#a", None)];
        let diff = diff_bridges(&bridges, &bridges);
        assert!(diff.is_empty());
    }

    #[test]
    fn diff_detects_added_entry() {
        let old = vec![bridge("111", "#a", None)];
        let new = vec![bridge("111", "#a", None), bridge("222", "#b", None)];
        let diff = diff_bridges(&old, &new);
        assert_eq!(diff.added.len(), 1);
        assert_eq!(diff.added[0].discord_channel_id, "222");
        assert_eq!(diff.removed, []);
        assert_eq!(diff.webhook_changed, []);
    }

    #[test]
    fn diff_detects_removed_entry() {
        let old = vec![bridge("111", "#a", None), bridge("222", "#b", None)];
        let new = vec![bridge("111", "#a", None)];
        let diff = diff_bridges(&old, &new);
        assert_eq!(diff.added, []);
        assert_eq!(diff.removed.len(), 1);
        assert_eq!(diff.removed[0].discord_channel_id, "222");
        assert_eq!(diff.webhook_changed, []);
    }

    #[test]
    fn diff_detects_webhook_change() {
        let old = vec![bridge("111", "#a", None)];
        let new = vec![bridge(
            "111",
            "#a",
            Some("https://discord.com/api/webhooks/1/x"),
        )];
        let diff = diff_bridges(&old, &new);
        assert_eq!(diff.added, []);
        assert_eq!(diff.removed, []);
        assert_eq!(diff.webhook_changed.len(), 1);
        assert_eq!(
            diff.webhook_changed[0].webhook_url.as_deref(),
            Some("https://discord.com/api/webhooks/1/x")
        );
    }

    #[test]
    fn diff_combined_add_remove_change() {
        let old = vec![
            bridge("111", "#a", None),
            bridge("222", "#b", Some("https://discord.com/api/webhooks/old/o")),
        ];
        let new = vec![
            bridge("222", "#b", Some("https://discord.com/api/webhooks/new/n")),
            bridge("333", "#c", None),
        ];
        let diff = diff_bridges(&old, &new);
        assert_eq!(diff.added.len(), 1);
        assert_eq!(diff.added[0].discord_channel_id, "333");
        assert_eq!(diff.removed.len(), 1);
        assert_eq!(diff.removed[0].discord_channel_id, "111");
        assert_eq!(diff.webhook_changed.len(), 1);
        assert_eq!(diff.webhook_changed[0].discord_channel_id, "222");
    }

    #[test]
    fn diff_empty_to_entries() {
        let diff = diff_bridges(&[], &[bridge("111", "#a", None)]);
        assert_eq!(diff.added.len(), 1);
        assert_eq!(diff.removed, []);
    }

    #[test]
    fn diff_entries_to_empty() {
        let diff = diff_bridges(&[bridge("111", "#a", None)], &[]);
        assert_eq!(diff.added, []);
        assert_eq!(diff.removed.len(), 1);
    }

    #[test]
    fn reload_returns_error_for_invalid_file() {
        let result = reload("nonexistent.toml", &valid_config());
        assert!(matches!(result, Err(ConfigError::Io(_))));
    }

    #[test]
    fn reload_returns_error_for_malformed_toml() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.toml");
        std::fs::write(&path, "this is [ not valid = toml").unwrap();

        let result = reload(&path, &valid_config());
        assert!(matches!(result, Err(ConfigError::Parse(_))));
    }

    #[test]
    fn reload_returns_error_for_invalid_semantics() {
        // Valid TOML but fails semantic validation (bad SID format).
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad-sid.toml");
        let toml = r##"
            [discord]
            token = "Bot secret"

            [irc]
            uplink = "localhost"
            link_name = "bridge.test"
            link_password = "pw"
            sid = "xxx"

            [[bridge]]
            discord_channel_id = "111"
            irc_channel = "#test"
        "##;
        std::fs::write(&path, toml).unwrap();

        let result = reload(&path, &valid_config());
        assert!(matches!(result, Err(ConfigError::Validation(_))));
    }

    #[test]
    fn link_name_with_special_chars_is_invalid() {
        let mut cfg = valid_config();
        cfg.irc.link_name = "foo.b@r.com".to_string();
        assert!(cfg.validate().is_err());
    }

    /// `is_empty` is true iff all three change lists are empty.
    #[test]
    fn bridge_diff_is_empty_iff_all_lists_empty() {
        let make = |added, removed, webhook_changed| BridgeDiff {
            added,
            removed,
            webhook_changed,
        };
        let b = || vec![bridge("1", "#a", None)];
        assert!(make(vec![], vec![], vec![]).is_empty());
        assert!(!make(b(), vec![], vec![]).is_empty());
        assert!(!make(vec![], b(), vec![]).is_empty());
        assert!(!make(vec![], vec![], b()).is_empty());
    }

    // -----------------------------------------------------------------------
    // Property tests
    // -----------------------------------------------------------------------

    use hegel::prelude::*;

    // -- Bridge entries: validation must agree with the routing table ------

    /// Discord channel IDs that spell the same number in different ways, plus
    /// one that does not fit in a u64.
    const ID_POOL: &[&str] = &["123", "0123", "00123", "456", "18446744073709551616"];

    /// Channel names that differ only in case, and names with each character
    /// that an IRC channel name must not contain.
    const CHANNEL_POOL: &[&str] = &[
        "#a", "#A", "#b", "#a b", "#a,b", "#a:b", "#a\x07b", "#a\rb", "#a\nb", "#a\0b", "#", "a",
        "+a",
    ];

    /// A Discord channel ID: from the pool, any u64, or a u64 with leading
    /// zeros.
    fn any_channel_id() -> impl PrintableGenerator<String> {
        hegel::one_of!(
            gs::sampled_from(ID_POOL).map(str::to_string),
            gs::integers::<u64>().map(|n| n.to_string()),
            hegel::tuples!(
                gs::integers::<u64>(),
                gs::integers::<usize>().min_value(1).max_value(2)
            )
            .map(|(n, zeros)| format!("{}{n}", "0".repeat(zeros))),
        )
    }

    #[hegel::composite]
    fn bridge_list(tc: &hegel::TestCase) -> Vec<BridgeEntry> {
        let len = tc.draw(gs::integers::<usize>().min_value(1).max_value(3));
        let mut bridges: Vec<BridgeEntry> = Vec::new();
        for _ in 0..len {
            let id = tc.draw(any_channel_id());
            // Sometimes reuse an earlier channel with its case flipped, so
            // that case-variant duplicates are not limited to the pool.
            let flip = !bridges.is_empty() && tc.draw(gs::booleans());
            let channel = if flip {
                let i = tc.draw(gs::integers::<usize>().max_value(bridges.len() - 1));
                bridges[i]
                    .irc_channel
                    .chars()
                    .map(|c| {
                        if c.is_ascii_lowercase() {
                            c.to_ascii_uppercase()
                        } else {
                            c.to_ascii_lowercase()
                        }
                    })
                    .collect()
            } else {
                tc.draw(hegel::one_of!(
                    gs::sampled_from(CHANNEL_POOL).map(str::to_string),
                    gs::from_regex("#[A-Za-z0-9_-]{1,8}"),
                ))
            };
            bridges.push(bridge(&id, &channel, None));
        }
        bridges
    }

    /// If validation accepts a bridge list, the routing table built from it
    /// holds every entry, and both lookups agree.  Otherwise two entries
    /// silently share one slot, and the two directions route differently.
    #[hegel::test]
    fn accepted_bridges_build_a_complete_routing_table(tc: TestCase) {
        let bridges = tc.draw(bridge_list());
        let mut cfg = valid_config();
        cfg.bridges.clone_from(&bridges);
        if cfg.validate().is_ok() {
            tc.event("accepted");
            let map = crate::bridge::map::BridgeMap::from_config(&bridges);
            for entry in &bridges {
                let id: u64 = entry
                    .discord_channel_id
                    .parse()
                    .expect("accepted ID parses");
                let by_id = map
                    .by_discord_id(id)
                    .expect("entry reachable by Discord ID");
                let by_channel = map
                    .by_irc_channel(&entry.irc_channel)
                    .expect("entry reachable by IRC channel");
                assert_eq!(by_id.irc_channel, entry.irc_channel, "{entry:?}");
                assert_eq!(by_channel.discord_channel_id, id, "{entry:?}");
            }
        }
    }

    /// An accepted channel name is a legal IRC middle parameter: the bridge
    /// must be able to PART it (and SJOIN and PRIVMSG it).
    #[hegel::test]
    fn accepted_irc_channel_serializes(tc: TestCase) {
        let channel = tc.draw(hegel::one_of!(
            gs::sampled_from(CHANNEL_POOL).map(str::to_string),
            gs::text().max_size(60).map(|s| format!("#{s}")),
        ));
        let mut cfg = valid_config();
        cfg.bridges[0].irc_channel.clone_from(&channel);
        if cfg.validate().is_ok() {
            tc.event("accepted");
            let msg = crate::irc::unreal::IrcMessage {
                tags: vec![],
                prefix: Some("001AAAAAA".into()),
                command: crate::irc::unreal::IrcCommand::Part {
                    channel,
                    reason: None,
                },
            };
            assert!(msg.to_wire().is_ok(), "{msg:?}: {:?}", msg.to_wire());
        }
    }

    // Regressions for each new rule.

    fn rejected(cfg: &Config, needle: &str) {
        match cfg.validate() {
            Err(ConfigError::Validation(m)) => assert!(m.contains(needle), "{m}"),
            other => panic!("expected a validation error mentioning {needle:?}, got {other:?}"),
        }
    }

    #[test]
    fn duplicate_irc_channel_differing_only_in_case_is_rejected() {
        let mut cfg = valid_config();
        cfg.bridges = vec![bridge("1", "#Foo", None), bridge("2", "#foo", None)];
        rejected(&cfg, "duplicate irc_channel");
    }

    #[test]
    fn discord_channel_id_with_leading_zero_is_rejected() {
        let mut cfg = valid_config();
        cfg.bridges[0].discord_channel_id = "0123".into();
        rejected(&cfg, "discord_channel_id");
    }

    #[test]
    fn discord_channel_id_above_u64_is_rejected() {
        let mut cfg = valid_config();
        cfg.bridges[0].discord_channel_id = "18446744073709551616".into();
        rejected(&cfg, "discord_channel_id");
    }

    #[test]
    fn irc_channel_with_forbidden_characters_is_rejected() {
        for channel in [
            "#a b", "#a,b", "#a:b", "#a\x07b", "#a\rb", "#a\nb", "#a\0b", "#",
        ] {
            let mut cfg = valid_config();
            cfg.bridges[0].irc_channel = channel.into();
            rejected(&cfg, "irc_channel");
        }
    }

    #[test]
    fn irc_channel_length_limit_is_50_bytes() {
        let mut cfg = valid_config();
        cfg.bridges[0].irc_channel = format!("#{}", "a".repeat(49));
        assert!(cfg.validate().is_ok(), "50 bytes is the maximum");
        cfg.bridges[0].irc_channel = format!("#{}", "a".repeat(50));
        rejected(&cfg, "irc_channel");
    }

    #[test]
    fn handshake_fields_with_line_breaks_or_nul_are_rejected() {
        let mut cfg = valid_config();
        cfg.irc.description = "Discord\r\nbridge".into();
        rejected(&cfg, "irc.description");
        let mut cfg = valid_config();
        cfg.irc.link_password = "sec\0ret".into();
        rejected(&cfg, "irc.link_password");
    }

    #[hegel::test]
    fn valid_sid_always_passes(tc: TestCase) {
        let sid = tc.draw(gs::from_regex("[0-9][A-Z0-9]{2}"));
        let mut cfg = valid_config();
        cfg.irc.sid = sid.clone();
        assert!(cfg.validate().is_ok(), "sid {sid} should be valid");
    }

    /// A lowercase letter anywhere in an otherwise-valid SID is rejected.
    /// The length property below never varies the character class, so
    /// without this the charset rule is only covered by examples.
    #[hegel::test]
    fn sid_with_lowercase_always_fails(tc: TestCase) {
        let valid = tc.draw(gs::from_regex("[0-9][A-Z0-9]{2}"));
        let pos = tc.draw(gs::integers::<usize>().max_value(2));
        let lower = tc.draw(gs::from_regex("[a-z]"));
        let mut chars: Vec<char> = valid.chars().collect();
        chars[pos] = lower.chars().next().expect("non-empty");
        let mutated: String = chars.into_iter().collect();
        assert!(validate_sid(&mutated).is_err(), "accepted {mutated:?}");
    }

    /// The first character must be a digit; a letter there is rejected
    /// even though letters are valid in positions 2 and 3.
    #[hegel::test]
    fn sid_not_starting_with_digit_always_fails(tc: TestCase) {
        let s = tc.draw(gs::from_regex("[A-Z][A-Z0-9]{2}"));
        assert!(validate_sid(&s).is_err(), "accepted {s:?}");
    }

    #[hegel::test]
    fn wrong_length_sid_always_fails(tc: TestCase) {
        let s = tc.draw(gs::from_regex("[0-9][A-Z0-9]{0,1}|[0-9][A-Z0-9]{3,10}"));
        let mut cfg = valid_config();
        cfg.irc.sid = s.clone();
        assert!(
            cfg.validate().is_err(),
            "sid {s} of wrong length should fail"
        );
    }

    // -----------------------------------------------------------------------
    // load_and_validate — ensures validation runs on initial load
    // -----------------------------------------------------------------------

    /// The basic shape of each field: a leading `#`, and decimal digits.
    #[test]
    fn channel_fields_accept_and_reject_by_shape() {
        let mut cfg = valid_config();

        cfg.bridges[0].irc_channel = "#lobby".to_string();
        assert!(cfg.validate().is_ok(), "a leading # is valid");
        cfg.bridges[0].irc_channel = "lobby".to_string();
        assert!(cfg.validate().is_err(), "no leading # is invalid");
        cfg.bridges[0].irc_channel = "#lobby".to_string();

        cfg.bridges[0].discord_channel_id = "123456".to_string();
        assert!(cfg.validate().is_ok(), "digits are valid");
        cfg.bridges[0].discord_channel_id = "12a456".to_string();
        assert!(cfg.validate().is_err(), "a non-digit is invalid");
        cfg.bridges[0].discord_channel_id = String::new();
        assert!(cfg.validate().is_err(), "empty is invalid");
    }

    #[test]
    fn load_and_validate_rejects_bad_sid() {
        // Syntactically valid TOML that parses fine but has an invalid SID.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad_sid.toml");
        std::fs::write(
            &path,
            r##"
            [discord]
            token = "Bot abc123"

            [irc]
            uplink = "irc.example.net"
            link_name = "discord.example.net"
            link_password = "secret"
            sid = "INVALID"

            [[bridge]]
            discord_channel_id = "123456789012345678"
            irc_channel = "#general"
            "##,
        )
        .unwrap();
        let result = load_and_validate(&path);
        assert!(
            result.is_err(),
            "load_and_validate should reject invalid SID"
        );
    }

    // --- config_path_from_iter ---

    #[test]
    fn config_path_default_when_no_args() {
        let args = vec!["disirc".to_string()];
        assert_eq!(
            config_path_from_iter(args.into_iter()),
            PathBuf::from("config.toml")
        );
    }

    #[test]
    fn config_path_from_flag() {
        let args = vec![
            "disirc".to_string(),
            "--config".to_string(),
            "/etc/disirc.toml".to_string(),
        ];
        assert_eq!(
            config_path_from_iter(args.into_iter()),
            PathBuf::from("/etc/disirc.toml")
        );
    }

    #[test]
    fn config_path_from_equals_flag() {
        let args = vec![
            "disirc".to_string(),
            "--config=/etc/disirc.toml".to_string(),
        ];
        assert_eq!(
            config_path_from_iter(args.into_iter()),
            PathBuf::from("/etc/disirc.toml")
        );
    }

    #[test]
    fn config_path_ignores_other_flags() {
        let args = vec![
            "disirc".to_string(),
            "--verbose".to_string(),
            "--config".to_string(),
            "custom.toml".to_string(),
        ];
        assert_eq!(
            config_path_from_iter(args.into_iter()),
            PathBuf::from("custom.toml")
        );
    }

    // --- FormattingConfig defaults ---

    #[test]
    fn formatting_defaults_when_section_omitted() {
        let cfg = parse(MINIMAL_TOML);
        assert!(
            cfg.formatting.irc_nick_colon_mention,
            "irc_nick_colon_mention should default to true"
        );
    }

    #[test]
    fn formatting_field_default_when_section_present_but_empty() {
        let toml = r##"
            [discord]
            token = "Bot abc123"

            [irc]
            uplink = "irc.example.net"
            link_name = "discord.example.net"
            link_password = "secret"
            sid = "0D0"

            [formatting]

            [[bridge]]
            discord_channel_id = "123456789012345678"
            irc_channel = "#general"
        "##;
        let cfg = parse(toml);
        assert!(
            cfg.formatting.irc_nick_colon_mention,
            "irc_nick_colon_mention should default to true even when [formatting] section exists"
        );
    }

    #[test]
    fn formatting_explicit_false() {
        let toml = r##"
            [discord]
            token = "Bot abc123"

            [irc]
            uplink = "irc.example.net"
            link_name = "discord.example.net"
            link_password = "secret"
            sid = "0D0"

            [formatting]
            irc_nick_colon_mention = false

            [[bridge]]
            discord_channel_id = "123456789012345678"
            irc_channel = "#general"
        "##;
        let cfg = parse(toml);
        assert!(
            !cfg.formatting.irc_nick_colon_mention,
            "explicit false should be respected"
        );
    }

    #[test]
    fn discord_channel_id_zero_rejected() {
        let mut cfg = parse(MINIMAL_TOML);
        cfg.bridges[0].discord_channel_id = "0".into();
        assert!(cfg.validate().is_err(), "channel id 0 must be rejected");
    }

    #[test]
    fn webhook_validation_error_does_not_leak_token() {
        let mut cfg = parse(MINIMAL_TOML);
        let secret = "super_secret_webhook_token_12345";
        cfg.bridges[0].webhook_url = Some(format!("http://discord.com/api/webhooks/123/{secret}"));
        let err = cfg.validate().unwrap_err().to_string();
        assert!(
            !err.contains(secret),
            "validation error must not leak webhook token: {err}"
        );
    }

    #[test]
    fn config_debug_redacts_secrets() {
        let mut cfg = parse(MINIMAL_TOML);
        cfg.discord.token = "BOT_SECRET_TOKEN".into();
        cfg.irc.link_password = "IRC_SECRET_PASS".into();
        cfg.bridges[0].webhook_url =
            Some("https://discord.com/api/webhooks/123456789/WEBHOOK_SECRET".into());
        let dbg = format!("{cfg:?}");
        assert!(!dbg.contains("BOT_SECRET_TOKEN"), "leaked bot token: {dbg}");
        assert!(
            !dbg.contains("IRC_SECRET_PASS"),
            "leaked link password: {dbg}"
        );
        assert!(
            !dbg.contains("WEBHOOK_SECRET"),
            "leaked webhook token: {dbg}"
        );
        assert!(
            dbg.contains("DiscordConfig")
                && dbg.contains("IrcConfig")
                && dbg.contains("<redacted>")
                && dbg.contains("<redacted webhook id=123456789>"),
            "Debug must format structs with redacted placeholders: {dbg}"
        );
    }

    #[test]
    fn irc_port_zero_and_connect_timeout_zero_rejected() {
        let mut cfg = parse(MINIMAL_TOML);
        cfg.irc.port = 0;
        assert!(cfg.validate().is_err(), "port 0 must be rejected");

        let mut cfg2 = parse(MINIMAL_TOML);
        cfg2.irc.connect_timeout = 0;
        assert!(
            cfg2.validate().is_err(),
            "connect_timeout 0 must be rejected"
        );
    }

    #[test]
    fn discord_token_with_crlf_or_nul_rejected() {
        for bad in ["tok\r\n", "tok\n", "tok\0"] {
            let mut cfg = parse(MINIMAL_TOML);
            cfg.discord.token = bad.into();
            assert!(
                cfg.validate().is_err(),
                "token with control char {bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn empty_or_root_state_file_rejected() {
        for bad in ["", "/", ".", "foo\0bar"] {
            let mut cfg = parse(MINIMAL_TOML);
            cfg.pseudoclients.state_file = Some(bad.into());
            assert!(
                cfg.validate().is_err(),
                "invalid state_file {bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn diff_bridges_treats_irc_channel_case_insensitively() {
        let old = vec![BridgeEntry {
            discord_channel_id: "111".into(),
            irc_channel: "#General".into(),
            webhook_url: None,
        }];
        let new = vec![BridgeEntry {
            discord_channel_id: "111".into(),
            irc_channel: "#general".into(),
            webhook_url: None,
        }];
        let diff = diff_bridges(&old, &new);
        assert!(
            diff.is_empty(),
            "case-only irc_channel change should not be a remove+add: {diff:?}"
        );
    }

    #[hegel::test]
    fn accepted_discord_channel_id_is_non_zero_canonical(tc: TestCase) {
        let raw = tc.draw(gs::text().max_size(32));
        if validate_discord_channel_id(&raw).is_ok() {
            let n: u64 = raw.parse().expect("validated id must parse as u64");
            assert!(n > 0, "validated snowflake must be non-zero");
            assert_eq!(n.to_string(), raw);
        }
    }

    #[test]
    fn non_reloadable_changes_reports_each_changed_section() {
        let base = parse(MINIMAL_TOML);
        assert_eq!(base.non_reloadable_changes(&base), Vec::<&str>::new());

        let mut changed_discord = base.clone();
        changed_discord.discord.token = "Bot other".into();
        assert_eq!(
            base.non_reloadable_changes(&changed_discord),
            vec!["discord"]
        );

        let mut changed_irc = base.clone();
        changed_irc.irc.port = 6901;
        assert_eq!(base.non_reloadable_changes(&changed_irc), vec!["irc"]);

        let mut changed_pc = base.clone();
        changed_pc.pseudoclients.dm_bridging = false;
        assert_eq!(
            base.non_reloadable_changes(&changed_pc),
            vec!["pseudoclients"]
        );

        let mut changed_fmt = base.clone();
        changed_fmt.formatting.irc_nick_colon_mention = false;
        assert_eq!(
            base.non_reloadable_changes(&changed_fmt),
            vec!["formatting"]
        );
    }

    #[test]
    fn validate_link_name_enforces_rfc_253_total_and_63_label_limits() {
        // 63-byte labels up to 253 bytes total (63 + 1 + 63 + 1 + 63 + 1 + 61 = 253).
        let label63 = "a".repeat(63);
        let exact_253 = format!("{label63}.{label63}.{label63}.{}", "b".repeat(61));
        assert_eq!(exact_253.len(), 253);
        assert!(validate_link_name(&exact_253).is_ok());

        // 254 and 255 bytes total must fail.
        let over_254 = format!("{label63}.{label63}.{label63}.{}", "b".repeat(62));
        assert_eq!(over_254.len(), 254);
        assert!(validate_link_name(&over_254).is_err());

        let over_255 = format!("{label63}.{label63}.{label63}.{}", "b".repeat(63));
        assert_eq!(over_255.len(), 255);
        assert!(validate_link_name(&over_255).is_err());

        // 64-byte and 65-byte labels must fail even when total < 253.
        assert!(validate_link_name(&format!("{}.net", "a".repeat(64))).is_err());
        assert!(validate_link_name(&format!("{}.net", "a".repeat(65))).is_err());
    }
}
