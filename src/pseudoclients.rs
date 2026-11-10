use std::collections::{HashMap, HashSet};

use crate::discord::DiscordPresence;
use crate::irc::S2SCommand;

// ---------------------------------------------------------------------------
// Nick sanitization
// ---------------------------------------------------------------------------

/// Characters allowed in IRC nicks per `UnrealIRCd` defaults.
#[must_use]
pub(crate) fn is_valid_nick_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(
            c,
            '_' | '-' | '[' | ']' | '\\' | '^' | '{' | '}' | '|' | '`'
        )
}

/// Sanitize a Discord username into a valid IRC nick.
///
/// 1. Replace invalid chars with `_`.
/// 2. If result starts with a digit or `-`, prefix with `d`. `UnrealIRCd`
///    kills a UID whose nick starts with one of these.
/// 3. Truncate to 30 characters.
/// 4. If the result is `irc` or `ircd` in any case, append `_`. `UnrealIRCd`
///    keeps these nicks for itself and kills a UID that uses one.
#[must_use]
pub(crate) fn sanitize_nick(username: &str) -> String {
    let mut nick: String = username
        .chars()
        .map(|c| if is_valid_nick_char(c) { c } else { '_' })
        .collect();

    if nick.starts_with(|c: char| c.is_ascii_digit() || c == '-') {
        nick.insert(0, 'd');
    }

    if nick.is_empty() {
        nick.push('_');
    }

    nick.truncate(30);

    if nick.eq_ignore_ascii_case("irc") || nick.eq_ignore_ascii_case("ircd") {
        nick.push('_');
    }

    nick
}

/// Resolve a unique nick using the collision fallback chain.
///
/// 1. Try `base` as-is.
/// 2. Append `_` up to 3 times.
/// 3. Truncate + append last 8 hex digits of Discord user ID.
/// 4. Final fallback: `d` + 6-char UID suffix (with `_` suffixing if somehow taken).
#[cfg(test)]
#[must_use]
pub(crate) fn resolve_nick(
    base: &str,
    discord_user_id: u64,
    uid: &str,
    existing_nicks: &NickSet,
) -> String {
    resolve_nick_with(base, discord_user_id, uid, |n| existing_nicks.contains(n))
}

fn resolve_nick_with(
    base: &str,
    discord_user_id: u64,
    uid: &str,
    is_taken: impl Fn(&str) -> bool,
) -> String {
    // Try base nick
    if !is_taken(base) {
        return base.to_string();
    }

    // Try appending underscores (up to 3)
    let mut candidate = base.to_string();
    for _ in 0..3 {
        candidate.push('_');
        if candidate.len() <= 30 && !is_taken(&candidate) {
            return candidate;
        }
    }

    // Truncate + append 8 hex digits of Discord user ID
    let hex_suffix = format!("{:08x}", discord_user_id & 0xFFFF_FFFF);
    let max_prefix_len = 30 - hex_suffix.len(); // 22
    let mut hex_candidate: String = base.chars().take(max_prefix_len).collect();
    hex_candidate.push_str(&hex_suffix);
    if !is_taken(&hex_candidate) {
        return hex_candidate;
    }

    // Final fallback: d + 6-char UID suffix (append `_` if an external user
    // happens to hold the exact UID nick).
    let mut fallback = uid_nick(uid);
    while is_taken(&fallback) && fallback.len() < 30 {
        fallback.push('_');
    }
    fallback
}

/// Derive a fallback nick from a UID: `d` + last 6 characters.
///
/// UID format: 3-char SID + 6 alphanumeric chars.
/// Example: `0D0ABCXYZ` → `dABCXYZ`.
#[must_use]
pub(crate) fn uid_nick(uid: &str) -> String {
    debug_assert!(uid.len() >= 4, "UID too short: {uid}");
    let chars: Vec<char> = uid.chars().collect();
    let start = chars.len().saturating_sub(6);
    let suffix: String = chars[start..].iter().collect();
    format!("d{suffix}")
}

// ---------------------------------------------------------------------------
// UID generation
// ---------------------------------------------------------------------------

/// Number of distinct UID suffixes: 6 base-36 characters.
///
/// The counter is per-process and resets on restart, so this bounds the number
/// of *distinct assignments in a single process lifetime*, not the number of
/// users the bridge can ever serve.
pub(crate) const UID_SPACE: u64 = 36u64.pow(6);

/// Generates unique UIDs under a given SID.
///
/// UIDs are `<SID>` + 6 alphanumeric chars (`[A-Z0-9]`), stable per Discord
/// user ID for the duration of the session.
pub(crate) struct UidGenerator {
    sid: String,
    /// Maps Discord user ID → assigned UID for session stability.
    assigned: HashMap<u64, String>,
    /// Counter for generating the next unique suffix.
    counter: u64,
}

impl UidGenerator {
    /// Create a new generator for the given SID (3 chars).
    #[must_use]
    pub(crate) fn new(sid: &str) -> Self {
        debug_assert!(sid.len() == 3, "SID must be 3 characters: {sid}");
        Self {
            sid: sid.to_string(),
            assigned: HashMap::new(),
            counter: 0,
        }
    }

    /// Get or create a UID for a Discord user ID.
    ///
    /// Returns the same UID if called again with the same `discord_user_id`.
    ///
    /// # Panics
    ///
    /// Panics if the [`UID_SPACE`] is exhausted and a *new* assignment is
    /// requested. Users that already hold a UID are unaffected.
    ///
    /// This is deliberate. [`Self::encode_counter`] wraps silently past
    /// `36^6`, which would hand out a suffix already belonging to a live
    /// pseudoclient — two Discord users sharing one IRC identity, with
    /// messages attributed to the wrong person. There is no correct way to
    /// continue from that state, and because the counter is per-process,
    /// restarting clears it. Under a supervisor that restarts the daemon
    /// (see the deployment note in README.md) the panic is self-healing;
    /// returning an error instead would leave the process running while
    /// silently failing to bridge every new user.
    ///
    /// Restart only heals this because UIDs are *not* persisted — see the
    /// module docs in `persist.rs`. Persisting UIDs without also persisting
    /// the counter would collide restored UIDs with freshly allocated ones.
    ///
    /// Reaching it requires 2,176,782,336 distinct assignments in one process
    /// lifetime. The counter advances once per new user and once per
    /// [`PseudoclientManager::forget_uid`] (KILL reintroduction), which is
    /// rate-limited by the reintroduce cooldown.
    pub(crate) fn get_or_create(&mut self, discord_user_id: u64) -> &str {
        self.assigned.entry(discord_user_id).or_insert_with(|| {
            assert!(
                self.counter < UID_SPACE,
                "UID space exhausted: {UID_SPACE} suffixes allocated under SID {}; \
                 continuing would reissue a live pseudoclient's UID",
                self.sid
            );
            let suffix = Self::encode_counter(self.counter);
            self.counter += 1;
            format!("{}{suffix}", self.sid)
        })
    }

    /// Remove a single UID assignment so the next `get_or_create` for this
    /// user allocates a fresh UID. Used after a KILL to avoid UID collisions.
    pub(crate) fn forget(&mut self, discord_user_id: u64) {
        self.assigned.remove(&discord_user_id);
    }

    /// Encode a counter value as a 6-char `[A-Z0-9]` string.
    ///
    /// Uses base-36 encoding (0-9, A-Z) to maximise the UID space:
    /// [`UID_SPACE`] = 36^6 = 2,176,782,336 unique suffixes.
    ///
    /// Values at or above [`UID_SPACE`] **wrap silently** — the high digits are
    /// discarded, so `encode_counter(0) == encode_counter(UID_SPACE)`. This is
    /// not guarded here; [`Self::get_or_create`] asserts before calling, which
    /// keeps this function total for every `u64`.
    fn encode_counter(mut n: u64) -> String {
        const ALPHABET: &[u8; 36] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
        let mut chars = [b'A'; 6];
        for c in chars.iter_mut().rev() {
            *c = ALPHABET[(n % 36) as usize];
            n /= 36;
        }
        chars.into_iter().map(char::from).collect()
    }
}

// ---------------------------------------------------------------------------
// Nick set (case-insensitive)
// ---------------------------------------------------------------------------

/// A set of IRC nicks for collision detection.
///
/// IRC nicks are compared case-insensitively (ASCII).
#[derive(Debug, Default)]
pub(crate) struct NickSet {
    nicks: HashSet<String>,
}

impl NickSet {
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Insert a nick into the set.
    pub(crate) fn insert(&mut self, nick: &str) {
        self.nicks.insert(nick.to_ascii_lowercase());
    }

    /// Remove a nick from the set.
    pub(crate) fn remove(&mut self, nick: &str) {
        self.nicks.remove(&nick.to_ascii_lowercase());
    }

    /// Check if a nick is in the set (case-insensitive).
    #[must_use]
    pub(crate) fn contains(&self, nick: &str) -> bool {
        self.nicks.contains(&nick.to_ascii_lowercase())
    }
}

// ---------------------------------------------------------------------------
// Pseudoclient state
// ---------------------------------------------------------------------------

/// The `UID` realname for a Discord display name.
///
/// IRC lines cannot carry CR, LF, or NUL, and other control characters
/// have no meaning in a realname, so every control character becomes a
/// space.  If nothing is left, the realname is the nick.
fn realname_for(display_name: &str, nick: &str) -> String {
    let cleaned = display_name.replace(char::is_control, " ");
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        nick.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Per-pseudoclient state.
#[derive(Debug, Clone)]
pub(crate) struct PseudoclientState {
    pub(crate) discord_user_id: u64,
    pub(crate) uid: String,
    pub(crate) nick: String,
    /// Original Discord username (the unique @handle).
    pub(crate) username: String,
    pub(crate) display_name: String,
    pub(crate) channels: Vec<String>,
    pub(crate) presence: DiscordPresence,
    /// Set after a KILL during the burst window.  The pseudoclient will be
    /// reintroduced (with nick re-resolution) when `BurstComplete` arrives.
    pub(crate) needs_reintroduce: bool,
    /// Last time the user sent a message in any channel (Unix seconds).
    pub(crate) last_active: u64,
    /// Per-channel last activity time (Unix seconds).
    pub(crate) channel_last_active: std::collections::HashMap<String, u64>,
    /// When the user's presence changed to Offline (Unix seconds).
    /// `None` if the user is not offline.
    pub(crate) went_offline_at: Option<u64>,
}

impl PseudoclientState {
    /// Build the `S2SCommand::IntroduceUser` for this pseudoclient.
    pub(crate) fn introduce_command(&self, ident: &str) -> S2SCommand {
        S2SCommand::IntroduceUser {
            uid: self.uid.clone(),
            nick: self.nick.clone(),
            ident: ident.to_string(),
            host: format!("{}.discord.com", self.discord_user_id),
            realname: realname_for(&self.display_name, &self.nick),
        }
    }

    /// Build the AWAY command for this pseudoclient's current presence.
    /// Returns `None` for Online (no away status).
    pub(crate) fn away_command(&self) -> Option<S2SCommand> {
        match self.presence {
            DiscordPresence::Idle => Some(S2SCommand::SetAway {
                uid: self.uid.clone(),
                reason: "Idle".to_string(),
            }),
            DiscordPresence::DoNotDisturb => Some(S2SCommand::SetAway {
                uid: self.uid.clone(),
                reason: "Do Not Disturb".to_string(),
            }),
            DiscordPresence::Offline => Some(S2SCommand::SetAway {
                uid: self.uid.clone(),
                reason: "Offline".to_string(),
            }),
            DiscordPresence::Online => None,
        }
    }
}

/// Manages all pseudoclients and their state.
pub(crate) struct PseudoclientManager {
    /// Ident for all pseudoclients (from config).
    ident: String,
    /// UID generator.
    uid_generator: UidGenerator,
    /// Discord user ID → state.
    by_discord_id: HashMap<u64, PseudoclientState>,
    /// IRC nick (lowercased) → Discord user ID (active pseudoclients only).
    nick_to_discord: HashMap<String, u64>,
    /// IRC UID → Discord user ID (active pseudoclients only).
    uid_to_discord: HashMap<String, u64>,
    /// External IRC nicks on the network (kept separate from pseudoclient nicks
    /// so external quits cannot erase a live pseudoclient's nick).
    external_nicks: NickSet,
}

impl PseudoclientManager {
    /// Create a new manager with the given config values.
    #[must_use]
    pub(crate) fn new(sid: &str, ident: &str) -> Self {
        Self {
            ident: ident.to_string(),
            uid_generator: UidGenerator::new(sid),
            by_discord_id: HashMap::new(),
            nick_to_discord: HashMap::new(),
            uid_to_discord: HashMap::new(),
            external_nicks: NickSet::new(),
        }
    }

    /// Return the 3-character SID owned by this bridge.
    #[must_use]
    pub(crate) fn our_sid(&self) -> &str {
        &self.uid_generator.sid
    }

    /// Check if `nick` is currently held by an external user or any active
    /// pseudoclient (optionally excluding one lowercased nick).
    fn is_nick_taken(&self, nick: &str, ignore_lower: Option<&str>) -> bool {
        let lower = nick.to_ascii_lowercase();
        if self.external_nicks.contains(nick) {
            return true;
        }
        if ignore_lower == Some(lower.as_str()) {
            return false;
        }
        self.nick_to_discord.contains_key(&lower)
    }

    /// Register an external IRC nick (from burst or network events).
    pub(crate) fn register_external_nick(&mut self, nick: &str) {
        self.external_nicks.insert(nick);
    }

    /// Remove an external IRC nick (quit/nick change).
    pub(crate) fn unregister_external_nick(&mut self, nick: &str) {
        self.external_nicks.remove(nick);
    }

    /// Introduce a pseudoclient for a Discord user.
    ///
    /// Returns the allocated state (uid, nick, channels), or `None` if the
    /// user already has a pseudoclient (use `ensure_in_channel` to add channels).
    pub(crate) fn introduce(
        &mut self,
        discord_user_id: u64,
        username: &str,
        display_name: &str,
        channels: &[String],
        timestamp: u64,
        presence: DiscordPresence,
    ) -> Option<&PseudoclientState> {
        if self.by_discord_id.contains_key(&discord_user_id) {
            return None;
        }

        let uid = self
            .uid_generator
            .get_or_create(discord_user_id)
            .to_string();
        let base_nick = sanitize_nick(username);
        let nick = resolve_nick_with(&base_nick, discord_user_id, &uid, |n| {
            self.is_nick_taken(n, None)
        });

        let state = PseudoclientState {
            discord_user_id,
            uid: uid.clone(),
            nick: nick.clone(),
            username: username.to_string(),
            display_name: display_name.to_string(),
            channels: channels.to_vec(),
            presence,
            needs_reintroduce: false,
            last_active: timestamp,
            channel_last_active: HashMap::new(),
            went_offline_at: (presence == DiscordPresence::Offline).then_some(timestamp),
        };

        self.nick_to_discord
            .insert(nick.to_ascii_lowercase(), discord_user_id);
        self.uid_to_discord.insert(uid, discord_user_id);
        self.by_discord_id.insert(discord_user_id, state);

        self.by_discord_id.get(&discord_user_id)
    }

    /// Remove a pseudoclient and all associated state.
    ///
    /// Returns the removed state, or `None` if no pseudoclient exists for
    /// this Discord user.
    pub(crate) fn quit(
        &mut self,
        discord_user_id: u64,
        _reason: &str,
    ) -> Option<PseudoclientState> {
        let state = self.by_discord_id.remove(&discord_user_id)?;
        self.nick_to_discord
            .remove(&state.nick.to_ascii_lowercase());
        self.uid_to_discord.remove(&state.uid);
        Some(state)
    }

    /// Ensure a pseudoclient is in a channel (case-insensitive check).
    /// Returns `JoinChannel` if they were not already in it, `None` otherwise.
    pub(crate) fn ensure_in_channel(
        &mut self,
        discord_user_id: u64,
        channel: &str,
        timestamp: u64,
    ) -> Option<S2SCommand> {
        let state = self.by_discord_id.get_mut(&discord_user_id)?;
        if state
            .channels
            .iter()
            .any(|c| c.eq_ignore_ascii_case(channel))
        {
            return None;
        }
        let uid = state.uid.clone();
        state.channels.push(channel.to_string());
        Some(S2SCommand::JoinChannel {
            uid,
            channel: channel.to_string(),
            ts: timestamp,
        })
    }

    /// Remove a channel from a pseudoclient's membership list (case-insensitive)
    /// without quitting the pseudoclient.
    ///
    /// Used for inbound `PART`/`KICK` events (under lazy membership, a
    /// pseudoclient remains connected on IRC with zero channels) and for config
    /// reloads that remove a bridged channel. Returns the removed channel name
    /// if the pseudoclient was a member.
    pub(crate) fn remove_channel(&mut self, discord_user_id: u64, channel: &str) -> Option<String> {
        let state = self.by_discord_id.get_mut(&discord_user_id)?;
        let idx = state
            .channels
            .iter()
            .position(|c| c.eq_ignore_ascii_case(channel))?;
        let removed = state.channels.swap_remove(idx);
        state
            .channel_last_active
            .retain(|ch, _| !ch.eq_ignore_ascii_case(channel));
        Some(removed)
    }

    /// Handle an SVSNICK: update the nick in all state maps.
    ///
    /// Returns `true` if the nick was updated, `false` if the UID is unknown.
    pub(crate) fn apply_svsnick(&mut self, uid: &str, new_nick: &str) -> bool {
        let Some(&discord_user_id) = self.uid_to_discord.get(uid) else {
            return false;
        };

        let Some(state) = self.by_discord_id.get_mut(&discord_user_id) else {
            return false;
        };

        let old_nick = state.nick.clone();
        self.nick_to_discord.remove(&old_nick.to_ascii_lowercase());

        state.nick = new_nick.to_string();
        self.nick_to_discord
            .insert(new_nick.to_ascii_lowercase(), discord_user_id);

        true
    }

    /// Look up a pseudoclient by Discord user ID.
    #[must_use]
    pub(crate) fn get_by_discord_id(&self, discord_user_id: u64) -> Option<&PseudoclientState> {
        self.by_discord_id.get(&discord_user_id)
    }

    /// Mutable lookup by Discord user ID.
    pub(crate) fn get_by_discord_id_mut(
        &mut self,
        discord_user_id: u64,
    ) -> Option<&mut PseudoclientState> {
        self.by_discord_id.get_mut(&discord_user_id)
    }

    /// Look up a pseudoclient by IRC nick (case-insensitive).
    #[must_use]
    pub(crate) fn get_by_nick(&self, nick: &str) -> Option<&PseudoclientState> {
        let discord_id = self.nick_to_discord.get(&nick.to_ascii_lowercase())?;
        self.by_discord_id.get(discord_id)
    }

    /// Look up a pseudoclient by IRC UID.
    #[must_use]
    pub(crate) fn get_by_uid(&self, uid: &str) -> Option<&PseudoclientState> {
        let discord_id = self.uid_to_discord.get(uid)?;
        self.by_discord_id.get(discord_id)
    }

    /// Check if a UID belongs to one of our active pseudoclients.
    #[must_use]
    pub(crate) fn is_our_uid(&self, uid: &str) -> bool {
        self.uid_to_discord.contains_key(uid)
    }

    /// Check if a UID originates from our server SID (including recently
    /// killed or quit pseudoclients for loop prevention).
    #[must_use]
    pub(crate) fn is_our_sid_uid(&self, uid: &str) -> bool {
        uid.starts_with(self.our_sid()) || self.uid_to_discord.contains_key(uid)
    }

    /// Clear all registered external nicks. Called on link loss — external
    /// nicks will be re-registered from the burst on the next connection.
    pub(crate) fn clear_external_nicks(&mut self) {
        self.external_nicks = NickSet::new();
    }

    /// Clear the cached UID assignment for a Discord user so the next
    /// introduction allocates a fresh UID. Used after KILL to avoid
    /// UID collisions with the recently-killed UID.
    pub(crate) fn forget_uid(&mut self, discord_user_id: u64) {
        self.uid_generator.forget(discord_user_id);
    }

    /// Return the ident used for all pseudoclients.
    #[must_use]
    pub(crate) fn ident(&self) -> &str {
        &self.ident
    }

    /// Iterate over all active pseudoclient states.
    pub(crate) fn iter_states(&self) -> impl Iterator<Item = &PseudoclientState> {
        self.by_discord_id.values()
    }

    /// Remove a pseudoclient entry that was previously marked with
    /// `mark_needs_reintroduce`.
    pub(crate) fn remove_marked(&mut self, discord_user_id: u64) -> Option<PseudoclientState> {
        self.by_discord_id.remove(&discord_user_id)
    }

    /// Restore all `needs_reintroduce` entries (e.g. on `LinkDown`) with fresh
    /// UIDs, re-resolved nicks, and consistent lookup maps so the next `LinkUp`
    /// burst re-introduces them cleanly.
    pub(crate) fn clear_needs_reintroduce(&mut self) {
        let pending_ids: Vec<u64> = self
            .by_discord_id
            .values()
            .filter(|s| s.needs_reintroduce)
            .map(|s| s.discord_user_id)
            .collect();

        for discord_id in pending_ids {
            let Some(username) = self
                .by_discord_id
                .get(&discord_id)
                .map(|s| s.username.clone())
            else {
                continue;
            };
            let uid = self.uid_generator.get_or_create(discord_id).to_string();
            let base_nick = sanitize_nick(&username);
            let nick = resolve_nick_with(&base_nick, discord_id, &uid, |n| {
                self.is_nick_taken(n, None)
            });
            if let Some(state) = self.by_discord_id.get_mut(&discord_id) {
                state.uid.clone_from(&uid);
                state.nick.clone_from(&nick);
                state.needs_reintroduce = false;
                self.uid_to_discord.insert(uid, discord_id);
                self.nick_to_discord
                    .insert(nick.to_ascii_lowercase(), discord_id);
            }
        }
    }

    /// Mark a pseudoclient as needing reintroduction after a KILL.
    ///
    /// The entry stays in PM (the user is still desired) but the old UID
    /// is dead on the network. `produce_burst_commands` will skip entries
    /// with this flag. The orchestrator clears the flag after reintroduction.
    pub(crate) fn mark_needs_reintroduce(&mut self, discord_user_id: u64) {
        if let Some(state) = self.by_discord_id.get_mut(&discord_user_id) {
            state.needs_reintroduce = true;
            // Remove from nick/uid maps since the identity is dead on IRC.
            self.nick_to_discord
                .remove(&state.nick.to_ascii_lowercase());
            self.uid_to_discord.remove(&state.uid);
        }
    }

    /// Rename a pseudoclient after a Discord username change.
    ///
    /// Sanitises the new username, resolves collisions, and updates all
    /// internal maps. Returns `Some((old_nick, new_nick))` if the nick
    /// actually changed, `None` if the user does not exist or the
    /// username/nick is unchanged.
    pub(crate) fn rename(
        &mut self,
        discord_user_id: u64,
        new_username: &str,
    ) -> Option<(String, String)> {
        let state = self.by_discord_id.get(&discord_user_id)?;
        if state.username == new_username {
            return None;
        }

        let old_nick = state.nick.clone();
        let old_lower = old_nick.to_ascii_lowercase();
        let uid = state.uid.clone();

        let new_nick =
            resolve_nick_with(&sanitize_nick(new_username), discord_user_id, &uid, |n| {
                self.is_nick_taken(n, Some(&old_lower))
            });

        let state = self.by_discord_id.get_mut(&discord_user_id)?;
        state.username = new_username.to_string();

        if new_nick == old_nick {
            return None;
        }

        self.nick_to_discord.remove(&old_lower);
        self.nick_to_discord
            .insert(new_nick.to_ascii_lowercase(), discord_user_id);
        state.nick.clone_from(&new_nick);

        Some((old_nick, new_nick))
    }

    /// Update the stored presence for a pseudoclient.
    ///
    /// Returns `true` if the pseudoclient was found and updated, `false` if
    /// no pseudoclient exists for `discord_user_id`.
    pub(crate) fn update_presence(
        &mut self,
        discord_user_id: u64,
        presence: DiscordPresence,
        now_ts: u64,
    ) -> bool {
        if let Some(state) = self.by_discord_id.get_mut(&discord_user_id) {
            // Track when the user went offline.  Only update the timestamp
            // on the transition to offline — repeated Offline updates keep
            // the original timestamp.
            state.went_offline_at = match presence {
                DiscordPresence::Offline => state.went_offline_at.or(Some(now_ts)),
                _ => None,
            };
            state.presence = presence;
            true
        } else {
            false
        }
    }

    /// Record that a pseudoclient sent a message in a channel.
    pub(crate) fn record_activity(&mut self, discord_user_id: u64, channel: &str, now_ts: u64) {
        if let Some(state) = self.by_discord_id.get_mut(&discord_user_id) {
            state.last_active = now_ts;
            state
                .channel_last_active
                .insert(channel.to_string(), now_ts);
        }
    }

    /// Record global activity without a channel (e.g. DMs).
    pub(crate) fn record_global_activity(&mut self, discord_user_id: u64, now_ts: u64) {
        if let Some(state) = self.by_discord_id.get_mut(&discord_user_id) {
            state.last_active = now_ts;
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // -------------------------------------------------------------------
    // Nick sanitization
    // -------------------------------------------------------------------

    #[test]
    fn sanitize_clean_username() {
        assert_eq!(sanitize_nick("alice"), "alice");
    }

    #[test]
    fn sanitize_replaces_invalid_chars() {
        assert_eq!(sanitize_nick("hello world!"), "hello_world_");
    }

    #[test]
    fn sanitize_preserves_special_chars() {
        assert_eq!(
            sanitize_nick("a[b]c\\d^e{f}g|h`i-j_k"),
            "a[b]c\\d^e{f}g|h`i-j_k"
        );
    }

    #[test]
    fn sanitize_prefixes_digit_start() {
        assert_eq!(sanitize_nick("123abc"), "d123abc");
    }

    #[test]
    fn sanitize_prefixes_hyphen_start() {
        assert_eq!(sanitize_nick("-alice"), "d-alice");
    }

    #[test]
    fn sanitize_appends_underscore_to_reserved_nicks() {
        assert_eq!(sanitize_nick("IRC"), "IRC_");
        assert_eq!(sanitize_nick("ircd"), "ircd_");
    }

    #[test]
    fn sanitize_truncates_to_30() {
        let long_name = "a".repeat(40);
        let result = sanitize_nick(&long_name);
        assert_eq!(result.len(), 30);
    }

    #[test]
    fn sanitize_digit_prefix_then_truncate() {
        // 30 digits → prefixed with 'd' → 31 chars → truncated to 30
        let digits = "1".repeat(30);
        let result = sanitize_nick(&digits);
        assert_eq!(result.len(), 30);
        assert!(result.starts_with('d'));
    }

    #[test]
    fn sanitize_empty_username() {
        assert_eq!(sanitize_nick(""), "_");
    }

    #[test]
    fn sanitize_all_invalid_chars() {
        assert_eq!(sanitize_nick("@#$"), "___");
    }

    #[test]
    fn sanitize_unicode_username() {
        assert_eq!(sanitize_nick("ünïcödé"), "_n_c_d_");
    }

    // -------------------------------------------------------------------
    // Nick collision resolution
    // -------------------------------------------------------------------

    #[test]
    fn resolve_no_collision() {
        let nicks = NickSet::new();
        assert_eq!(resolve_nick("alice", 12345, "0D0AAAAAA", &nicks), "alice");
    }

    #[test]
    fn resolve_underscore_fallback() {
        let mut nicks = NickSet::new();
        nicks.insert("alice");
        assert_eq!(resolve_nick("alice", 12345, "0D0AAAAAA", &nicks), "alice_");
    }

    #[test]
    fn resolve_multiple_underscores() {
        let mut nicks = NickSet::new();
        nicks.insert("alice");
        nicks.insert("alice_");
        assert_eq!(resolve_nick("alice", 12345, "0D0AAAAAA", &nicks), "alice__");
    }

    #[test]
    fn resolve_three_underscores() {
        let mut nicks = NickSet::new();
        nicks.insert("alice");
        nicks.insert("alice_");
        nicks.insert("alice__");
        assert_eq!(
            resolve_nick("alice", 12345, "0D0AAAAAA", &nicks),
            "alice___"
        );
    }

    #[test]
    fn resolve_hex_fallback() {
        let mut nicks = NickSet::new();
        nicks.insert("alice");
        nicks.insert("alice_");
        nicks.insert("alice__");
        nicks.insert("alice___");
        let result = resolve_nick("alice", 0xDEAD_BEEF, "0D0AAAAAA", &nicks);
        assert_eq!(result, "alicedeadbeef");
    }

    #[test]
    fn resolve_hex_truncates_base() {
        let mut nicks = NickSet::new();
        let long_nick = "a".repeat(30);
        nicks.insert(&long_nick);
        // Underscores would exceed 30, so they're skipped
        // Hex fallback: truncate base to 22 + 8 hex = 30
        let result = resolve_nick(&long_nick, 0xDEAD_BEEF, "0D0AAAAAA", &nicks);
        assert_eq!(result.len(), 30);
        assert!(result.ends_with("deadbeef"));
    }

    #[test]
    fn resolve_uid_final_fallback() {
        let mut nicks = NickSet::new();
        nicks.insert("alice");
        nicks.insert("alice_");
        nicks.insert("alice__");
        nicks.insert("alice___");
        nicks.insert("alicedeadbeef");
        let result = resolve_nick("alice", 0xDEAD_BEEF, "0D0ABCDEF", &nicks);
        assert_eq!(result, "dABCDEF");

        // When the UID nick itself is taken by an external user, append `_` up
        // to the 30-char nick cap.
        nicks.insert("dABCDEF");
        let result2 = resolve_nick("alice", 0xDEAD_BEEF, "0D0ABCDEF", &nicks);
        assert_eq!(result2, "dABCDEF_");

        // Fill every length up to 30 chars to verify the cap is strictly < 30
        // (i.e. final length is 30, never 31).
        let mut cand = "dABCDEF".to_string();
        while cand.len() <= 30 {
            nicks.insert(&cand);
            cand.push('_');
        }
        let capped = resolve_nick("alice", 0xDEAD_BEEF, "0D0ABCDEF", &nicks);
        assert_eq!(capped.len(), 30, "fallback nick must stop at 30 chars");
    }

    #[test]
    fn resolve_case_insensitive() {
        let mut nicks = NickSet::new();
        nicks.insert("Alice");
        assert_eq!(resolve_nick("alice", 12345, "0D0AAAAAA", &nicks), "alice_");
    }

    // -------------------------------------------------------------------
    // uid_nick
    // -------------------------------------------------------------------

    #[test]
    fn uid_nick_standard() {
        assert_eq!(uid_nick("0D0ABCDEF"), "dABCDEF");
    }

    // -------------------------------------------------------------------
    // UID generation
    // -------------------------------------------------------------------

    #[test]
    fn uid_generator_creates_unique() {
        let mut uid_gen = UidGenerator::new("0D0");
        let uid1 = uid_gen.get_or_create(100).to_string();
        let uid2 = uid_gen.get_or_create(200).to_string();
        assert_ne!(uid1, uid2);
        assert!(uid1.starts_with("0D0"));
        assert!(uid2.starts_with("0D0"));
        assert_eq!(uid1.len(), 9);
    }

    #[test]
    fn uid_generator_stable_per_user() {
        let mut uid_gen = UidGenerator::new("0D0");
        let uid1 = uid_gen.get_or_create(100).to_string();
        let uid2 = uid_gen.get_or_create(100).to_string();
        assert_eq!(uid1, uid2);
    }

    /// A new assignment past the UID space aborts rather than reissuing a live
    /// pseudoclient's UID.  See `get_or_create` for why this is a panic.
    #[test]
    #[should_panic(expected = "UID space exhausted")]
    fn get_or_create_panics_when_uid_space_exhausted() {
        let mut uid_gen = UidGenerator::new("0D0");
        uid_gen.counter = UID_SPACE;
        let _ = uid_gen.get_or_create(1);
    }

    /// Exhaustion must only block *new* assignments — users that already hold a
    /// UID keep working, so an exhausted generator degrades rather than
    /// breaking every existing pseudoclient.
    #[test]
    fn exhausted_generator_still_serves_existing_assignments() {
        let mut uid_gen = UidGenerator::new("0D0");
        let existing = uid_gen.get_or_create(1).to_string();
        uid_gen.counter = UID_SPACE;
        assert_eq!(uid_gen.get_or_create(1), existing);
    }

    /// The last usable counter value still allocates; the assert is an
    /// exclusive bound, not off by one.
    #[test]
    fn get_or_create_allocates_at_the_last_usable_counter() {
        let mut uid_gen = UidGenerator::new("0D0");
        uid_gen.counter = UID_SPACE - 1;
        assert_eq!(uid_gen.get_or_create(1), "0D0999999");
    }

    #[test]
    fn uid_encode_counter_zero() {
        assert_eq!(UidGenerator::encode_counter(0), "AAAAAA");
    }

    #[test]
    fn uid_encode_counter_one() {
        assert_eq!(UidGenerator::encode_counter(1), "AAAAAB");
    }

    #[test]
    fn uid_encode_counter_36() {
        // 36 in base-36 = "BA" (10), padded to 6 = "AAAABA"
        assert_eq!(UidGenerator::encode_counter(36), "AAAABA");
    }

    // -------------------------------------------------------------------
    // NickSet
    // -------------------------------------------------------------------

    #[test]
    fn nickset_case_insensitive() {
        let mut set = NickSet::new();
        set.insert("Alice");
        assert!(set.contains("alice"));
        assert!(set.contains("ALICE"));
        assert!(set.contains("Alice"));
    }

    #[test]
    fn nickset_remove() {
        let mut set = NickSet::new();
        set.insert("alice");
        assert!(set.contains("alice"));
        set.remove("Alice");
        assert!(!set.contains("alice"));
    }

    // -------------------------------------------------------------------
    // PseudoclientManager — introduce
    // -------------------------------------------------------------------

    fn make_manager() -> PseudoclientManager {
        PseudoclientManager::new("0D0", "discord")
    }

    #[test]
    fn introduce_creates_state_and_updates_maps() {
        let mut mgr = make_manager();
        let state = mgr
            .introduce(
                100,
                "alice",
                "Alice Display",
                &["#test".to_string()],
                1000,
                DiscordPresence::Online,
            )
            .expect("should introduce");

        // Returned state has correct fields.
        assert_eq!(state.nick, "alice");
        assert_eq!(state.display_name, "Alice Display");
        assert_eq!(state.discord_user_id, 100);
        assert_eq!(state.channels, vec!["#test".to_string()]);
        assert_ne!(state.uid, "");

        // Internal maps are updated.
        assert!(mgr.iter_states().next().is_some());
        assert!(mgr.get_by_discord_id(100).is_some());
        assert!(mgr.get_by_nick("alice").is_some());
        assert!(mgr.get_by_nick("Alice").is_some()); // case-insensitive
        assert_eq!(mgr.iter_states().count(), 1);
    }

    #[test]
    fn introduce_online_has_no_went_offline_at() {
        let mut mgr = make_manager();
        mgr.introduce(100, "alice", "Alice", &[], 1000, DiscordPresence::Online);
        assert!(
            mgr.get_by_discord_id(100)
                .unwrap()
                .went_offline_at
                .is_none()
        );
    }

    #[test]
    fn introduce_offline_has_went_offline_at() {
        let mut mgr = make_manager();
        mgr.introduce(100, "alice", "Alice", &[], 1000, DiscordPresence::Offline);
        assert_eq!(
            mgr.get_by_discord_id(100).unwrap().went_offline_at,
            Some(1000)
        );
    }

    #[test]
    fn introduce_multiple_channels() {
        let mut mgr = make_manager();
        let channels = vec!["#a".to_string(), "#b".to_string(), "#c".to_string()];
        let state = mgr
            .introduce(
                100,
                "alice",
                "Alice",
                &channels,
                1000,
                DiscordPresence::Online,
            )
            .expect("should introduce");

        assert_eq!(state.channels, channels);
    }

    #[test]
    fn introduce_duplicate_returns_none() {
        let mut mgr = make_manager();
        mgr.introduce(
            100,
            "alice",
            "Alice",
            &["#test".to_string()],
            1000,
            DiscordPresence::Online,
        );
        let result = mgr.introduce(
            100,
            "alice",
            "Alice",
            &["#test".to_string()],
            1000,
            DiscordPresence::Online,
        );
        assert!(result.is_none());
    }

    #[test]
    fn is_empty_true_when_no_pseudoclients() {
        let mgr = make_manager();
        assert!(mgr.iter_states().next().is_none());
    }

    #[test]
    fn introduce_with_collision() {
        let mut mgr = make_manager();
        mgr.register_external_nick("alice");
        let state = mgr
            .introduce(
                100,
                "alice",
                "Alice",
                &["#test".to_string()],
                1000,
                DiscordPresence::Online,
            )
            .expect("should introduce");

        assert_eq!(state.nick, "alice_");
        assert!(mgr.get_by_nick("alice_").is_some());
    }

    // -------------------------------------------------------------------
    // PseudoclientManager — quit
    // -------------------------------------------------------------------

    #[test]
    fn quit_generates_message() {
        let mut mgr = make_manager();
        mgr.introduce(
            100,
            "alice",
            "Alice",
            &["#test".to_string()],
            1000,
            DiscordPresence::Online,
        );
        let uid = mgr.get_by_discord_id(100).unwrap().uid.clone();
        let removed = mgr.quit(100, "Disconnected from Discord").unwrap();
        assert_eq!(removed.uid, uid);
        assert_eq!(removed.discord_user_id, 100);
    }

    #[test]
    fn quit_cleans_state() {
        let mut mgr = make_manager();
        mgr.introduce(
            100,
            "alice",
            "Alice",
            &["#test".to_string()],
            1000,
            DiscordPresence::Online,
        );
        mgr.quit(100, "bye");
        assert!(mgr.get_by_discord_id(100).is_none());
        assert!(mgr.get_by_nick("alice").is_none());
        assert_eq!(mgr.iter_states().count(), 0);
    }

    #[test]
    fn quit_unknown_returns_none() {
        let mut mgr = make_manager();
        assert!(mgr.quit(999, "bye").is_none());
    }

    // -------------------------------------------------------------------
    // PseudoclientManager — rename
    // -------------------------------------------------------------------

    #[test]
    fn rename_changes_nick_and_username() {
        let mut mgr = make_manager();
        mgr.introduce(
            100,
            "oldname",
            "Old",
            &["#test".to_string()],
            1000,
            DiscordPresence::Online,
        );

        let result = mgr.rename(100, "newname");
        assert_eq!(result, Some(("oldname".to_string(), "newname".to_string())));

        let ps = mgr.get_by_discord_id(100).unwrap();
        assert_eq!(ps.nick, "newname");
        assert_eq!(ps.username, "newname");
        // Old nick should be gone from lookup.
        assert!(mgr.get_by_nick("oldname").is_none());
        // New nick should work.
        assert!(mgr.get_by_nick("newname").is_some());
    }

    #[test]
    fn rename_same_username_returns_none() {
        let mut mgr = make_manager();
        mgr.introduce(
            100,
            "same",
            "Same",
            &["#test".to_string()],
            1000,
            DiscordPresence::Online,
        );

        assert_eq!(mgr.rename(100, "same"), None);
        assert_eq!(mgr.get_by_discord_id(100).unwrap().nick, "same");
    }

    #[test]
    fn rename_with_collision_suffixes_nick() {
        let mut mgr = make_manager();
        mgr.introduce(
            100,
            "alice",
            "Alice",
            &["#test".to_string()],
            1000,
            DiscordPresence::Online,
        );
        // Register external nick "bob" so renaming to "bob" collides.
        mgr.register_external_nick("bob");

        let result = mgr.rename(100, "bob");
        assert!(result.is_some());
        let (old, new) = result.unwrap();
        assert_eq!(old, "alice");
        assert_ne!(new, "bob", "should be suffixed due to collision");
        assert!(
            new.starts_with("bob"),
            "should start with 'bob'; got: {new}"
        );
    }

    #[test]
    fn rename_nonexistent_returns_none() {
        let mut mgr = make_manager();
        assert_eq!(mgr.rename(999, "anything"), None);
    }

    // -------------------------------------------------------------------
    // PseudoclientManager — join/remove channel
    // -------------------------------------------------------------------

    #[test]
    fn remove_channel_with_remaining() {
        let mut mgr = make_manager();
        mgr.introduce(
            100,
            "alice",
            "Alice",
            &["#a".to_string(), "#b".to_string()],
            1000,
            DiscordPresence::Online,
        );
        mgr.record_activity(100, "#a", 1001);
        mgr.record_activity(100, "#b", 1002);
        assert_eq!(mgr.remove_channel(100, "#A"), Some("#a".to_string()));
        let state = mgr.get_by_discord_id(100).unwrap();
        assert_eq!(state.channels, vec!["#b"]);
        assert!(
            !state.channel_last_active.contains_key("#a"),
            "removed channel activity should be dropped"
        );
        assert_eq!(
            state.channel_last_active.get("#b"),
            Some(&1002),
            "remaining channel activity should be preserved"
        );
    }

    #[test]
    fn remove_channel_last_channel_keeps_pseudoclient() {
        let mut mgr = make_manager();
        mgr.introduce(
            100,
            "alice",
            "Alice",
            &["#a".to_string()],
            1000,
            DiscordPresence::Online,
        );
        assert_eq!(mgr.remove_channel(100, "#a"), Some("#a".to_string()));
        let state = mgr.get_by_discord_id(100).unwrap();
        assert!(state.channels.is_empty(), "channels should be empty");
        assert!(mgr.is_our_uid(&state.uid));
    }

    #[test]
    fn remove_channel_not_found() {
        let mut mgr = make_manager();
        assert_eq!(mgr.remove_channel(999, "#a"), None);
    }

    #[test]
    fn remove_channel_not_in_channel() {
        let mut mgr = make_manager();
        mgr.introduce(
            100,
            "alice",
            "Alice",
            &["#a".to_string()],
            1000,
            DiscordPresence::Online,
        );
        assert_eq!(mgr.remove_channel(100, "#b"), None);
    }

    // -------------------------------------------------------------------
    // PseudoclientManager — SVSNICK
    // -------------------------------------------------------------------

    #[test]
    fn svsnick_updates_nick() {
        let mut mgr = make_manager();
        mgr.introduce(
            100,
            "alice",
            "Alice",
            &["#test".to_string()],
            1000,
            DiscordPresence::Online,
        );
        let uid = mgr.get_by_discord_id(100).unwrap().uid.clone();

        assert!(mgr.apply_svsnick(&uid, "forced_nick"));
        assert!(mgr.get_by_nick("forced_nick").is_some());
        assert!(mgr.get_by_nick("alice").is_none());
        assert_eq!(mgr.get_by_discord_id(100).unwrap().nick, "forced_nick");
    }

    #[test]
    fn svsnick_unknown_uid_returns_false() {
        let mut mgr = make_manager();
        assert!(!mgr.apply_svsnick("UNKNOWN", "newnick"));
    }

    #[test]
    fn unregister_external_nick_frees_for_reuse() {
        let mut mgr = make_manager();
        mgr.register_external_nick("bob");
        // bob is taken — collision
        let state = mgr
            .introduce(
                100,
                "bob",
                "Bob",
                &["#test".to_string()],
                1000,
                DiscordPresence::Online,
            )
            .expect("should introduce");
        assert_eq!(state.nick, "bob_");

        // Unregister bob — now bob_ pseudoclient exists, but bob is free
        mgr.unregister_external_nick("bob");
        // Introduce another user named bob — should get "bob" this time
        let state2 = mgr
            .introduce(
                200,
                "bob",
                "Bob2",
                &["#test".to_string()],
                1001,
                DiscordPresence::Online,
            )
            .expect("should introduce");
        assert_eq!(state2.nick, "bob");
    }

    // -------------------------------------------------------------------
    // PseudoclientManager — lookups and reset
    // -------------------------------------------------------------------

    #[test]
    fn is_our_uid() {
        let mut mgr = make_manager();
        mgr.introduce(
            100,
            "alice",
            "Alice",
            &["#test".to_string()],
            1000,
            DiscordPresence::Online,
        );
        let uid = mgr.get_by_discord_id(100).unwrap().uid.clone();
        assert!(mgr.is_our_uid(&uid));
        assert!(!mgr.is_our_uid("UNKNOWN"));
    }

    #[test]
    fn get_by_uid() {
        let mut mgr = make_manager();
        mgr.introduce(
            100,
            "alice",
            "Alice",
            &["#test".to_string()],
            1000,
            DiscordPresence::Online,
        );
        let uid = mgr.get_by_discord_id(100).unwrap().uid.clone();
        let state = mgr.get_by_uid(&uid).unwrap();
        assert_eq!(state.discord_user_id, 100);
    }

    // -------------------------------------------------------------------
    // Property tests
    // -------------------------------------------------------------------

    use hegel::prelude::*;

    // --- realname_for ---

    #[test]
    fn realname_keeps_a_normal_display_name() {
        assert_eq!(realname_for("Alice Smith ✨", "alice"), "Alice Smith ✨");
    }

    #[test]
    fn realname_replaces_control_characters_with_spaces() {
        assert_eq!(realname_for("Bob\r\nKILL\0x", "bob"), "Bob  KILL x");
    }

    #[test]
    fn realname_falls_back_to_the_nick_when_nothing_is_left() {
        assert_eq!(realname_for("\0\r\n ", "carol"), "carol");
    }

    /// For ANY input — arbitrary Unicode included — the sanitized nick
    /// upholds every IRC nick invariant: non-empty, at most 30 bytes,
    /// no leading digit or `-`, not `irc` or `ircd` in any case, and only
    /// valid nick characters. `UnrealIRCd` kills a UID whose nick breaks
    /// the rule for the first character or is one of the reserved nicks.
    #[hegel::test]
    fn sanitize_result_is_valid_irc_nick(tc: TestCase) {
        let s = tc.draw(hegel::one_of!(
            gs::from_regex(".{0,100}"),
            // Only nick characters, so that each one, `-` and the digits
            // included, is often the first character.
            gs::from_regex(r"[-0-9A-Za-z_\[\]\\^{}|`]{0,100}"),
            // The reserved nicks in mixed case.
            gs::from_regex("[iI][rR][cC][dD]?"),
        ));
        let nick = sanitize_nick(&s);
        assert_ne!(nick, "");
        assert!(nick.len() <= 30);
        assert!(!nick.starts_with(|c: char| c.is_ascii_digit() || c == '-'));
        assert!(!nick.eq_ignore_ascii_case("irc") && !nick.eq_ignore_ascii_case("ircd"));
        assert!(nick.chars().all(is_valid_nick_char));
    }

    #[hegel::test]
    fn uid_generator_always_unique(tc: TestCase) {
        let ids = tc.draw(
            gs::vecs(gs::integers::<u64>().max_value(999_999))
                .min_size(1)
                .max_size(99),
        );
        let mut uid_gen = UidGenerator::new("0D0");
        let mut seen = std::collections::HashSet::new();
        for &id in &ids {
            let uid = uid_gen.get_or_create(id).to_string();
            // Same ID always gets same UID
            let uid2 = uid_gen.get_or_create(id).to_string();
            assert_eq!(uid, uid2);
            seen.insert(uid);
        }
        // Unique IDs → unique UIDs
        let unique_ids: std::collections::HashSet<_> = ids.iter().copied().collect();
        assert_eq!(seen.len(), unique_ids.len());
    }

    /// The core collision invariant: the resolved nick is either absent
    /// from the existing set, or it is the guaranteed-unique UID
    /// fallback (which is not checked against the set by design).  The
    /// result always stays within nick length limits.  `take_chain`
    /// pre-occupies the entire fallback chain so the resolver is forced
    /// through every stage.
    #[hegel::test]
    fn resolve_nick_avoids_collisions_or_uses_uid_fallback(tc: TestCase) {
        let base = tc.draw(gs::from_regex("[a-zA-Z][a-zA-Z0-9_]{0,29}"));
        let discord_id = tc.draw(gs::integers::<u64>());
        let taken = tc.draw(gs::vecs(gs::from_regex("[a-zA-Z][a-zA-Z0-9_]{0,29}")).max_size(7));
        let take_chain = tc.draw(gs::booleans());
        let mut nicks = NickSet::new();
        for t in &taken {
            nicks.insert(t);
        }
        if take_chain {
            // Occupy base, base_, base__, base___, and the hex
            // candidate, mirroring the resolver's fallback chain.
            nicks.insert(&base);
            let mut underscored = base.clone();
            for _ in 0..3 {
                underscored.push('_');
                nicks.insert(&underscored);
            }
            let hex_suffix = format!("{:08x}", discord_id & 0xFFFF_FFFF);
            let mut hex_candidate = base.clone();
            hex_candidate.truncate(22);
            hex_candidate.push_str(&hex_suffix);
            nicks.insert(&hex_candidate);
        }
        let uid = format!("0D0{:06}", discord_id % 1_000_000);
        let resolved = resolve_nick(&base, discord_id, &uid, &nicks);
        assert_ne!(resolved, "");
        assert!(resolved.len() <= 30, "too long: {resolved:?}");
        assert!(
            !nicks.contains(&resolved) || resolved == uid_nick(&uid),
            "resolved nick {resolved:?} collides and is not the UID fallback"
        );
    }

    /// Shape holds for ANY counter value, not just small ones — the old
    /// range stopped at `2_000_000`, under 0.1% of the 36^6 UID space.
    #[hegel::test]
    fn encode_counter_always_6_chars(tc: TestCase) {
        let n = tc.draw(gs::integers::<u64>());
        let result = UidGenerator::encode_counter(n);
        assert_eq!(result.len(), 6);
        assert!(
            result
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        );
    }

    /// Every counter in the UID space survives a base-36 decode.
    ///
    /// Injectivity is what actually makes UIDs unique, but it has to be
    /// stated as a round-trip rather than "two random draws differ": two
    /// values drawn from a 36^6 space collide with probability ~1e-8, so a
    /// sampling formulation passes even for an encoder that discards a
    /// character's worth of information.
    #[hegel::test]
    fn encode_counter_round_trips_within_uid_space(tc: TestCase) {
        let n = tc.draw(gs::integers::<u64>().max_value(UID_SPACE - 1));
        let encoded = UidGenerator::encode_counter(n);
        // Inverse of the base-36 ALPHABET: 'A'..='Z' => 0..=25, '0'..='9' => 26..=35.
        let decoded = encoded.chars().try_fold(0u64, |acc, c| {
            let digit = match c {
                'A'..='Z' => c as u64 - 'A' as u64,
                '0'..='9' => c as u64 - '0' as u64 + 26,
                _ => return None,
            };
            Some(acc * 36 + digit)
        });
        assert_eq!(decoded, Some(n));
    }

    /// The encoder silently wraps past the 36^6 UID space rather than erroring.
    ///
    /// Documented, not guarded: reaching it needs 2,176,782,336 pseudoclient
    /// introductions in one process lifetime.  Pinned so the limit is a stated
    /// property rather than an unexamined edge.
    #[test]
    fn encode_counter_wraps_at_uid_space_ceiling() {
        assert_eq!(
            UidGenerator::encode_counter(0),
            UidGenerator::encode_counter(UID_SPACE),
            "counter 0 and 36^6 collide"
        );
        assert_eq!(
            UidGenerator::encode_counter(1),
            UidGenerator::encode_counter(UID_SPACE + 1)
        );
    }

    #[test]
    fn sanitize_nick_prefixes_leading_hyphen() {
        let nick = sanitize_nick("-alice");
        assert!(
            !nick.starts_with('-'),
            "IRC nick must not start with '-': {nick:?}"
        );
        assert_eq!(nick, "d-alice");
    }

    #[test]
    fn clear_needs_reintroduce_restores_uid_and_nick_lookup_maps() {
        let mut pm = PseudoclientManager::new("0D0", "discord");
        pm.introduce(
            42,
            "alice",
            "Alice",
            &["#gen".into()],
            100,
            DiscordPresence::Online,
        );
        pm.mark_needs_reintroduce(42);
        pm.forget_uid(42);

        pm.clear_needs_reintroduce();

        let state = pm.get_by_discord_id(42).expect("user must remain in PM");
        assert!(!state.needs_reintroduce);
        assert!(
            pm.is_our_uid(&state.uid),
            "UID lookup map must contain restored UID"
        );
        assert!(
            pm.get_by_nick(&state.nick).is_some(),
            "nick lookup map must contain restored nick"
        );
    }

    #[test]
    fn external_nick_unregister_never_deletes_live_pseudoclient_nick() {
        let mut pm = PseudoclientManager::new("0D0", "discord");
        pm.introduce(1, "alice", "Alice", &[], 100, DiscordPresence::Online);
        pm.register_external_nick("alice");
        pm.unregister_external_nick("alice");

        // Second Discord user named "alice" must still collide with user 1.
        let s2 = pm
            .introduce(2, "alice", "Alice 2", &[], 100, DiscordPresence::Online)
            .unwrap();
        assert_ne!(
            s2.nick.to_ascii_lowercase(),
            "alice",
            "second pseudoclient must not steal live pseudoclient's nick"
        );
    }
}
