//! Raw tokio TCP IRC client for e2e test verification.

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::{Duration, timeout};

/// Minimal IRC client for use in e2e tests. Connects as a regular user (not
/// S2S) to the test IRC server on port 6667, allowing tests to observe the
/// IRC-visible effects of bridge operations.
pub struct TestIrcClient {
    nick: String,
    reader: BufReader<tokio::io::ReadHalf<TcpStream>>,
    writer: tokio::io::WriteHalf<TcpStream>,
    /// Persistent partial-line buffer so `read_line_timeout` is cancel-safe.
    buf: Vec<u8>,
}

impl TestIrcClient {
    /// Connect to `addr`, register as `nick`, and wait for `RPL_WELCOME` (001).
    /// Handles PING challenges during registration automatically.
    pub async fn connect(addr: &str, nick: &str) -> Self {
        let stream = TcpStream::connect(addr)
            .await
            .unwrap_or_else(|e| panic!("IRC connect to {addr} failed: {e}"));
        let (read, write) = tokio::io::split(stream);
        let mut client = Self {
            nick: nick.to_string(),
            reader: BufReader::new(read),
            writer: write,
            buf: Vec::new(),
        };
        client.send(&format!("NICK {nick}")).await;
        client
            .send(&format!("USER {nick} 0 * :E2E Test Client"))
            .await;
        client.expect_code("001", Duration::from_secs(15)).await;
        client
    }

    /// Send a raw IRC line. CRLF is appended automatically.
    pub async fn send(&mut self, line: &str) {
        self.writer
            .write_all(format!("{line}\r\n").as_bytes())
            .await
            .expect("IRC write failed");
    }

    /// Answer an inbound `PING` (both `PING :token` and `PING token`).
    /// Returns `true` if `line` was a `PING` and was handled.
    async fn handle_ping(&mut self, line: &str) -> bool {
        if let Some(rest) = line.strip_prefix("PING ") {
            let token = rest.strip_prefix(':').unwrap_or(rest);
            self.send(&format!("PONG :{token}")).await;
            return true;
        }
        false
    }

    /// Cancel-safe single-line read using `fill_buf()` + `consume()` into
    /// `self.buf`. Panics on unexpected EOF or I/O error.
    async fn read_line_cancel_safe(&mut self) -> String {
        loop {
            let available = self
                .reader
                .fill_buf()
                .await
                .expect("IRC read failed in TestIrcClient");
            assert!(
                !available.is_empty(),
                "IRC connection closed unexpectedly (EOF) in TestIrcClient"
            );
            if let Some(pos) = available.iter().position(|&b| b == b'\n') {
                self.buf.extend_from_slice(&available[..pos]);
                self.reader.consume(pos + 1);
                if self.buf.last() == Some(&b'\r') {
                    self.buf.pop();
                }
                let raw = std::mem::take(&mut self.buf);
                return String::from_utf8_lossy(&raw).into_owned();
            }
            let len = available.len();
            self.buf.extend_from_slice(available);
            self.reader.consume(len);
        }
    }

    /// Read one raw line. Returns `None` on timeout; panics on EOF or I/O error.
    pub async fn read_line_timeout(&mut self, dur: Duration) -> Option<String> {
        timeout(dur, self.read_line_cancel_safe()).await.ok()
    }

    /// JOIN `channel` and wait for `RPL_ENDOFNAMES` (366).
    /// Panics immediately if the server responds with an error numeric (4xx/5xx).
    pub async fn join(&mut self, channel: &str) {
        self.send(&format!("JOIN {channel}")).await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let remaining = deadline
                .checked_duration_since(tokio::time::Instant::now())
                .unwrap_or(Duration::ZERO);
            let line = self
                .read_line_timeout(remaining)
                .await
                .unwrap_or_else(|| panic!("timed out waiting for JOIN {channel} response (366)"));
            if self.handle_ping(&line).await {
                continue;
            }
            // IRC format: :server NNN nick ...
            let parts: Vec<&str> = line.splitn(4, ' ').collect();
            if let Some(numeric) = parts.get(1) {
                if *numeric == "366" {
                    return;
                }
                // JOIN-specific error numerics (RFC 2812 + UnrealIRCd extensions).
                // 400-level numerics like 422 (no MOTD) are unrelated to JOIN.
                if let Ok(n) = numeric.parse::<u16>()
                    && matches!(n, 403 | 405 | 437 | 448 | 471..=480 | 520)
                {
                    panic!("JOIN {channel} failed with error {n}: {line}");
                }
            }
        }
    }

    /// Poll `LINKS` until `bridge_name` appears in numeric `364` (`RPL_LINKS`).
    /// Panics if `timeout_secs` elapses without success.
    pub async fn wait_for_bridge_in_links(&mut self, bridge_name: &str, timeout_secs: u64) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
        loop {
            self.send("LINKS").await;
            let poll_end = tokio::time::Instant::now() + Duration::from_secs(1);
            let mut found = false;
            let mut end_of_links = false;
            while !end_of_links {
                let remaining = poll_end
                    .checked_duration_since(tokio::time::Instant::now())
                    .unwrap_or(Duration::ZERO);
                if remaining.is_zero() {
                    break;
                }
                let Some(line) = self.read_line_timeout(remaining).await else {
                    break;
                };
                if self.handle_ping(&line).await {
                    continue;
                }
                let parts: Vec<&str> = line.splitn(5, ' ').collect();
                match parts.get(1).copied() {
                    Some("364") if parts.get(3).copied() == Some(bridge_name) => {
                        found = true;
                    }
                    Some("365") => {
                        end_of_links = true;
                    }
                    _ => {}
                }
            }
            if found {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "Timed out after {timeout_secs}s: {bridge_name:?} not found in LINKS"
            );
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// Poll `WHOIS <nick>` until the server replies with numeric `311`
    /// (`RPL_WHOISUSER`) for `nick`.
    ///
    /// Proves that `nick` is registered on IRC without sending a message that
    /// could trigger on-demand introduction.
    #[allow(dead_code)] // Used by e2e_irc but not e2e_discord.
    pub async fn wait_for_whois(&mut self, nick: &str, timeout_dur: Duration) {
        let deadline = tokio::time::Instant::now() + timeout_dur;
        loop {
            self.send(&format!("WHOIS {nick}")).await;
            let poll_end = tokio::time::Instant::now() + Duration::from_secs(1);
            let mut found = false;
            let mut done = false;
            while !done {
                let remaining = poll_end
                    .checked_duration_since(tokio::time::Instant::now())
                    .unwrap_or(Duration::ZERO);
                if remaining.is_zero() {
                    break;
                }
                let Some(line) = self.read_line_timeout(remaining).await else {
                    break;
                };
                if self.handle_ping(&line).await {
                    continue;
                }
                let parts: Vec<&str> = line.splitn(5, ' ').collect();
                match parts.get(1).copied() {
                    Some("311") if parts.get(3).is_some_and(|n| n.eq_ignore_ascii_case(nick)) => {
                        found = true;
                    }
                    Some("318" | "401") => {
                        done = true;
                    }
                    _ => {}
                }
            }
            if found {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for WHOIS 311 for {nick:?}"
            );
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    /// Send `NAMES #channel` and poll until the reply contains a nick other
    /// than our own (i.e. a pseudoclient has appeared).  Retries every 2s
    /// until `timeout_dur` elapses.
    #[allow(dead_code)] // used from e2e_discord but not e2e_irc
    pub async fn expect_names_contain(&mut self, channel: &str, timeout_dur: Duration) {
        let deadline = tokio::time::Instant::now() + timeout_dur;
        loop {
            self.send(&format!("NAMES {channel}")).await;
            // Collect 353 lines until 366 (end of names).
            let mut names = String::new();
            loop {
                let remaining = deadline
                    .checked_duration_since(tokio::time::Instant::now())
                    .unwrap_or(Duration::ZERO);
                assert!(
                    !remaining.is_zero(),
                    "timed out waiting for pseudoclient in NAMES {channel}"
                );
                let line = self
                    .read_line_timeout(remaining)
                    .await
                    .unwrap_or_else(|| panic!("timed out waiting for NAMES reply for {channel}"));
                if self.handle_ping(&line).await {
                    continue;
                }
                let parts: Vec<&str> = line.splitn(4, ' ').collect();
                if parts.get(1) == Some(&"353") {
                    // :server 353 nick = #channel :@testbot user1 user2
                    if let Some((_, trailing)) = line.split_once(" :") {
                        names.push(' ');
                        names.push_str(trailing);
                    }
                } else if parts.get(1) == Some(&"366") {
                    break;
                }
            }
            // Check if any nick besides our own is present.
            let nicks: Vec<&str> = names
                .split_whitespace()
                .map(|n| n.trim_start_matches(['~', '&', '@', '%', '+']))
                .filter(|n| !n.eq_ignore_ascii_case(&self.nick))
                .collect();
            if !nicks.is_empty() {
                return;
            }
            // No pseudoclients yet — wait and retry.
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }

    /// Send `PRIVMSG target :text`.
    pub async fn send_privmsg(&mut self, target: &str, text: &str) {
        self.send(&format!("PRIVMSG {target} :{text}")).await;
    }

    /// Read lines until one contains `needle`, responding to PING automatically.
    /// Panics if `timeout_dur` elapses first.
    pub async fn expect_line_containing(&mut self, needle: &str, timeout_dur: Duration) -> String {
        self.try_expect_line_containing(needle, timeout_dur)
            .await
            .unwrap_or_else(|| panic!("timed out waiting for line containing {needle:?}"))
    }

    /// Like [`Self::expect_line_containing`] but returns `None` on timeout
    /// instead of panicking, so callers can retry.
    pub async fn try_expect_line_containing(
        &mut self,
        needle: &str,
        timeout_dur: Duration,
    ) -> Option<String> {
        self.try_expect_line_matching(&[needle], timeout_dur).await
    }

    /// Read lines until one contains *every* fragment in `needles`, responding
    /// to PING automatically.  Returns `None` on timeout instead of panicking,
    /// so callers can retry.
    ///
    /// An empty `needles` slice matches the first non-PING line.
    pub async fn try_expect_line_matching(
        &mut self,
        needles: &[&str],
        timeout_dur: Duration,
    ) -> Option<String> {
        let deadline = tokio::time::Instant::now() + timeout_dur;
        loop {
            let remaining = deadline
                .checked_duration_since(tokio::time::Instant::now())
                .unwrap_or(Duration::ZERO);
            if remaining.is_zero() {
                return None;
            }
            let line = self.read_line_timeout(remaining).await?;
            if self.handle_ping(&line).await {
                continue;
            }
            if needles.iter().all(|n| line.contains(n)) {
                return Some(line);
            }
        }
    }

    /// Wait for the server to send a line containing numeric `code`.
    /// Responds to PING automatically.
    async fn expect_code(&mut self, code: &str, dur: Duration) {
        let deadline = tokio::time::Instant::now() + dur;
        loop {
            let remaining = deadline
                .checked_duration_since(tokio::time::Instant::now())
                .unwrap_or(Duration::ZERO);
            let line = self
                .read_line_timeout(remaining)
                .await
                .unwrap_or_else(|| panic!("timed out waiting for numeric {code}"));
            if self.handle_ping(&line).await {
                continue;
            }
            // IRC format: :server NNN nick ...
            let mut parts = line.splitn(4, ' ');
            let _ = parts.next(); // prefix
            if parts.next() == Some(code) {
                return;
            }
        }
    }
}
