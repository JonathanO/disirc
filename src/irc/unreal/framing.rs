//! Line-oriented framing for the IRC wire protocol.
//!
//! IRC messages end with `\r\n` (or bare `\n`). With `MTAGS` and `BIGLINES`,
//! `UnrealIRCd` allows up to 8,191 bytes of tags plus a 16,384-byte body.
//! Invalid UTF-8 bytes become `U+FFFD`.

use std::io;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use super::irc_message::{IrcMessage, SerializeError};

/// Maximum payload size (bytes, excluding `\r\n`) accepted on inbound lines.
///
/// Covers `UnrealIRCd` S2S `MTAGS` (8,191 bytes) + space (1 byte) + `BIGLINES`
/// body (16,384 bytes) = 24,576 bytes.
const MAX_LINE_BYTES: usize = 24_576;

/// Error returned when writing an [`IrcMessage`] to the wire.
#[derive(Debug, thiserror::Error)]
pub(crate) enum WriteError {
    #[error("IRC serialization failed: {0}")]
    Serialize(#[from] SerializeError),
    #[error("IRC write I/O error: {0}")]
    Io(#[from] io::Error),
}

/// Wraps an `AsyncRead` and yields one decoded IRC line per call.
///
/// `next_line` is cancellation-safe for use inside `tokio::select!`: partial
/// bytes stay in `buf` until a `\n` arrives, and the buffer size never exceeds
/// `MAX_LINE_BYTES + 1` bytes.
pub(crate) struct LineReader<R> {
    inner: BufReader<R>,
    buf: Vec<u8>,
    discarding: bool,
}

impl<R: tokio::io::AsyncRead + Unpin> LineReader<R> {
    pub(crate) fn new(reader: R) -> Self {
        Self {
            inner: BufReader::new(reader),
            buf: Vec::with_capacity(512),
            discarding: false,
        }
    }

    /// Read the next `\r\n`-terminated (or `\n`-terminated) line.
    ///
    /// Returns:
    /// - `Ok(Some(line))` — a complete line was read with trailing `\r\n`/`\n` removed.
    /// - `Ok(None)` — EOF was reached (any trailing incomplete line is dropped).
    /// - `Err(e)` — an I/O error occurred.
    ///
    /// Lines longer than `MAX_LINE_BYTES` are dropped without buffering past
    /// the limit, logged at WARN level, and skipped.
    ///
    /// Invalid UTF-8 bytes are replaced with `U+FFFD`.
    pub(crate) async fn next_line(&mut self) -> io::Result<Option<String>> {
        loop {
            let available = self.inner.fill_buf().await?;
            if available.is_empty() {
                if !self.buf.is_empty() || self.discarding {
                    tracing::warn!(
                        bytes = self.buf.len(),
                        discarding = self.discarding,
                        "Dropping incomplete IRC line at EOF"
                    );
                    self.buf.clear();
                    self.discarding = false;
                }
                return Ok(None);
            }

            if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
                let chunk = &available[..nl_pos];
                let consume_len = available[..=nl_pos].len();
                if self.discarding {
                    self.inner.consume(consume_len);
                    self.discarding = false;
                    continue;
                }
                let chunk_no_cr = chunk.strip_suffix(b"\r").unwrap_or(chunk);
                let total_len = if chunk.is_empty() && self.buf.ends_with(b"\r") {
                    self.buf.len() - 1
                } else {
                    self.buf.len() + chunk_no_cr.len()
                };
                if total_len > MAX_LINE_BYTES {
                    tracing::warn!(
                        bytes = total_len,
                        max = MAX_LINE_BYTES,
                        "Dropping overlong IRC line"
                    );
                    self.inner.consume(consume_len);
                    self.buf.clear();
                    continue;
                }
                self.buf.extend_from_slice(chunk);
                self.inner.consume(consume_len);
                let payload = self.buf.strip_suffix(b"\r").unwrap_or(&self.buf);
                let line = String::from_utf8_lossy(payload).into_owned();
                self.buf.clear();
                return Ok(Some(line));
            }

            // No newline in this chunk: buffer up to MAX_LINE_BYTES + 1 bytes
            // (allowing one trailing '\r' before a '\n' in the next chunk).
            let len = available.len();
            if !self.discarding {
                if self.buf.len().saturating_add(len) > MAX_LINE_BYTES + 1 {
                    tracing::warn!(
                        bytes = self.buf.len().saturating_add(len),
                        max = MAX_LINE_BYTES,
                        "Dropping overlong IRC line"
                    );
                    self.buf.clear();
                    self.discarding = true;
                } else {
                    self.buf.extend_from_slice(available);
                }
            }
            self.inner.consume(len);
        }
    }
}

/// Wraps an `AsyncWrite` and serialises `IrcMessage` values as wire lines.
pub(crate) struct LineWriter<W> {
    inner: W,
}

impl<W: tokio::io::AsyncWrite + Unpin> LineWriter<W> {
    pub(crate) fn new(writer: W) -> Self {
        Self { inner: writer }
    }

    /// Serialise `msg` as a `\r\n`-terminated wire line and flush.
    pub(crate) async fn write_message(&mut self, msg: &IrcMessage) -> Result<(), WriteError> {
        let wire = msg.to_wire()?;
        self.write_wire(&wire).await.map_err(WriteError::Io)
    }

    /// Serialise `msg` using the negotiated line-length mode and flush.
    pub(crate) async fn write_message_with_biglines(
        &mut self,
        msg: &IrcMessage,
        biglines: bool,
    ) -> Result<(), WriteError> {
        let wire = msg.to_wire_with_biglines(biglines)?;
        self.write_wire(&wire).await.map_err(WriteError::Io)
    }

    async fn write_wire(&mut self, wire: &str) -> io::Result<()> {
        self.inner.write_all(wire.as_bytes()).await?;
        self.inner.flush().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::irc::unreal::irc_message::{IrcCommand, IrcMessage};
    use crate::test_util::within_deadline;
    use tokio::io::duplex;

    // Helper: create a reader wrapping a raw byte slice (simulates incoming data).
    fn reader_from_bytes(data: &[u8]) -> LineReader<std::io::Cursor<Vec<u8>>> {
        LineReader::new(std::io::Cursor::new(data.to_vec()))
    }

    // ── LineReader tests ──────────────────────────────────────────────────────

    #[tokio::test]
    async fn reads_crlf_line() {
        within_deadline(async {
            let mut r = reader_from_bytes(b"PING :server\r\n");
            let line = r.next_line().await.unwrap().unwrap();
            assert_eq!(line, "PING :server");
        })
        .await;
    }

    #[tokio::test]
    async fn reads_bare_lf_line() {
        within_deadline(async {
            let mut r = reader_from_bytes(b"PING :server\n");
            let line = r.next_line().await.unwrap().unwrap();
            assert_eq!(line, "PING :server");
        })
        .await;
    }

    #[tokio::test]
    async fn reads_multiple_lines() {
        within_deadline(async {
            let mut r = reader_from_bytes(b"PING :a\r\nPING :b\r\n");
            assert_eq!(r.next_line().await.unwrap().unwrap(), "PING :a");
            assert_eq!(r.next_line().await.unwrap().unwrap(), "PING :b");
        })
        .await;
    }

    #[tokio::test]
    async fn eof_at_start_returns_none() {
        within_deadline(async {
            let mut r = reader_from_bytes(b"");
            assert!(r.next_line().await.unwrap().is_none());
        })
        .await;
    }

    #[tokio::test]
    async fn eof_after_last_line_returns_none() {
        within_deadline(async {
            let mut r = reader_from_bytes(b"PING :x\r\n");
            r.next_line().await.unwrap().unwrap();
            assert!(r.next_line().await.unwrap().is_none());
        })
        .await;
    }

    #[tokio::test]
    async fn replaces_invalid_utf8() {
        within_deadline(async {
            // 0xFF is not valid UTF-8.
            let mut r = reader_from_bytes(b"PING :\xff\r\n");
            let line = r.next_line().await.unwrap().unwrap();
            assert!(
                line.contains('\u{FFFD}'),
                "expected replacement char in {line:?}"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn drops_overlong_line_and_returns_next() {
        within_deadline(async {
            // Build a line of MAX_LINE_BYTES + 1 payload bytes, then a valid line.
            let long: Vec<u8> = std::iter::repeat_n(b'X', MAX_LINE_BYTES + 1)
                .chain(b"\r\n".iter().copied())
                .collect();
            let mut data = long;
            data.extend_from_slice(b"PING :ok\r\n");

            let mut r = reader_from_bytes(&data);
            // The overlong line is dropped; the next line is returned.
            let line = r.next_line().await.unwrap().unwrap();
            assert_eq!(line, "PING :ok");
        })
        .await;
    }

    #[tokio::test]
    async fn accepts_line_exactly_at_limit() {
        within_deadline(async {
            // Payload of exactly MAX_LINE_BYTES bytes should be accepted.
            let mut data: Vec<u8> = std::iter::repeat_n(b'X', MAX_LINE_BYTES).collect();
            data.extend_from_slice(b"\r\n");

            let mut r = reader_from_bytes(&data);
            let line = r.next_line().await.unwrap().unwrap();
            assert_eq!(line.len(), MAX_LINE_BYTES);
        })
        .await;
    }

    // ── LineWriter tests ──────────────────────────────────────────────────────

    #[tokio::test]
    async fn write_message_appends_crlf() {
        within_deadline(async {
            // Write to one end of a duplex, read raw bytes from the other end.
            let (a, mut b) = duplex(4096);
            let (_ar, aw) = tokio::io::split(a);
            let mut writer = LineWriter::new(aw);

            let msg = IrcMessage {
                tags: vec![],
                prefix: None,
                command: IrcCommand::Eos,
            };
            writer.write_message(&msg).await.unwrap();

            let mut buf = vec![0u8; 64];
            use tokio::io::AsyncReadExt;
            let n = b.read(&mut buf).await.unwrap();
            let written = std::str::from_utf8(&buf[..n]).unwrap();
            assert!(
                written.ends_with("\r\n"),
                "expected \\r\\n, got {written:?}"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn overlong_line_without_newline_bounds_buffer_and_recovers() {
        within_deadline(async {
            // Send MAX_LINE_BYTES * 3 bytes split across chunks, then \r\n and a valid line.
            let mut data = vec![b'A'; MAX_LINE_BYTES * 3];
            data.extend_from_slice(b"\r\nPING :after\r\n");

            let mut r = reader_from_bytes(&data);
            let line = r.next_line().await.unwrap().unwrap();
            assert_eq!(line, "PING :after");
            assert!(
                r.buf.capacity() <= (MAX_LINE_BYTES + 2).next_power_of_two(),
                "buffer grew past bounded capacity: {}",
                r.buf.capacity()
            );
        })
        .await;
    }

    #[tokio::test]
    async fn cr_and_lf_split_across_chunks_at_exact_limit() {
        within_deadline(async {
            use tokio::io::AsyncWriteExt;
            let (mut writer, reader_io) = duplex(MAX_LINE_BYTES + 16);
            let mut reader = LineReader::new(reader_io);

            let mut part1 = vec![b'X'; MAX_LINE_BYTES];
            part1.push(b'\r');
            writer.write_all(&part1).await.unwrap();
            let writer_task = tokio::spawn(async move {
                tokio::task::yield_now().await;
                writer.write_all(b"\n").await.unwrap();
            });

            let line = reader.next_line().await.unwrap().unwrap();
            writer_task.await.unwrap();
            assert_eq!(line.len(), MAX_LINE_BYTES);
            assert!(line.bytes().all(|b| b == b'X'));
        })
        .await;
    }

    /// A lone `\n` (no content, no `\r`) should return an empty string, not panic.
    ///
    /// This catches the mutation `replace > with >=` in the second `end > 0` guard
    /// inside `next_line`: when input is just `\n`, stripping the newline leaves
    /// `end = 0`; the guard must be false to avoid a `usize` underflow on `raw[end - 1]`.
    #[tokio::test]
    async fn bare_newline_returns_empty_string() {
        within_deadline(async {
            let mut r = reader_from_bytes(b"\n");
            let line = r.next_line().await.unwrap().unwrap();
            assert_eq!(line, "");
        })
        .await;
    }

    #[tokio::test]
    async fn partial_line_at_eof_is_dropped() {
        within_deadline(async {
            // Input has no \r\n terminator; EOF is reached mid-line.
            // A truncated line must be dropped rather than parsed as a command.
            let mut r = reader_from_bytes(b"PING :server");
            assert!(r.next_line().await.unwrap().is_none());
        })
        .await;
    }

    #[tokio::test]
    async fn cancelled_next_line_preserves_partial_bytes() {
        within_deadline(async {
            use tokio::io::AsyncWriteExt;
            let (mut writer, reader_io) = duplex(64);
            let mut reader = LineReader::new(reader_io);

            // Send only the first half of an IRC line.
            writer.write_all(b":001 PRIVMSG ").await.unwrap();

            // Poll next_line() inside select! and cancel it once a rival branch wins.
            let (notify_tx, mut notify_rx) = tokio::sync::oneshot::channel::<()>();
            let cancel_task = tokio::spawn(async move {
                tokio::task::yield_now().await;
                let _ = notify_tx.send(());
            });
            tokio::select! {
                _ = reader.next_line() => panic!("line was incomplete"),
                _ = &mut notify_rx => {}
            }
            cancel_task.await.unwrap();

            // Send the remainder of the line and verify the full line is intact.
            writer.write_all(b"#chan :hello\r\n").await.unwrap();
            let line = reader.next_line().await.unwrap().unwrap();
            assert_eq!(line, ":001 PRIVMSG #chan :hello");
        })
        .await;
    }

    #[hegel::test]
    fn next_line_is_cancel_safe_across_arbitrary_splits(tc: hegel::TestCase) {
        use hegel::prelude::*;
        use tokio::io::AsyncWriteExt;

        let line_gen = gs::text()
            .min_size(1)
            .max_size(80)
            .filter(|s| !s.contains('\r') && !s.contains('\n'));
        let lines: Vec<String> = tc.draw(gs::vecs(line_gen).min_size(1).max_size(5));
        let split_at: usize = tc.draw(gs::integers::<usize>().min_value(1).max_value(20));

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(within_deadline(async {
            let (mut writer, reader_io) = duplex(1024);
            let mut reader = LineReader::new(reader_io);

            let mut wire = Vec::new();
            for l in &lines {
                wire.extend_from_slice(l.as_bytes());
                wire.extend_from_slice(b"\r\n");
            }

            let writer_task = tokio::spawn(async move {
                for chunk in wire.chunks(split_at) {
                    writer.write_all(chunk).await.unwrap();
                    tokio::task::yield_now().await;
                }
            });

            let mut got = Vec::new();
            while got.len() < lines.len() {
                // Alternate between cancelling next_line via select! and letting it complete.
                let mut cancelled = false;
                tokio::select! {
                    biased;
                    res = reader.next_line() => {
                        if let Some(l) = res.unwrap() {
                            got.push(l);
                        } else {
                            break;
                        }
                    }
                    () = tokio::task::yield_now() => {
                        cancelled = true;
                    }
                }
                if cancelled {
                    tokio::task::yield_now().await;
                }
            }
            writer_task.await.unwrap();
            assert_eq!(got, lines);
        }));
    }

    #[tokio::test]
    async fn write_read_roundtrip() {
        within_deadline(async {
            // Write a message through one channel half; read it back through the
            // other half with LineReader to verify end-to-end framing.
            let (a, b) = duplex(4096);
            let (_ar, aw) = tokio::io::split(a);
            let (br, _bw) = tokio::io::split(b);

            let mut writer = LineWriter::new(aw);
            let mut reader = LineReader::new(br);

            let msg = IrcMessage {
                tags: vec![],
                prefix: None,
                command: IrcCommand::Eos,
            };
            writer.write_message(&msg).await.unwrap();
            let line = reader.next_line().await.unwrap().unwrap();
            assert_eq!(line, "EOS");
        })
        .await;
    }

    #[tokio::test]
    #[tracing_test::traced_test]
    async fn eof_logging_distinguishes_clean_partial_and_discarding_eof() {
        // Clean EOF after complete line must not warn.
        let mut clean = LineReader::new(io::Cursor::new(b"PING :ok\r\n".to_vec()));
        assert_eq!(
            clean.next_line().await.unwrap().as_deref(),
            Some("PING :ok")
        );
        assert_eq!(clean.next_line().await.unwrap(), None);
        assert!(
            !logs_contain("Dropping incomplete IRC line at EOF"),
            "clean EOF must not log incomplete-line warning"
        );

        // Partial line at EOF must warn.
        let mut partial = LineReader::new(io::Cursor::new(b"PARTIAL".to_vec()));
        assert_eq!(partial.next_line().await.unwrap(), None);
        assert!(
            logs_contain("Dropping incomplete IRC line at EOF"),
            "partial EOF must log incomplete-line warning"
        );
    }

    #[tokio::test]
    #[tracing_test::traced_test]
    async fn discarding_eof_logs_incomplete_line_warning() {
        // Overlong line with no trailing newline enters discarding mode and
        // hits EOF with empty `buf` and `discarding == true`.
        let data = vec![b'x'; MAX_LINE_BYTES + 100];
        let mut reader = LineReader::new(io::Cursor::new(data));
        assert_eq!(reader.next_line().await.unwrap(), None);
        assert!(
            logs_contain("Dropping incomplete IRC line at EOF"),
            "discarding EOF must log incomplete-line warning"
        );
    }

    #[tokio::test]
    async fn line_at_exact_max_bytes_succeeds_and_one_over_drops() {
        let exact = format!("{}\r\n", "a".repeat(MAX_LINE_BYTES));
        let over = format!("{}\r\n", "b".repeat(MAX_LINE_BYTES + 1));
        let combined = format!("{exact}{over}PING :after\r\n");
        let mut reader = LineReader::new(io::Cursor::new(combined.into_bytes()));
        assert_eq!(
            reader.next_line().await.unwrap().as_deref(),
            Some("a".repeat(MAX_LINE_BYTES).as_str())
        );
        assert_eq!(
            reader.next_line().await.unwrap().as_deref(),
            Some("PING :after")
        );
    }
}
